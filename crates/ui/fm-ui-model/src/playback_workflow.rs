//! Pure playback workflow state.
//!
//! This module owns the toolkit-free playback intents and actions for media
//! transports and persisted playback settings, paged navigation and
//! slideshow listing window requests, media-list operations, and playlist
//! edits and transports. It also owns the session gates, typed refusals,
//! exact protocol payload mapping and adjacent-coalescing policy shared by
//! the current egui shell, the worker queue and the upcoming Rune shell. It
//! never reads a window, draws a widget or dispatches a command: callers
//! reduce one [`ClientView`] plus the replicated playback state carried by
//! [`ProjectState`] through a [`PlaybackContext`], resolve an accepted
//! [`PlaybackIntent`], and convert it into its protocol payload.
//!
//! Every command is an ordered operator action or a project edit and is
//! never coalesced away: media transport and setting operations, page steps,
//! media-list operations, and playlist edits and transports all preserve
//! order and consume queue capacity. Only adjacent identical slideshow
//! listing-window reads collapse, because repeating one asks for the same
//! immutable window twice while different windows are distinct reads.

use std::collections::BTreeMap;

use fm_protocol::{
    CommandPayload, MAX_INPUT_SOURCE_BYTES, MAX_MEDIA_END_TRIGGER_LEAD_FRAMES, MAX_MEDIA_FRAME,
    MAX_MEDIA_LIST_ITEM_ID, MAX_MEDIA_LIST_ITEMS, MAX_MEDIA_LIST_STATES, MAX_MEDIA_LIST_TEXT_BYTES,
    MAX_MEDIA_LIST_TITLE_BYTES, MAX_MEDIA_LIST_TRANSITION_FRAMES, MAX_MEDIA_SPEED_BASIS_POINTS,
    MAX_PAGED_PAGES, MAX_PLAYLIST_ENTRIES, MAX_PLAYLIST_ENTRY_FRAMES,
    MAX_PLAYLIST_TRANSITION_FRAMES, MAX_SLIDESHOW_SLIDES, MAX_SLIDESHOW_SLIDES_PAGE,
    MIN_MEDIA_SPEED_BASIS_POINTS, MediaAudioPolicy, MediaEndAction, MediaListItemSpec,
    MediaListNavigation, MediaListOperation, MediaListOptionsSpec, MediaListStatus, MediaOperation,
    MediaSeekTarget, MediaStatus, PagedNavigation, PlaylistEntrySpec, PlaylistLoopMode,
    PlaylistOperation, PlaylistRunState, PlaylistStart, SlideshowSlidesRequest, WireInputId,
    WireStillSource,
};
use fm_types::{InputId, MAX_INPUT_NAME_BYTES};

use crate::i18n::{Locale, Msg};
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};
use crate::{ClientView, PlaylistStatus, ProjectState};

/// Largest playlist start delay, matching the automation engine's frame
/// range (`u64::MAX / 4`).
pub const MAX_PLAYLIST_SCHEDULE_FRAMES: u64 = u64::MAX / 4;

/// Session and synchronized-view gates for playback workflow controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PlaybackGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub can_transition: bool,
    pub can_edit_project: bool,
}

impl PlaybackGate {
    /// Builds the gate from the connection status, whether a view exists, and
    /// the two session permissions playback controls use.
    #[must_use]
    pub const fn new(
        connection_status: StudioConnectionStatus,
        has_view: bool,
        can_transition: bool,
        can_edit_project: bool,
    ) -> Self {
        Self {
            connection_status,
            has_view,
            can_transition,
            can_edit_project,
        }
    }

    /// Builds the gate from the shared switching control gate.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            can_transition: gate.permissions.transition,
            can_edit_project: gate.permissions.edit_project,
        }
    }

    /// The shared switching gate this adapter represents; playback controls
    /// ignore transition in-flight state and the switching permissions they
    /// do not use.
    #[must_use]
    pub const fn control_gate(self) -> ControlGate {
        ControlGate {
            connection: self.connection_status,
            has_view: self.has_view,
            permissions: SessionPermissions {
                select_preview: false,
                transition: self.can_transition,
                control_audio: false,
                edit_project: self.can_edit_project,
            },
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    /// The connection and synchronized-view gate shared by every playback
    /// control, in the order an operator fixes them: connection, then view.
    #[must_use]
    pub const fn base_refusal(self) -> Option<Refusal> {
        match self.connection_status {
            StudioConnectionStatus::Ready => {}
            StudioConnectionStatus::ProtocolMismatch => {
                return Some(Refusal::ProtocolMismatch);
            }
            StudioConnectionStatus::Failed => return Some(Refusal::ConnectionFailed),
            StudioConnectionStatus::Disconnected => return Some(Refusal::NoConnection),
            StudioConnectionStatus::Launching
            | StudioConnectionStatus::Connecting
            | StudioConnectionStatus::Synchronizing
            | StudioConnectionStatus::Backoff => return Some(Refusal::NotReady),
        }
        if self.has_view {
            None
        } else {
            Some(Refusal::NotSynchronized)
        }
    }

    /// The first gate that blocks a control needing `permission`, in the
    /// order an operator fixes them: connection, synchronized state, then
    /// the session grant. Playback uses `transition` and `edit_project`.
    #[must_use]
    pub const fn permission_refusal(self, permission: ControlPermission) -> Option<Refusal> {
        if let Some(refusal) = self.base_refusal() {
            return Some(refusal);
        }
        let allowed = match permission {
            ControlPermission::Transition => self.can_transition,
            ControlPermission::EditProject => self.can_edit_project,
            ControlPermission::SelectPreview | ControlPermission::ControlAudio => false,
        };
        if allowed {
            None
        } else {
            Some(Refusal::PermissionDenied(permission))
        }
    }

    /// The first gate that blocks live playback controls (media transport,
    /// page navigation, media-list navigation and playlist transport).
    #[must_use]
    pub const fn transition_refusal(self) -> Option<Refusal> {
        self.permission_refusal(ControlPermission::Transition)
    }

    /// The first gate that blocks persisted playback edits (media settings,
    /// media-list create/edit and playlist set).
    #[must_use]
    pub const fn edit_refusal(self) -> Option<Refusal> {
        self.permission_refusal(ControlPermission::EditProject)
    }

    /// The session-level playback availability without drawing or
    /// dispatching intents.
    #[must_use]
    pub const fn availability(self) -> PlaybackAvailability {
        let ready = self.connection_status.controls_enabled() && self.has_view;
        PlaybackAvailability {
            media_transport: ready && self.can_transition,
            media_settings: ready && self.can_edit_project,
            page_navigation: ready && self.can_transition,
            slideshow_slides: ready,
            media_list_control: ready && self.can_transition,
            media_list_edit: ready && self.can_edit_project,
            playlist_control: ready && self.can_transition,
            playlist_edit: ready && self.can_edit_project,
        }
    }

    /// Resolves one playback intent against the gates, the replicated view
    /// and the optional playback tables in `context`, returning the exact
    /// intent to send or the first refusal.
    ///
    /// # Errors
    ///
    /// Returns the session, permission, lock, stale-input, unavailable-state
    /// or validation-bound refusal that blocks the intent.
    pub fn resolve(
        self,
        context: PlaybackContext<'_>,
        intent: PlaybackIntent,
    ) -> Result<PlaybackIntent, PlaybackRefusal> {
        match intent {
            PlaybackIntent::Media(intent) => self
                .resolve_media(context, intent)
                .map(PlaybackIntent::Media),
            PlaybackIntent::Page(intent) => {
                self.resolve_page(context, intent).map(PlaybackIntent::Page)
            }
            PlaybackIntent::SlideshowWindow(intent) => self
                .resolve_slideshow_window(context, intent)
                .map(PlaybackIntent::SlideshowWindow),
            PlaybackIntent::MediaList(intent) => self
                .resolve_media_list(context, intent)
                .map(PlaybackIntent::MediaList),
            PlaybackIntent::Playlist(intent) => self
                .resolve_playlist(context, intent)
                .map(PlaybackIntent::Playlist),
        }
    }

    /// Resolves one media transport or settings action.
    ///
    /// # Errors
    ///
    /// Returns the gate, stale-input, edit-lock, unavailable-source, unknown
    /// audio-track or media-bound refusal that blocks the action.
    pub fn resolve_media(
        self,
        context: PlaybackContext<'_>,
        intent: MediaIntent,
    ) -> Result<MediaIntent, PlaybackRefusal> {
        if let Some(refusal) = self.permission_refusal(intent.permission()) {
            return Err(PlaybackRefusal::Session(refusal));
        }
        let view = context
            .view
            .ok_or(PlaybackRefusal::Session(Refusal::NotSynchronized))?;
        validate_media(intent, view, context.media)?;
        Ok(intent)
    }

    /// Resolves one paged navigation step for a document, slideshow or media
    /// list.
    ///
    /// # Errors
    ///
    /// Returns the gate, stale-input, unknown-pages, non-paged-target or
    /// navigation-bound refusal that blocks the step.
    pub fn resolve_page(
        self,
        context: PlaybackContext<'_>,
        intent: PageIntent,
    ) -> Result<PageIntent, PlaybackRefusal> {
        if let Some(refusal) = self.transition_refusal() {
            return Err(PlaybackRefusal::Session(refusal));
        }
        let view = context
            .view
            .ok_or(PlaybackRefusal::Session(Refusal::NotSynchronized))?;
        validate_page(intent, view, context.media_lists)?;
        Ok(intent)
    }

    /// Resolves one slideshow listing-window read. Listing reads need a
    /// synchronized view but no operator permission.
    ///
    /// # Errors
    ///
    /// Returns the connection or synchronization refusal, stale-input,
    /// non-slideshow-target or window-bound refusal that blocks the request.
    pub fn resolve_slideshow_window(
        self,
        context: PlaybackContext<'_>,
        intent: SlideshowWindowIntent,
    ) -> Result<SlideshowWindowIntent, PlaybackRefusal> {
        if let Some(refusal) = self.base_refusal() {
            return Err(PlaybackRefusal::Session(refusal));
        }
        let view = context
            .view
            .ok_or(PlaybackRefusal::Session(Refusal::NotSynchronized))?;
        validate_slideshow_window(intent, view)?;
        Ok(intent)
    }

    /// Resolves one media-list create, edit, navigation or advance action.
    ///
    /// # Errors
    ///
    /// Returns the gate, stale-input, edit-lock, list-capacity, item/option
    /// bound or stale-list-state refusal that blocks the action.
    pub fn resolve_media_list(
        self,
        context: PlaybackContext<'_>,
        intent: MediaListIntent,
    ) -> Result<MediaListIntent, PlaybackRefusal> {
        if let Some(refusal) = self.permission_refusal(intent.permission()) {
            return Err(PlaybackRefusal::Session(refusal));
        }
        let view = context
            .view
            .ok_or(PlaybackRefusal::Session(Refusal::NotSynchronized))?;
        validate_media_list(&intent, view, context.media_lists)?;
        Ok(intent)
    }

    /// Resolves one playlist edit or transport action.
    ///
    /// # Errors
    ///
    /// Returns the gate, stale-input, edit-lock, playlist-phase, entry-state
    /// or entry-bound refusal that blocks the action.
    pub fn resolve_playlist(
        self,
        context: PlaybackContext<'_>,
        intent: PlaylistIntent,
    ) -> Result<PlaylistIntent, PlaybackRefusal> {
        if let Some(refusal) = self.permission_refusal(intent.permission()) {
            return Err(PlaybackRefusal::Session(refusal));
        }
        let view = context
            .view
            .ok_or(PlaybackRefusal::Session(Refusal::NotSynchronized))?;
        validate_playlist(&intent, view, context.playlist)?;
        Ok(intent)
    }
}

/// Session-level playback control availability.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent session control gates
pub struct PlaybackAvailability {
    pub media_transport: bool,
    pub media_settings: bool,
    pub page_navigation: bool,
    pub slideshow_slides: bool,
    pub media_list_control: bool,
    pub media_list_edit: bool,
    pub playlist_control: bool,
    pub playlist_edit: bool,
}

/// Replicated playback tables layered over one [`ClientView`].
///
/// The view already carries inputs, paged documents, slideshow status and
/// edit locks. The optional media, media-list and playlist tables come from
/// [`ProjectState`] and the project image; when one is absent its state
/// checks are skipped so workers holding only a view can still validate
/// input references and value bounds.
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaybackContext<'a> {
    pub view: Option<&'a ClientView>,
    pub media: Option<&'a BTreeMap<InputId, MediaStatus>>,
    pub media_lists: Option<&'a BTreeMap<InputId, MediaListStatus>>,
    pub playlist: Option<&'a PlaylistStatus>,
}

impl<'a> PlaybackContext<'a> {
    /// An empty context; only value bounds validate.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            view: None,
            media: None,
            media_lists: None,
            playlist: None,
        }
    }

    /// A context carrying only the synchronized view.
    #[must_use]
    pub const fn from_view(view: &'a ClientView) -> Self {
        Self {
            view: Some(view),
            media: None,
            media_lists: None,
            playlist: None,
        }
    }

    /// A context carrying the view together with the project's replicated
    /// playback tables.
    #[must_use]
    pub fn from_project(view: Option<&'a ClientView>, state: &'a ProjectState) -> Self {
        Self {
            view,
            media: Some(state.media()),
            media_lists: Some(state.media_lists()),
            playlist: state.playlist(),
        }
    }

    /// Attaches the view.
    #[must_use]
    pub const fn with_view(mut self, view: &'a ClientView) -> Self {
        self.view = Some(view);
        self
    }

    /// Attaches the replicated media statuses.
    #[must_use]
    pub const fn with_media(mut self, media: &'a BTreeMap<InputId, MediaStatus>) -> Self {
        self.media = Some(media);
        self
    }

    /// Attaches the replicated media lists.
    #[must_use]
    pub const fn with_media_lists(
        mut self,
        media_lists: &'a BTreeMap<InputId, MediaListStatus>,
    ) -> Self {
        self.media_lists = Some(media_lists);
        self
    }

    /// Attaches the replicated playlist.
    #[must_use]
    pub const fn with_playlist(mut self, playlist: &'a PlaylistStatus) -> Self {
        self.playlist = Some(playlist);
        self
    }
}

/// Why a playback control, intent or payload is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaybackRefusal {
    /// Connection, synchronization or permission gate from the shared
    /// switching gate, including a stale input.
    Session(Refusal),
    /// The intent is a read request, not a command payload.
    NotACommand,
    /// Project-wide edit padlock is engaged.
    ProjectLocked,
    /// The addressed input's own padlock is engaged.
    InputLocked(InputId),
    /// The input exists but is not a media input.
    NotMediaInput(InputId),
    /// The media source is not open or is faulted.
    MediaUnavailable,
    /// A seek time denominator is zero.
    InvalidMediaSeek,
    /// Trim marks are outside the frame bound or out of order.
    InvalidMediaTrim,
    /// The playback speed is outside `0.25x..=4x`.
    InvalidMediaRate,
    /// The end-trigger lead exceeds its frame bound.
    InvalidMediaEndTriggerLead,
    /// The selected audio stream is not one the open source reports.
    UnknownMediaAudioTrack(u32),
    /// The input exists but is neither a paged document, slideshow nor media
    /// list.
    NotPagedInput(InputId),
    /// The paged input's page count is not known yet.
    PagesUnknown,
    /// A `goto` page is outside the protocol's page bound.
    InvalidPageNavigation,
    /// The input is not a slideshow input.
    NotSlideshowInput(InputId),
    /// The listing window's limit is outside
    /// `1..=MAX_SLIDESHOW_SLIDES_PAGE`.
    InvalidSlideshowWindow,
    /// The listing window offset is outside the slideshow's slides.
    SlideshowWindowOutOfRange,
    /// The input exists but is not a media-list input.
    NotMediaListInput(InputId),
    /// A media-list creation names an input identifier that already exists.
    MediaListInputExists(InputId),
    /// A media-list name is empty.
    MediaListNameEmpty,
    /// A media-list name exceeds the input-name byte bound.
    MediaListNameTooLong,
    /// Another input already uses the media-list name.
    MediaListNameTaken,
    /// The show already holds the maximum number of media lists.
    MediaListsFull,
    /// A media list must hold at least one item.
    MediaListItemsEmpty,
    /// A media list would exceed the item limit.
    MediaListTooManyItems,
    /// The items' file paths and titles exceed the wire byte bound.
    MediaListTooMuchText,
    /// A media-list item id is outside
    /// `1..=MAX_MEDIA_LIST_ITEM_ID`.
    InvalidMediaListItem(u32),
    /// Two media-list items share an id.
    DuplicateMediaListItem(u32),
    /// An item's file is not an absolute host path or asset URI in bounds.
    InvalidMediaListItemUri(u32),
    /// An item's file is not a video or audio file.
    UnsupportedMediaListItem(u32),
    /// An item's title is blank, too long or has control characters.
    InvalidMediaListItemTitle(u32),
    /// An item's out mark does not follow its in mark within the frame
    /// bound.
    InvalidMediaListItemMarks(u32),
    /// The list's item transition duration is outside its bounds.
    InvalidMediaListTransition(u32),
    /// A `set` names an active item that is not in its items.
    UnknownMediaListActive(u32),
    /// A `navigate` names an item the list does not hold.
    UnknownMediaListItem(u32),
    /// An `advance` names item zero or another invalid identifier.
    InvalidMediaListAdvance,
    /// An `advance` names an item that is no longer active.
    StaleMediaListAdvance { active: u32, from: u32 },
    /// The replicated media-list status is incoherent.
    InvalidMediaListStatus,
    /// Playlist edits are refused while the playlist is armed, playing or
    /// paused.
    PlaylistRunning,
    /// The playlist is already active and cannot start again.
    PlaylistAlreadyActive,
    /// No playlist entry is on air.
    PlaylistNotOnAir,
    /// Pause needs a playing entry.
    PlaylistNotPlaying,
    /// Resume needs a paused entry.
    PlaylistNotPaused,
    /// The playlist has no enabled entries to start.
    PlaylistNoEnabledEntries,
    /// There is no next enabled entry to take to air.
    PlaylistNoNext,
    /// There is no previous enabled entry to take to air.
    PlaylistNoPrevious,
    /// The addressed playlist entry is disabled.
    PlaylistEntryDisabled(u64),
    /// The addressed playlist entry is already on air.
    PlaylistEntryOnAir(u64),
    /// The playlist holds no entry with this identifier.
    PlaylistUnknownEntry(u64),
    /// The playlist already holds the maximum number of entries.
    PlaylistFull,
    /// A playlist entry's duration or identifier is outside its bounds.
    InvalidPlaylistEntry(u64),
    /// A playlist entry's transition does not fit its kind or duration.
    InvalidPlaylistTransition(u64),
    /// A scheduled start delay exceeds the playlist frame range.
    InvalidPlaylistStart,
    /// The addressed playlist entry is already first.
    PlaylistFirst,
    /// The addressed playlist entry is already last.
    PlaylistLast,
}

impl PlaybackRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    #[allow(clippy::too_many_lines)] // one message key per refusal variant
    pub const fn message(self) -> Msg {
        match self {
            Self::Session(refusal) => refusal.message(),
            Self::NotACommand
            | Self::NotMediaInput(_)
            | Self::InvalidMediaSeek
            | Self::InvalidMediaTrim
            | Self::InvalidMediaRate
            | Self::InvalidMediaEndTriggerLead
            | Self::UnknownMediaAudioTrack(_)
            | Self::NotPagedInput(_)
            | Self::InvalidPageNavigation
            | Self::NotSlideshowInput(_)
            | Self::InvalidSlideshowWindow
            | Self::SlideshowWindowOutOfRange
            | Self::NotMediaListInput(_)
            | Self::MediaListInputExists(_)
            | Self::MediaListsFull
            | Self::InvalidMediaListItem(_)
            | Self::DuplicateMediaListItem(_)
            | Self::InvalidMediaListItemTitle(_)
            | Self::InvalidMediaListItemMarks(_)
            | Self::InvalidMediaListTransition(_)
            | Self::UnknownMediaListActive(_)
            | Self::UnknownMediaListItem(_)
            | Self::InvalidMediaListAdvance
            | Self::StaleMediaListAdvance { .. }
            | Self::InvalidMediaListStatus
            | Self::PlaylistNotPlaying
            | Self::PlaylistNotPaused
            | Self::PlaylistUnknownEntry(_)
            | Self::InvalidPlaylistStart => Msg::ReasonStateDisallows,
            Self::ProjectLocked => Msg::ReasonProjectLocked,
            Self::InputLocked(_) => Msg::ReasonInputLocked,
            Self::MediaUnavailable => Msg::MediaReasonUnavailable,
            Self::PagesUnknown => Msg::DocReasonPagesUnknown,
            Self::MediaListNameEmpty => Msg::ReasonNameEmpty,
            Self::MediaListNameTooLong => Msg::ReasonNameTooLongBytes,
            Self::MediaListNameTaken => Msg::ReasonNameTaken,
            Self::MediaListItemsEmpty => Msg::MlReasonNoItems,
            Self::MediaListTooManyItems => Msg::MlReasonTooManyItems,
            Self::MediaListTooMuchText => Msg::MlReasonTooMuchText,
            Self::InvalidMediaListItemUri(_) => Msg::MlReasonPathInvalid,
            Self::UnsupportedMediaListItem(_) => Msg::MlReasonNotMedia,
            Self::PlaylistRunning => Msg::PlaylistReasonRunning,
            Self::PlaylistAlreadyActive => Msg::PlaylistReasonActive,
            Self::PlaylistNotOnAir => Msg::PlaylistReasonNotOnAir,
            Self::PlaylistNoEnabledEntries => Msg::PlaylistReasonNoEnabled,
            Self::PlaylistNoNext => Msg::PlaylistReasonNoNext,
            Self::PlaylistNoPrevious => Msg::PlaylistReasonNoPrevious,
            Self::PlaylistEntryDisabled(_) => Msg::PlaylistReasonEntryDisabled,
            Self::PlaylistEntryOnAir(_) => Msg::PlaylistReasonOnAir,
            Self::PlaylistFull => Msg::PlaylistReasonFull,
            Self::InvalidPlaylistEntry(_) | Self::InvalidPlaylistTransition(_) => {
                Msg::PlaylistReasonInvalid
            }
            Self::PlaylistFirst => Msg::PlaylistReasonFirst,
            Self::PlaylistLast => Msg::PlaylistReasonLast,
        }
    }

    /// The refusal worded in `locale`.
    #[must_use]
    pub fn text(self, locale: Locale) -> &'static str {
        locale.text(self.message())
    }

    /// The English refusal text, for `&'static str` call sites.
    #[must_use]
    pub const fn english(self) -> &'static str {
        self.message().en()
    }
}

impl From<Refusal> for PlaybackRefusal {
    fn from(refusal: Refusal) -> Self {
        Self::Session(refusal)
    }
}

/// A toolkit-free media transport or persisted playback-setting action.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum MediaAction {
    Play,
    Pause,
    Stop,
    Seek(MediaSeekTarget),
    CompleteSource,
    Trim { trim_in: u64, trim_out: Option<u64> },
    Rate { speed_basis_points: u32 },
    EndAction(MediaEndAction),
    EndTriggerLead(Option<u32>),
    AudioTrack(Option<u32>),
    AudioPolicy(MediaAudioPolicy),
}

impl MediaAction {
    /// The protocol operation for this action.
    #[must_use]
    pub const fn operation(self) -> MediaOperation {
        match self {
            Self::Play => MediaOperation::Play,
            Self::Pause => MediaOperation::Pause,
            Self::Stop => MediaOperation::Stop,
            Self::Seek(target) => MediaOperation::Seek(target),
            Self::CompleteSource => MediaOperation::CompleteSource,
            Self::Trim { trim_in, trim_out } => MediaOperation::Trim { trim_in, trim_out },
            Self::Rate { speed_basis_points } => MediaOperation::Rate { speed_basis_points },
            Self::EndAction(action) => MediaOperation::EndAction(action),
            Self::EndTriggerLead(lead) => MediaOperation::EndTriggerLead(lead),
            Self::AudioTrack(track) => MediaOperation::AudioTrack(track),
            Self::AudioPolicy(policy) => MediaOperation::AudioPolicy(policy),
        }
    }

    /// Whether this action drives the live transport (`transition`) rather
    /// than editing persisted playback settings (`edit_project`).
    #[must_use]
    pub const fn is_transport(self) -> bool {
        matches!(
            self,
            Self::Play | Self::Pause | Self::Stop | Self::Seek(_) | Self::CompleteSource
        )
    }

    /// Whether this action edits persisted playback settings.
    #[must_use]
    pub const fn is_settings(self) -> bool {
        !self.is_transport()
    }

    /// The session permission this action needs.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        if self.is_transport() {
            ControlPermission::Transition
        } else {
            ControlPermission::EditProject
        }
    }

    /// Media transport and settings actions are ordered commands or project
    /// edits; they are never coalesced.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }

    /// Checks the action's value bounds.
    ///
    /// # Errors
    ///
    /// Returns the typed value-bound refusal for an invalid seek time, trim,
    /// speed or end-trigger lead.
    pub fn validate(self) -> Result<(), PlaybackRefusal> {
        match self {
            Self::Seek(MediaSeekTarget::Time { denominator: 0, .. }) => {
                Err(PlaybackRefusal::InvalidMediaSeek)
            }
            Self::Trim { trim_in, trim_out } => {
                if trim_in > MAX_MEDIA_FRAME
                    || trim_out.is_some_and(|out| out > MAX_MEDIA_FRAME || out <= trim_in)
                {
                    Err(PlaybackRefusal::InvalidMediaTrim)
                } else {
                    Ok(())
                }
            }
            Self::Rate { speed_basis_points } => {
                if (MIN_MEDIA_SPEED_BASIS_POINTS..=MAX_MEDIA_SPEED_BASIS_POINTS)
                    .contains(&speed_basis_points)
                {
                    Ok(())
                } else {
                    Err(PlaybackRefusal::InvalidMediaRate)
                }
            }
            Self::EndTriggerLead(lead)
                if lead.is_some_and(|lead| lead > MAX_MEDIA_END_TRIGGER_LEAD_FRAMES) =>
            {
                Err(PlaybackRefusal::InvalidMediaEndTriggerLead)
            }
            Self::Seek(_)
            | Self::Play
            | Self::Pause
            | Self::Stop
            | Self::CompleteSource
            | Self::EndAction(_)
            | Self::EndTriggerLead(_)
            | Self::AudioTrack(_)
            | Self::AudioPolicy(_) => Ok(()),
        }
    }
}

impl From<MediaOperation> for MediaAction {
    fn from(operation: MediaOperation) -> Self {
        match operation {
            MediaOperation::Play => Self::Play,
            MediaOperation::Pause => Self::Pause,
            MediaOperation::Stop => Self::Stop,
            MediaOperation::Seek(target) => Self::Seek(target),
            MediaOperation::CompleteSource => Self::CompleteSource,
            MediaOperation::Trim { trim_in, trim_out } => Self::Trim { trim_in, trim_out },
            MediaOperation::Rate { speed_basis_points } => Self::Rate { speed_basis_points },
            MediaOperation::EndAction(action) => Self::EndAction(action),
            MediaOperation::EndTriggerLead(lead) => Self::EndTriggerLead(lead),
            MediaOperation::AudioTrack(track) => Self::AudioTrack(track),
            MediaOperation::AudioPolicy(policy) => Self::AudioPolicy(policy),
        }
    }
}

impl From<MediaAction> for MediaOperation {
    fn from(action: MediaAction) -> Self {
        action.operation()
    }
}

/// One media input's transport or persisted-settings intent.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MediaIntent {
    pub input: InputId,
    pub action: MediaAction,
}

impl MediaIntent {
    /// Builds one media intent.
    #[must_use]
    pub const fn new(input: InputId, action: MediaAction) -> Self {
        Self { input, action }
    }

    /// Builds one media intent from a protocol operation.
    #[must_use]
    pub fn from_operation(input: InputId, operation: MediaOperation) -> Self {
        Self {
            input,
            action: MediaAction::from(operation),
        }
    }

    /// The session permission this intent needs.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        self.action.permission()
    }

    /// Media intents are ordered commands or project edits; never coalesced.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }

    /// The exact protocol payload, validating value bounds and, when a view
    /// is supplied, the input reference.
    ///
    /// # Errors
    ///
    /// Returns [`PlaybackRefusal::Session`] with [`Refusal::UnknownInput`]
    /// for an input missing from `view`, or a media value-bound refusal.
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<CommandPayload, PlaybackRefusal> {
        self.action.validate()?;
        if let Some(view) = view
            && !view.inputs.contains(&self.input)
        {
            return Err(PlaybackRefusal::Session(Refusal::UnknownInput(self.input)));
        }
        Ok(CommandPayload::Media {
            input: WireInputId::from_domain(self.input),
            operation: self.action.operation(),
        })
    }
}

/// One paged navigation step for a document, slideshow or media list.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PageIntent {
    pub input: InputId,
    pub navigation: PagedNavigation,
}

impl PageIntent {
    /// Builds one page navigation intent.
    #[must_use]
    pub const fn new(input: InputId, navigation: PagedNavigation) -> Self {
        Self { input, navigation }
    }

    /// Page navigation is an operator control.
    #[must_use]
    pub const fn permission(self) -> ControlPermission {
        ControlPermission::Transition
    }

    /// Page steps are ordered operator commands; never coalesced.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        true
    }

    /// Checks the navigation's value bounds.
    ///
    /// # Errors
    ///
    /// Returns [`PlaybackRefusal::InvalidPageNavigation`] for a `goto` page
    /// outside `0..MAX_PAGED_PAGES`.
    pub fn validate(self) -> Result<(), PlaybackRefusal> {
        if matches!(self.navigation, PagedNavigation::Goto(page) if page >= MAX_PAGED_PAGES) {
            Err(PlaybackRefusal::InvalidPageNavigation)
        } else {
            Ok(())
        }
    }

    /// The exact protocol payload, validating value bounds and, when a view
    /// is supplied, the paged or slideshow target.
    ///
    /// # Errors
    ///
    /// Returns the stale-input, unknown-pages, non-paged-target or navigation
    /// bound refusal.
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<CommandPayload, PlaybackRefusal> {
        self.validate()?;
        if let Some(view) = view {
            validate_page_view(self, view, None)?;
        }
        Ok(CommandPayload::PageNavigate {
            input: WireInputId::from_domain(self.input),
            navigation: self.navigation,
        })
    }
}

/// A slideshow listing-window read request (IN-009).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SlideshowWindowIntent {
    pub input: InputId,
    pub offset: u32,
    pub limit: u32,
}

impl SlideshowWindowIntent {
    /// A standard listing window of up to [`MAX_SLIDESHOW_SLIDES_PAGE`]
    /// slides starting at `offset`.
    #[must_use]
    pub const fn page(input: InputId, offset: u32) -> Self {
        Self {
            input,
            offset,
            limit: MAX_SLIDESHOW_SLIDES_PAGE,
        }
    }

    /// A listing window with an explicit slide limit.
    #[must_use]
    pub const fn new(input: InputId, offset: u32, limit: u32) -> Self {
        Self {
            input,
            offset,
            limit,
        }
    }

    /// Listing reads need a synchronized view but no operator permission.
    #[must_use]
    pub const fn permission(self) -> Option<ControlPermission> {
        None
    }

    /// Listing reads are replaceable reads: adjacent identical windows
    /// collapse, while different windows stay ordered.
    #[must_use]
    pub const fn is_ordered(self) -> bool {
        false
    }

    /// Checks the window's protocol bounds.
    ///
    /// # Errors
    ///
    /// Returns [`PlaybackRefusal::InvalidSlideshowWindow`] for a limit
    /// outside `1..=MAX_SLIDESHOW_SLIDES_PAGE`, or
    /// [`PlaybackRefusal::SlideshowWindowOutOfRange`] for an offset at or
    /// beyond [`MAX_SLIDESHOW_SLIDES`].
    pub fn validate(self) -> Result<(), PlaybackRefusal> {
        if !(1..=MAX_SLIDESHOW_SLIDES_PAGE).contains(&self.limit) {
            return Err(PlaybackRefusal::InvalidSlideshowWindow);
        }
        if usize::try_from(self.offset)
            .ok()
            .is_none_or(|offset| offset >= MAX_SLIDESHOW_SLIDES)
        {
            return Err(PlaybackRefusal::SlideshowWindowOutOfRange);
        }
        Ok(())
    }

    /// The exact protocol request with `request_id`, validating the window
    /// bounds.
    ///
    /// # Errors
    ///
    /// Returns the window-bound refusal from [`Self::validate`].
    pub fn protocol_request(
        self,
        request_id: impl Into<String>,
    ) -> Result<SlideshowSlidesRequest, PlaybackRefusal> {
        self.validate()?;
        Ok(SlideshowSlidesRequest {
            request_id: request_id.into(),
            input: WireInputId::from_domain(self.input),
            offset: self.offset,
            limit: self.limit,
        })
    }
}

/// One media-list create, edit, navigation or advance intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MediaListIntent {
    pub input: InputId,
    pub operation: MediaListOperation,
}

impl MediaListIntent {
    /// Builds one media-list intent.
    #[must_use]
    pub const fn new(input: InputId, operation: MediaListOperation) -> Self {
        Self { input, operation }
    }

    /// The session permission this intent needs: creating or editing a list
    /// is a project edit; stepping or advancing it is an operator control.
    #[must_use]
    pub const fn permission(&self) -> ControlPermission {
        match &self.operation {
            MediaListOperation::Create { .. } | MediaListOperation::Set { .. } => {
                ControlPermission::EditProject
            }
            MediaListOperation::Navigate(_) | MediaListOperation::Advance { .. } => {
                ControlPermission::Transition
            }
        }
    }

    /// Media-list operations are ordered commands or project edits; never
    /// coalesced.
    #[must_use]
    pub const fn is_ordered(&self) -> bool {
        true
    }

    /// Checks the operation's value bounds without replicated state.
    ///
    /// # Errors
    ///
    /// Returns the name, item, active-item, navigation or option bound
    /// refusal.
    pub fn validate(&self) -> Result<(), PlaybackRefusal> {
        validate_media_list_value(self)
    }

    /// The exact protocol payload, validating value bounds and, when a view
    /// is supplied, the list input reference and creation invariants.
    ///
    /// # Errors
    ///
    /// Returns the stale-input, duplicate-create, name-bound or item/option
    /// bound refusal.
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<CommandPayload, PlaybackRefusal> {
        self.validate()?;
        if let Some(view) = view {
            validate_media_list_view(&self, view)?;
        }
        Ok(CommandPayload::MediaList {
            input: WireInputId::from_domain(self.input),
            operation: self.operation,
        })
    }
}

/// One playlist edit or transport intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlaylistIntent {
    /// Replaces the list and loop mode (`playlist_set`).
    Set {
        loop_mode: PlaylistLoopMode,
        entries: Vec<PlaylistEntrySpec>,
    },
    /// Starts now, from `from` or else the first enabled entry.
    Start {
        from: Option<u64>,
    },
    /// Starts `after_frames` frames after the command, from `from` or the
    /// first enabled entry.
    StartAfter {
        from: Option<u64>,
        after_frames: u64,
    },
    Stop,
    Pause,
    Resume,
    Next,
    Previous,
    /// Takes one enabled entry to air while the playlist runs.
    Jump {
        entry: u64,
    },
}

impl PlaylistIntent {
    /// The session permission this intent needs: editing the playlist is a
    /// project edit; transport is an operator control.
    #[must_use]
    pub const fn permission(&self) -> ControlPermission {
        match self {
            Self::Set { .. } => ControlPermission::EditProject,
            Self::Start { .. }
            | Self::StartAfter { .. }
            | Self::Stop
            | Self::Pause
            | Self::Resume
            | Self::Next
            | Self::Previous
            | Self::Jump { .. } => ControlPermission::Transition,
        }
    }

    /// Playlist edits and transports are ordered commands or project edits;
    /// never coalesced.
    #[must_use]
    pub const fn is_ordered(&self) -> bool {
        true
    }

    /// Checks value bounds without replicated playlist state.
    ///
    /// # Errors
    ///
    /// Returns the entry-list, transition or start-delay bound refusal.
    pub fn validate(&self) -> Result<(), PlaybackRefusal> {
        match self {
            Self::Set { entries, .. } => validate_playlist_entries(entries),
            Self::StartAfter { after_frames, .. }
                if *after_frames > MAX_PLAYLIST_SCHEDULE_FRAMES =>
            {
                Err(PlaybackRefusal::InvalidPlaylistStart)
            }
            Self::Start { .. }
            | Self::StartAfter { .. }
            | Self::Stop
            | Self::Pause
            | Self::Resume
            | Self::Next
            | Self::Previous
            | Self::Jump { .. } => Ok(()),
        }
    }

    /// Checks value bounds and the replicated playlist's phase and entry
    /// rules without the session, view or padlock gates.
    ///
    /// # Errors
    ///
    /// Returns the entry-bound, playlist-phase or entry-state refusal.
    pub fn validate_against(&self, playlist: &PlaylistStatus) -> Result<(), PlaybackRefusal> {
        self.validate()?;
        validate_playlist_state(self, playlist)
    }

    /// The exact protocol payload, validating entry bounds and, when a view
    /// is supplied, every entry's input reference.
    ///
    /// # Errors
    ///
    /// Returns the entry or start-delay bound refusal, or
    /// [`Refusal::UnknownInput`] for an entry naming an input absent from
    /// `view`.
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<CommandPayload, PlaybackRefusal> {
        self.validate()?;
        if let Some(view) = view {
            validate_playlist_view(&self, view)?;
        }
        Ok(match self {
            Self::Set { loop_mode, entries } => CommandPayload::SetPlaylist { loop_mode, entries },
            Self::Start { from } => CommandPayload::PlaylistControl {
                operation: PlaylistOperation::Start {
                    at: PlaylistStart::Now,
                    from,
                },
            },
            Self::StartAfter { from, after_frames } => CommandPayload::PlaylistControl {
                operation: PlaylistOperation::Start {
                    at: PlaylistStart::AfterFrames(after_frames),
                    from,
                },
            },
            Self::Stop => CommandPayload::PlaylistControl {
                operation: PlaylistOperation::Stop,
            },
            Self::Pause => CommandPayload::PlaylistControl {
                operation: PlaylistOperation::Pause,
            },
            Self::Resume => CommandPayload::PlaylistControl {
                operation: PlaylistOperation::Resume,
            },
            Self::Next => CommandPayload::PlaylistControl {
                operation: PlaylistOperation::Next,
            },
            Self::Previous => CommandPayload::PlaylistControl {
                operation: PlaylistOperation::Previous,
            },
            Self::Jump { entry } => CommandPayload::PlaylistControl {
                operation: PlaylistOperation::Jump { entry },
            },
        })
    }
}

/// One toolkit-free playback intent.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlaybackIntent {
    Media(MediaIntent),
    Page(PageIntent),
    SlideshowWindow(SlideshowWindowIntent),
    MediaList(MediaListIntent),
    Playlist(PlaylistIntent),
}

impl From<MediaIntent> for PlaybackIntent {
    fn from(intent: MediaIntent) -> Self {
        Self::Media(intent)
    }
}

impl From<PageIntent> for PlaybackIntent {
    fn from(intent: PageIntent) -> Self {
        Self::Page(intent)
    }
}

impl From<SlideshowWindowIntent> for PlaybackIntent {
    fn from(intent: SlideshowWindowIntent) -> Self {
        Self::SlideshowWindow(intent)
    }
}

impl From<MediaListIntent> for PlaybackIntent {
    fn from(intent: MediaListIntent) -> Self {
        Self::MediaList(intent)
    }
}

impl From<PlaylistIntent> for PlaybackIntent {
    fn from(intent: PlaylistIntent) -> Self {
        Self::Playlist(intent)
    }
}

impl PlaybackIntent {
    /// The session permission this intent needs, or `None` for a read
    /// request that only needs a synchronized view.
    #[must_use]
    pub fn permission(&self) -> Option<ControlPermission> {
        match self {
            Self::Media(intent) => Some(intent.permission()),
            Self::Page(intent) => Some(intent.permission()),
            Self::SlideshowWindow(intent) => intent.permission(),
            Self::MediaList(intent) => Some(intent.permission()),
            Self::Playlist(intent) => Some(intent.permission()),
        }
    }

    /// Whether this intent is an ordered command or project edit. Only
    /// slideshow listing-window reads are replaceable.
    #[must_use]
    pub const fn is_ordered(&self) -> bool {
        !matches!(self, Self::SlideshowWindow(_))
    }

    /// Whether this intent maps to a protocol command payload.
    #[must_use]
    pub const fn is_command(&self) -> bool {
        !matches!(self, Self::SlideshowWindow(_))
    }

    /// The exact protocol payload for a command intent, validating value
    /// bounds and the view references where clean.
    ///
    /// # Errors
    ///
    /// Returns [`PlaybackRefusal::NotACommand`] for a slideshow listing
    /// window read, or the payload validation refusal of the inner intent.
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<CommandPayload, PlaybackRefusal> {
        match self {
            Self::Media(intent) => intent.command_payload(view),
            Self::Page(intent) => intent.command_payload(view),
            Self::SlideshowWindow(_) => Err(PlaybackRefusal::NotACommand),
            Self::MediaList(intent) => intent.command_payload(view),
            Self::Playlist(intent) => intent.command_payload(view),
        }
    }
}

/// The run phase of the replicated playlist.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaylistPhase {
    Stopped,
    Armed,
    Playing,
    Paused,
    Finished,
}

impl PlaylistPhase {
    /// The phase of `state`.
    #[must_use]
    pub const fn of(state: PlaylistRunState) -> Self {
        match state {
            PlaylistRunState::Stopped => Self::Stopped,
            PlaylistRunState::Armed { .. } => Self::Armed,
            PlaylistRunState::Playing { .. } => Self::Playing,
            PlaylistRunState::Paused { .. } => Self::Paused,
            PlaylistRunState::Finished { .. } => Self::Finished,
        }
    }

    /// Whether the engine refuses `playlist_set` edits in this phase.
    #[must_use]
    pub const fn running(self) -> bool {
        matches!(self, Self::Armed | Self::Playing | Self::Paused)
    }

    /// Whether an entry is on air (playing or paused).
    #[must_use]
    pub const fn on_air(self) -> bool {
        matches!(self, Self::Playing | Self::Paused)
    }
}

/// A pure list edit against the replicated playlist, as emitted by row and
/// loop controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaylistEdit {
    MoveUp(u64),
    MoveDown(u64),
    Remove(u64),
    ToggleEnabled(u64),
    Loop(PlaylistLoopMode),
}

impl PlaylistEdit {
    /// The complete-list `playlist_set` intent this edit produces, without
    /// checking session gates, padlocks or playlist phase.
    ///
    /// # Errors
    ///
    /// Returns [`PlaybackRefusal::PlaylistUnknownEntry`] for an unknown
    /// entry, [`PlaybackRefusal::PlaylistFirst`] or
    /// [`PlaybackRefusal::PlaylistLast`] for a move past either end, or the
    /// shared [`Refusal::StateDisallows`] for an unchanged loop mode.
    pub fn apply(self, playlist: &PlaylistStatus) -> Result<PlaylistIntent, PlaybackRefusal> {
        let mut entries = playlist.entries.clone();
        let mut loop_mode = playlist.loop_mode;
        let position = |id: u64| {
            playlist
                .entries
                .iter()
                .position(|entry| entry.id == id)
                .ok_or(PlaybackRefusal::PlaylistUnknownEntry(id))
        };
        match self {
            Self::MoveUp(id) => {
                let index = position(id)?;
                if index == 0 {
                    return Err(PlaybackRefusal::PlaylistFirst);
                }
                entries.swap(index - 1, index);
            }
            Self::MoveDown(id) => {
                let index = position(id)?;
                if index + 1 == entries.len() {
                    return Err(PlaybackRefusal::PlaylistLast);
                }
                entries.swap(index, index + 1);
            }
            Self::Remove(id) => {
                let index = position(id)?;
                entries.remove(index);
            }
            Self::ToggleEnabled(id) => {
                let index = position(id)?;
                entries[index].enabled = !entries[index].enabled;
            }
            Self::Loop(mode) => {
                if mode == loop_mode {
                    return Err(PlaybackRefusal::Session(Refusal::StateDisallows));
                }
                loop_mode = mode;
            }
        }
        Ok(PlaylistIntent::Set { loop_mode, entries })
    }
}

/// Coalesces an adjacent playback intent when the tail is a replaceable
/// value.
///
/// Every command (media operations, page navigation, media-list operations
/// and playlist edits/transports) is ordered and never merges. Only two
/// adjacent slideshow listing-window reads naming the exact same `input`,
/// `offset` and `limit` collapse; different windows remain separate reads in
/// order.
#[must_use]
pub fn coalesce_adjacent(tail: &mut PlaybackIntent, incoming: &PlaybackIntent) -> bool {
    matches!(
        (tail, incoming),
        (PlaybackIntent::SlideshowWindow(current), PlaybackIntent::SlideshowWindow(next))
            if current == next
    )
}

fn validate_media(
    intent: MediaIntent,
    view: &ClientView,
    media: Option<&BTreeMap<InputId, MediaStatus>>,
) -> Result<(), PlaybackRefusal> {
    intent.action.validate()?;
    if !view.inputs.contains(&intent.input) {
        return Err(PlaybackRefusal::Session(Refusal::UnknownInput(
            intent.input,
        )));
    }
    if intent.action.is_settings() && view.edit_locks.blocks_input_edit(intent.input) {
        return Err(if view.edit_locks.project {
            PlaybackRefusal::ProjectLocked
        } else {
            PlaybackRefusal::InputLocked(intent.input)
        });
    }
    if let Some(media) = media {
        let status = media
            .get(&intent.input)
            .ok_or(PlaybackRefusal::NotMediaInput(intent.input))?;
        if intent.action.is_transport() && !status.transport.available {
            return Err(PlaybackRefusal::MediaUnavailable);
        }
        if let MediaAction::AudioTrack(Some(index)) = intent.action
            && status.transport.available
            && !status
                .transport
                .tracks
                .iter()
                .any(|track| track.stream_index == index)
        {
            return Err(PlaybackRefusal::UnknownMediaAudioTrack(index));
        }
    }
    Ok(())
}

fn validate_page(
    intent: PageIntent,
    view: &ClientView,
    media_lists: Option<&BTreeMap<InputId, MediaListStatus>>,
) -> Result<(), PlaybackRefusal> {
    intent.validate()?;
    validate_page_view(intent, view, media_lists)
}

fn validate_page_view(
    intent: PageIntent,
    view: &ClientView,
    media_lists: Option<&BTreeMap<InputId, MediaListStatus>>,
) -> Result<(), PlaybackRefusal> {
    if !view.inputs.contains(&intent.input) {
        return Err(PlaybackRefusal::Session(Refusal::UnknownInput(
            intent.input,
        )));
    }
    if let Some(paged) = view.paged.get(&intent.input) {
        return if paged.count == 0 {
            Err(PlaybackRefusal::PagesUnknown)
        } else {
            Ok(())
        };
    }
    if let Some(still) = view.still_inputs.get(&intent.input) {
        return match still.source {
            WireStillSource::Slideshow(_) => {
                if still.status.page.count == 0 {
                    Err(PlaybackRefusal::PagesUnknown)
                } else {
                    Ok(())
                }
            }
            WireStillSource::Image(_) => Err(PlaybackRefusal::NotPagedInput(intent.input)),
        };
    }
    if let Some(media_lists) = media_lists
        && !media_lists.contains_key(&intent.input)
    {
        return Err(PlaybackRefusal::NotPagedInput(intent.input));
    }
    Ok(())
}

fn validate_slideshow_window(
    intent: SlideshowWindowIntent,
    view: &ClientView,
) -> Result<(), PlaybackRefusal> {
    intent.validate()?;
    if !view.inputs.contains(&intent.input) {
        return Err(PlaybackRefusal::Session(Refusal::UnknownInput(
            intent.input,
        )));
    }
    let Some(still) = view.still_inputs.get(&intent.input) else {
        return Ok(());
    };
    if !matches!(still.source, WireStillSource::Slideshow(_)) {
        return Err(PlaybackRefusal::NotSlideshowInput(intent.input));
    }
    if let Some(listing) = &still.listing {
        if intent.offset >= listing.total {
            return Err(PlaybackRefusal::SlideshowWindowOutOfRange);
        }
    } else if intent.offset >= still.status.page.count {
        return Err(PlaybackRefusal::SlideshowWindowOutOfRange);
    }
    Ok(())
}

fn validate_media_list(
    intent: &MediaListIntent,
    view: &ClientView,
    media_lists: Option<&BTreeMap<InputId, MediaListStatus>>,
) -> Result<(), PlaybackRefusal> {
    validate_media_list_value(intent)?;
    validate_media_list_view(intent, view)?;
    let creates = matches!(&intent.operation, MediaListOperation::Create { .. });
    if creates {
        if let Some(lists) = media_lists {
            if lists.len() >= usize::from(MAX_MEDIA_LIST_STATES) {
                return Err(PlaybackRefusal::MediaListsFull);
            }
            if lists.contains_key(&intent.input) {
                return Err(PlaybackRefusal::MediaListInputExists(intent.input));
            }
        }
        if view.edit_locks.project {
            return Err(PlaybackRefusal::ProjectLocked);
        }
        return Ok(());
    }
    let apply_lock = matches!(&intent.operation, MediaListOperation::Set { .. });
    if apply_lock && view.edit_locks.blocks_input_edit(intent.input) {
        return Err(if view.edit_locks.project {
            PlaybackRefusal::ProjectLocked
        } else {
            PlaybackRefusal::InputLocked(intent.input)
        });
    }
    if let Some(lists) = media_lists {
        let status = lists
            .get(&intent.input)
            .ok_or(PlaybackRefusal::NotMediaListInput(intent.input))?;
        if !crate::media_lists::status_is_valid(status) {
            return Err(PlaybackRefusal::InvalidMediaListStatus);
        }
        match &intent.operation {
            MediaListOperation::Navigate(MediaListNavigation::Item(id))
                if !status.items.iter().any(|item| item.id == *id) =>
            {
                return Err(PlaybackRefusal::UnknownMediaListItem(*id));
            }
            MediaListOperation::Advance { from } if status.active != *from => {
                return Err(PlaybackRefusal::StaleMediaListAdvance {
                    active: status.active,
                    from: *from,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_media_list_value(intent: &MediaListIntent) -> Result<(), PlaybackRefusal> {
    match &intent.operation {
        MediaListOperation::Create {
            name,
            items,
            options,
        } => {
            if name.trim().is_empty() {
                return Err(PlaybackRefusal::MediaListNameEmpty);
            }
            if name.len() > MAX_INPUT_NAME_BYTES {
                return Err(PlaybackRefusal::MediaListNameTooLong);
            }
            validate_media_list_items(items)?;
            validate_media_list_options(*options)
        }
        MediaListOperation::Set {
            items,
            options,
            active,
        } => {
            validate_media_list_items(items)?;
            validate_media_list_options(*options)?;
            if let Some(active) = active
                && !items.iter().any(|item| item.id == *active)
            {
                return Err(PlaybackRefusal::UnknownMediaListActive(*active));
            }
            Ok(())
        }
        MediaListOperation::Navigate(navigation) => match navigation {
            MediaListNavigation::Item(id) if *id == 0 || *id > MAX_MEDIA_LIST_ITEM_ID => {
                Err(PlaybackRefusal::InvalidMediaListItem(*id))
            }
            _ => Ok(()),
        },
        MediaListOperation::Advance { from } => {
            if *from == 0 {
                Err(PlaybackRefusal::InvalidMediaListAdvance)
            } else {
                Ok(())
            }
        }
    }
}

fn validate_media_list_view(
    intent: &MediaListIntent,
    view: &ClientView,
) -> Result<(), PlaybackRefusal> {
    let creates = matches!(&intent.operation, MediaListOperation::Create { .. });
    if view.inputs.contains(&intent.input) == creates {
        return Err(if creates {
            PlaybackRefusal::MediaListInputExists(intent.input)
        } else {
            PlaybackRefusal::Session(Refusal::UnknownInput(intent.input))
        });
    }
    if let MediaListOperation::Create { name, .. } = &intent.operation
        && view.input_names.iter().any(|existing| existing == name)
    {
        return Err(PlaybackRefusal::MediaListNameTaken);
    }
    Ok(())
}

/// Validates a media list's items without view, session or padlock state.
///
/// # Errors
///
/// Returns the item-count, wire-text, identifier, URI, media-kind, title or
/// mark refusal.
pub fn validate_media_list_items(items: &[MediaListItemSpec]) -> Result<(), PlaybackRefusal> {
    if items.is_empty() {
        return Err(PlaybackRefusal::MediaListItemsEmpty);
    }
    if items.len() > MAX_MEDIA_LIST_ITEMS {
        return Err(PlaybackRefusal::MediaListTooManyItems);
    }
    let text_bytes: usize = items
        .iter()
        .map(|item| item.uri.len() + item.title.as_ref().map_or(0, String::len))
        .sum();
    if text_bytes > MAX_MEDIA_LIST_TEXT_BYTES {
        return Err(PlaybackRefusal::MediaListTooMuchText);
    }
    for (index, item) in items.iter().enumerate() {
        if item.id == 0 || item.id > MAX_MEDIA_LIST_ITEM_ID {
            return Err(PlaybackRefusal::InvalidMediaListItem(item.id));
        }
        if items[..index].iter().any(|other| other.id == item.id) {
            return Err(PlaybackRefusal::DuplicateMediaListItem(item.id));
        }
        if item.uri.trim().is_empty()
            || item.uri.len() > MAX_INPUT_SOURCE_BYTES
            || item.uri.chars().any(char::is_control)
            || !fm_types::still::request_uri_is_valid(&item.uri, MAX_INPUT_SOURCE_BYTES)
        {
            return Err(PlaybackRefusal::InvalidMediaListItemUri(item.id));
        }
        if !fm_types::media_list_files::is_media_list_file_name(&item.uri) {
            return Err(PlaybackRefusal::UnsupportedMediaListItem(item.id));
        }
        if item.title.as_deref().is_some_and(|title| {
            title.trim().is_empty()
                || title.len() > MAX_MEDIA_LIST_TITLE_BYTES
                || title.chars().any(char::is_control)
        }) {
            return Err(PlaybackRefusal::InvalidMediaListItemTitle(item.id));
        }
        if item.mark_in > MAX_MEDIA_FRAME
            || item
                .mark_out
                .is_some_and(|out| out <= item.mark_in || out > MAX_MEDIA_FRAME)
        {
            return Err(PlaybackRefusal::InvalidMediaListItemMarks(item.id));
        }
    }
    Ok(())
}

fn validate_media_list_options(options: MediaListOptionsSpec) -> Result<(), PlaybackRefusal> {
    if (1..=MAX_MEDIA_LIST_TRANSITION_FRAMES).contains(&options.transition.duration_frames) {
        Ok(())
    } else {
        Err(PlaybackRefusal::InvalidMediaListTransition(
            options.transition.duration_frames,
        ))
    }
}

fn validate_playlist(
    intent: &PlaylistIntent,
    view: &ClientView,
    playlist: Option<&PlaylistStatus>,
) -> Result<(), PlaybackRefusal> {
    intent.validate()?;
    validate_playlist_view(intent, view)?;
    if matches!(intent, PlaylistIntent::Set { .. }) && view.edit_locks.project {
        return Err(PlaybackRefusal::ProjectLocked);
    }
    let Some(playlist) = playlist else {
        return Ok(());
    };
    validate_playlist_state(intent, playlist)
}

#[allow(clippy::too_many_lines)] // one playlist phase matrix
fn validate_playlist_state(
    intent: &PlaylistIntent,
    playlist: &PlaylistStatus,
) -> Result<(), PlaybackRefusal> {
    let phase = PlaylistPhase::of(playlist.state);
    match intent {
        PlaylistIntent::Set { .. } => {
            if phase.running() {
                return Err(PlaybackRefusal::PlaylistRunning);
            }
        }
        PlaylistIntent::Start { from } | PlaylistIntent::StartAfter { from, .. } => {
            if phase.running() {
                return Err(PlaybackRefusal::PlaylistAlreadyActive);
            }
            if !playlist.entries.iter().any(|entry| entry.enabled) {
                return Err(PlaybackRefusal::PlaylistNoEnabledEntries);
            }
            if let Some(id) = from {
                let entry = playlist
                    .entries
                    .iter()
                    .find(|entry| entry.id == *id)
                    .ok_or(PlaybackRefusal::PlaylistUnknownEntry(*id))?;
                if !entry.enabled {
                    return Err(PlaybackRefusal::PlaylistEntryDisabled(*id));
                }
            }
        }
        PlaylistIntent::Stop => {
            if !phase.running() {
                return Err(PlaybackRefusal::PlaylistNotOnAir);
            }
        }
        PlaylistIntent::Pause => match phase {
            PlaylistPhase::Playing => {}
            PlaylistPhase::Paused => return Err(PlaybackRefusal::PlaylistNotPlaying),
            PlaylistPhase::Armed | PlaylistPhase::Stopped | PlaylistPhase::Finished => {
                return Err(PlaybackRefusal::PlaylistNotOnAir);
            }
        },
        PlaylistIntent::Resume => match phase {
            PlaylistPhase::Paused => {}
            PlaylistPhase::Playing => return Err(PlaybackRefusal::PlaylistNotPaused),
            PlaylistPhase::Armed | PlaylistPhase::Stopped | PlaylistPhase::Finished => {
                return Err(PlaybackRefusal::PlaylistNotOnAir);
            }
        },
        PlaylistIntent::Next => {
            let on_air = on_air_entry(playlist).ok_or(PlaybackRefusal::PlaylistNotOnAir)?;
            if next_command_target(playlist, on_air).is_none() {
                return Err(PlaybackRefusal::PlaylistNoNext);
            }
        }
        PlaylistIntent::Previous => {
            let on_air = on_air_entry(playlist).ok_or(PlaybackRefusal::PlaylistNotOnAir)?;
            if previous_command_target(playlist, on_air).is_none() {
                return Err(PlaybackRefusal::PlaylistNoPrevious);
            }
        }
        PlaylistIntent::Jump { entry } => match phase {
            PlaylistPhase::Playing | PlaylistPhase::Paused => {
                let found = playlist
                    .entries
                    .iter()
                    .find(|candidate| candidate.id == *entry)
                    .ok_or(PlaybackRefusal::PlaylistUnknownEntry(*entry))?;
                if !found.enabled {
                    return Err(PlaybackRefusal::PlaylistEntryDisabled(*entry));
                }
                if on_air_entry(playlist) == Some(*entry) {
                    return Err(PlaybackRefusal::PlaylistEntryOnAir(*entry));
                }
            }
            PlaylistPhase::Armed => return Err(PlaybackRefusal::PlaylistAlreadyActive),
            PlaylistPhase::Stopped | PlaylistPhase::Finished => {
                return Err(PlaybackRefusal::PlaylistNotOnAir);
            }
        },
    }
    Ok(())
}

fn validate_playlist_view(
    intent: &PlaylistIntent,
    view: &ClientView,
) -> Result<(), PlaybackRefusal> {
    if let PlaylistIntent::Set { entries, .. } = intent {
        for entry in entries {
            let input = entry.input.to_domain();
            if !view.inputs.contains(&input) {
                return Err(PlaybackRefusal::Session(Refusal::UnknownInput(input)));
            }
        }
    }
    Ok(())
}

fn validate_playlist_entries(entries: &[PlaylistEntrySpec]) -> Result<(), PlaybackRefusal> {
    if entries.len() > MAX_PLAYLIST_ENTRIES {
        return Err(PlaybackRefusal::PlaylistFull);
    }
    for (index, entry) in entries.iter().enumerate() {
        if entries[..index].iter().any(|other| other.id == entry.id) {
            return Err(PlaybackRefusal::InvalidPlaylistEntry(entry.id));
        }
        if entry.duration_frames == 0 || entry.duration_frames > MAX_PLAYLIST_ENTRY_FRAMES {
            return Err(PlaybackRefusal::InvalidPlaylistEntry(entry.id));
        }
        let frames_valid = (1..=MAX_PLAYLIST_TRANSITION_FRAMES).contains(&entry.transition_frames)
            && u64::from(entry.transition_frames) <= entry.duration_frames;
        let transition_valid = match entry.transition {
            fm_protocol::PlaylistTransitionKind::Cut => {
                entry.transition_frames == 0 && entry.stinger_slot.is_none()
            }
            fm_protocol::PlaylistTransitionKind::Stinger => {
                frames_valid
                    && entry
                        .stinger_slot
                        .is_some_and(|slot| (1..=8).contains(&slot))
            }
            _ => frames_valid && entry.stinger_slot.is_none(),
        };
        if !transition_valid {
            return Err(PlaybackRefusal::InvalidPlaylistTransition(entry.id));
        }
    }
    Ok(())
}

fn on_air_entry(playlist: &PlaylistStatus) -> Option<u64> {
    match playlist.state {
        PlaylistRunState::Playing { entry, .. } | PlaylistRunState::Paused { entry, .. } => {
            Some(entry)
        }
        _ => None,
    }
}

fn next_command_target(playlist: &PlaylistStatus, on_air: u64) -> Option<u64> {
    let index = playlist
        .entries
        .iter()
        .position(|entry| entry.id == on_air)?;
    playlist.entries[index + 1..]
        .iter()
        .find(|entry| entry.enabled)
        .or_else(|| {
            (playlist.loop_mode == PlaylistLoopMode::All)
                .then(|| playlist.entries.iter().find(|entry| entry.enabled))
                .flatten()
        })
        .map(|entry| entry.id)
}

fn previous_command_target(playlist: &PlaylistStatus, on_air: u64) -> Option<u64> {
    let index = playlist
        .entries
        .iter()
        .position(|entry| entry.id == on_air)?;
    playlist.entries[..index]
        .iter()
        .rev()
        .find(|entry| entry.enabled)
        .or_else(|| {
            (playlist.loop_mode == PlaylistLoopMode::All)
                .then(|| playlist.entries.iter().rev().find(|entry| entry.enabled))
                .flatten()
        })
        .map(|entry| entry.id)
}

/// Why one media input's transport keys are unavailable, if they are: the
/// session gates (operator control), then a source that is not open.
#[must_use]
pub fn media_transport_block(gate: PlaybackGate, status: &MediaStatus) -> Option<&'static str> {
    if let Some(refusal) = gate.transition_refusal() {
        return Some(PlaybackRefusal::Session(refusal).english());
    }
    (!status.transport.available).then_some(PlaybackRefusal::MediaUnavailable.english())
}

/// Why one media input's playback settings cannot be edited, if they cannot:
/// the session gates (project edit), then a padlock.
#[must_use]
pub fn media_settings_block(
    gate: PlaybackGate,
    view: Option<&ClientView>,
    input: InputId,
) -> Option<&'static str> {
    if let Some(refusal) = gate.edit_refusal() {
        return Some(PlaybackRefusal::Session(refusal).english());
    }
    let locks = &view?.edit_locks;
    if locks.project {
        Some(Msg::ReasonProjectLocked.en())
    } else if locks.is_input_locked(input) {
        Some(Msg::ReasonInputLocked.en())
    } else {
        None
    }
}

/// Why playlist or slideshow transport controls are unavailable for the
/// session, if they are: the session gates of an operator control.
#[must_use]
pub fn playback_control_block(gate: PlaybackGate) -> Option<&'static str> {
    gate.transition_refusal()
        .map(|refusal| PlaybackRefusal::Session(refusal).english())
}

/// Why a playlist cannot be edited, if it cannot: the session gates, the
/// project padlock, then a running playlist.
#[must_use]
pub fn playlist_edit_block(
    gate: PlaybackGate,
    view: Option<&ClientView>,
    playlist: Option<&PlaylistStatus>,
) -> Option<&'static str> {
    if let Some(refusal) = gate.edit_refusal() {
        return Some(PlaybackRefusal::Session(refusal).english());
    }
    let view = view?;
    let context = match playlist {
        Some(playlist) => PlaybackContext::from_view(view).with_playlist(playlist),
        None => PlaybackContext::from_view(view),
    };
    let intent = PlaylistIntent::Set {
        loop_mode: playlist.map_or(PlaylistLoopMode::Off, |playlist| playlist.loop_mode),
        entries: Vec::new(),
    };
    if let Some(refusal) = gate.resolve_playlist(context, intent).err() {
        return Some(PlaybackRefusal::english(refusal));
    }
    playlist.is_none().then_some(Msg::PlaylistWaiting.en())
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use std::collections::BTreeMap;

    use fm_command::Revision;
    use fm_protocol::{
        DocumentState, EditHistoryStatus, EngineIdentity, FadeToBlackCurve, FadeToBlackPosition,
        FadeToBlackState, ImageInputConfig, LiveLanEntry, LiveLanStatus, MediaAudioTrack,
        MediaListItemSpec, MediaListOptionsSpec, MediaListStatus, MediaListTransitionSpec,
        MediaSeekTarget, MediaSettingsStatus, MediaTransportState, MediaTransportStatus, PagedKind,
        PagedStatus, PlaylistEntrySpec, PlaylistLoopMode, PlaylistOperation, PlaylistRunState,
        PlaylistStart, PlaylistTransitionKind, SlideshowPage, SlideshowPageStatus,
        SlideshowSlidesRequest, TransitionFavoriteStatus, WireInputId, WireStillSource,
    };
    use fm_types::{InputId, OutputScaling, ProjectId};

    use super::*;
    use crate::command_queue::PendingQueue;
    use crate::i18n::{Language, Locale};
    use crate::{
        BusSelection, EditLocks, ManualTransitionStatus, OutputStatus, ProjectCursor, SwitcherState,
    };

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn available_gate() -> PlaybackGate {
        PlaybackGate::new(StudioConnectionStatus::Ready, true, true, true)
    }

    fn base_view() -> ClientView {
        let inputs = vec![input(1), input(2), input(3), input(4), input(5), input(6)];
        let input_names = ["Media", "Document", "Slides", "List", "Camera", "Image"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let selection = BusSelection::new(input(1), input(2));
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        let mut view = ClientView {
            cursor: ProjectCursor {
                project_id: ProjectId::new(NonZeroU128::new(1).unwrap()),
                engine: EngineIdentity {
                    engine_id: "e".into(),
                    state_epoch: 1,
                    log_id: "l".into(),
                },
                revision: Revision::new(1),
            },
            show_name: "Show".into(),
            inputs: inputs.clone(),
            input_names,
            outputs: Vec::<OutputStatus>::new(),
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams: Vec::new(),
            recordings: Vec::new(),
            desired_overlays: Vec::new(),
            realized_overlays: Vec::new(),
            switcher: SwitcherState {
                desired: selection,
                realized: selection,
                desired_manual_transition: ManualTransitionStatus::Inactive,
                realized_manual_transition: ManualTransitionStatus::Inactive,
                desired_fade_to_black: live,
                realized_fade_to_black: live,
                runtime_generation: Some(1),
            },
            edit_locks: EditLocks::default(),
            edit_history: EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: inputs
                .iter()
                .map(|_| crate::InputLifecycleStatus::default())
                .collect(),
            input_categories: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            scope_monitor: fm_protocol::WireScopeMonitorSettings::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            display_inventory: None,
            network_streams: Vec::new(),
            capture_inputs: Vec::new(),
            capture_inventory: None,
            system_audio_inputs: Vec::new(),
            system_audio_inventory: None,
            audio_output_inventory: None,
            web_access: None,
            still_inputs: BTreeMap::new(),
            paged: BTreeMap::new(),
            screen_capture_inputs: Vec::new(),
            screen_capture_inventory: None,
            stream_targets: Vec::new(),
            live_lan: LiveLanEntry::default(),
            live_lan_status: LiveLanStatus::default(),
            alert_rules: Vec::new(),
        };
        view.paged.insert(
            input(2),
            PagedStatus {
                input: WireInputId::from_domain(input(2)),
                kind: PagedKind::Document,
                page: 1,
                count: 3,
                state: DocumentState::Ready,
                title: Some("Deck".into()),
                message: None,
            },
        );
        view.still_inputs
            .insert(input(3), slideshow_status(input(3), 0, 2, Some(2)));
        view.still_inputs.insert(input(6), image_status());
        view
    }

    fn slideshow_status(
        _input_id: InputId,
        index: u32,
        count: u32,
        listing_total: Option<u32>,
    ) -> crate::StillInputStatus {
        crate::StillInputStatus {
            source: WireStillSource::Slideshow(fm_protocol::SlideshowConfig::new(
                fm_protocol::SlideshowSource::Folder {
                    asset_uri: "asset://slides".into(),
                },
            )),
            status: SlideshowPageStatus {
                page: SlideshowPage { index, count },
                label: "Slide".into(),
                generation: 7,
            },
            listing: listing_total.map(|total| crate::SlideshowListing {
                total,
                slides: BTreeMap::new(),
            }),
        }
    }

    fn image_status() -> crate::StillInputStatus {
        crate::StillInputStatus {
            source: WireStillSource::Image(ImageInputConfig::new(
                "asset://logo.png",
                OutputScaling::Fit,
            )),
            status: SlideshowPageStatus::default(),
            listing: None,
        }
    }

    fn media_status(input_id: InputId, available: bool, tracks: Vec<u32>) -> MediaStatus {
        MediaStatus {
            input: WireInputId::from_domain(input_id),
            settings: MediaSettingsStatus::default(),
            transport: MediaTransportStatus {
                available,
                state: MediaTransportState::Stopped,
                tracks: tracks
                    .into_iter()
                    .map(|stream_index| MediaAudioTrack {
                        stream_index,
                        sample_rate: 48_000,
                        channels: 2,
                        language: None,
                        title: None,
                        default: false,
                    })
                    .collect(),
                ..MediaTransportStatus::default()
            },
        }
    }

    fn media_map(input_id: InputId, available: bool) -> BTreeMap<InputId, MediaStatus> {
        BTreeMap::from([(input_id, media_status(input_id, available, vec![1, 2]))])
    }

    fn list_item(id: u32) -> MediaListItemSpec {
        MediaListItemSpec {
            id,
            uri: format!("asset://media/{id}.mov"),
            title: None,
            mark_in: 0,
            mark_out: None,
        }
    }

    fn media_list_status(
        input_id: InputId,
        items: Vec<MediaListItemSpec>,
        active: u32,
    ) -> MediaListStatus {
        let order: Vec<u32> = items.iter().map(|item| item.id).collect();
        let position = order
            .iter()
            .position(|id| *id == active)
            .map_or(0, |position| u32::try_from(position).unwrap());
        let lengths: Vec<Option<fm_protocol::MediaListItemLength>> = vec![None; items.len()];
        MediaListStatus {
            input: WireInputId::from_domain(input_id),
            items,
            options: MediaListOptionsSpec::default(),
            active,
            cycle: 0,
            order,
            position,
            lengths,
        }
    }

    fn media_list_map(input_id: InputId) -> BTreeMap<InputId, MediaListStatus> {
        BTreeMap::from([(
            input_id,
            media_list_status(input_id, vec![list_item(1), list_item(2)], 1),
        )])
    }

    fn playlist_entry(
        id: u64,
        input_value: u128,
        duration_frames: u64,
        enabled: bool,
    ) -> PlaylistEntrySpec {
        PlaylistEntrySpec {
            id,
            input: WireInputId::from_domain(input(input_value)),
            duration_frames,
            follow_media: false,
            transition: if id.is_multiple_of(2) {
                PlaylistTransitionKind::Fade
            } else {
                PlaylistTransitionKind::Cut
            },
            transition_frames: if id.is_multiple_of(2) { 12 } else { 0 },
            stinger_slot: None,
            enabled,
        }
    }

    fn playlist_status(loop_mode: PlaylistLoopMode, state: PlaylistRunState) -> PlaylistStatus {
        PlaylistStatus {
            frame: 100,
            loop_mode,
            entries: vec![
                playlist_entry(1, 1, 250, true),
                playlist_entry(2, 2, 125, true),
                playlist_entry(3, 1, 50, false),
                playlist_entry(4, 2, 75, true),
            ],
            state,
        }
    }

    const fn playing(entry: u64, started_frame: u64) -> PlaylistRunState {
        PlaylistRunState::Playing {
            entry,
            take: 1,
            cycle: 0,
            started_frame,
        }
    }

    const fn paused(entry: u64, elapsed_frames: u64) -> PlaylistRunState {
        PlaylistRunState::Paused {
            entry,
            take: 1,
            cycle: 0,
            elapsed_frames,
        }
    }

    #[test]
    fn gate_maps_connection_view_and_permissions_to_typed_refusals() {
        let view = base_view();
        for (connection, refusal) in [
            (
                StudioConnectionStatus::ProtocolMismatch,
                Refusal::ProtocolMismatch,
            ),
            (StudioConnectionStatus::Failed, Refusal::ConnectionFailed),
            (StudioConnectionStatus::Disconnected, Refusal::NoConnection),
            (StudioConnectionStatus::Launching, Refusal::NotReady),
            (StudioConnectionStatus::Connecting, Refusal::NotReady),
            (StudioConnectionStatus::Synchronizing, Refusal::NotReady),
            (StudioConnectionStatus::Backoff, Refusal::NotReady),
        ] {
            let gate = PlaybackGate::new(connection, true, true, true);
            assert_eq!(gate.base_refusal(), Some(refusal));
            assert_eq!(gate.transition_refusal(), Some(refusal));
            assert_eq!(gate.edit_refusal(), Some(refusal));
            assert_eq!(
                gate.resolve(
                    PlaybackContext::from_view(&view),
                    PlaybackIntent::Media(MediaIntent::new(input(1), MediaAction::Play))
                ),
                Err(PlaybackRefusal::Session(refusal))
            );
            assert_eq!(
                gate.resolve_slideshow_window(
                    PlaybackContext::from_view(&view),
                    SlideshowWindowIntent::page(input(3), 0)
                ),
                Err(PlaybackRefusal::Session(refusal))
            );
        }
        let no_view = PlaybackGate::new(StudioConnectionStatus::Ready, false, true, true);
        assert_eq!(no_view.base_refusal(), Some(Refusal::NotSynchronized));
        assert_eq!(
            no_view.resolve_slideshow_window(
                PlaybackContext::from_view(&view),
                SlideshowWindowIntent::page(input(3), 0)
            ),
            Err(PlaybackRefusal::Session(Refusal::NotSynchronized))
        );
        let denied = PlaybackGate::new(StudioConnectionStatus::Ready, true, false, false);
        assert_eq!(
            denied.permission_refusal(ControlPermission::Transition),
            Some(Refusal::PermissionDenied(ControlPermission::Transition))
        );
        assert_eq!(
            denied.permission_refusal(ControlPermission::EditProject),
            Some(Refusal::PermissionDenied(ControlPermission::EditProject))
        );
        assert_eq!(
            denied.permission_refusal(ControlPermission::SelectPreview),
            Some(Refusal::PermissionDenied(ControlPermission::SelectPreview))
        );
        assert_eq!(
            available_gate().permission_refusal(ControlPermission::SelectPreview),
            Some(Refusal::PermissionDenied(ControlPermission::SelectPreview))
        );
        assert_eq!(
            PlaybackGate::from_control(available_gate().control_gate()),
            available_gate()
        );
        let availability =
            PlaybackGate::new(StudioConnectionStatus::Ready, true, false, true).availability();
        assert!(!availability.media_transport);
        assert!(availability.media_settings);
        assert!(!availability.page_navigation);
        assert!(availability.slideshow_slides);
        assert!(!availability.media_list_control);
        assert!(availability.media_list_edit);
        assert!(!availability.playlist_control);
        assert!(availability.playlist_edit);

        assert_eq!(
            PlaybackRefusal::MediaUnavailable.english(),
            Msg::MediaReasonUnavailable.en()
        );
        assert_eq!(
            PlaybackRefusal::PlaylistRunning.english(),
            Msg::PlaylistReasonRunning.en()
        );
        assert_eq!(
            PlaybackRefusal::Session(Refusal::PermissionDenied(ControlPermission::Transition))
                .text(Locale::new(Language::Spanish)),
            "esta sesión no tiene el permiso transition"
        );
        assert_eq!(
            PlaybackRefusal::ProjectLocked.english(),
            Msg::ReasonProjectLocked.en()
        );
        assert_eq!(
            PlaybackRefusal::PagesUnknown.english(),
            Msg::DocReasonPagesUnknown.en()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one table across every media action
    fn media_actions_map_to_exact_payloads_and_validate_bounds() {
        let input_id = input(1);
        for (action, operation) in [
            (MediaAction::Play, MediaOperation::Play),
            (MediaAction::Pause, MediaOperation::Pause),
            (MediaAction::Stop, MediaOperation::Stop),
            (
                MediaAction::Seek(MediaSeekTarget::Frame(42)),
                MediaOperation::Seek(MediaSeekTarget::Frame(42)),
            ),
            (
                MediaAction::Seek(MediaSeekTarget::Time {
                    numerator: 3,
                    denominator: 4,
                }),
                MediaOperation::Seek(MediaSeekTarget::Time {
                    numerator: 3,
                    denominator: 4,
                }),
            ),
            (MediaAction::CompleteSource, MediaOperation::CompleteSource),
            (
                MediaAction::Trim {
                    trim_in: 10,
                    trim_out: Some(20),
                },
                MediaOperation::Trim {
                    trim_in: 10,
                    trim_out: Some(20),
                },
            ),
            (
                MediaAction::Rate {
                    speed_basis_points: 10_000,
                },
                MediaOperation::Rate {
                    speed_basis_points: 10_000,
                },
            ),
            (
                MediaAction::EndAction(MediaEndAction::Loop),
                MediaOperation::EndAction(MediaEndAction::Loop),
            ),
            (
                MediaAction::EndTriggerLead(Some(25)),
                MediaOperation::EndTriggerLead(Some(25)),
            ),
            (
                MediaAction::AudioTrack(Some(2)),
                MediaOperation::AudioTrack(Some(2)),
            ),
            (
                MediaAction::AudioPolicy(MediaAudioPolicy::Resample),
                MediaOperation::AudioPolicy(MediaAudioPolicy::Resample),
            ),
        ] {
            assert_eq!(action.operation(), operation);
            assert_eq!(MediaAction::from(operation), action);
            assert_eq!(MediaOperation::from(action), operation);
            assert!(action.is_ordered());
            assert_eq!(
                action.permission(),
                if operation.is_transport() {
                    ControlPermission::Transition
                } else {
                    ControlPermission::EditProject
                }
            );
            assert_eq!(
                MediaIntent::new(input_id, action).command_payload(None),
                Ok(CommandPayload::Media {
                    input: WireInputId::from_domain(input_id),
                    operation,
                })
            );
        }
        assert_eq!(
            MediaIntent::from_operation(input_id, MediaOperation::Play),
            MediaIntent::new(input_id, MediaAction::Play)
        );
        assert!(MediaAction::Play.is_transport());
        assert!(
            MediaAction::Trim {
                trim_in: 0,
                trim_out: None
            }
            .is_settings()
        );

        assert!(
            MediaAction::Seek(MediaSeekTarget::Time {
                numerator: 1,
                denominator: 0
            })
            .validate()
            .is_err()
        );
        assert!(
            MediaAction::Seek(MediaSeekTarget::Frame(u64::MAX))
                .validate()
                .is_ok()
        );
        assert_eq!(
            MediaAction::Trim {
                trim_in: MAX_MEDIA_FRAME + 1,
                trim_out: None
            }
            .validate(),
            Err(PlaybackRefusal::InvalidMediaTrim)
        );
        assert_eq!(
            MediaAction::Trim {
                trim_in: 10,
                trim_out: Some(10)
            }
            .validate(),
            Err(PlaybackRefusal::InvalidMediaTrim)
        );
        assert_eq!(
            MediaAction::Trim {
                trim_in: 10,
                trim_out: Some(MAX_MEDIA_FRAME + 1)
            }
            .validate(),
            Err(PlaybackRefusal::InvalidMediaTrim)
        );
        assert_eq!(
            MediaAction::Rate {
                speed_basis_points: MIN_MEDIA_SPEED_BASIS_POINTS - 1
            }
            .validate(),
            Err(PlaybackRefusal::InvalidMediaRate)
        );
        assert_eq!(
            MediaAction::Rate {
                speed_basis_points: MAX_MEDIA_SPEED_BASIS_POINTS + 1
            }
            .validate(),
            Err(PlaybackRefusal::InvalidMediaRate)
        );
        assert!(
            MediaAction::Rate {
                speed_basis_points: MIN_MEDIA_SPEED_BASIS_POINTS
            }
            .validate()
            .is_ok()
        );
        assert_eq!(
            MediaAction::EndTriggerLead(Some(MAX_MEDIA_END_TRIGGER_LEAD_FRAMES + 1)).validate(),
            Err(PlaybackRefusal::InvalidMediaEndTriggerLead)
        );
        assert!(
            MediaAction::EndTriggerLead(Some(MAX_MEDIA_END_TRIGGER_LEAD_FRAMES))
                .validate()
                .is_ok()
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one resolution matrix across locks, availability and tracks
    fn media_resolution_checks_permissions_locks_availability_and_tracks() {
        let view = base_view();
        let available = media_map(input(1), true);
        let offline = media_map(input(1), false);
        let gate = available_gate();
        let resolve = |media: &BTreeMap<InputId, MediaStatus>, action| {
            gate.resolve(
                PlaybackContext::from_view(&view).with_media(media),
                PlaybackIntent::Media(MediaIntent::new(input(1), action)),
            )
        };
        assert_eq!(
            resolve(&available, MediaAction::Play),
            Ok(PlaybackIntent::Media(MediaIntent::new(
                input(1),
                MediaAction::Play
            )))
        );
        assert_eq!(
            resolve(&available, MediaAction::Stop),
            Ok(PlaybackIntent::Media(MediaIntent::new(
                input(1),
                MediaAction::Stop
            )))
        );
        assert_eq!(
            resolve(&offline, MediaAction::Play),
            Err(PlaybackRefusal::MediaUnavailable)
        );
        assert!(resolve(&available, MediaAction::AudioTrack(Some(2))).is_ok());
        assert_eq!(
            resolve(&available, MediaAction::AudioTrack(Some(9))),
            Err(PlaybackRefusal::UnknownMediaAudioTrack(9))
        );
        assert!(resolve(&offline, MediaAction::AudioTrack(Some(9))).is_ok());
        assert!(resolve(&available, MediaAction::AudioTrack(None)).is_ok());
        assert_eq!(
            resolve(
                &available,
                MediaAction::Rate {
                    speed_basis_points: 0
                }
            ),
            Err(PlaybackRefusal::InvalidMediaRate)
        );

        let unknown = |action| {
            gate.resolve_media(
                PlaybackContext::from_view(&view).with_media(&available),
                MediaIntent::new(input(9), action),
            )
        };
        assert_eq!(
            unknown(MediaAction::Play),
            Err(PlaybackRefusal::Session(Refusal::UnknownInput(input(9))))
        );
        assert_eq!(
            gate.resolve_media(
                PlaybackContext::from_view(&view).with_media(&available),
                MediaIntent::new(input(5), MediaAction::Play)
            ),
            Err(PlaybackRefusal::NotMediaInput(input(5)))
        );

        let mut locked_view = base_view();
        locked_view.edit_locks.project = true;
        assert_eq!(
            gate.resolve_media(
                PlaybackContext::from_view(&locked_view).with_media(&available),
                MediaIntent::new(
                    input(1),
                    MediaAction::Rate {
                        speed_basis_points: 10_000
                    }
                )
            ),
            Err(PlaybackRefusal::ProjectLocked)
        );
        assert!(
            gate.resolve_media(
                PlaybackContext::from_view(&locked_view).with_media(&available),
                MediaIntent::new(input(1), MediaAction::Play)
            )
            .is_ok()
        );
        let mut input_locked_view = base_view();
        input_locked_view.edit_locks.inputs = vec![input(1)];
        assert_eq!(
            gate.resolve_media(
                PlaybackContext::from_view(&input_locked_view).with_media(&available),
                MediaIntent::new(input(1), MediaAction::EndAction(MediaEndAction::Stop))
            ),
            Err(PlaybackRefusal::InputLocked(input(1)))
        );
        assert!(
            gate.resolve_media(
                PlaybackContext::from_view(&input_locked_view).with_media(&available),
                MediaIntent::new(input(1), MediaAction::Play)
            )
            .is_ok()
        );

        let denied = PlaybackGate::new(StudioConnectionStatus::Ready, true, false, true);
        assert_eq!(
            denied.resolve_media(
                PlaybackContext::from_view(&view).with_media(&available),
                MediaIntent::new(input(1), MediaAction::Pause)
            ),
            Err(PlaybackRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
        assert!(
            denied
                .resolve_media(
                    PlaybackContext::from_view(&view).with_media(&available),
                    MediaIntent::new(input(1), MediaAction::EndAction(MediaEndAction::Hold))
                )
                .is_ok()
        );
        let edit_denied = PlaybackGate::new(StudioConnectionStatus::Ready, true, true, false);
        assert_eq!(
            edit_denied.resolve_media(
                PlaybackContext::from_view(&view).with_media(&available),
                MediaIntent::new(input(1), MediaAction::EndAction(MediaEndAction::Hold))
            ),
            Err(PlaybackRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            MediaIntent::new(input(9), MediaAction::Play).command_payload(Some(&view)),
            Err(PlaybackRefusal::Session(Refusal::UnknownInput(input(9))))
        );
        assert_eq!(
            MediaIntent::new(input(9), MediaAction::Play).command_payload(None),
            Ok(CommandPayload::Media {
                input: WireInputId::from_domain(input(9)),
                operation: MediaOperation::Play,
            })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one page-target matrix
    fn page_navigation_maps_payloads_and_validates_paged_and_slideshow_targets() {
        let view = base_view();
        let gate = available_gate();
        let resolve = |input_id, navigation| {
            gate.resolve_page(
                PlaybackContext::from_view(&view),
                PageIntent::new(input_id, navigation),
            )
        };
        assert_eq!(
            PageIntent::new(input(2), PagedNavigation::Next).command_payload(Some(&view)),
            Ok(CommandPayload::PageNavigate {
                input: WireInputId::from_domain(input(2)),
                navigation: PagedNavigation::Next,
            })
        );
        for navigation in [
            PagedNavigation::Next,
            PagedNavigation::Previous,
            PagedNavigation::First,
            PagedNavigation::Last,
            PagedNavigation::Goto(2),
        ] {
            assert!(resolve(input(2), navigation).is_ok());
            assert!(resolve(input(3), navigation).is_ok());
        }
        assert_eq!(
            resolve(input(2), PagedNavigation::Goto(MAX_PAGED_PAGES)),
            Err(PlaybackRefusal::InvalidPageNavigation)
        );
        assert_eq!(
            PageIntent::new(input(2), PagedNavigation::Goto(MAX_PAGED_PAGES)).command_payload(None),
            Err(PlaybackRefusal::InvalidPageNavigation)
        );
        assert_eq!(
            resolve(input(9), PagedNavigation::Next),
            Err(PlaybackRefusal::Session(Refusal::UnknownInput(input(9))))
        );
        assert_eq!(
            resolve(input(6), PagedNavigation::Next),
            Err(PlaybackRefusal::NotPagedInput(input(6)))
        );
        let mut no_pages = base_view();
        if let Some(paged) = no_pages.paged.get_mut(&input(2)) {
            paged.count = 0;
            paged.page = 0;
        }
        assert_eq!(
            gate.resolve_page(
                PlaybackContext::from_view(&no_pages),
                PageIntent::new(input(2), PagedNavigation::Next)
            ),
            Err(PlaybackRefusal::PagesUnknown)
        );
        assert_eq!(
            PageIntent::new(input(2), PagedNavigation::Next).command_payload(Some(&no_pages)),
            Err(PlaybackRefusal::PagesUnknown)
        );
        let mut empty_slideshow = base_view();
        empty_slideshow
            .still_inputs
            .insert(input(3), slideshow_status(input(3), 0, 0, None));
        assert_eq!(
            gate.resolve_page(
                PlaybackContext::from_view(&empty_slideshow),
                PageIntent::new(input(3), PagedNavigation::Next)
            ),
            Err(PlaybackRefusal::PagesUnknown)
        );

        let lists = media_list_map(input(4));
        assert_eq!(
            gate.resolve_page(
                PlaybackContext::from_view(&view).with_media_lists(&lists),
                PageIntent::new(input(4), PagedNavigation::First)
            ),
            Ok(PageIntent::new(input(4), PagedNavigation::First))
        );
        assert_eq!(
            gate.resolve_page(
                PlaybackContext::from_view(&view).with_media_lists(&lists),
                PageIntent::new(input(5), PagedNavigation::First)
            ),
            Err(PlaybackRefusal::NotPagedInput(input(5)))
        );
        assert!(
            gate.resolve_page(
                PlaybackContext::from_view(&view),
                PageIntent::new(input(5), PagedNavigation::First)
            )
            .is_ok()
        );
        assert_eq!(
            PageIntent::new(input(4), PagedNavigation::First).command_payload(Some(&view)),
            Ok(CommandPayload::PageNavigate {
                input: WireInputId::from_domain(input(4)),
                navigation: PagedNavigation::First,
            })
        );
        let denied = PlaybackGate::new(StudioConnectionStatus::Ready, true, false, true);
        assert_eq!(
            denied.resolve_page(
                PlaybackContext::from_view(&view),
                PageIntent::new(input(2), PagedNavigation::Next)
            ),
            Err(PlaybackRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one listing-window matrix
    fn slideshow_window_requests_validate_bounds_and_slideshow_state() {
        let view = base_view();
        let gate = available_gate();
        let intent = SlideshowWindowIntent::page(input(3), 0);
        assert_eq!(intent.limit, MAX_SLIDESHOW_SLIDES_PAGE);
        assert_eq!(
            intent.protocol_request("req-1"),
            Ok(SlideshowSlidesRequest {
                request_id: "req-1".into(),
                input: WireInputId::from_domain(input(3)),
                offset: 0,
                limit: MAX_SLIDESHOW_SLIDES_PAGE,
            })
        );
        assert_eq!(
            SlideshowWindowIntent::new(input(3), 0, 0).protocol_request("r"),
            Err(PlaybackRefusal::InvalidSlideshowWindow)
        );
        assert_eq!(
            SlideshowWindowIntent::new(input(3), 0, MAX_SLIDESHOW_SLIDES_PAGE + 1)
                .protocol_request("r"),
            Err(PlaybackRefusal::InvalidSlideshowWindow)
        );
        assert_eq!(
            SlideshowWindowIntent::page(input(3), u32::try_from(MAX_SLIDESHOW_SLIDES).unwrap())
                .validate(),
            Err(PlaybackRefusal::SlideshowWindowOutOfRange)
        );
        assert!(
            SlideshowWindowIntent::page(input(3), u32::try_from(MAX_SLIDESHOW_SLIDES - 1).unwrap())
                .validate()
                .is_ok()
        );
        assert!(intent.permission().is_none());
        assert!(!intent.is_ordered());
        assert_eq!(
            PlaybackIntent::from(intent).command_payload(Some(&view)),
            Err(PlaybackRefusal::NotACommand)
        );

        assert_eq!(
            gate.resolve_slideshow_window(PlaybackContext::from_view(&view), intent),
            Ok(intent)
        );
        let viewer = PlaybackGate::new(StudioConnectionStatus::Ready, true, false, false);
        assert_eq!(
            viewer.resolve_slideshow_window(PlaybackContext::empty().with_view(&view), intent),
            Ok(intent)
        );
        assert_eq!(
            gate.resolve_slideshow_window(
                PlaybackContext::from_view(&view),
                SlideshowWindowIntent::page(input(3), 2)
            ),
            Err(PlaybackRefusal::SlideshowWindowOutOfRange)
        );
        assert_eq!(
            gate.resolve_slideshow_window(
                PlaybackContext::from_view(&view),
                SlideshowWindowIntent::page(input(9), 0)
            ),
            Err(PlaybackRefusal::Session(Refusal::UnknownInput(input(9))))
        );
        assert_eq!(
            gate.resolve_slideshow_window(
                PlaybackContext::from_view(&view),
                SlideshowWindowIntent::page(input(6), 0)
            ),
            Err(PlaybackRefusal::NotSlideshowInput(input(6)))
        );
        let mut no_listing = base_view();
        no_listing
            .still_inputs
            .insert(input(3), slideshow_status(input(3), 0, 2, None));
        assert!(
            gate.resolve_slideshow_window(
                PlaybackContext::from_view(&no_listing),
                SlideshowWindowIntent::page(input(3), 1)
            )
            .is_ok()
        );
        assert_eq!(
            gate.resolve_slideshow_window(
                PlaybackContext::from_view(&no_listing),
                SlideshowWindowIntent::page(input(3), 2)
            ),
            Err(PlaybackRefusal::SlideshowWindowOutOfRange)
        );
        let mut empty = base_view();
        empty
            .still_inputs
            .insert(input(3), slideshow_status(input(3), 0, 0, None));
        assert_eq!(
            gate.resolve_slideshow_window(
                PlaybackContext::from_view(&empty),
                SlideshowWindowIntent::page(input(3), 0)
            ),
            Err(PlaybackRefusal::SlideshowWindowOutOfRange)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one media-list validation matrix
    fn media_list_validation_enforces_bounds_names_inputs_and_state() {
        let view = base_view();
        let lists = media_list_map(input(4));
        let gate = available_gate();
        let create = MediaListOperation::Create {
            name: "Playlist".into(),
            items: vec![list_item(1), list_item(2)],
            options: MediaListOptionsSpec::default(),
        };
        let payload = MediaListIntent::new(input(7), create.clone()).command_payload(Some(&view));
        assert_eq!(
            payload,
            Ok(CommandPayload::MediaList {
                input: WireInputId::from_domain(input(7)),
                operation: create.clone(),
            })
        );
        assert_eq!(
            MediaListIntent::new(input(7), create.clone()).permission(),
            ControlPermission::EditProject
        );
        assert!(MediaListIntent::new(input(7), create.clone()).is_ordered());
        let set = MediaListOperation::Set {
            items: vec![list_item(2)],
            options: MediaListOptionsSpec::default(),
            active: Some(2),
        };
        assert_eq!(
            MediaListIntent::new(input(4), set.clone()).command_payload(Some(&view)),
            Ok(CommandPayload::MediaList {
                input: WireInputId::from_domain(input(4)),
                operation: set.clone(),
            })
        );
        let navigate = MediaListOperation::Navigate(MediaListNavigation::Next);
        assert_eq!(
            MediaListIntent::new(input(4), navigate.clone()).command_payload(Some(&view)),
            Ok(CommandPayload::MediaList {
                input: WireInputId::from_domain(input(4)),
                operation: navigate,
            })
        );
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Navigate(MediaListNavigation::Next)
            )
            .permission(),
            ControlPermission::Transition
        );
        let advance = MediaListOperation::Advance { from: 2 };
        assert_eq!(
            MediaListIntent::new(input(4), advance.clone()).command_payload(Some(&view)),
            Ok(CommandPayload::MediaList {
                input: WireInputId::from_domain(input(4)),
                operation: advance,
            })
        );
        assert_eq!(
            MediaListIntent::new(input(4), MediaListOperation::Advance { from: 2 }).permission(),
            ControlPermission::Transition
        );

        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&view).with_media_lists(&lists),
                MediaListIntent::new(input(1), create.clone())
            ),
            Err(PlaybackRefusal::MediaListInputExists(input(1)))
        );
        assert_eq!(
            MediaListIntent::new(input(4), set.clone()).command_payload(Some(&view)),
            Ok(CommandPayload::MediaList {
                input: WireInputId::from_domain(input(4)),
                operation: set.clone(),
            })
        );
        assert_eq!(
            MediaListIntent::new(input(9), set.clone()).command_payload(Some(&view)),
            Err(PlaybackRefusal::Session(Refusal::UnknownInput(input(9))))
        );
        assert_eq!(
            MediaListIntent::new(
                input(7),
                MediaListOperation::Create {
                    name: "Media".into(),
                    items: vec![list_item(1)],
                    options: MediaListOptionsSpec::default(),
                }
            )
            .command_payload(Some(&view)),
            Err(PlaybackRefusal::MediaListNameTaken)
        );
        assert_eq!(
            MediaListIntent::new(
                input(7),
                MediaListOperation::Create {
                    name: " ".into(),
                    items: vec![list_item(1)],
                    options: MediaListOptionsSpec::default(),
                }
            )
            .validate(),
            Err(PlaybackRefusal::MediaListNameEmpty)
        );
        assert_eq!(
            MediaListIntent::new(
                input(7),
                MediaListOperation::Create {
                    name: "x".repeat(MAX_INPUT_NAME_BYTES + 1),
                    items: vec![list_item(1)],
                    options: MediaListOptionsSpec::default(),
                }
            )
            .validate(),
            Err(PlaybackRefusal::MediaListNameTooLong)
        );

        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: Vec::new(),
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::MediaListItemsEmpty)
        );
        let too_many: Vec<MediaListItemSpec> = (1..=u32::try_from(MAX_MEDIA_LIST_ITEMS + 1)
            .unwrap())
            .map(list_item)
            .collect();
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: too_many,
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::MediaListTooManyItems)
        );
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![list_item(1), list_item(1)],
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::DuplicateMediaListItem(1))
        );
        let mut zero = list_item(0);
        zero.id = 0;
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![zero],
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::InvalidMediaListItem(0))
        );
        let mut bad_uri = list_item(1);
        bad_uri.uri = "relative/a.mov".into();
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![bad_uri],
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::InvalidMediaListItemUri(1))
        );
        let mut bad_type = list_item(1);
        bad_type.uri = "asset://media/photo.png".into();
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![bad_type],
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::UnsupportedMediaListItem(1))
        );
        let mut bad_title = list_item(1);
        bad_title.title = Some(" ".into());
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![bad_title],
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::InvalidMediaListItemTitle(1))
        );
        let mut bad_marks = list_item(1);
        bad_marks.mark_out = Some(0);
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![bad_marks],
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::InvalidMediaListItemMarks(1))
        );
        let mut too_much = list_item(1);
        let long_name = "x".repeat(MAX_MEDIA_LIST_TEXT_BYTES);
        too_much.uri = format!("asset://media/{long_name}.mov");
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![too_much],
                    options: MediaListOptionsSpec::default(),
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::MediaListTooMuchText)
        );
        let bad_options = MediaListOptionsSpec {
            transition: MediaListTransitionSpec {
                kind: fm_protocol::MediaListTransitionKind::Fade,
                duration_frames: 0,
            },
            ..MediaListOptionsSpec::default()
        };
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![list_item(1)],
                    options: bad_options,
                    active: None,
                }
            )
            .validate(),
            Err(PlaybackRefusal::InvalidMediaListTransition(0))
        );
        assert_eq!(
            MediaListIntent::new(
                input(4),
                MediaListOperation::Set {
                    items: vec![list_item(1)],
                    options: MediaListOptionsSpec::default(),
                    active: Some(2),
                }
            )
            .validate(),
            Err(PlaybackRefusal::UnknownMediaListActive(2))
        );

        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&view).with_media_lists(&lists),
                MediaListIntent::new(
                    input(4),
                    MediaListOperation::Navigate(MediaListNavigation::Item(9))
                )
            ),
            Err(PlaybackRefusal::UnknownMediaListItem(9))
        );
        assert!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&view).with_media_lists(&lists),
                MediaListIntent::new(
                    input(4),
                    MediaListOperation::Navigate(MediaListNavigation::Item(2))
                )
            )
            .is_ok()
        );
        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&view).with_media_lists(&lists),
                MediaListIntent::new(input(4), MediaListOperation::Advance { from: 2 })
            ),
            Err(PlaybackRefusal::StaleMediaListAdvance { active: 1, from: 2 })
        );
        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&view).with_media_lists(&lists),
                MediaListIntent::new(input(4), MediaListOperation::Advance { from: 0 })
            ),
            Err(PlaybackRefusal::InvalidMediaListAdvance)
        );
        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&view).with_media_lists(&lists),
                MediaListIntent::new(input(5), set.clone())
            ),
            Err(PlaybackRefusal::NotMediaListInput(input(5)))
        );
        let mut locked = base_view();
        locked.edit_locks.project = true;
        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&locked).with_media_lists(&lists),
                MediaListIntent::new(input(4), set.clone())
            ),
            Err(PlaybackRefusal::ProjectLocked)
        );
        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&locked).with_media_lists(&lists),
                MediaListIntent::new(input(7), create.clone())
            ),
            Err(PlaybackRefusal::ProjectLocked)
        );
        let mut input_locked = base_view();
        input_locked.edit_locks.inputs = vec![input(4)];
        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&input_locked).with_media_lists(&lists),
                MediaListIntent::new(input(4), set.clone())
            ),
            Err(PlaybackRefusal::InputLocked(input(4)))
        );
        let mut many_lists: BTreeMap<InputId, MediaListStatus> = BTreeMap::new();
        for id in 1..=u128::from(MAX_MEDIA_LIST_STATES) {
            let input_id = input(id + 100);
            many_lists.insert(input_id, media_list_status(input_id, vec![list_item(1)], 1));
        }
        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&view).with_media_lists(&many_lists),
                MediaListIntent::new(input(7), create)
            ),
            Err(PlaybackRefusal::MediaListsFull)
        );
        let mut invalid_lists = lists;
        if let Some(status) = invalid_lists.get_mut(&input(4)) {
            status.order = vec![2, 2];
        }
        assert_eq!(
            gate.resolve_media_list(
                PlaybackContext::from_view(&view).with_media_lists(&invalid_lists),
                MediaListIntent::new(
                    input(4),
                    MediaListOperation::Navigate(MediaListNavigation::Next)
                )
            ),
            Err(PlaybackRefusal::InvalidMediaListStatus)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one playlist payload and entry-bound matrix
    fn playlist_intents_validate_entries_permissions_and_map_exact_payloads() {
        let view = base_view();
        let entries = vec![
            playlist_entry(1, 1, 250, true),
            playlist_entry(2, 2, 125, true),
        ];
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::All,
                entries: entries.clone(),
            }
            .command_payload(None),
            Ok(CommandPayload::SetPlaylist {
                loop_mode: PlaylistLoopMode::All,
                entries,
            })
        );
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: Vec::new(),
            }
            .command_payload(None),
            Ok(CommandPayload::SetPlaylist {
                loop_mode: PlaylistLoopMode::Off,
                entries: Vec::new(),
            })
        );
        for (intent, expected) in [
            (
                PlaylistIntent::Start { from: None },
                PlaylistOperation::Start {
                    at: PlaylistStart::Now,
                    from: None,
                },
            ),
            (
                PlaylistIntent::Start { from: Some(7) },
                PlaylistOperation::Start {
                    at: PlaylistStart::Now,
                    from: Some(7),
                },
            ),
            (
                PlaylistIntent::StartAfter {
                    from: None,
                    after_frames: 90,
                },
                PlaylistOperation::Start {
                    at: PlaylistStart::AfterFrames(90),
                    from: None,
                },
            ),
            (PlaylistIntent::Stop, PlaylistOperation::Stop),
            (PlaylistIntent::Pause, PlaylistOperation::Pause),
            (PlaylistIntent::Resume, PlaylistOperation::Resume),
            (PlaylistIntent::Next, PlaylistOperation::Next),
            (PlaylistIntent::Previous, PlaylistOperation::Previous),
            (
                PlaylistIntent::Jump { entry: 7 },
                PlaylistOperation::Jump { entry: 7 },
            ),
        ] {
            assert!(intent.is_ordered());
            assert_eq!(intent.permission(), ControlPermission::Transition);
            assert_eq!(
                intent.clone().command_payload(Some(&view)),
                Ok(CommandPayload::PlaylistControl {
                    operation: expected
                })
            );
        }
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: vec![playlist_entry(1, 1, 25, true)],
            }
            .permission(),
            ControlPermission::EditProject
        );
        assert!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: vec![playlist_entry(1, 1, 25, true)],
            }
            .is_ordered()
        );

        assert_eq!(
            PlaylistIntent::StartAfter {
                from: None,
                after_frames: MAX_PLAYLIST_SCHEDULE_FRAMES + 1,
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistStart)
        );
        assert!(
            PlaylistIntent::StartAfter {
                from: None,
                after_frames: MAX_PLAYLIST_SCHEDULE_FRAMES,
            }
            .validate()
            .is_ok()
        );

        let too_many: Vec<PlaylistEntrySpec> = (1..=u64::try_from(MAX_PLAYLIST_ENTRIES + 1)
            .unwrap())
            .map(|id| playlist_entry(id, 1, 25, true))
            .collect();
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: too_many,
            }
            .validate(),
            Err(PlaybackRefusal::PlaylistFull)
        );
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: vec![
                    playlist_entry(1, 1, 25, true),
                    playlist_entry(1, 2, 25, true)
                ],
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistEntry(1))
        );
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: vec![playlist_entry(1, 1, 0, true)],
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistEntry(1))
        );
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: vec![playlist_entry(1, 1, MAX_PLAYLIST_ENTRY_FRAMES + 1, true)],
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistEntry(1))
        );
        let mut entries = vec![playlist_entry(1, 1, 25, true)];
        entries[0].transition = PlaylistTransitionKind::Cut;
        entries[0].transition_frames = 1;
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries,
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistTransition(1))
        );
        let mut entries = vec![playlist_entry(1, 1, 25, true)];
        entries[0].transition = PlaylistTransitionKind::Fade;
        entries[0].transition_frames = 0;
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries,
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistTransition(1))
        );
        let mut entries = vec![playlist_entry(1, 1, 25, true)];
        entries[0].transition = PlaylistTransitionKind::Fade;
        entries[0].transition_frames = 26;
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries,
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistTransition(1))
        );
        let mut entries = vec![playlist_entry(1, 1, 25, true)];
        entries[0].transition = PlaylistTransitionKind::Fade;
        entries[0].transition_frames = MAX_PLAYLIST_TRANSITION_FRAMES + 1;
        entries[0].duration_frames = MAX_PLAYLIST_ENTRY_FRAMES;
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries,
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistTransition(1))
        );
        let mut entries = vec![playlist_entry(1, 1, 25, true)];
        entries[0].transition = PlaylistTransitionKind::Stinger;
        entries[0].transition_frames = 5;
        entries[0].stinger_slot = Some(1);
        assert!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries,
            }
            .validate()
            .is_ok()
        );
        let mut entries = vec![playlist_entry(1, 1, 25, true)];
        entries[0].transition = PlaylistTransitionKind::Stinger;
        entries[0].transition_frames = 5;
        entries[0].stinger_slot = Some(0);
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries,
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistTransition(1))
        );
        let mut entries = vec![playlist_entry(1, 1, 25, true)];
        entries[0].transition = PlaylistTransitionKind::Fade;
        entries[0].transition_frames = 5;
        entries[0].stinger_slot = Some(1);
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries,
            }
            .validate(),
            Err(PlaybackRefusal::InvalidPlaylistTransition(1))
        );
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: vec![playlist_entry(1, 9, 25, true)],
            }
            .command_payload(Some(&view)),
            Err(PlaybackRefusal::Session(Refusal::UnknownInput(input(9))))
        );
        let mut locked = base_view();
        locked.edit_locks.project = true;
        assert_eq!(
            PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: vec![playlist_entry(1, 1, 25, true)],
            }
            .command_payload(Some(&locked)),
            Ok(CommandPayload::SetPlaylist {
                loop_mode: PlaylistLoopMode::Off,
                entries: vec![playlist_entry(1, 1, 25, true)],
            })
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one playlist resolution matrix
    fn playlist_resolution_covers_transport_phase_and_entry_rules() {
        let view = base_view();
        let gate = available_gate();
        let stopped = playlist_status(PlaylistLoopMode::Off, PlaylistRunState::Stopped);
        assert_eq!(
            PlaylistPhase::of(PlaylistRunState::Stopped),
            PlaylistPhase::Stopped
        );
        assert!(!PlaylistPhase::Stopped.running());
        assert!(!PlaylistPhase::Stopped.on_air());
        assert!(
            PlaylistPhase::of(PlaylistRunState::Armed {
                start_frame: 0,
                from: None,
            })
            .running()
        );
        assert!(PlaylistPhase::of(playing(1, 0)).on_air());
        assert!(PlaylistPhase::of(paused(1, 0)).on_air());
        assert_eq!(
            PlaylistPhase::of(PlaylistRunState::Finished { last: None }),
            PlaylistPhase::Finished
        );
        let resolve = |playlist: &PlaylistStatus, intent: PlaylistIntent| {
            gate.resolve_playlist(
                PlaybackContext::from_view(&view).with_playlist(playlist),
                intent,
            )
        };
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Start { from: None }),
            Ok(PlaylistIntent::Start { from: None })
        );
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Stop),
            Err(PlaybackRefusal::PlaylistNotOnAir)
        );
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Pause),
            Err(PlaybackRefusal::PlaylistNotOnAir)
        );
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Resume),
            Err(PlaybackRefusal::PlaylistNotOnAir)
        );
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Next),
            Err(PlaybackRefusal::PlaylistNotOnAir)
        );
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Previous),
            Err(PlaybackRefusal::PlaylistNotOnAir)
        );
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Jump { entry: 2 }),
            Err(PlaybackRefusal::PlaylistNotOnAir)
        );
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Start { from: Some(3) }),
            Err(PlaybackRefusal::PlaylistEntryDisabled(3))
        );
        assert_eq!(
            resolve(&stopped, PlaylistIntent::Start { from: Some(9) }),
            Err(PlaybackRefusal::PlaylistUnknownEntry(9))
        );
        let mut none_enabled = stopped.clone();
        for entry in &mut none_enabled.entries {
            entry.enabled = false;
        }
        assert_eq!(
            resolve(&none_enabled, PlaylistIntent::Start { from: None }),
            Err(PlaybackRefusal::PlaylistNoEnabledEntries)
        );

        let first_playing = playlist_status(PlaylistLoopMode::Off, playing(1, 0));
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Start { from: None }),
            Err(PlaybackRefusal::PlaylistAlreadyActive)
        );
        assert_eq!(
            resolve(
                &first_playing,
                PlaylistIntent::StartAfter {
                    from: None,
                    after_frames: 10
                }
            ),
            Err(PlaybackRefusal::PlaylistAlreadyActive)
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Stop),
            Ok(PlaylistIntent::Stop)
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Pause),
            Ok(PlaylistIntent::Pause)
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Resume),
            Err(PlaybackRefusal::PlaylistNotPaused)
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Next),
            Ok(PlaylistIntent::Next)
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Previous),
            Err(PlaybackRefusal::PlaylistNoPrevious)
        );
        assert_eq!(
            resolve(
                &playlist_status(PlaylistLoopMode::All, playing(1, 0)),
                PlaylistIntent::Previous
            ),
            Ok(PlaylistIntent::Previous)
        );
        let last_playing = playlist_status(PlaylistLoopMode::Off, playing(4, 0));
        assert_eq!(
            resolve(&last_playing, PlaylistIntent::Next),
            Err(PlaybackRefusal::PlaylistNoNext)
        );
        assert_eq!(
            resolve(
                &playlist_status(PlaylistLoopMode::All, playing(4, 0)),
                PlaylistIntent::Next
            ),
            Ok(PlaylistIntent::Next)
        );
        assert_eq!(
            resolve(
                &playlist_status(PlaylistLoopMode::One, playing(4, 0)),
                PlaylistIntent::Next
            ),
            Err(PlaybackRefusal::PlaylistNoNext)
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Jump { entry: 4 }),
            Ok(PlaylistIntent::Jump { entry: 4 })
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Jump { entry: 1 }),
            Err(PlaybackRefusal::PlaylistEntryOnAir(1))
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Jump { entry: 3 }),
            Err(PlaybackRefusal::PlaylistEntryDisabled(3))
        );
        assert_eq!(
            resolve(&first_playing, PlaylistIntent::Jump { entry: 9 }),
            Err(PlaybackRefusal::PlaylistUnknownEntry(9))
        );

        let paused_list = playlist_status(PlaylistLoopMode::Off, paused(2, 50));
        assert_eq!(
            resolve(&paused_list, PlaylistIntent::Pause),
            Err(PlaybackRefusal::PlaylistNotPlaying)
        );
        assert_eq!(
            resolve(&paused_list, PlaylistIntent::Resume),
            Ok(PlaylistIntent::Resume)
        );
        assert_eq!(
            resolve(&paused_list, PlaylistIntent::Next),
            Ok(PlaylistIntent::Next)
        );
        assert_eq!(
            resolve(&paused_list, PlaylistIntent::Previous),
            Ok(PlaylistIntent::Previous)
        );
        assert_eq!(
            resolve(&paused_list, PlaylistIntent::Stop),
            Ok(PlaylistIntent::Stop)
        );

        let armed = playlist_status(
            PlaylistLoopMode::Off,
            PlaylistRunState::Armed {
                start_frame: 200,
                from: None,
            },
        );
        assert_eq!(
            resolve(&armed, PlaylistIntent::Start { from: None }),
            Err(PlaybackRefusal::PlaylistAlreadyActive)
        );
        assert_eq!(
            resolve(&armed, PlaylistIntent::Stop),
            Ok(PlaylistIntent::Stop)
        );
        assert_eq!(
            resolve(&armed, PlaylistIntent::Pause),
            Err(PlaybackRefusal::PlaylistNotOnAir)
        );
        assert_eq!(
            resolve(&armed, PlaylistIntent::Jump { entry: 2 }),
            Err(PlaybackRefusal::PlaylistAlreadyActive)
        );
        let finished = playlist_status(
            PlaylistLoopMode::Off,
            PlaylistRunState::Finished { last: Some(4) },
        );
        assert_eq!(
            resolve(&finished, PlaylistIntent::Start { from: Some(2) }),
            Ok(PlaylistIntent::Start { from: Some(2) })
        );
        assert_eq!(
            resolve(&finished, PlaylistIntent::Stop),
            Err(PlaybackRefusal::PlaylistNotOnAir)
        );

        let set = PlaylistIntent::Set {
            loop_mode: PlaylistLoopMode::Off,
            entries: vec![playlist_entry(1, 1, 25, true)],
        };
        assert_eq!(resolve(&stopped, set.clone()), Ok(set.clone()));
        assert_eq!(
            resolve(&first_playing, set.clone()),
            Err(PlaybackRefusal::PlaylistRunning)
        );
        assert_eq!(
            resolve(&armed, set.clone()),
            Err(PlaybackRefusal::PlaylistRunning)
        );
        assert_eq!(
            resolve(&paused_list, set.clone()),
            Err(PlaybackRefusal::PlaylistRunning)
        );
        let mut locked = base_view();
        locked.edit_locks.project = true;
        assert_eq!(
            gate.resolve_playlist(
                PlaybackContext::from_view(&locked).with_playlist(&stopped),
                set
            ),
            Err(PlaybackRefusal::ProjectLocked)
        );
        let denied = PlaybackGate::new(StudioConnectionStatus::Ready, true, false, true);
        assert_eq!(
            denied.resolve_playlist(
                PlaybackContext::from_view(&view).with_playlist(&stopped),
                PlaylistIntent::Start { from: None }
            ),
            Err(PlaybackRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::Transition
            )))
        );
    }

    #[test]
    fn playlist_edit_actions_produce_ordered_set_intents() {
        let stopped = playlist_status(PlaylistLoopMode::Off, PlaylistRunState::Stopped);
        let ids = |intent: Result<PlaylistIntent, PlaybackRefusal>| match intent.unwrap() {
            PlaylistIntent::Set { entries, .. } => {
                entries.iter().map(|entry| entry.id).collect::<Vec<_>>()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(ids(PlaylistEdit::MoveUp(2).apply(&stopped)), [2, 1, 3, 4]);
        assert_eq!(ids(PlaylistEdit::MoveDown(2).apply(&stopped)), [1, 3, 2, 4]);
        assert_eq!(ids(PlaylistEdit::Remove(3).apply(&stopped)), [1, 2, 4]);
        assert_eq!(
            PlaylistEdit::MoveUp(1).apply(&stopped),
            Err(PlaybackRefusal::PlaylistFirst)
        );
        assert_eq!(
            PlaylistEdit::MoveDown(4).apply(&stopped),
            Err(PlaybackRefusal::PlaylistLast)
        );
        assert_eq!(
            PlaylistEdit::Remove(9).apply(&stopped),
            Err(PlaybackRefusal::PlaylistUnknownEntry(9))
        );
        let Ok(PlaylistIntent::Set { entries, loop_mode }) =
            PlaylistEdit::ToggleEnabled(3).apply(&stopped)
        else {
            panic!("toggle")
        };
        assert!(entries[2].enabled);
        assert_eq!(loop_mode, PlaylistLoopMode::Off);
        assert!(matches!(
            PlaylistEdit::Loop(PlaylistLoopMode::All).apply(&stopped),
            Ok(PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::All,
                ..
            })
        ));
        assert_eq!(
            PlaylistEdit::Loop(PlaylistLoopMode::Off).apply(&stopped),
            Err(PlaybackRefusal::Session(Refusal::StateDisallows))
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one ordering and coalescing trace
    fn coalescing_preserves_order_and_only_collapses_duplicate_window_reads() {
        let view = base_view();
        let gate = available_gate();
        let media = media_map(input(1), true);
        let lists = media_list_map(input(4));
        let stopped = playlist_status(PlaylistLoopMode::Off, PlaylistRunState::Stopped);
        let context = PlaybackContext::from_view(&view)
            .with_media(&media)
            .with_media_lists(&lists)
            .with_playlist(&stopped);
        assert_eq!(
            PlaybackIntent::from(MediaIntent::new(input(1), MediaAction::Play)).permission(),
            Some(ControlPermission::Transition)
        );
        assert_eq!(
            PlaybackIntent::from(MediaIntent::new(
                input(1),
                MediaAction::EndAction(MediaEndAction::Hold)
            ))
            .permission(),
            Some(ControlPermission::EditProject)
        );
        assert_eq!(
            PlaybackIntent::from(PageIntent::new(input(2), PagedNavigation::Next)).permission(),
            Some(ControlPermission::Transition)
        );
        assert_eq!(
            PlaybackIntent::from(SlideshowWindowIntent::page(input(3), 0)).permission(),
            None
        );
        assert_eq!(
            PlaybackIntent::from(PlaylistIntent::Set {
                loop_mode: PlaylistLoopMode::Off,
                entries: Vec::new(),
            })
            .permission(),
            Some(ControlPermission::EditProject)
        );
        let intents = [
            PlaybackIntent::Media(MediaIntent::new(
                input(1),
                MediaAction::Seek(MediaSeekTarget::Frame(40)),
            )),
            PlaybackIntent::Media(MediaIntent::new(
                input(1),
                MediaAction::Seek(MediaSeekTarget::Frame(41)),
            )),
            PlaybackIntent::Page(PageIntent::new(input(2), PagedNavigation::Next)),
            PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 0)),
            PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 0)),
            PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 1)),
            PlaybackIntent::MediaList(MediaListIntent::new(
                input(4),
                MediaListOperation::Navigate(MediaListNavigation::Next),
            )),
            PlaybackIntent::Playlist(PlaylistIntent::Start { from: None }),
        ];
        for intent in &intents {
            assert_eq!(intent.is_ordered(), intent.is_command());
        }
        let mut tail = PlaybackIntent::Media(MediaIntent::new(input(1), MediaAction::Play));
        assert!(!coalesce_adjacent(
            &mut tail,
            &PlaybackIntent::Media(MediaIntent::new(input(1), MediaAction::Play))
        ));
        let mut window = PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 0));
        assert!(coalesce_adjacent(
            &mut window,
            &PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 0))
        ));
        assert!(!coalesce_adjacent(
            &mut window,
            &PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 1))
        ));
        assert!(!coalesce_adjacent(
            &mut window,
            &PlaybackIntent::Page(PageIntent::new(input(2), PagedNavigation::Next))
        ));

        let mut queue = PendingQueue::new(7);
        let mut resolved = Vec::new();
        for intent in intents {
            resolved.push(gate.resolve(context, intent).unwrap());
        }
        for intent in resolved {
            assert_eq!(queue.push_with(intent, coalesce_adjacent), Ok(()));
        }
        let queued: Vec<_> = queue.iter().cloned().collect();
        assert_eq!(queued.len(), 7);
        assert_eq!(
            queued
                .iter()
                .filter(|intent| matches!(intent, PlaybackIntent::SlideshowWindow(_)))
                .count(),
            2
        );
        let mut payloads = Vec::new();
        let mut windows = Vec::new();
        for intent in queue.drain() {
            match intent {
                PlaybackIntent::SlideshowWindow(window) => windows.push(window),
                intent => payloads.push(intent.command_payload(Some(&view)).unwrap()),
            }
        }
        assert_eq!(
            windows,
            [
                SlideshowWindowIntent::page(input(3), 0),
                SlideshowWindowIntent::page(input(3), 1),
            ]
        );
        assert_eq!(
            payloads,
            [
                CommandPayload::Media {
                    input: WireInputId::from_domain(input(1)),
                    operation: MediaOperation::Seek(MediaSeekTarget::Frame(40)),
                },
                CommandPayload::Media {
                    input: WireInputId::from_domain(input(1)),
                    operation: MediaOperation::Seek(MediaSeekTarget::Frame(41)),
                },
                CommandPayload::PageNavigate {
                    input: WireInputId::from_domain(input(2)),
                    navigation: PagedNavigation::Next,
                },
                CommandPayload::MediaList {
                    input: WireInputId::from_domain(input(4)),
                    operation: MediaListOperation::Navigate(MediaListNavigation::Next),
                },
                CommandPayload::PlaylistControl {
                    operation: PlaylistOperation::Start {
                        at: PlaylistStart::Now,
                        from: None,
                    },
                },
            ]
        );

        let mut ordered = PendingQueue::new(2);
        assert_eq!(
            ordered.push(PlaybackIntent::Media(MediaIntent::new(
                input(1),
                MediaAction::Play
            ))),
            Ok(())
        );
        assert_eq!(
            ordered.push(PlaybackIntent::Media(MediaIntent::new(
                input(1),
                MediaAction::Pause
            ))),
            Ok(())
        );
        assert!(
            ordered
                .push(PlaybackIntent::Media(MediaIntent::new(
                    input(1),
                    MediaAction::Stop
                )))
                .is_err()
        );
        let mut full = PendingQueue::new(1);
        assert_eq!(
            full.push_with(
                PlaybackIntent::from(SlideshowWindowIntent::page(input(3), 0)),
                coalesce_adjacent
            ),
            Ok(())
        );
        assert_eq!(
            full.push_with(
                PlaybackIntent::from(SlideshowWindowIntent::page(input(3), 0)),
                coalesce_adjacent
            ),
            Ok(())
        );
        assert!(
            full.push_with(
                PlaybackIntent::from(SlideshowWindowIntent::page(input(3), 1)),
                coalesce_adjacent
            )
            .is_err()
        );
        assert_eq!(full.len(), 1);

        let run = || {
            let mut queue = PendingQueue::new(4);
            let mut out = Vec::new();
            for intent in [
                PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 0)),
                PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 0)),
                PlaybackIntent::SlideshowWindow(SlideshowWindowIntent::page(input(3), 1)),
                PlaybackIntent::Media(MediaIntent::new(input(1), MediaAction::Play)),
                PlaybackIntent::Media(MediaIntent::new(input(1), MediaAction::Pause)),
            ] {
                let resolved = gate.resolve(context, intent).unwrap();
                queue.push_with(resolved, coalesce_adjacent).unwrap();
            }
            for intent in queue.drain() {
                out.push(match intent {
                    PlaybackIntent::SlideshowWindow(window) => format!("window:{window:?}"),
                    intent => format!("{:?}", intent.command_payload(Some(&view)).unwrap()),
                });
            }
            out
        };
        assert_eq!(run(), run());
    }
    #[test]
    fn media_blocks_follow_transition_permission_and_locks() {
        let view = base_view();
        let status = MediaStatus {
            input: WireInputId::from_domain(input(1)),
            settings: MediaSettingsStatus::default(),
            transport: MediaTransportStatus {
                available: true,
                ..MediaTransportStatus::default()
            },
        };
        let disconnected =
            PlaybackGate::new(StudioConnectionStatus::Disconnected, false, false, false);
        assert_eq!(
            media_transport_block(disconnected, &status),
            Some(Msg::ReasonNoConnection.en())
        );
        assert_eq!(
            media_settings_block(disconnected, Some(&view), input(1)),
            Some(Msg::ReasonNoConnection.en())
        );
        let ready = available_gate();
        assert_eq!(media_transport_block(ready, &status), None);
        assert_eq!(media_settings_block(ready, Some(&view), input(1)), None);
        assert_eq!(media_settings_block(ready, None, input(1)), None);
        let unavailable = MediaStatus {
            input: status.input,
            settings: MediaSettingsStatus::default(),
            transport: MediaTransportStatus {
                available: false,
                ..MediaTransportStatus::default()
            },
        };
        assert_eq!(
            media_transport_block(ready, &unavailable),
            Some(PlaybackRefusal::MediaUnavailable.english())
        );
        let mut project_locked = base_view();
        project_locked.edit_locks.project = true;
        assert_eq!(
            media_settings_block(ready, Some(&project_locked), input(1)),
            Some(Msg::ReasonProjectLocked.en())
        );
        let mut input_locked = base_view();
        input_locked.edit_locks.inputs.push(input(1));
        assert_eq!(
            media_settings_block(ready, Some(&input_locked), input(1)),
            Some(Msg::ReasonInputLocked.en())
        );
    }

    #[test]
    fn playlist_blocks_follow_session_and_run_state() {
        let view = base_view();
        let stopped = playlist_status(PlaylistLoopMode::Off, PlaylistRunState::Stopped);
        assert_eq!(playback_control_block(available_gate()), None);
        assert_eq!(
            playlist_edit_block(available_gate(), Some(&view), Some(&stopped)),
            None
        );
        let playing_playlist = playlist_status(PlaylistLoopMode::Off, playing(1, 0));
        assert_eq!(
            playlist_edit_block(available_gate(), Some(&view), Some(&playing_playlist)),
            Some(Msg::PlaylistReasonRunning.en())
        );
        assert_eq!(
            playlist_edit_block(available_gate(), Some(&view), None),
            Some(Msg::PlaylistWaiting.en())
        );
        let viewer = PlaybackGate::new(StudioConnectionStatus::Ready, true, false, false);
        assert_eq!(
            playback_control_block(viewer),
            Some(Msg::ReasonNoTransition.en())
        );
        assert_eq!(
            playlist_edit_block(viewer, Some(&view), Some(&stopped)),
            Some(Msg::ReasonNoEditProject.en())
        );
        let connecting = PlaybackGate::new(StudioConnectionStatus::Connecting, false, true, true);
        assert!(playback_control_block(connecting).is_some());
        assert!(playlist_edit_block(connecting, Some(&view), Some(&stopped)).is_some());
    }
}
