//! Pure title data-binding, scoreboard, crawl, exposure and preview workflow
//! state.
//!
//! This module owns the toolkit-free title workflow intents/actions that are
//! not already owned by [`crate::title_editor`] (field drafts, preview and
//! take/off-air) or [`crate::title_animation`] (animation drafts and exact
//! preview pacing): raw title data rows, data-binding preview staging and
//! commits, per-title row cursors, scoreboard state/init/actions, crawl
//! state/texts/documents, browser field exposure, exact title preview
//! requests, and title animation command payloads. It never reads a window,
//! draws a widget or dispatches a command. Callers reduce one
//! [`ClientView`] plus optional [`TitleState`] observations, resolve an
//! accepted [`TitleIntent`] against the shared switching session gates, and
//! convert it into its exact protocol command or request.
//!
//! Session gating reuses [`ControlGate`], [`ControlPermission`], [`Refusal`],
//! [`SessionPermissions`] and [`StudioConnectionStatus`] from
//! [`crate::switching`]. Every mutating title/data/scoreboard/crawl/exposure,
//! title animation and exact preview intent requires `edit_project`. Status
//! reads (`TitlePreviewState`, scoreboard state, crawl state and a row
//! cursor's `Status` operation) need a ready connection and synchronized
//! view only, matching the server's `view_status` read gate.
//!
//! Commands stay ordered in the worker queue. Exact title preview requests are
//! not commands: they are lossy and latest-wins, so adjacent
//! [`TitleIntent::TitlePreview`] values replace the queued tail. A newer
//! preview request supersedes an unresolved one; its stale answer is ignored
//! by [`TitleState::complete_preview`]. Status reads are tracked per request
//! kind so a caller can show pending state, ignore mismatched answers and
//! cancel/abandon a lost request.

use std::collections::BTreeMap;

use fm_animation::MAX_PHASE_FRAMES;
use fm_protocol::{
    CURRENT_PROTOCOL_VERSION, CommandPayload, CrawlOperation, CrawlStateRequest,
    CrawlStateResponse, MAX_FIELD_VALUE_BYTES, MAX_TITLE_CONTENT_BYTES, MAX_TITLE_FIELDS,
    MAX_TITLE_PREVIEW_HEIGHT, MAX_TITLE_PREVIEW_WIDTH, MAX_TITLE_TEXT_CHARS, ScoreboardEntry,
    ScoreboardOperation, ScoreboardPreset, ScoreboardStateRequest, ScoreboardStateResponse,
    TitleAirRequirement, TitleFieldValue, TitlePreviewOperation, TitlePreviewPolicy,
    TitlePreviewRequest, TitlePreviewSample, TitlePreviewStateRequest, TitlePreviewStateResponse,
    TitleRowCursorNavigation, TitleRowCursorOperation, TitleRowCursorRequest,
    TitleRowCursorResponse, TitleRowValue, WireInputId, WireTitleFieldId,
};
use fm_types::InputId;

use crate::i18n::{Locale, Msg};
use crate::switching::{
    ControlGate, ControlPermission, Refusal, SessionPermissions, StudioConnectionStatus,
};
use crate::title_editor::FieldType;
use crate::{ClientView, ProjectState, TitleStatus};

/// Most raw field values one title data row carries.
pub const MAX_TITLE_ROW_VALUES: usize = fm_protocol::MAX_TITLE_ROW_VALUES;
/// Longest raw row field name, in UTF-8 bytes.
pub const MAX_TITLE_ROW_FIELD_BYTES: usize = fm_protocol::MAX_TITLE_ROW_FIELD_BYTES;
/// Longest raw row field value, in UTF-8 bytes.
pub const MAX_TITLE_ROW_VALUE_BYTES: usize = fm_protocol::MAX_TITLE_ROW_VALUE_BYTES;
/// Largest encoded title data row, in bytes.
pub const MAX_TITLE_ROW_BYTES: usize = fm_protocol::MAX_TITLE_ROW_BYTES;
/// Most rows a title row cursor may load.
pub const MAX_TITLE_ROW_CURSOR_ROWS: usize = fm_protocol::MAX_TITLE_ROW_CURSOR_ROWS;
/// Largest encoded row list of one title row cursor, in bytes.
pub const MAX_TITLE_ROW_CURSOR_BYTES: usize = fm_protocol::MAX_TITLE_ROW_CURSOR_BYTES;
/// Most external scoreboard entries one action batch may carry.
pub const MAX_SCOREBOARD_ENTRIES: usize = 64;
/// Longest scoreboard external action key, in UTF-8 bytes.
pub const MAX_SCOREBOARD_KEY_BYTES: usize = 128;
/// Longest scoreboard external action value, in UTF-8 bytes.
pub const MAX_SCOREBOARD_VALUE_BYTES: usize = 512;
/// Longest scoreboard team name, abbreviation, player or roster text, in
/// Unicode scalar values.
pub const MAX_SCOREBOARD_TEXT_CHARS: usize = 64;
/// Most texts one crawl may carry.
pub const MAX_CRAWL_TEXTS: usize = 256;
/// Longest crawl item text, in Unicode scalar values.
pub const MAX_CRAWL_TEXT_CHARS: usize = 512;
/// Largest canonical crawl document, in bytes.
pub const MAX_CRAWL_DOCUMENT_BYTES: usize = 256 * 1024;
/// Longest wire request identifier, matching the protocol codec.
pub const MAX_REQUEST_ID_BYTES: usize = 128;
/// Most superseded exact-preview identifiers retained to classify late
/// answers.
pub const MAX_SUPERSEDED_PREVIEWS: usize = 32;

const CRAWL_HEADER: &str = "freemix-crawl 1";
const CRAWL_CONFIG_PREFIXES: [&str; 13] = [
    "mode ",
    "bounds ",
    "speed ",
    "frame_rate ",
    "start_frame ",
    "separator ",
    "gap ",
    "font ",
    "fill ",
    "background ",
    "opacity ",
    "alignment ",
    "items ",
];

/// Session gates for title workflow controls.
///
/// Mutating title/data-binding, scoreboard, crawl, exposure, animation and
/// exact preview intents require `edit_project`; status reads need a ready
/// connection and synchronized view only (the server's `view_status` read
/// gate). Title commands do not depend on a manual or timed transition in
/// flight, so those switching gates are not represented here.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TitleGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub permissions: SessionPermissions,
}

impl TitleGate {
    /// Builds the gate from the connection, synchronized-view flag and the
    /// session permissions.
    #[must_use]
    pub const fn new(
        connection_status: StudioConnectionStatus,
        has_view: bool,
        permissions: SessionPermissions,
    ) -> Self {
        Self {
            connection_status,
            has_view,
            permissions,
        }
    }

    /// Builds the gate from the shared switching control gate, discarding
    /// transition in-flight state that title commands do not depend on.
    #[must_use]
    pub const fn from_control(gate: ControlGate) -> Self {
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            permissions: gate.permissions,
        }
    }

    /// The shared switching gate this adapter represents; title controls
    /// ignore manual and timed transition in-flight state.
    #[must_use]
    pub const fn control_gate(self) -> ControlGate {
        ControlGate {
            connection: self.connection_status,
            has_view: self.has_view,
            permissions: self.permissions,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        }
    }

    /// The first connection or synchronized-view gate, in the order an
    /// operator fixes them.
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
    /// order an operator would fix them: connection, synchronized state, then
    /// the session grant. Title workflow controls use `edit_project`; the
    /// other permissions are treated as denied.
    #[must_use]
    pub const fn permission_refusal(self, permission: ControlPermission) -> Option<Refusal> {
        if let Some(refusal) = self.base_refusal() {
            return Some(refusal);
        }
        if self.permissions.allows(permission) {
            None
        } else {
            Some(Refusal::PermissionDenied(permission))
        }
    }

    /// The first session gate that refuses `intent`: status reads need a
    /// ready, synchronized view; every other intent needs `edit_project`.
    #[must_use]
    pub fn intent_refusal(self, intent: &TitleIntent) -> Option<Refusal> {
        match intent.permission() {
            Some(permission) => self.permission_refusal(permission),
            None => self.base_refusal(),
        }
    }

    /// The title workflow controls currently available.
    #[must_use]
    pub const fn availability(self) -> TitleAvailability {
        let status_reads = self.base_refusal().is_none();
        let edits = self
            .permission_refusal(ControlPermission::EditProject)
            .is_none();
        TitleAvailability {
            status_reads,
            edits,
        }
    }

    /// Resolves one title intent against the session gates, the replicated
    /// input roster and structural protocol bounds, returning the exact intent
    /// to send or the first refusal.
    ///
    /// # Errors
    ///
    /// Returns the session, permission, unknown-title, air-state or payload
    /// validation refusal that blocks the intent.
    pub fn resolve(
        self,
        view: Option<&ClientView>,
        intent: TitleIntent,
    ) -> Result<TitleIntent, TitleRefusal> {
        if let Some(refusal) = self.intent_refusal(&intent) {
            return Err(TitleRefusal::Session(refusal));
        }
        let view = view.ok_or(TitleRefusal::Session(Refusal::NotSynchronized))?;
        validate_intent(view, &intent)?;
        Ok(intent)
    }

    /// Resolves one title intent against the session gates, the replicated
    /// view, structural bounds and the observed [`TitleState`] (pending
    /// requests/commands, stale revisions, staged preview state, cursor
    /// selection, scoreboard/crawl presence and observed title fields).
    ///
    /// # Errors
    ///
    /// Returns the same refusals as [`Self::resolve`] plus pending, stale,
    /// missing-preview/cursor/scoreboard/crawl or unknown-field refusals.
    pub fn resolve_with_state(
        self,
        view: Option<&ClientView>,
        state: &TitleState,
        intent: TitleIntent,
    ) -> Result<TitleIntent, TitleRefusal> {
        if let Some(refusal) = self.intent_refusal(&intent) {
            return Err(TitleRefusal::Session(refusal));
        }
        let view = view.ok_or(TitleRefusal::Session(Refusal::NotSynchronized))?;
        validate_intent(view, &intent)?;
        state.validate_against_state(view, &intent)?;
        Ok(intent)
    }
}

/// The title workflow controls currently available.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TitleAvailability {
    /// Ready connection, synchronized view and view-status read access.
    pub status_reads: bool,
    /// Ready connection, synchronized view and `edit_project` permission.
    pub edits: bool,
}

/// Why a title workflow control or intent is unavailable.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleRefusal {
    /// Connection, synchronization or permission gate from the shared
    /// switching gate.
    Session(Refusal),
    /// The input is not in the replicated title/input roster.
    UnknownTitle(InputId),
    /// The title is on air while the command requires it off air.
    OnAir,
    /// The title is off air while the command requires it on air.
    OffAir,
    /// A workflow command for this title is still pending.
    Pending,
    /// A status read of this kind is already awaiting an answer.
    ReadPending(TitleRequestKind),
    /// The request identifier is empty, too long or not ASCII graphic.
    InvalidRequestId,
    /// The intent is not a protocol command (a status read or exact preview).
    NotACommand,
    /// The intent is not a status request.
    NotARequest,
    /// The payload is not one of the title animation commands.
    InvalidAnimationPayload,
    /// The raw title data row is invalid.
    InvalidRow(TitleRowError),
    /// The title row cursor operation is invalid.
    InvalidCursor(TitleCursorError),
    /// The title data-binding preview request is invalid.
    InvalidPreview(TitlePreviewError),
    /// The scoreboard initialisation texts are invalid.
    InvalidScoreboardInit(ScoreboardInitError),
    /// The scoreboard external action entries are invalid.
    InvalidScoreboardEntry(ScoreboardEntryError),
    /// The crawl operation is invalid.
    InvalidCrawl(CrawlValidationError),
    /// The title field does not exist on the observed title template.
    UnknownField(WireTitleFieldId),
    /// A data row names a field the observed title template does not have.
    UnknownRowField { index: usize },
    /// A preview draft names a field the observed title template does not
    /// have.
    UnknownPreviewField { index: usize },
    /// A preview draft field has the wrong type for the observed template.
    PreviewFieldTypeMismatch {
        index: usize,
        expected: FieldType,
        actual: FieldType,
    },
    /// No staged data-binding preview exists to commit.
    NotStaged,
    /// The staged preview was computed against an older preview revision.
    StalePreview { staged: u64, live: u64 },
    /// The title field revision moved past the provided base revision.
    StaleTitleRevision { expected: u64, provided: u64 },
    /// The title animation revision moved past the payload's base revision.
    StaleAnimationRevision { expected: u64, provided: u64 },
    /// The scoreboard revision moved past the provided expected revision.
    StaleScoreboardRevision { expected: u64, provided: u64 },
    /// The observed title has no scoreboard to act on.
    NoScoreboard,
    /// The observed title has no crawl to edit.
    NoCrawl,
    /// The title row cursor has no loaded rows.
    NoCursorRows,
    /// The title row cursor has no selected row.
    NoCursorSelection,
    /// An explicit cursor index is outside the loaded rows.
    CursorIndexOutOfRange { index: u32, rows: u32 },
}

impl TitleRefusal {
    /// The typed message key for this refusal.
    #[must_use]
    pub const fn message(self) -> Msg {
        match self {
            Self::Session(refusal) => refusal.message(),
            Self::UnknownTitle(_) => Msg::TitleRejUnknownTitle,
            Self::OnAir => Msg::TitleBlockedOnAir,
            Self::OffAir => Msg::TitleBlockedOffAir,
            Self::Pending | Self::ReadPending(_) => Msg::TitleBlockedPending,
            Self::UnknownRowField { .. }
            | Self::UnknownField(_)
            | Self::UnknownPreviewField { .. } => Msg::TitleRejUnknownField,
            Self::PreviewFieldTypeMismatch { .. } => Msg::TitleRejTypeMismatch,
            Self::StalePreview { .. }
            | Self::StaleTitleRevision { .. }
            | Self::StaleAnimationRevision { .. }
            | Self::StaleScoreboardRevision { .. } => Msg::TitleBlockedStale,
            Self::InvalidRow(_) | Self::InvalidPreview(_) => Msg::TitleRejInvalidFields,
            Self::InvalidRequestId
            | Self::NotACommand
            | Self::NotARequest
            | Self::InvalidAnimationPayload
            | Self::InvalidCursor(_)
            | Self::InvalidScoreboardInit(_)
            | Self::InvalidScoreboardEntry(_)
            | Self::InvalidCrawl(_)
            | Self::NotStaged
            | Self::NoScoreboard
            | Self::NoCrawl
            | Self::NoCursorRows
            | Self::NoCursorSelection
            | Self::CursorIndexOutOfRange { .. } => Msg::ReasonStateDisallows,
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

impl From<Refusal> for TitleRefusal {
    fn from(refusal: Refusal) -> Self {
        Self::Session(refusal)
    }
}

impl core::fmt::Display for TitleRefusal {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str((*self).english())
    }
}

impl std::error::Error for TitleRefusal {}

/// Why a plain title data row (or one loaded cursor row) is invalid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleRowError {
    /// The row has no field values.
    Empty,
    /// The row has more than [`MAX_TITLE_ROW_VALUES`] field values.
    TooManyValues { count: usize, maximum: usize },
    /// A field name is empty.
    EmptyField { index: usize },
    /// A field name exceeds [`MAX_TITLE_ROW_FIELD_BYTES`].
    FieldTooLong {
        index: usize,
        bytes: usize,
        maximum: usize,
    },
    /// A field name contains a control character.
    FieldControlCharacter { index: usize },
    /// A field value exceeds [`MAX_TITLE_ROW_VALUE_BYTES`].
    ValueTooLong {
        index: usize,
        bytes: usize,
        maximum: usize,
    },
    /// A field value contains a NUL character.
    ValueControlCharacter { index: usize },
    /// The same field name appears twice.
    DuplicateField { index: usize },
    /// The encoded row exceeds [`MAX_TITLE_ROW_BYTES`].
    EncodedTooLarge { bytes: usize, maximum: usize },
}

/// Why a title row cursor operation is invalid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitleCursorError {
    /// A cursor load carried no rows.
    EmptyRows,
    /// A cursor load carried more than [`MAX_TITLE_ROW_CURSOR_ROWS`] rows.
    TooManyRows { count: usize, maximum: usize },
    /// One loaded cursor row has no field values.
    EmptyRow { index: usize },
    /// One loaded cursor row is invalid.
    Row { index: usize, error: TitleRowError },
    /// The encoded cursor row list exceeds [`MAX_TITLE_ROW_CURSOR_BYTES`].
    EncodedTooLarge { bytes: usize, maximum: usize },
    /// `SelectWhere` names an empty key.
    EmptySelectKey,
    /// `SelectWhere` names a key longer than [`MAX_TITLE_ROW_FIELD_BYTES`].
    SelectKeyTooLong { bytes: usize, maximum: usize },
    /// `SelectWhere` names a key with a control character.
    SelectKeyControlCharacter,
    /// `SelectWhere` names a value longer than [`MAX_TITLE_ROW_VALUE_BYTES`].
    SelectValueTooLong { bytes: usize, maximum: usize },
    /// `SelectWhere` names a value with a NUL character.
    SelectValueControlCharacter,
}

/// Why an exact title preview request is invalid before it goes on the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitlePreviewError {
    /// The request names a different protocol version.
    ProtocolMismatch,
    /// The request identifier is empty, too long or not ASCII graphic.
    InvalidRequestId,
    /// The requested width is outside `1..=MAX_TITLE_PREVIEW_WIDTH`.
    WidthOutOfRange { width: u16, maximum: u16 },
    /// The requested height is outside `1..=MAX_TITLE_PREVIEW_HEIGHT`.
    HeightOutOfRange { height: u16, maximum: u16 },
    /// An In/Out sample frame exceeds the animation phase bound.
    FrameOutOfRange { frame: u32, maximum: u32 },
    /// Too many draft field updates.
    TooManyFields { count: usize, maximum: usize },
    /// Draft field updates are not strictly ascending by field id.
    FieldNotAscending { index: usize },
    /// A text draft is longer than the protocol text bound.
    TextTooLong {
        index: usize,
        chars: usize,
        maximum: usize,
    },
    /// An image draft names an empty asset.
    EmptyImageAsset { index: usize },
    /// The drafted fields exceed the title content byte budget.
    ContentTooLarge { bytes: usize, maximum: usize },
}

/// One scoreboard initialisation text field.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScoreboardTeamField {
    HomeName,
    HomeAbbreviation,
    AwayName,
    AwayAbbreviation,
}

/// Why scoreboard initialisation texts are invalid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScoreboardInitError {
    /// A team text exceeds [`MAX_SCOREBOARD_TEXT_CHARS`].
    TextTooLong {
        field: ScoreboardTeamField,
        chars: usize,
        maximum: usize,
    },
    /// A team text contains a control character.
    ControlCharacter { field: ScoreboardTeamField },
}

/// Why external scoreboard action entries are invalid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScoreboardEntryError {
    /// The entry batch exceeds [`MAX_SCOREBOARD_ENTRIES`].
    TooManyEntries { count: usize, maximum: usize },
    /// An entry key is empty.
    EmptyKey { index: usize },
    /// An entry key exceeds [`MAX_SCOREBOARD_KEY_BYTES`].
    KeyTooLong {
        index: usize,
        bytes: usize,
        maximum: usize,
    },
    /// An entry key contains a control character.
    KeyControlCharacter { index: usize },
    /// An entry value exceeds [`MAX_SCOREBOARD_VALUE_BYTES`].
    ValueTooLong {
        index: usize,
        bytes: usize,
        maximum: usize,
    },
    /// An entry value contains a control character.
    ValueControlCharacter { index: usize },
    /// A textual scoreboard action value exceeds
    /// [`MAX_SCOREBOARD_TEXT_CHARS`].
    ValueTextTooLong {
        index: usize,
        chars: usize,
        maximum: usize,
    },
    /// The key is not one of the scoreboard's external action keys.
    UnknownKey { index: usize },
    /// The value does not parse for the key's action.
    InvalidValue { index: usize },
    /// The encoded entry list exceeds the protocol field-value bound.
    EncodedTooLarge { bytes: usize, maximum: usize },
}

/// Why a crawl text/document update is invalid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrawlValidationError {
    /// `SetCrawlTexts` carried no texts.
    EmptyTexts,
    /// The crawl carries more than [`MAX_CRAWL_TEXTS`] items.
    TooManyTexts { count: usize, maximum: usize },
    /// An item text is blank.
    BlankText { index: usize },
    /// An item text exceeds [`MAX_CRAWL_TEXT_CHARS`].
    TextTooLong {
        index: usize,
        chars: usize,
        maximum: usize,
    },
    /// An item text contains a control character.
    TextControlCharacter { index: usize },
    /// The encoded text list exceeds the protocol field-value bound.
    TextsTooLarge { bytes: usize, maximum: usize },
    /// The crawl document is empty.
    EmptyDocument,
    /// The crawl document exceeds [`MAX_CRAWL_DOCUMENT_BYTES`].
    DocumentTooLarge { bytes: usize, maximum: usize },
    /// The crawl document does not start with `freemix-crawl 1`.
    InvalidDocumentHeader,
    /// The crawl document's canonical line structure is malformed.
    InvalidDocument,
}

/// One of the four title status read kinds.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum TitleRequestKind {
    TitlePreviewState,
    TitleRowCursor,
    ScoreboardState,
    CrawlState,
}

/// One mutating title workflow command kind.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum TitleCommandKind {
    SetTitleRow,
    StageTitlePreview,
    CommitTitlePreview,
    DiscardTitlePreview,
    InitScoreboard,
    ScoreboardAction,
    SetCrawlTexts,
    SetCrawlDocument,
    SetTitleFieldExposure,
    TitleAnimation,
}

/// A toolkit-free title workflow intent or action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TitleIntent {
    /// Maps one raw data row onto a title's template fields at a base
    /// revision (Protocol 2.165).
    SetTitleRow {
        input: InputId,
        base_revision: u64,
        require: TitleAirRequirement,
        values: Vec<TitleRowValue>,
        keep_live: bool,
    },
    /// Reads one title's data-binding preview state (Protocol 2.175).
    RequestTitlePreviewState { input: InputId },
    /// Stages one raw data row as a title data-binding preview (Protocol
    /// 2.175).
    StageTitlePreview {
        input: InputId,
        values: Vec<TitleRowValue>,
        policy: TitlePreviewPolicy,
    },
    /// Commits a staged data-binding preview into the live fields (Protocol
    /// 2.175).
    CommitTitlePreview {
        input: InputId,
        base_revision: u64,
        require: TitleAirRequirement,
    },
    /// Discards a staged data-binding preview (Protocol 2.175).
    DiscardTitlePreview { input: InputId },
    /// Operates one title's data-row cursor (Protocol 2.183).
    TitleRowCursor {
        input: InputId,
        operation: TitleRowCursorOperation,
    },
    /// Reads one title's scoreboard state (Protocol 2.176).
    RequestScoreboardState { input: InputId },
    /// Initialises a title's scoreboard from a sport preset (Protocol 2.176).
    InitScoreboard {
        input: InputId,
        preset: ScoreboardPreset,
        home_name: String,
        home_abbreviation: String,
        away_name: String,
        away_abbreviation: String,
    },
    /// Applies external scoreboard actions at a revision (Protocol 2.176).
    ScoreboardAction {
        input: InputId,
        expected_revision: u64,
        entries: Vec<ScoreboardEntry>,
    },
    /// Reads one title's crawl state (Protocol 2.177).
    RequestCrawlState { input: InputId },
    /// Replaces a title's crawl item texts (Protocol 2.177).
    SetCrawlTexts { input: InputId, texts: Vec<String> },
    /// Replaces a title's whole crawl from its canonical document (Protocol
    /// 2.181).
    SetCrawlDocument { input: InputId, document: String },
    /// Shows or hides one template field in the browser title editor
    /// (Protocol 2.90).
    SetTitleFieldExposure {
        input: InputId,
        field: WireTitleFieldId,
        exposed: bool,
    },
    /// Requests one exact title preview render. Not a command: the worker
    /// sends it as a `title_preview_request` (latest-wins), and it serves
    /// both field-draft and animation-draft previews.
    TitlePreview(TitlePreviewRequest),
    /// Sends one title animation command payload produced by the animation
    /// binding (`title_animation_set`, `title_animation_preset`,
    /// `title_animation_stretch` or `title_animation_user_preset`).
    TitleAnimation(CommandPayload),
}

impl TitleIntent {
    /// The title input this intent addresses, when it names one.
    #[must_use]
    pub fn input(&self) -> Option<InputId> {
        match self {
            Self::SetTitleRow { input, .. }
            | Self::RequestTitlePreviewState { input }
            | Self::StageTitlePreview { input, .. }
            | Self::CommitTitlePreview { input, .. }
            | Self::DiscardTitlePreview { input }
            | Self::TitleRowCursor { input, .. }
            | Self::RequestScoreboardState { input }
            | Self::InitScoreboard { input, .. }
            | Self::ScoreboardAction { input, .. }
            | Self::RequestCrawlState { input }
            | Self::SetCrawlTexts { input, .. }
            | Self::SetCrawlDocument { input, .. }
            | Self::SetTitleFieldExposure { input, .. } => Some(*input),
            Self::TitlePreview(request) => Some(request.input.to_domain()),
            Self::TitleAnimation(payload) => {
                title_animation_payload_parts(payload).map(|(input, _)| input)
            }
        }
    }

    /// The session permission this intent needs. `None` means a status read
    /// that needs only a ready, synchronized view (`view_status`).
    #[must_use]
    pub fn permission(&self) -> Option<ControlPermission> {
        match self {
            Self::RequestTitlePreviewState { .. }
            | Self::RequestScoreboardState { .. }
            | Self::RequestCrawlState { .. }
            | Self::TitleRowCursor {
                operation: TitleRowCursorOperation::Status,
                ..
            } => None,
            Self::SetTitleRow { .. }
            | Self::StageTitlePreview { .. }
            | Self::CommitTitlePreview { .. }
            | Self::DiscardTitlePreview { .. }
            | Self::TitleRowCursor { .. }
            | Self::InitScoreboard { .. }
            | Self::ScoreboardAction { .. }
            | Self::SetCrawlTexts { .. }
            | Self::SetCrawlDocument { .. }
            | Self::SetTitleFieldExposure { .. }
            | Self::TitlePreview(_)
            | Self::TitleAnimation(_) => Some(ControlPermission::EditProject),
        }
    }

    /// Whether this intent is ordered and must never be coalesced away with a
    /// neighbouring intent.
    #[must_use]
    pub const fn is_ordered(&self) -> bool {
        !self.is_replaceable()
    }

    /// Whether this intent is a replaceable latest-wins value (exact title
    /// preview requests only).
    #[must_use]
    pub const fn is_replaceable(&self) -> bool {
        matches!(self, Self::TitlePreview(_))
    }

    /// The status request kind this intent sends, if it is one.
    #[must_use]
    pub const fn request_kind(&self) -> Option<TitleRequestKind> {
        match self {
            Self::RequestTitlePreviewState { .. } => Some(TitleRequestKind::TitlePreviewState),
            Self::TitleRowCursor { .. } => Some(TitleRequestKind::TitleRowCursor),
            Self::RequestScoreboardState { .. } => Some(TitleRequestKind::ScoreboardState),
            Self::RequestCrawlState { .. } => Some(TitleRequestKind::CrawlState),
            _ => None,
        }
    }

    /// The mutating command kind this intent carries, if it is a command.
    /// Row cursor operations and exact previews are protocol requests rather
    /// than commands.
    #[must_use]
    pub const fn command_kind(&self) -> Option<TitleCommandKind> {
        match self {
            Self::SetTitleRow { .. } => Some(TitleCommandKind::SetTitleRow),
            Self::StageTitlePreview { .. } => Some(TitleCommandKind::StageTitlePreview),
            Self::CommitTitlePreview { .. } => Some(TitleCommandKind::CommitTitlePreview),
            Self::DiscardTitlePreview { .. } => Some(TitleCommandKind::DiscardTitlePreview),
            Self::InitScoreboard { .. } => Some(TitleCommandKind::InitScoreboard),
            Self::ScoreboardAction { .. } => Some(TitleCommandKind::ScoreboardAction),
            Self::SetCrawlTexts { .. } => Some(TitleCommandKind::SetCrawlTexts),
            Self::SetCrawlDocument { .. } => Some(TitleCommandKind::SetCrawlDocument),
            Self::SetTitleFieldExposure { .. } => Some(TitleCommandKind::SetTitleFieldExposure),
            Self::TitleAnimation(_) => Some(TitleCommandKind::TitleAnimation),
            Self::RequestTitlePreviewState { .. }
            | Self::TitleRowCursor { .. }
            | Self::RequestScoreboardState { .. }
            | Self::RequestCrawlState { .. }
            | Self::TitlePreview(_) => None,
        }
    }

    /// The protocol command payload for this accepted intent, validating it
    /// against `view` and the protocol bounds.
    ///
    /// # Errors
    ///
    /// Returns the session, unknown-title, air-state, invalid-field or
    /// not-a-command refusal that blocks payload resolution.
    pub fn command_payload(
        self,
        view: Option<&ClientView>,
    ) -> Result<CommandPayload, TitleRefusal> {
        if self.command_kind().is_none() {
            return Err(TitleRefusal::NotACommand);
        }
        let view = view.ok_or(TitleRefusal::Session(Refusal::NotSynchronized))?;
        validate_intent(view, &self)?;
        match self {
            Self::SetTitleRow {
                input,
                base_revision,
                require,
                values,
                keep_live,
            } => Ok(CommandPayload::SetTitleRow {
                input: WireInputId::from_domain(input),
                base_revision,
                require,
                values,
                keep_live,
            }),
            Self::StageTitlePreview {
                input,
                values,
                policy,
            } => Ok(CommandPayload::TitlePreview {
                input: WireInputId::from_domain(input),
                operation: TitlePreviewOperation::Stage { policy, values },
            }),
            Self::CommitTitlePreview {
                input,
                base_revision,
                require,
            } => Ok(CommandPayload::TitlePreview {
                input: WireInputId::from_domain(input),
                operation: TitlePreviewOperation::Commit {
                    base_revision,
                    require,
                },
            }),
            Self::DiscardTitlePreview { input } => Ok(CommandPayload::TitlePreview {
                input: WireInputId::from_domain(input),
                operation: TitlePreviewOperation::Discard,
            }),
            Self::InitScoreboard {
                input,
                preset,
                home_name,
                home_abbreviation,
                away_name,
                away_abbreviation,
            } => Ok(CommandPayload::Scoreboard {
                input: WireInputId::from_domain(input),
                operation: ScoreboardOperation::Init {
                    preset,
                    home_name,
                    home_abbreviation,
                    away_name,
                    away_abbreviation,
                },
            }),
            Self::ScoreboardAction {
                input,
                expected_revision,
                entries,
            } => Ok(CommandPayload::Scoreboard {
                input: WireInputId::from_domain(input),
                operation: ScoreboardOperation::Action {
                    expected_revision,
                    entries,
                },
            }),
            Self::SetCrawlTexts { input, texts } => Ok(CommandPayload::Crawl {
                input: WireInputId::from_domain(input),
                operation: CrawlOperation::SetTexts { texts },
            }),
            Self::SetCrawlDocument { input, document } => Ok(CommandPayload::Crawl {
                input: WireInputId::from_domain(input),
                operation: CrawlOperation::SetDocument { document },
            }),
            Self::SetTitleFieldExposure {
                input,
                field,
                exposed,
            } => Ok(CommandPayload::SetTitleFieldExposure {
                input: WireInputId::from_domain(input),
                field,
                exposed,
            }),
            Self::TitleAnimation(payload) => Ok(payload),
            Self::RequestTitlePreviewState { .. }
            | Self::TitleRowCursor { .. }
            | Self::RequestScoreboardState { .. }
            | Self::RequestCrawlState { .. }
            | Self::TitlePreview(_) => unreachable!("non-command intents returned above"),
        }
    }

    /// Builds the exact protocol status request for this intent, using
    /// `request_id` and validating it against `view`.
    ///
    /// # Errors
    ///
    /// Returns the session, unknown-title, air-state, invalid-request-id,
    /// invalid-cursor or not-a-request refusal that blocks the request.
    pub fn request_payload(
        self,
        request_id: impl Into<String>,
        view: Option<&ClientView>,
    ) -> Result<TitleRequest, TitleRefusal> {
        let request_id = request_id.into();
        if !request_id_is_valid(&request_id) {
            return Err(TitleRefusal::InvalidRequestId);
        }
        if self.request_kind().is_none() {
            return Err(TitleRefusal::NotARequest);
        }
        let view = view.ok_or(TitleRefusal::Session(Refusal::NotSynchronized))?;
        validate_intent(view, &self)?;
        match self {
            Self::RequestTitlePreviewState { input } => {
                Ok(TitleRequest::TitlePreviewState(TitlePreviewStateRequest {
                    protocol: CURRENT_PROTOCOL_VERSION,
                    request_id,
                    input: WireInputId::from_domain(input),
                }))
            }
            Self::TitleRowCursor { input, operation } => {
                Ok(TitleRequest::TitleRowCursor(TitleRowCursorRequest {
                    protocol: CURRENT_PROTOCOL_VERSION,
                    request_id,
                    input: WireInputId::from_domain(input),
                    operation,
                }))
            }
            Self::RequestScoreboardState { input } => {
                Ok(TitleRequest::ScoreboardState(ScoreboardStateRequest {
                    protocol: CURRENT_PROTOCOL_VERSION,
                    request_id,
                    input: WireInputId::from_domain(input),
                }))
            }
            Self::RequestCrawlState { input } => Ok(TitleRequest::CrawlState(CrawlStateRequest {
                protocol: CURRENT_PROTOCOL_VERSION,
                request_id,
                input: WireInputId::from_domain(input),
            })),
            _ => unreachable!("non-request intents returned above"),
        }
    }

    /// The exact preview request carried by [`Self::TitlePreview`], if any.
    #[must_use]
    pub const fn preview_request(&self) -> Option<&TitlePreviewRequest> {
        match self {
            Self::TitlePreview(request) => Some(request),
            _ => None,
        }
    }

    /// Consumes an exact [`Self::TitlePreview`] intent and validates its
    /// request bounds.
    ///
    /// # Errors
    ///
    /// Returns [`TitleRefusal::NotARequest`] for any other intent or
    /// [`TitleRefusal::InvalidPreview`] for an invalid preview request.
    pub fn into_preview_request(self) -> Result<TitlePreviewRequest, TitleRefusal> {
        let Self::TitlePreview(request) = self else {
            return Err(TitleRefusal::NotARequest);
        };
        validate_title_preview_request(&request).map_err(TitleRefusal::InvalidPreview)?;
        Ok(request)
    }
}

/// One exact protocol status request produced from a [`TitleIntent`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TitleRequest {
    TitlePreviewState(TitlePreviewStateRequest),
    TitleRowCursor(TitleRowCursorRequest),
    ScoreboardState(ScoreboardStateRequest),
    CrawlState(CrawlStateRequest),
}

impl TitleRequest {
    /// The status request kind.
    #[must_use]
    pub const fn kind(&self) -> TitleRequestKind {
        match self {
            Self::TitlePreviewState(_) => TitleRequestKind::TitlePreviewState,
            Self::TitleRowCursor(_) => TitleRequestKind::TitleRowCursor,
            Self::ScoreboardState(_) => TitleRequestKind::ScoreboardState,
            Self::CrawlState(_) => TitleRequestKind::CrawlState,
        }
    }

    /// The request identifier.
    #[must_use]
    pub fn request_id(&self) -> &str {
        match self {
            Self::TitlePreviewState(request) => &request.request_id,
            Self::TitleRowCursor(request) => &request.request_id,
            Self::ScoreboardState(request) => &request.request_id,
            Self::CrawlState(request) => &request.request_id,
        }
    }

    /// The title input the request addresses.
    #[must_use]
    pub fn input(&self) -> InputId {
        match self {
            Self::TitlePreviewState(request) => request.input.to_domain(),
            Self::TitleRowCursor(request) => request.input.to_domain(),
            Self::ScoreboardState(request) => request.input.to_domain(),
            Self::CrawlState(request) => request.input.to_domain(),
        }
    }
}

/// Coalesces an adjacent title workflow intent when it is a replaceable
/// value.
///
/// Exact [`TitleIntent::TitlePreview`] requests are lossy and latest-wins:
/// a newer request replaces a queued one, just as the worker's preview queue
/// does. Every command and status request stays ordered and is never merged
/// across a preview boundary.
#[must_use]
pub fn coalesce_adjacent(tail: &mut TitleIntent, incoming: &TitleIntent) -> bool {
    if tail.is_replaceable() && incoming.is_replaceable() {
        *tail = incoming.clone();
        true
    } else {
        false
    }
}

/// Whether `value` is a valid wire request identifier: non-empty, at most
/// [`MAX_REQUEST_ID_BYTES`] bytes and ASCII graphic.
#[must_use]
pub fn request_id_is_valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_REQUEST_ID_BYTES
        && value.bytes().all(|byte| byte.is_ascii_graphic())
}

/// Whether `input` is on air in `view`'s replicated desired state: on desired
/// Program, an endpoint of the desired manual transition, or the source of a
/// desired overlay that is shown or still fading.
#[must_use]
pub fn title_on_air(view: &ClientView, input: InputId) -> bool {
    let manual = match view.switcher.desired_manual_transition {
        crate::ManualTransitionStatus::Active(transition) => {
            transition.from == input || transition.to == input
        }
        crate::ManualTransitionStatus::Inactive => false,
    };
    view.switcher.desired.program == input
        || manual
        || view
            .desired_overlays
            .iter()
            .any(|overlay| overlay.source == Some(input) && (overlay.active || overlay.opacity > 0))
}

/// Validates one raw title data row against the wire bounds: non-empty,
/// bounded count, non-empty/bounded/control-free field names, bounded
/// non-NUL values, unique field names and the encoded byte bound.
///
/// # Errors
///
/// Returns the first [`TitleRowError`] the row breaks.
pub fn validate_title_row(values: &[TitleRowValue]) -> Result<(), TitleRowError> {
    if values.is_empty() {
        return Err(TitleRowError::Empty);
    }
    if values.len() > MAX_TITLE_ROW_VALUES {
        return Err(TitleRowError::TooManyValues {
            count: values.len(),
            maximum: MAX_TITLE_ROW_VALUES,
        });
    }
    let mut seen = std::collections::BTreeSet::new();
    for (index, value) in values.iter().enumerate() {
        if value.field.is_empty() {
            return Err(TitleRowError::EmptyField { index });
        }
        if value.field.len() > MAX_TITLE_ROW_FIELD_BYTES {
            return Err(TitleRowError::FieldTooLong {
                index,
                bytes: value.field.len(),
                maximum: MAX_TITLE_ROW_FIELD_BYTES,
            });
        }
        if value.field.chars().any(char::is_control) {
            return Err(TitleRowError::FieldControlCharacter { index });
        }
        if value.value.len() > MAX_TITLE_ROW_VALUE_BYTES {
            return Err(TitleRowError::ValueTooLong {
                index,
                bytes: value.value.len(),
                maximum: MAX_TITLE_ROW_VALUE_BYTES,
            });
        }
        if value.value.chars().any(|character| character == '\0') {
            return Err(TitleRowError::ValueControlCharacter { index });
        }
        if !seen.insert(value.field.as_str()) {
            return Err(TitleRowError::DuplicateField { index });
        }
    }
    let encoded = title_row_encoded_len(values);
    if encoded > MAX_TITLE_ROW_BYTES {
        return Err(TitleRowError::EncodedTooLarge {
            bytes: encoded,
            maximum: MAX_TITLE_ROW_BYTES,
        });
    }
    Ok(())
}

/// Validates a cursor's loaded row list: non-empty, bounded row count,
/// non-empty valid rows and the combined encoded cursor byte bound.
///
/// # Errors
///
/// Returns the first [`TitleCursorError`] the row list breaks.
pub fn validate_title_cursor_rows(rows: &[Vec<TitleRowValue>]) -> Result<(), TitleCursorError> {
    if rows.is_empty() {
        return Err(TitleCursorError::EmptyRows);
    }
    if rows.len() > MAX_TITLE_ROW_CURSOR_ROWS {
        return Err(TitleCursorError::TooManyRows {
            count: rows.len(),
            maximum: MAX_TITLE_ROW_CURSOR_ROWS,
        });
    }
    let mut encoded = 0_usize;
    for (index, row) in rows.iter().enumerate() {
        if row.is_empty() {
            return Err(TitleCursorError::EmptyRow { index });
        }
        validate_title_row(row).map_err(|error| TitleCursorError::Row { index, error })?;
        if index > 0 {
            encoded = encoded.saturating_add(1);
        }
        encoded = encoded.saturating_add(title_row_encoded_len(row));
    }
    if encoded > MAX_TITLE_ROW_CURSOR_BYTES {
        return Err(TitleCursorError::EncodedTooLarge {
            bytes: encoded,
            maximum: MAX_TITLE_ROW_CURSOR_BYTES,
        });
    }
    Ok(())
}

/// Validates one title row cursor operation.
///
/// # Errors
///
/// Returns the first [`TitleCursorError`] the operation breaks.
pub fn validate_title_row_cursor_operation(
    operation: &TitleRowCursorOperation,
) -> Result<(), TitleCursorError> {
    match operation {
        TitleRowCursorOperation::Load { rows, .. } => validate_title_cursor_rows(rows),
        TitleRowCursorOperation::SelectWhere { key, value } => {
            if key.is_empty() {
                return Err(TitleCursorError::EmptySelectKey);
            }
            if key.len() > MAX_TITLE_ROW_FIELD_BYTES {
                return Err(TitleCursorError::SelectKeyTooLong {
                    bytes: key.len(),
                    maximum: MAX_TITLE_ROW_FIELD_BYTES,
                });
            }
            if key.chars().any(char::is_control) {
                return Err(TitleCursorError::SelectKeyControlCharacter);
            }
            if value.len() > MAX_TITLE_ROW_VALUE_BYTES {
                return Err(TitleCursorError::SelectValueTooLong {
                    bytes: value.len(),
                    maximum: MAX_TITLE_ROW_VALUE_BYTES,
                });
            }
            if value.contains('\0') {
                return Err(TitleCursorError::SelectValueControlCharacter);
            }
            Ok(())
        }
        TitleRowCursorOperation::Navigate { .. }
        | TitleRowCursorOperation::Clear
        | TitleRowCursorOperation::Stage { .. }
        | TitleRowCursorOperation::Bind { .. }
        | TitleRowCursorOperation::Status => Ok(()),
    }
}

/// Validates one exact title preview request against the protocol bounds,
/// including drafted field ordering and content limits.
///
/// # Errors
///
/// Returns the first [`TitlePreviewError`] the request breaks.
pub fn validate_title_preview_request(
    request: &TitlePreviewRequest,
) -> Result<(), TitlePreviewError> {
    if request.protocol != CURRENT_PROTOCOL_VERSION {
        return Err(TitlePreviewError::ProtocolMismatch);
    }
    if !request_id_is_valid(&request.request_id) {
        return Err(TitlePreviewError::InvalidRequestId);
    }
    if request.width == 0 || request.width > MAX_TITLE_PREVIEW_WIDTH {
        return Err(TitlePreviewError::WidthOutOfRange {
            width: request.width,
            maximum: MAX_TITLE_PREVIEW_WIDTH,
        });
    }
    if request.height == 0 || request.height > MAX_TITLE_PREVIEW_HEIGHT {
        return Err(TitlePreviewError::HeightOutOfRange {
            height: request.height,
            maximum: MAX_TITLE_PREVIEW_HEIGHT,
        });
    }
    match request.sample {
        TitlePreviewSample::Static | TitlePreviewSample::Hold => {}
        TitlePreviewSample::In { frame } | TitlePreviewSample::Out { frame }
            if frame <= MAX_PHASE_FRAMES => {}
        TitlePreviewSample::In { frame } | TitlePreviewSample::Out { frame } => {
            return Err(TitlePreviewError::FrameOutOfRange {
                frame,
                maximum: MAX_PHASE_FRAMES,
            });
        }
    }
    if request.fields.len() > MAX_TITLE_FIELDS {
        return Err(TitlePreviewError::TooManyFields {
            count: request.fields.len(),
            maximum: MAX_TITLE_FIELDS,
        });
    }
    for (index, pair) in request.fields.windows(2).enumerate() {
        if pair[0].field >= pair[1].field {
            return Err(TitlePreviewError::FieldNotAscending { index: index + 1 });
        }
    }
    let mut bytes = 0_usize;
    for (index, update) in request.fields.iter().enumerate() {
        match &update.value {
            TitleFieldValue::Text(text) if text.chars().count() > MAX_TITLE_TEXT_CHARS => {
                return Err(TitlePreviewError::TextTooLong {
                    index,
                    chars: text.chars().count(),
                    maximum: MAX_TITLE_TEXT_CHARS,
                });
            }
            TitleFieldValue::Image { asset_uri } if asset_uri.trim().is_empty() => {
                return Err(TitlePreviewError::EmptyImageAsset { index });
            }
            TitleFieldValue::Text(_)
            | TitleFieldValue::Number(_)
            | TitleFieldValue::Color { .. }
            | TitleFieldValue::Image { .. } => {}
        }
        bytes = bytes.saturating_add(update.value.content_bytes());
    }
    if bytes > MAX_TITLE_CONTENT_BYTES {
        return Err(TitlePreviewError::ContentTooLarge {
            bytes,
            maximum: MAX_TITLE_CONTENT_BYTES,
        });
    }
    Ok(())
}

/// Validates the four scoreboard initialisation texts.
///
/// # Errors
///
/// Returns the first [`ScoreboardInitError`] a text breaks.
pub fn validate_scoreboard_team_texts(
    home_name: &str,
    home_abbreviation: &str,
    away_name: &str,
    away_abbreviation: &str,
) -> Result<(), ScoreboardInitError> {
    for (field, text) in [
        (ScoreboardTeamField::HomeName, home_name),
        (ScoreboardTeamField::HomeAbbreviation, home_abbreviation),
        (ScoreboardTeamField::AwayName, away_name),
        (ScoreboardTeamField::AwayAbbreviation, away_abbreviation),
    ] {
        let chars = text.chars().count();
        if chars > MAX_SCOREBOARD_TEXT_CHARS {
            return Err(ScoreboardInitError::TextTooLong {
                field,
                chars,
                maximum: MAX_SCOREBOARD_TEXT_CHARS,
            });
        }
        if text.chars().any(char::is_control) {
            return Err(ScoreboardInitError::ControlCharacter { field });
        }
    }
    Ok(())
}

/// Validates one scoreboard external action batch: entry count, key/value
/// bounds and control characters, known key grammar and encoded size.
///
/// # Errors
///
/// Returns the first [`ScoreboardEntryError`] the batch breaks.
pub fn validate_scoreboard_entries(
    entries: &[ScoreboardEntry],
) -> Result<(), ScoreboardEntryError> {
    if entries.len() > MAX_SCOREBOARD_ENTRIES {
        return Err(ScoreboardEntryError::TooManyEntries {
            count: entries.len(),
            maximum: MAX_SCOREBOARD_ENTRIES,
        });
    }
    for (index, entry) in entries.iter().enumerate() {
        if entry.key.is_empty() {
            return Err(ScoreboardEntryError::EmptyKey { index });
        }
        if entry.key.len() > MAX_SCOREBOARD_KEY_BYTES {
            return Err(ScoreboardEntryError::KeyTooLong {
                index,
                bytes: entry.key.len(),
                maximum: MAX_SCOREBOARD_KEY_BYTES,
            });
        }
        if entry.key.chars().any(char::is_control) {
            return Err(ScoreboardEntryError::KeyControlCharacter { index });
        }
        if entry.value.len() > MAX_SCOREBOARD_VALUE_BYTES {
            return Err(ScoreboardEntryError::ValueTooLong {
                index,
                bytes: entry.value.len(),
                maximum: MAX_SCOREBOARD_VALUE_BYTES,
            });
        }
        if entry.value.chars().any(char::is_control) {
            return Err(ScoreboardEntryError::ValueControlCharacter { index });
        }
        validate_scoreboard_entry_semantics(index, &entry.key, &entry.value)?;
    }
    let encoded = scoreboard_entries_encoded_len(entries);
    if encoded > MAX_FIELD_VALUE_BYTES {
        return Err(ScoreboardEntryError::EncodedTooLarge {
            bytes: encoded,
            maximum: MAX_FIELD_VALUE_BYTES,
        });
    }
    Ok(())
}

/// Validates a crawl item text update list.
///
/// # Errors
///
/// Returns the first [`CrawlValidationError`] the list breaks.
pub fn validate_crawl_texts(texts: &[String]) -> Result<(), CrawlValidationError> {
    if texts.is_empty() {
        return Err(CrawlValidationError::EmptyTexts);
    }
    if texts.len() > MAX_CRAWL_TEXTS {
        return Err(CrawlValidationError::TooManyTexts {
            count: texts.len(),
            maximum: MAX_CRAWL_TEXTS,
        });
    }
    for (index, text) in texts.iter().enumerate() {
        if text.chars().nth(MAX_CRAWL_TEXT_CHARS).is_some() {
            return Err(CrawlValidationError::TextTooLong {
                index,
                chars: text.chars().count(),
                maximum: MAX_CRAWL_TEXT_CHARS,
            });
        }
        if text.chars().any(char::is_control) {
            return Err(CrawlValidationError::TextControlCharacter { index });
        }
        if text.trim().is_empty() {
            return Err(CrawlValidationError::BlankText { index });
        }
    }
    let encoded = crawl_texts_encoded_len(texts);
    if encoded > MAX_FIELD_VALUE_BYTES {
        return Err(CrawlValidationError::TextsTooLarge {
            bytes: encoded,
            maximum: MAX_FIELD_VALUE_BYTES,
        });
    }
    Ok(())
}

/// Validates a canonical crawl document's bounds and structural header/line
/// shape. Numeric option values and item styles are the server parser's
/// responsibility.
///
/// # Errors
///
/// Returns the first [`CrawlValidationError`] the document breaks.
pub fn validate_crawl_document(document: &str) -> Result<(), CrawlValidationError> {
    if document.trim().is_empty() {
        return Err(CrawlValidationError::EmptyDocument);
    }
    if document.len() > MAX_CRAWL_DOCUMENT_BYTES {
        return Err(CrawlValidationError::DocumentTooLarge {
            bytes: document.len(),
            maximum: MAX_CRAWL_DOCUMENT_BYTES,
        });
    }
    let lines: Vec<&str> = document.lines().collect();
    if lines.first() != Some(&CRAWL_HEADER) {
        return Err(CrawlValidationError::InvalidDocumentHeader);
    }
    if lines.len() < 1 + CRAWL_CONFIG_PREFIXES.len() {
        return Err(CrawlValidationError::InvalidDocument);
    }
    for (offset, prefix) in CRAWL_CONFIG_PREFIXES.iter().enumerate() {
        if !lines[offset + 1].starts_with(prefix) {
            return Err(CrawlValidationError::InvalidDocument);
        }
    }
    let mode = lines[1]
        .strip_prefix("mode ")
        .ok_or(CrawlValidationError::InvalidDocument)?;
    if !matches!(mode, "crawl" | "crawl_right" | "roll" | "roll_down") {
        return Err(CrawlValidationError::InvalidDocument);
    }
    let count = lines[13]
        .strip_prefix("items ")
        .and_then(|value| value.parse::<usize>().ok())
        .ok_or(CrawlValidationError::InvalidDocument)?;
    if count > MAX_CRAWL_TEXTS {
        return Err(CrawlValidationError::TooManyTexts {
            count,
            maximum: MAX_CRAWL_TEXTS,
        });
    }
    if lines.len() != 14 + count || lines[14..].iter().any(|line| !line.starts_with("item ")) {
        return Err(CrawlValidationError::InvalidDocument);
    }
    Ok(())
}

fn title_row_encoded_len(values: &[TitleRowValue]) -> usize {
    values
        .iter()
        .enumerate()
        .fold(0_usize, |total, (index, value)| {
            let item = base64url_len(value.field.len())
                .saturating_add(1)
                .saturating_add(base64url_len(value.value.len()));
            total
                .saturating_add(usize::from(index > 0))
                .saturating_add(item)
        })
}

fn scoreboard_entries_encoded_len(entries: &[ScoreboardEntry]) -> usize {
    entries
        .iter()
        .enumerate()
        .fold(0_usize, |total, (index, entry)| {
            let item = base64url_len(entry.key.len())
                .saturating_add(1)
                .saturating_add(base64url_len(entry.value.len()));
            total
                .saturating_add(usize::from(index > 0))
                .saturating_add(item)
        })
}

fn crawl_texts_encoded_len(texts: &[String]) -> usize {
    texts
        .iter()
        .enumerate()
        .fold(0_usize, |total, (index, text)| {
            total
                .saturating_add(usize::from(index > 0))
                .saturating_add(base64url_len(text.len()))
        })
}

fn base64url_len(bytes: usize) -> usize {
    bytes.saturating_mul(4).saturating_add(2) / 3
}

#[allow(clippy::too_many_lines)] // one arm per scoreboard external action key
fn validate_scoreboard_entry_semantics(
    index: usize,
    key: &str,
    value: &str,
) -> Result<(), ScoreboardEntryError> {
    let text = |value: &str| -> Result<(), ScoreboardEntryError> {
        let chars = value.chars().count();
        if chars > MAX_SCOREBOARD_TEXT_CHARS {
            return Err(ScoreboardEntryError::ValueTextTooLong {
                index,
                chars,
                maximum: MAX_SCOREBOARD_TEXT_CHARS,
            });
        }
        Ok(())
    };
    let unsigned_digits =
        |value: &str| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    let parse = |ok: bool| -> Result<(), ScoreboardEntryError> {
        if ok {
            Ok(())
        } else {
            Err(ScoreboardEntryError::InvalidValue { index })
        }
    };
    let unsigned = |parse_ok: bool| parse(unsigned_digits(value) && parse_ok);
    match key {
        "home.name" | "away.name" | "home.abbreviation" | "away.abbreviation" => text(value),
        "home.player" | "away.player" => {
            if value.trim().is_empty() {
                Ok(())
            } else {
                text(value)
            }
        }
        "home.roster.add" | "away.roster.add" => {
            if value.trim().is_empty() {
                return Err(ScoreboardEntryError::InvalidValue { index });
            }
            text(value)
        }
        "home.score" | "away.score" => unsigned(value.parse::<u32>().is_ok()),
        "home.score.delta" | "away.score.delta" => {
            let digits = value.strip_prefix('-').unwrap_or(value);
            parse(
                !digits.is_empty()
                    && digits.bytes().all(|byte| byte.is_ascii_digit())
                    && digits.parse::<i64>().is_ok(),
            )
        }
        "home.roster.remove" | "away.roster.remove" => unsigned(value.parse::<usize>().is_ok()),
        "home.roster.select" | "away.roster.select" => {
            if value.is_empty() {
                Ok(())
            } else {
                unsigned(value.parse::<usize>().is_ok())
            }
        }
        "home.roster.number" | "away.roster.number" | "period" => {
            unsigned(value.parse::<u16>().is_ok())
        }
        "home.roster.clear" | "away.roster.clear" => {
            if value == "true" {
                Ok(())
            } else {
                Err(ScoreboardEntryError::InvalidValue { index })
            }
        }
        "clock.ms" | "shot_clock.ms" | "shot_clock.duration" => {
            unsigned(value.parse::<u64>().is_ok())
        }
        "clock.format" | "shot_clock.format" => {
            if matches!(
                value,
                "minutes_seconds"
                    | "minutes_seconds_tenths"
                    | "hours_minutes_seconds"
                    | "hours_minutes_seconds_tenths"
            ) {
                Ok(())
            } else {
                Err(ScoreboardEntryError::InvalidValue { index })
            }
        }
        "clock.running" | "shot_clock.running" => {
            if matches!(value, "true" | "false") {
                Ok(())
            } else {
                Err(ScoreboardEntryError::InvalidValue { index })
            }
        }
        _ => Err(ScoreboardEntryError::UnknownKey { index }),
    }
}

fn title_animation_payload_parts(payload: &CommandPayload) -> Option<(InputId, u64)> {
    match payload {
        CommandPayload::SetTitleAnimation {
            input,
            base_revision,
            ..
        }
        | CommandPayload::ApplyTitleAnimationPreset {
            input,
            base_revision,
            ..
        }
        | CommandPayload::StretchTitleAnimation {
            input,
            base_revision,
            ..
        }
        | CommandPayload::ApplyTitleAnimationUserPreset {
            input,
            base_revision,
            ..
        } => Some((input.to_domain(), *base_revision)),
        _ => None,
    }
}

fn ensure_view_input(view: &ClientView, input: InputId) -> Result<(), TitleRefusal> {
    if view.inputs.contains(&input) {
        Ok(())
    } else {
        Err(TitleRefusal::UnknownTitle(input))
    }
}

fn check_air(on_air: bool, require: TitleAirRequirement) -> Result<(), TitleRefusal> {
    match (require, on_air) {
        (TitleAirRequirement::OffAir, true) => Err(TitleRefusal::OnAir),
        (TitleAirRequirement::OnAir, false) => Err(TitleRefusal::OffAir),
        _ => Ok(()),
    }
}

fn validate_intent(view: &ClientView, intent: &TitleIntent) -> Result<(), TitleRefusal> {
    if let TitleIntent::TitleAnimation(payload) = intent
        && title_animation_payload_parts(payload).is_none()
    {
        return Err(TitleRefusal::InvalidAnimationPayload);
    }
    let input = intent
        .input()
        .ok_or(TitleRefusal::InvalidAnimationPayload)?;
    ensure_view_input(view, input)?;
    match intent {
        TitleIntent::SetTitleRow {
            require, values, ..
        } => {
            validate_title_row(values).map_err(TitleRefusal::InvalidRow)?;
            check_air(title_on_air(view, input), *require)?;
        }
        TitleIntent::StageTitlePreview { values, .. } => {
            validate_title_row(values).map_err(TitleRefusal::InvalidRow)?;
        }
        TitleIntent::CommitTitlePreview { require, .. } => {
            check_air(title_on_air(view, input), *require)?;
        }
        TitleIntent::TitleRowCursor { operation, .. } => {
            validate_title_row_cursor_operation(operation).map_err(TitleRefusal::InvalidCursor)?;
            if let TitleRowCursorOperation::Bind { require, .. } = operation {
                check_air(title_on_air(view, input), *require)?;
            }
        }
        TitleIntent::InitScoreboard {
            home_name,
            home_abbreviation,
            away_name,
            away_abbreviation,
            ..
        } => {
            validate_scoreboard_team_texts(
                home_name,
                home_abbreviation,
                away_name,
                away_abbreviation,
            )
            .map_err(TitleRefusal::InvalidScoreboardInit)?;
        }
        TitleIntent::ScoreboardAction { entries, .. } => {
            validate_scoreboard_entries(entries).map_err(TitleRefusal::InvalidScoreboardEntry)?;
        }
        TitleIntent::SetCrawlTexts { texts, .. } => {
            validate_crawl_texts(texts).map_err(TitleRefusal::InvalidCrawl)?;
        }
        TitleIntent::SetCrawlDocument { document, .. } => {
            validate_crawl_document(document).map_err(TitleRefusal::InvalidCrawl)?;
        }
        TitleIntent::TitlePreview(request) => {
            validate_title_preview_request(request).map_err(TitleRefusal::InvalidPreview)?;
        }
        TitleIntent::RequestTitlePreviewState { .. }
        | TitleIntent::DiscardTitlePreview { .. }
        | TitleIntent::RequestScoreboardState { .. }
        | TitleIntent::RequestCrawlState { .. }
        | TitleIntent::SetTitleFieldExposure { .. }
        | TitleIntent::TitleAnimation(_) => {}
    }
    Ok(())
}

/// One pending status read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingTitleRead {
    pub kind: TitleRequestKind,
    pub input: InputId,
    pub request_id: String,
}

/// One exact title preview request ticket.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TitlePreviewTicket {
    pub input: InputId,
    pub request_id: String,
}

/// How an answer to an exact title preview relates to the current request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TitlePreviewAnswer {
    /// The answer belongs to the latest pending request and was accepted.
    Current,
    /// The answer belongs to a request superseded or cancelled by a newer one
    /// and must be ignored.
    Superseded,
    /// The answer belongs to no request this state remembers.
    Unknown,
}

/// One field observed on a replicated title template.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservedTitleField {
    pub id: WireTitleFieldId,
    pub name: String,
    pub field_type: FieldType,
}

/// One replicated title observed by [`TitleState`] for stale-revision and
/// template-field validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservedTitle {
    pub input: InputId,
    pub complete: bool,
    pub field_revision: u64,
    pub on_air: bool,
    pub animation_revision: Option<u64>,
    pub fields: Vec<ObservedTitleField>,
}

impl ObservedTitle {
    /// Builds the observed view of `status` with its air state.
    #[must_use]
    pub fn from_status(status: &TitleStatus, on_air: bool) -> Self {
        Self {
            input: status.input,
            complete: status.complete,
            field_revision: status.field_revision,
            on_air,
            animation_revision: status
                .animation
                .as_ref()
                .map(|animation| animation.revision),
            fields: status
                .fields
                .iter()
                .map(|field| ObservedTitleField {
                    id: field.field,
                    name: field.name.clone(),
                    field_type: FieldType::of(&field.value),
                })
                .collect(),
        }
    }
}

/// Observed title state, pending requests/commands, staged preview responses
/// and exact preview answer tracking for the title workflow.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TitleState {
    titles: BTreeMap<InputId, ObservedTitle>,
    pending_reads: BTreeMap<TitleRequestKind, PendingTitleRead>,
    pending_preview: Option<TitlePreviewTicket>,
    delivered_preview: Option<TitlePreviewTicket>,
    superseded_previews: Vec<String>,
    preview_states: BTreeMap<InputId, TitlePreviewStateResponse>,
    cursor_states: BTreeMap<InputId, TitleRowCursorResponse>,
    scoreboard_states: BTreeMap<InputId, ScoreboardStateResponse>,
    crawl_states: BTreeMap<InputId, CrawlStateResponse>,
    pending_commands: BTreeMap<InputId, TitleCommandKind>,
}

impl TitleState {
    /// An empty title workflow state.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Replaces the observed titles with every title in `project`, pruning
    /// state records for titles the project no longer has.
    pub fn sync_project(&mut self, project: &ProjectState) {
        let titles: std::collections::BTreeSet<InputId> =
            project.titles().iter().map(|status| status.input).collect();
        self.titles = project
            .titles()
            .iter()
            .map(|status| {
                (
                    status.input,
                    ObservedTitle::from_status(status, project.title_on_air(status.input)),
                )
            })
            .collect();
        self.preview_states
            .retain(|input, _| titles.contains(input));
        self.cursor_states.retain(|input, _| titles.contains(input));
        self.scoreboard_states
            .retain(|input, _| titles.contains(input));
        self.crawl_states.retain(|input, _| titles.contains(input));
        self.pending_commands
            .retain(|input, _| titles.contains(input));
        self.pending_reads
            .retain(|_, read| titles.contains(&read.input));
        if self
            .pending_preview
            .as_ref()
            .is_some_and(|preview| !titles.contains(&preview.input))
        {
            self.pending_preview = None;
        }
        if self
            .delivered_preview
            .as_ref()
            .is_some_and(|preview| !titles.contains(&preview.input))
        {
            self.delivered_preview = None;
        }
    }

    /// Records one observed title, replacing an older observation.
    pub fn observe_title(&mut self, title: ObservedTitle) {
        self.titles.insert(title.input, title);
    }

    /// Records one replicated [`TitleStatus`] with its air state.
    pub fn observe_status(&mut self, status: &TitleStatus, on_air: bool) {
        self.observe_title(ObservedTitle::from_status(status, on_air));
    }

    /// The observed title, if any.
    #[must_use]
    pub fn title(&self, input: InputId) -> Option<&ObservedTitle> {
        self.titles.get(&input)
    }

    /// Records the start of a status read. At most one read of each kind may
    /// await an answer at a time, matching the runtime's per-kind slot.
    ///
    /// # Errors
    ///
    /// Returns [`TitleRefusal::InvalidRequestId`] for a malformed identifier
    /// or [`TitleRefusal::ReadPending`] while that read kind is still
    /// awaiting an answer.
    pub fn begin_read(
        &mut self,
        kind: TitleRequestKind,
        input: InputId,
        request_id: impl Into<String>,
    ) -> Result<PendingTitleRead, TitleRefusal> {
        let request_id = request_id.into();
        if !request_id_is_valid(&request_id) {
            return Err(TitleRefusal::InvalidRequestId);
        }
        if self.pending_reads.contains_key(&kind) {
            return Err(TitleRefusal::ReadPending(kind));
        }
        let read = PendingTitleRead {
            kind,
            input,
            request_id,
        };
        self.pending_reads.insert(kind, read.clone());
        Ok(read)
    }

    /// The status read of `kind` awaiting an answer, if any.
    #[must_use]
    pub fn pending_read(&self, kind: TitleRequestKind) -> Option<&PendingTitleRead> {
        self.pending_reads.get(&kind)
    }

    /// Clears the pending read of `kind` when `request_id` is the awaited
    /// answer. Returns whether it was cleared.
    pub fn complete_read(&mut self, kind: TitleRequestKind, request_id: &str) -> bool {
        let matches = self
            .pending_reads
            .get(&kind)
            .is_some_and(|read| read.request_id == request_id);
        if matches {
            self.pending_reads.remove(&kind);
        }
        matches
    }

    /// Clears the pending read of `kind` when `request_id` is being abandoned
    /// because its transport was lost. Returns whether it was cleared.
    pub fn abandon_read(&mut self, kind: TitleRequestKind, request_id: &str) -> bool {
        self.complete_read(kind, request_id)
    }

    /// Cancels the pending read of `kind` regardless of identifier and
    /// returns it.
    pub fn cancel_read(&mut self, kind: TitleRequestKind) -> Option<PendingTitleRead> {
        self.pending_reads.remove(&kind)
    }

    /// Applies one `title_preview_state_response`: stores it, clears the
    /// matching pending read and returns whether the pending read cleared.
    pub fn apply_preview_state_response(&mut self, response: TitlePreviewStateResponse) -> bool {
        let cleared = self.complete_read(TitleRequestKind::TitlePreviewState, &response.request_id);
        self.preview_states
            .insert(response.input.to_domain(), response);
        cleared
    }

    /// Applies one `title_row_cursor_response`: stores it, clears the
    /// matching pending read and returns whether the pending read cleared.
    pub fn apply_cursor_response(&mut self, response: TitleRowCursorResponse) -> bool {
        let cleared = self.complete_read(TitleRequestKind::TitleRowCursor, &response.request_id);
        self.cursor_states
            .insert(response.input.to_domain(), response);
        cleared
    }

    /// Applies one `scoreboard_state_response`: stores it, clears the matching
    /// pending read and returns whether the pending read cleared.
    pub fn apply_scoreboard_state_response(&mut self, response: ScoreboardStateResponse) -> bool {
        let cleared = self.complete_read(TitleRequestKind::ScoreboardState, &response.request_id);
        self.scoreboard_states
            .insert(response.input.to_domain(), response);
        cleared
    }

    /// Applies one `crawl_state_response`: stores it, clears the matching
    /// pending read and returns whether the pending read cleared.
    pub fn apply_crawl_state_response(&mut self, response: CrawlStateResponse) -> bool {
        let cleared = self.complete_read(TitleRequestKind::CrawlState, &response.request_id);
        self.crawl_states
            .insert(response.input.to_domain(), response);
        cleared
    }

    /// The latest preview state read for `input`, if any.
    #[must_use]
    pub fn preview_state(&self, input: InputId) -> Option<&TitlePreviewStateResponse> {
        self.preview_states.get(&input)
    }

    /// The latest row cursor response for `input`, if any.
    #[must_use]
    pub fn cursor_state(&self, input: InputId) -> Option<&TitleRowCursorResponse> {
        self.cursor_states.get(&input)
    }

    /// The latest scoreboard state response for `input`, if any.
    #[must_use]
    pub fn scoreboard_state(&self, input: InputId) -> Option<&ScoreboardStateResponse> {
        self.scoreboard_states.get(&input)
    }

    /// The latest crawl state response for `input`, if any.
    #[must_use]
    pub fn crawl_state(&self, input: InputId) -> Option<&CrawlStateResponse> {
        self.crawl_states.get(&input)
    }

    /// Records a new exact preview request. A newer request supersedes any
    /// unresolved one; its identifier is remembered so a late answer is
    /// classified as [`TitlePreviewAnswer::Superseded`]. Returns the
    /// superseded ticket, if any.
    ///
    /// # Errors
    ///
    /// Returns [`TitleRefusal::InvalidRequestId`] for a malformed identifier.
    pub fn begin_preview(
        &mut self,
        input: InputId,
        request_id: impl Into<String>,
    ) -> Result<Option<TitlePreviewTicket>, TitleRefusal> {
        let request_id = request_id.into();
        if !request_id_is_valid(&request_id) {
            return Err(TitleRefusal::InvalidRequestId);
        }
        let previous = self
            .pending_preview
            .replace(TitlePreviewTicket { input, request_id });
        if let Some(previous) = &previous {
            self.remember_superseded(&previous.request_id);
        }
        Ok(previous)
    }

    /// The latest exact preview request awaiting its answer, if any.
    #[must_use]
    pub fn pending_preview(&self) -> Option<&TitlePreviewTicket> {
        self.pending_preview.as_ref()
    }

    /// The last exact preview ticket that received an answer, if any.
    #[must_use]
    pub fn delivered_preview(&self) -> Option<&TitlePreviewTicket> {
        self.delivered_preview.as_ref()
    }

    /// Accepts or ignores one exact preview answer by its request id.
    pub fn complete_preview(&mut self, request_id: &str) -> TitlePreviewAnswer {
        let current = self
            .pending_preview
            .as_ref()
            .is_some_and(|preview| preview.request_id == request_id);
        if current {
            if let Some(ticket) = self.pending_preview.take() {
                self.superseded_previews
                    .retain(|candidate| candidate != request_id);
                self.delivered_preview = Some(ticket);
            }
            return TitlePreviewAnswer::Current;
        }
        if let Some(index) = self
            .superseded_previews
            .iter()
            .position(|candidate| candidate == request_id)
        {
            self.superseded_previews.remove(index);
            return TitlePreviewAnswer::Superseded;
        }
        TitlePreviewAnswer::Unknown
    }

    /// Records that the pending exact preview `request_id` failed or was
    /// refused. Returns whether it was the pending request.
    pub fn fail_preview(&mut self, request_id: &str) -> bool {
        let matches = self
            .pending_preview
            .as_ref()
            .is_some_and(|preview| preview.request_id == request_id);
        if matches {
            self.pending_preview = None;
        }
        matches
    }

    /// Cancels the pending exact preview request and remembers its identifier
    /// so a late answer is classified as superseded.
    pub fn cancel_preview(&mut self) -> Option<TitlePreviewTicket> {
        let ticket = self.pending_preview.take()?;
        self.remember_superseded(&ticket.request_id);
        Some(ticket)
    }

    /// Abandons the pending exact preview request only when it names
    /// `request_id`; a late answer is ignored as superseded.
    pub fn abandon_preview(&mut self, request_id: &str) -> bool {
        let matches = self
            .pending_preview
            .as_ref()
            .is_some_and(|preview| preview.request_id == request_id);
        if matches && let Some(ticket) = self.pending_preview.take() {
            self.remember_superseded(&ticket.request_id);
        }
        matches
    }

    /// Forgets every exact preview request and answer, for example after a
    /// reconnect.
    pub fn reset_previews(&mut self) {
        self.pending_preview = None;
        self.delivered_preview = None;
        self.superseded_previews.clear();
    }

    /// Marks a mutating command for `input` pending. At most one workflow
    /// command may be pending per title.
    ///
    /// # Errors
    ///
    /// Returns [`TitleRefusal::Pending`] while another workflow command for
    /// the same title is pending.
    pub fn begin_command(
        &mut self,
        input: InputId,
        kind: TitleCommandKind,
    ) -> Result<(), TitleRefusal> {
        if self.pending_commands.contains_key(&input) {
            return Err(TitleRefusal::Pending);
        }
        self.pending_commands.insert(input, kind);
        Ok(())
    }

    /// The workflow command pending for `input`, if any.
    #[must_use]
    pub fn pending_command(&self, input: InputId) -> Option<TitleCommandKind> {
        self.pending_commands.get(&input).copied()
    }

    /// Clears the pending command for `input` when it matches `kind`.
    pub fn finish_command(&mut self, input: InputId, kind: TitleCommandKind) -> bool {
        let matches = self.pending_commands.get(&input) == Some(&kind);
        if matches {
            self.pending_commands.remove(&input);
        }
        matches
    }

    /// Cancels/abandons the pending command for `input` regardless of kind
    /// and returns it.
    pub fn cancel_command(&mut self, input: InputId) -> Option<TitleCommandKind> {
        self.pending_commands.remove(&input)
    }

    /// Validates `intent` against observed title state: pending reads and
    /// commands, stale title/preview/animation/scoreboard revisions, staged
    /// preview state, cursor selection, scoreboard/crawl presence and known
    /// template fields.
    ///
    /// # Errors
    ///
    /// Returns the pending, stale, missing-state or unknown-field refusal.
    #[allow(clippy::too_many_lines)] // one state check per title workflow intent
    pub fn validate_against_state(
        &self,
        view: &ClientView,
        intent: &TitleIntent,
    ) -> Result<(), TitleRefusal> {
        if let Some(kind) = intent.request_kind()
            && self.pending_reads.contains_key(&kind)
        {
            return Err(TitleRefusal::ReadPending(kind));
        }
        if intent.command_kind().is_some() {
            let input = intent
                .input()
                .ok_or(TitleRefusal::InvalidAnimationPayload)?;
            if self.pending_commands.contains_key(&input) {
                return Err(TitleRefusal::Pending);
            }
        }
        let state_air = |input: InputId| {
            self.titles
                .get(&input)
                .map_or_else(|| title_on_air(view, input), |title| title.on_air)
        };
        match intent {
            TitleIntent::SetTitleRow {
                input,
                base_revision,
                require,
                values,
                ..
            } => {
                if let Some(title) = self.titles.get(input) {
                    if *base_revision != title.field_revision {
                        return Err(TitleRefusal::StaleTitleRevision {
                            expected: title.field_revision,
                            provided: *base_revision,
                        });
                    }
                    if title.complete {
                        for (index, value) in values.iter().enumerate() {
                            if !title.fields.iter().any(|field| field.name == value.field) {
                                return Err(TitleRefusal::UnknownRowField { index });
                            }
                        }
                    }
                }
                check_air(state_air(*input), *require)?;
            }
            TitleIntent::StageTitlePreview { input, values, .. } => {
                if let Some(title) = self.titles.get(input)
                    && title.complete
                {
                    for (index, value) in values.iter().enumerate() {
                        if !title.fields.iter().any(|field| field.name == value.field) {
                            return Err(TitleRefusal::UnknownRowField { index });
                        }
                    }
                }
            }
            TitleIntent::CommitTitlePreview {
                input,
                base_revision,
                require,
            } => {
                let preview = self
                    .preview_states
                    .get(input)
                    .ok_or(TitleRefusal::NotStaged)?;
                let staged = preview.staged.as_ref().ok_or(TitleRefusal::NotStaged)?;
                if staged.base_revision != preview.preview_revision {
                    return Err(TitleRefusal::StalePreview {
                        staged: staged.base_revision,
                        live: preview.preview_revision,
                    });
                }
                let expected = self
                    .titles
                    .get(input)
                    .map_or(preview.title_field_revision, |title| title.field_revision);
                if *base_revision != expected {
                    return Err(TitleRefusal::StaleTitleRevision {
                        expected,
                        provided: *base_revision,
                    });
                }
                check_air(state_air(*input), *require)?;
            }
            TitleIntent::DiscardTitlePreview { .. }
            | TitleIntent::RequestTitlePreviewState { .. }
            | TitleIntent::RequestScoreboardState { .. }
            | TitleIntent::RequestCrawlState { .. }
            | TitleIntent::InitScoreboard { .. } => {}
            TitleIntent::TitleRowCursor { input, operation } => match operation {
                TitleRowCursorOperation::Navigate {
                    navigation: TitleRowCursorNavigation::Index { index },
                } => {
                    if let Some(cursor) = self.cursor_states.get(input)
                        && cursor.loaded
                        && *index >= cursor.rows
                    {
                        return Err(TitleRefusal::CursorIndexOutOfRange {
                            index: *index,
                            rows: cursor.rows,
                        });
                    }
                }
                TitleRowCursorOperation::Stage { .. } | TitleRowCursorOperation::Bind { .. } => {
                    let cursor = self
                        .cursor_states
                        .get(input)
                        .ok_or(TitleRefusal::NoCursorRows)?;
                    if !cursor.loaded || cursor.rows == 0 {
                        return Err(TitleRefusal::NoCursorRows);
                    }
                    if cursor.selected.is_none() || cursor.row.is_empty() {
                        return Err(TitleRefusal::NoCursorSelection);
                    }
                    if let TitleRowCursorOperation::Bind {
                        base_revision,
                        require,
                        ..
                    } = operation
                    {
                        if let Some(title) = self.titles.get(input)
                            && *base_revision != title.field_revision
                        {
                            return Err(TitleRefusal::StaleTitleRevision {
                                expected: title.field_revision,
                                provided: *base_revision,
                            });
                        }
                        check_air(state_air(*input), *require)?;
                    }
                }
                TitleRowCursorOperation::Navigate { .. }
                | TitleRowCursorOperation::Load { .. }
                | TitleRowCursorOperation::SelectWhere { .. }
                | TitleRowCursorOperation::Clear
                | TitleRowCursorOperation::Status => {}
            },
            TitleIntent::ScoreboardAction {
                input,
                expected_revision,
                ..
            } => {
                if let Some(response) = self.scoreboard_states.get(input) {
                    let board = response.state.as_ref().ok_or(TitleRefusal::NoScoreboard)?;
                    if *expected_revision != board.revision {
                        return Err(TitleRefusal::StaleScoreboardRevision {
                            expected: board.revision,
                            provided: *expected_revision,
                        });
                    }
                }
            }
            TitleIntent::SetCrawlTexts { input, .. }
            | TitleIntent::SetCrawlDocument { input, .. } => {
                if let Some(response) = self.crawl_states.get(input)
                    && response.document.is_none()
                {
                    return Err(TitleRefusal::NoCrawl);
                }
            }
            TitleIntent::SetTitleFieldExposure { input, field, .. } => {
                if let Some(title) = self.titles.get(input)
                    && title.complete
                    && !title.fields.iter().any(|candidate| candidate.id == *field)
                {
                    return Err(TitleRefusal::UnknownField(*field));
                }
            }
            TitleIntent::TitlePreview(request) => {
                let input = request.input.to_domain();
                if let Some(title) = self.titles.get(&input)
                    && title.complete
                {
                    for (index, update) in request.fields.iter().enumerate() {
                        let Some(observed) = title
                            .fields
                            .iter()
                            .find(|candidate| candidate.id == update.field)
                        else {
                            return Err(TitleRefusal::UnknownPreviewField { index });
                        };
                        let actual = FieldType::of(&update.value);
                        if actual != observed.field_type {
                            return Err(TitleRefusal::PreviewFieldTypeMismatch {
                                index,
                                expected: observed.field_type,
                                actual,
                            });
                        }
                    }
                }
            }
            TitleIntent::TitleAnimation(payload) => {
                let (input, base_revision) = title_animation_payload_parts(payload)
                    .ok_or(TitleRefusal::InvalidAnimationPayload)?;
                if let Some(title) = self.titles.get(&input)
                    && let Some(expected) = title.animation_revision
                    && base_revision != expected
                {
                    return Err(TitleRefusal::StaleAnimationRevision {
                        expected,
                        provided: base_revision,
                    });
                }
            }
        }
        Ok(())
    }

    fn remember_superseded(&mut self, request_id: &str) {
        if self
            .superseded_previews
            .iter()
            .any(|candidate| candidate == request_id)
        {
            return;
        }
        if self.superseded_previews.len() >= MAX_SUPERSEDED_PREVIEWS {
            self.superseded_previews.remove(0);
        }
        self.superseded_previews.push(request_id.to_owned());
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::too_many_lines)] // exact matrix/fixture tests are easier to read together

    use core::num::NonZeroU128;
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use fm_animation::{Easing, Keyframe, Phase, Property, Timebase, Track, TrackKey, Value};
    use fm_command::Revision;
    use fm_protocol::{
        EngineIdentity, FadeToBlackPosition, FadeToBlackState, ScoreboardClockFormat,
        ScoreboardClockStatus, ScoreboardEntry, ScoreboardState, ScoreboardStateResponse,
        ScoreboardTeamStatus, TitleFieldStatus, TitleFieldUpdate, TitlePhase, TitlePreviewChange,
        TitlePreviewStaged, TitlePreviewValue, TitleRowCursorEdge, TitleRowCursorResponse,
        TransitionFavoriteStatus, WireTitleClip, WireTitleElementId,
    };
    use fm_types::ProjectId;

    use super::*;
    use crate::command_queue::{PendingQueue, QueueFull};
    use crate::i18n::Language;
    use crate::{
        BusSelection, EditLocks, InputLifecycleStatus, ManualTransitionStatus, ProjectCursor,
        SwitcherState,
    };

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn field(value: u128) -> WireTitleFieldId {
        WireTitleFieldId::new(NonZeroU128::new(value).unwrap())
    }

    fn text(value: &str) -> TitleFieldValue {
        TitleFieldValue::Text(value.into())
    }

    fn row(values: &[(&str, &str)]) -> Vec<TitleRowValue> {
        values
            .iter()
            .map(|(field, value)| TitleRowValue {
                field: (*field).to_owned(),
                value: (*value).to_owned(),
            })
            .collect()
    }

    fn entry(key: &str, value: &str) -> ScoreboardEntry {
        ScoreboardEntry {
            key: key.to_owned(),
            value: value.to_owned(),
        }
    }

    fn gate(connection_status: StudioConnectionStatus) -> TitleGate {
        TitleGate::new(connection_status, true, SessionPermissions::all())
    }

    fn fixture_view(on_air: bool) -> ClientView {
        let inputs = vec![input(1), input(2), input(3)];
        let title = input(3);
        let selection = BusSelection::new(if on_air { title } else { input(1) }, input(2));
        let live = FadeToBlackState {
            target_active: false,
            position: FadeToBlackPosition::LIVE,
        };
        ClientView {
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
            input_names: vec!["One".into(), "Two".into(), "Title".into()],
            outputs: Vec::new(),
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
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: inputs
                .iter()
                .map(|_| InputLifecycleStatus::default())
                .collect(),
            input_categories: Vec::new(),
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: fm_protocol::FadeToBlackCurve::default(),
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
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    fn title_status(revision: u64, complete: bool, animation_revision: Option<u64>) -> TitleStatus {
        let animation = animation_revision.map(|revision| crate::TitleAnimationStatus {
            revision,
            clip: Arc::new(animation_clip(10)),
        });
        TitleStatus {
            input: input(3),
            name: "Lower third".into(),
            field_revision: revision,
            fields: vec![
                TitleFieldStatus {
                    field: field(1),
                    name: "Home".into(),
                    value: text("Ana"),
                    exposed: true,
                    revision: 0,
                },
                TitleFieldStatus {
                    field: field(2),
                    name: "Away".into(),
                    value: text("Bea"),
                    exposed: true,
                    revision: 0,
                },
            ],
            phase: TitlePhase::Idle,
            phase_frame: 0,
            phase_frames: 0,
            complete,
            animation,
            layout: None,
        }
    }

    fn animation_clip(in_frames: u32) -> WireTitleClip {
        WireTitleClip::from_tracks(
            Timebase::new(fm_types::FrameRate::new(30, 1).unwrap()),
            in_frames,
            0,
            vec![Track::new(
                TrackKey::new(
                    WireTitleElementId::new(NonZeroU128::new(1).unwrap()),
                    Phase::In,
                    Property::Opacity,
                ),
                vec![
                    Keyframe::new(0, Value::Scalar(0), Easing::Linear),
                    Keyframe::new(in_frames, Value::Scalar(255), Easing::Linear),
                ],
            )],
        )
        .unwrap()
    }

    fn observed_state() -> TitleState {
        let mut state = TitleState::default();
        state.observe_status(&title_status(4, true, Some(7)), false);
        state
    }

    fn preview_request(request_id: &str, input: InputId) -> TitlePreviewRequest {
        TitlePreviewRequest {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.to_owned(),
            input: WireInputId::from_domain(input),
            sample: TitlePreviewSample::In { frame: 3 },
            width: 320,
            height: 180,
            clip: None,
            fields: Vec::new(),
        }
    }

    fn preview_state_response(
        request_id: &str,
        preview_revision: u64,
        title_field_revision: u64,
        on_air: bool,
        staged: Option<(u64, Vec<TitlePreviewChange>)>,
    ) -> TitlePreviewStateResponse {
        TitlePreviewStateResponse {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.to_owned(),
            input: WireInputId::from_domain(input(3)),
            policy: TitlePreviewPolicy::RequireComplete,
            preview_revision,
            title_field_revision,
            on_air,
            live: vec![TitlePreviewValue {
                field: "Home".into(),
                value: fm_protocol::TitlePreviewBoundValue::Text("Ana".into()),
            }],
            staged: staged.map(|(base_revision, changes)| TitlePreviewStaged {
                base_revision,
                changes,
            }),
        }
    }

    fn cursor_response(
        request_id: &str,
        loaded: bool,
        rows: u32,
        selected: Option<u32>,
    ) -> TitleRowCursorResponse {
        let row = if selected.is_some() {
            row(&[("Home", "Ana")])
        } else {
            Vec::new()
        };
        TitleRowCursorResponse {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.to_owned(),
            input: WireInputId::from_domain(input(3)),
            loaded,
            edge: TitleRowCursorEdge::Stop,
            rows,
            selected,
            row,
            error: None,
        }
    }

    fn scoreboard_state(revision: u64) -> ScoreboardState {
        ScoreboardState {
            revision,
            home: ScoreboardTeamStatus {
                name: "Home".into(),
                abbreviation: "HOME".into(),
                score: 0,
                player: None,
                roster: Vec::new(),
            },
            away: ScoreboardTeamStatus {
                name: "Away".into(),
                abbreviation: "AWAY".into(),
                score: 0,
                player: None,
                roster: Vec::new(),
            },
            period: 1,
            clock: ScoreboardClockStatus {
                value_ms: 600_000,
                display: "10:00".into(),
                running: false,
                format: ScoreboardClockFormat::MinutesSeconds,
            },
            shot_clock: None,
        }
    }

    fn scoreboard_response(
        request_id: &str,
        state: Option<ScoreboardState>,
    ) -> ScoreboardStateResponse {
        ScoreboardStateResponse {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.to_owned(),
            input: WireInputId::from_domain(input(3)),
            frame: 1,
            state,
        }
    }

    fn crawl_response(request_id: &str, document: Option<String>) -> CrawlStateResponse {
        CrawlStateResponse {
            protocol: CURRENT_PROTOCOL_VERSION,
            request_id: request_id.to_owned(),
            input: WireInputId::from_domain(input(3)),
            frame: 1,
            distance_px: 10,
            document,
            texts: vec!["Hello".into()],
        }
    }

    fn crawl_document() -> String {
        let mut document = String::from(
            "freemix-crawl 1\nmode crawl\nbounds 0 0 100 20\nspeed 100 1\nframe_rate 30 1\n\
             start_frame 0\nseparator x7c\ngap 10\nfont x417269616c 16\nfill #ffffffff\n\
             background none\nopacity 255\nalignment start start\nitems 1\nitem x48656c6c6f none none 0",
        );
        document.push('\n');
        document
    }

    #[test]
    fn gates_map_connection_view_and_permission_refusals() {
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
            let gate = gate(connection);
            assert_eq!(gate.base_refusal(), Some(refusal));
            assert_eq!(
                gate.permission_refusal(ControlPermission::EditProject),
                Some(refusal)
            );
            assert_eq!(
                gate.availability(),
                TitleAvailability {
                    status_reads: false,
                    edits: false,
                }
            );
        }
        let no_view = TitleGate::new(
            StudioConnectionStatus::Ready,
            false,
            SessionPermissions::all(),
        );
        assert_eq!(no_view.base_refusal(), Some(Refusal::NotSynchronized));
        assert_eq!(
            no_view.permission_refusal(ControlPermission::EditProject),
            Some(Refusal::NotSynchronized)
        );
        let denied = TitleGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::none(),
        );
        assert_eq!(denied.base_refusal(), None);
        assert_eq!(
            denied.permission_refusal(ControlPermission::EditProject),
            Some(Refusal::PermissionDenied(ControlPermission::EditProject))
        );
        assert_eq!(
            denied.availability(),
            TitleAvailability {
                status_reads: true,
                edits: false,
            }
        );
        assert_eq!(
            TitleRefusal::Session(Refusal::PermissionDenied(ControlPermission::EditProject))
                .english(),
            "this session lacks the edit_project permission"
        );
        assert_eq!(
            TitleRefusal::OnAir.text(Locale::new(Language::Spanish)),
            "el título está al aire"
        );
        let control = gate(StudioConnectionStatus::Ready)
            .control_gate()
            .with_transition_in_flight(true);
        assert!(control.transition_in_flight);
        let from_control = TitleGate::from_control(control);
        assert_eq!(from_control, gate(StudioConnectionStatus::Ready));
        assert!(!from_control.control_gate().transition_in_flight);
    }

    #[test]
    fn permissions_gate_edits_and_status_reads_separately() {
        let view = fixture_view(false);
        let ready = gate(StudioConnectionStatus::Ready);
        let read_intent = TitleIntent::RequestTitlePreviewState { input: input(3) };
        let cursor_status = TitleIntent::TitleRowCursor {
            input: input(3),
            operation: TitleRowCursorOperation::Status,
        };
        let edit_intent = TitleIntent::SetTitleRow {
            input: input(3),
            base_revision: 4,
            require: TitleAirRequirement::OffAir,
            values: row(&[("Home", "Ana")]),
            keep_live: true,
        };
        let preview_intent = TitleIntent::TitlePreview(preview_request("p-1", input(3)));
        assert_eq!(read_intent.permission(), None);
        assert_eq!(cursor_status.permission(), None);
        assert_eq!(
            edit_intent.permission(),
            Some(ControlPermission::EditProject)
        );
        assert_eq!(
            preview_intent.permission(),
            Some(ControlPermission::EditProject)
        );
        assert_eq!(
            ready.resolve(Some(&view), read_intent.clone()),
            Ok(read_intent.clone())
        );
        // Keep `read_intent` available for the later disconnect check.
        assert_eq!(
            ready.resolve(Some(&view), cursor_status.clone()),
            Ok(cursor_status.clone())
        );
        // Reads are allowed for a view-only session; mutations are refused.
        let viewer = TitleGate::new(
            StudioConnectionStatus::Ready,
            true,
            SessionPermissions::none(),
        );
        assert_eq!(
            viewer.resolve(Some(&view), read_intent.clone()),
            Ok(read_intent.clone())
        );
        assert_eq!(
            viewer.resolve(Some(&view), edit_intent.clone()),
            Err(TitleRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            viewer.resolve(Some(&view), preview_intent.clone()),
            Err(TitleRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        // A cursor operation other than Status is an edit.
        let cursor_load = TitleIntent::TitleRowCursor {
            input: input(3),
            operation: TitleRowCursorOperation::Clear,
        };
        assert_eq!(
            viewer.resolve(Some(&view), cursor_load),
            Err(TitleRefusal::Session(Refusal::PermissionDenied(
                ControlPermission::EditProject
            )))
        );
        assert_eq!(
            gate(StudioConnectionStatus::Backoff).resolve(Some(&view), read_intent),
            Err(TitleRefusal::Session(Refusal::NotReady))
        );
        assert_eq!(
            ready.resolve(None, edit_intent),
            Err(TitleRefusal::Session(Refusal::NotSynchronized))
        );
    }

    #[test]
    fn command_payloads_are_exact_for_every_title_workflow_command() {
        let off_air = fixture_view(false);
        let on_air = fixture_view(true);
        let title = input(3);
        assert_eq!(
            TitleIntent::SetTitleRow {
                input: title,
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
                values: row(&[("Home", "Ana")]),
                keep_live: true,
            }
            .command_payload(Some(&off_air)),
            Ok(CommandPayload::SetTitleRow {
                input: WireInputId::from_domain(title),
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
                values: row(&[("Home", "Ana")]),
                keep_live: true,
            })
        );
        assert_eq!(
            TitleIntent::StageTitlePreview {
                input: title,
                values: row(&[("Home", "Bea")]),
                policy: TitlePreviewPolicy::KeepLiveOnError,
            }
            .command_payload(Some(&off_air)),
            Ok(CommandPayload::TitlePreview {
                input: WireInputId::from_domain(title),
                operation: TitlePreviewOperation::Stage {
                    policy: TitlePreviewPolicy::KeepLiveOnError,
                    values: row(&[("Home", "Bea")]),
                },
            })
        );
        assert_eq!(
            TitleIntent::CommitTitlePreview {
                input: title,
                base_revision: 4,
                require: TitleAirRequirement::OnAir,
            }
            .command_payload(Some(&on_air)),
            Ok(CommandPayload::TitlePreview {
                input: WireInputId::from_domain(title),
                operation: TitlePreviewOperation::Commit {
                    base_revision: 4,
                    require: TitleAirRequirement::OnAir,
                },
            })
        );
        assert_eq!(
            TitleIntent::DiscardTitlePreview { input: title }.command_payload(Some(&off_air)),
            Ok(CommandPayload::TitlePreview {
                input: WireInputId::from_domain(title),
                operation: TitlePreviewOperation::Discard,
            })
        );
        assert_eq!(
            TitleIntent::InitScoreboard {
                input: title,
                preset: ScoreboardPreset::Basketball,
                home_name: "Home".into(),
                home_abbreviation: "HOME".into(),
                away_name: "Away".into(),
                away_abbreviation: "AWAY".into(),
            }
            .command_payload(Some(&off_air)),
            Ok(CommandPayload::Scoreboard {
                input: WireInputId::from_domain(title),
                operation: ScoreboardOperation::Init {
                    preset: ScoreboardPreset::Basketball,
                    home_name: "Home".into(),
                    home_abbreviation: "HOME".into(),
                    away_name: "Away".into(),
                    away_abbreviation: "AWAY".into(),
                },
            })
        );
        assert_eq!(
            TitleIntent::ScoreboardAction {
                input: title,
                expected_revision: 5,
                entries: vec![entry("home.score", "2")],
            }
            .command_payload(Some(&off_air)),
            Ok(CommandPayload::Scoreboard {
                input: WireInputId::from_domain(title),
                operation: ScoreboardOperation::Action {
                    expected_revision: 5,
                    entries: vec![entry("home.score", "2")],
                },
            })
        );
        assert_eq!(
            TitleIntent::SetCrawlTexts {
                input: title,
                texts: vec!["Hello".into(), "World".into()],
            }
            .command_payload(Some(&off_air)),
            Ok(CommandPayload::Crawl {
                input: WireInputId::from_domain(title),
                operation: CrawlOperation::SetTexts {
                    texts: vec!["Hello".into(), "World".into()],
                },
            })
        );
        assert_eq!(
            TitleIntent::SetCrawlDocument {
                input: title,
                document: crawl_document(),
            }
            .command_payload(Some(&off_air)),
            Ok(CommandPayload::Crawl {
                input: WireInputId::from_domain(title),
                operation: CrawlOperation::SetDocument {
                    document: crawl_document(),
                },
            })
        );
        assert_eq!(
            TitleIntent::SetTitleFieldExposure {
                input: title,
                field: field(1),
                exposed: false,
            }
            .command_payload(Some(&off_air)),
            Ok(CommandPayload::SetTitleFieldExposure {
                input: WireInputId::from_domain(title),
                field: field(1),
                exposed: false,
            })
        );
        let animation = CommandPayload::StretchTitleAnimation {
            input: WireInputId::from_domain(title),
            base_revision: 7,
            phase: Phase::Out,
            frames: 20,
        };
        assert_eq!(
            TitleIntent::TitleAnimation(animation.clone()).command_payload(Some(&off_air)),
            Ok(animation)
        );
        // Non-commands and missing views are refused.
        assert_eq!(
            TitleIntent::RequestTitlePreviewState { input: title }.command_payload(Some(&off_air)),
            Err(TitleRefusal::NotACommand)
        );
        assert_eq!(
            TitleIntent::TitlePreview(preview_request("p-1", title))
                .command_payload(Some(&off_air)),
            Err(TitleRefusal::NotACommand)
        );
        assert_eq!(
            TitleIntent::SetCrawlTexts {
                input: title,
                texts: vec!["Hello".into()],
            }
            .command_payload(None),
            Err(TitleRefusal::Session(Refusal::NotSynchronized))
        );
    }

    #[test]
    fn request_payloads_are_exact_for_status_reads_and_cursor_operations() {
        let view = fixture_view(false);
        let title = input(3);
        let wire = WireInputId::from_domain(title);
        assert_eq!(
            TitleIntent::RequestTitlePreviewState { input: title }
                .request_payload("p-1", Some(&view)),
            Ok(TitleRequest::TitlePreviewState(TitlePreviewStateRequest {
                protocol: CURRENT_PROTOCOL_VERSION,
                request_id: "p-1".into(),
                input: wire,
            }))
        );
        assert_eq!(
            TitleIntent::RequestScoreboardState { input: title }
                .request_payload("s-1", Some(&view)),
            Ok(TitleRequest::ScoreboardState(ScoreboardStateRequest {
                protocol: CURRENT_PROTOCOL_VERSION,
                request_id: "s-1".into(),
                input: wire,
            }))
        );
        assert_eq!(
            TitleIntent::RequestCrawlState { input: title }.request_payload("c-1", Some(&view)),
            Ok(TitleRequest::CrawlState(CrawlStateRequest {
                protocol: CURRENT_PROTOCOL_VERSION,
                request_id: "c-1".into(),
                input: wire,
            }))
        );
        let operation = TitleRowCursorOperation::Load {
            rows: vec![row(&[("Home", "Ana")])],
            edge: TitleRowCursorEdge::Wrap,
        };
        assert_eq!(
            TitleIntent::TitleRowCursor {
                input: title,
                operation: operation.clone(),
            }
            .request_payload("r-1", Some(&view)),
            Ok(TitleRequest::TitleRowCursor(TitleRowCursorRequest {
                protocol: CURRENT_PROTOCOL_VERSION,
                request_id: "r-1".into(),
                input: wire,
                operation,
            }))
        );
        let request = TitleIntent::TitleRowCursor {
            input: title,
            operation: TitleRowCursorOperation::Stage {
                policy: TitlePreviewPolicy::KeepLiveOnError,
            },
        }
        .request_payload("r-2", Some(&view))
        .unwrap();
        assert_eq!(request.kind(), TitleRequestKind::TitleRowCursor);
        assert_eq!(request.input(), title);
        assert_eq!(request.request_id(), "r-2");
        assert_eq!(
            TitleIntent::TitleRowCursor {
                input: title,
                operation: TitleRowCursorOperation::Status,
            }
            .request_payload("bad id", Some(&view)),
            Err(TitleRefusal::InvalidRequestId)
        );
        assert_eq!(
            TitleIntent::RequestCrawlState { input: title }.request_payload("", Some(&view)),
            Err(TitleRefusal::InvalidRequestId)
        );
        assert_eq!(
            TitleIntent::SetCrawlDocument {
                input: title,
                document: crawl_document(),
            }
            .request_payload("c-1", Some(&view)),
            Err(TitleRefusal::NotARequest)
        );
        let preview = preview_request("p-2", title);
        assert_eq!(
            TitleIntent::TitlePreview(preview.clone()).into_preview_request(),
            Ok(preview)
        );
        assert_eq!(
            TitleIntent::RequestCrawlState { input: title }.into_preview_request(),
            Err(TitleRefusal::NotARequest)
        );
    }

    #[test]
    fn row_validation_covers_empty_duplicates_control_bounds_and_encoded_size() {
        assert_eq!(validate_title_row(&[]), Err(TitleRowError::Empty));
        assert_eq!(
            validate_title_row(&row(&[("", "x")])),
            Err(TitleRowError::EmptyField { index: 0 })
        );
        let too_many = vec![
            TitleRowValue {
                field: "f".into(),
                value: "v".into(),
            };
            MAX_TITLE_ROW_VALUES + 1
        ];
        assert_eq!(
            validate_title_row(&too_many),
            Err(TitleRowError::TooManyValues {
                count: MAX_TITLE_ROW_VALUES + 1,
                maximum: MAX_TITLE_ROW_VALUES,
            })
        );
        let long_field = "f".repeat(MAX_TITLE_ROW_FIELD_BYTES + 1);
        assert_eq!(
            validate_title_row(&row(&[(long_field.as_str(), "x")])),
            Err(TitleRowError::FieldTooLong {
                index: 0,
                bytes: MAX_TITLE_ROW_FIELD_BYTES + 1,
                maximum: MAX_TITLE_ROW_FIELD_BYTES,
            })
        );
        assert_eq!(
            validate_title_row(&row(&[("bad\nfield", "x")])),
            Err(TitleRowError::FieldControlCharacter { index: 0 })
        );
        let long_value = "v".repeat(MAX_TITLE_ROW_VALUE_BYTES + 1);
        assert_eq!(
            validate_title_row(&row(&[("Home", long_value.as_str())])),
            Err(TitleRowError::ValueTooLong {
                index: 0,
                bytes: MAX_TITLE_ROW_VALUE_BYTES + 1,
                maximum: MAX_TITLE_ROW_VALUE_BYTES,
            })
        );
        assert_eq!(
            validate_title_row(&row(&[("Home", "bad\0value")])),
            Err(TitleRowError::ValueControlCharacter { index: 0 })
        );
        assert_eq!(
            validate_title_row(&row(&[("Home", "a"), ("Home", "b")])),
            Err(TitleRowError::DuplicateField { index: 1 })
        );
        // 128 values each 4096 bytes exceed the 48 KiB encoded row bound
        // before the count bound is reached.
        let values: Vec<TitleRowValue> = (0..24)
            .map(|index| TitleRowValue {
                field: format!("field-{index}"),
                value: "v".repeat(MAX_TITLE_ROW_VALUE_BYTES),
            })
            .collect();
        assert!(matches!(
            validate_title_row(&values),
            Err(TitleRowError::EncodedTooLarge { .. })
        ));
        assert_eq!(
            validate_title_row(&row(&[("Home", "Ana"), ("Away", "Bea")])),
            Ok(())
        );
    }

    #[test]
    fn cursor_validation_covers_rows_select_key_and_encoded_size() {
        assert_eq!(
            validate_title_cursor_rows(&[]),
            Err(TitleCursorError::EmptyRows)
        );
        assert_eq!(
            validate_title_cursor_rows(&[Vec::new()]),
            Err(TitleCursorError::EmptyRow { index: 0 })
        );
        assert_eq!(
            validate_title_cursor_rows(&[row(&[("", "x")])]),
            Err(TitleCursorError::Row {
                index: 0,
                error: TitleRowError::EmptyField { index: 0 },
            })
        );
        let too_many: Vec<Vec<TitleRowValue>> = (0..=MAX_TITLE_ROW_CURSOR_ROWS)
            .map(|_| row(&[("Home", "Ana")]))
            .collect();
        assert_eq!(
            validate_title_cursor_rows(&too_many),
            Err(TitleCursorError::TooManyRows {
                count: MAX_TITLE_ROW_CURSOR_ROWS + 1,
                maximum: MAX_TITLE_ROW_CURSOR_ROWS,
            })
        );
        let rows: Vec<Vec<TitleRowValue>> = (0..MAX_TITLE_ROW_CURSOR_ROWS)
            .map(|_| row(&[("field", &"v".repeat(MAX_TITLE_ROW_VALUE_BYTES))]))
            .collect();
        assert!(matches!(
            validate_title_cursor_rows(&rows),
            Err(TitleCursorError::EncodedTooLarge { .. })
        ));
        assert_eq!(
            validate_title_row_cursor_operation(&TitleRowCursorOperation::SelectWhere {
                key: String::new(),
                value: "x".into(),
            }),
            Err(TitleCursorError::EmptySelectKey)
        );
        assert_eq!(
            validate_title_row_cursor_operation(&TitleRowCursorOperation::SelectWhere {
                key: "k".repeat(MAX_TITLE_ROW_FIELD_BYTES + 1),
                value: "x".into(),
            }),
            Err(TitleCursorError::SelectKeyTooLong {
                bytes: MAX_TITLE_ROW_FIELD_BYTES + 1,
                maximum: MAX_TITLE_ROW_FIELD_BYTES,
            })
        );
        assert_eq!(
            validate_title_row_cursor_operation(&TitleRowCursorOperation::SelectWhere {
                key: "Home\t".into(),
                value: "x".into(),
            }),
            Err(TitleCursorError::SelectKeyControlCharacter)
        );
        assert_eq!(
            validate_title_row_cursor_operation(&TitleRowCursorOperation::SelectWhere {
                key: "Home".into(),
                value: "v".repeat(MAX_TITLE_ROW_VALUE_BYTES + 1),
            }),
            Err(TitleCursorError::SelectValueTooLong {
                bytes: MAX_TITLE_ROW_VALUE_BYTES + 1,
                maximum: MAX_TITLE_ROW_VALUE_BYTES,
            })
        );
        assert_eq!(
            validate_title_row_cursor_operation(&TitleRowCursorOperation::SelectWhere {
                key: "Home".into(),
                value: "bad\0".into(),
            }),
            Err(TitleCursorError::SelectValueControlCharacter)
        );
        assert_eq!(
            validate_title_row_cursor_operation(&TitleRowCursorOperation::Navigate {
                navigation: TitleRowCursorNavigation::First,
            }),
            Ok(())
        );
    }

    #[test]
    fn preview_validation_covers_protocol_size_frame_and_fields() {
        let title = input(3);
        let valid = preview_request("p-1", title);
        assert_eq!(validate_title_preview_request(&valid), Ok(()));
        let mut mismatch = valid.clone();
        mismatch.protocol = fm_protocol::ProtocolVersion::new(1, 0);
        assert_eq!(
            validate_title_preview_request(&mismatch),
            Err(TitlePreviewError::ProtocolMismatch)
        );
        let mut bad_id = valid.clone();
        bad_id.request_id = "bad id".into();
        assert_eq!(
            validate_title_preview_request(&bad_id),
            Err(TitlePreviewError::InvalidRequestId)
        );
        let mut bad_width = valid.clone();
        bad_width.width = MAX_TITLE_PREVIEW_WIDTH + 1;
        assert_eq!(
            validate_title_preview_request(&bad_width),
            Err(TitlePreviewError::WidthOutOfRange {
                width: MAX_TITLE_PREVIEW_WIDTH + 1,
                maximum: MAX_TITLE_PREVIEW_WIDTH,
            })
        );
        let mut bad_height = valid.clone();
        bad_height.height = 0;
        assert_eq!(
            validate_title_preview_request(&bad_height),
            Err(TitlePreviewError::HeightOutOfRange {
                height: 0,
                maximum: MAX_TITLE_PREVIEW_HEIGHT,
            })
        );
        let mut bad_frame = valid.clone();
        bad_frame.sample = TitlePreviewSample::Out {
            frame: MAX_PHASE_FRAMES + 1,
        };
        assert_eq!(
            validate_title_preview_request(&bad_frame),
            Err(TitlePreviewError::FrameOutOfRange {
                frame: MAX_PHASE_FRAMES + 1,
                maximum: MAX_PHASE_FRAMES,
            })
        );
        let mut too_many = valid.clone();
        too_many.fields = (1..=MAX_TITLE_FIELDS as u128 + 1)
            .map(|index| TitleFieldUpdate {
                field: field(index),
                value: text("x"),
            })
            .collect();
        assert_eq!(
            validate_title_preview_request(&too_many),
            Err(TitlePreviewError::TooManyFields {
                count: MAX_TITLE_FIELDS + 1,
                maximum: MAX_TITLE_FIELDS,
            })
        );
        let mut unsorted = valid.clone();
        unsorted.fields = vec![
            TitleFieldUpdate {
                field: field(2),
                value: text("b"),
            },
            TitleFieldUpdate {
                field: field(1),
                value: text("a"),
            },
        ];
        assert_eq!(
            validate_title_preview_request(&unsorted),
            Err(TitlePreviewError::FieldNotAscending { index: 1 })
        );
        let mut long_text = valid.clone();
        long_text.fields = vec![TitleFieldUpdate {
            field: field(1),
            value: text(&"a".repeat(MAX_TITLE_TEXT_CHARS + 1)),
        }];
        assert_eq!(
            validate_title_preview_request(&long_text),
            Err(TitlePreviewError::TextTooLong {
                index: 0,
                chars: MAX_TITLE_TEXT_CHARS + 1,
                maximum: MAX_TITLE_TEXT_CHARS,
            })
        );
        let mut empty_image = valid.clone();
        empty_image.fields = vec![TitleFieldUpdate {
            field: field(1),
            value: TitleFieldValue::Image {
                asset_uri: "  ".into(),
            },
        }];
        assert_eq!(
            validate_title_preview_request(&empty_image),
            Err(TitlePreviewError::EmptyImageAsset { index: 0 })
        );
        let mut too_large = valid;
        too_large.fields = vec![
            TitleFieldUpdate {
                field: field(1),
                value: text(&"a".repeat(4_096)),
            },
            TitleFieldUpdate {
                field: field(2),
                value: text(&"b".repeat(4_096)),
            },
            TitleFieldUpdate {
                field: field(3),
                value: text(&"c".repeat(4_096)),
            },
            TitleFieldUpdate {
                field: field(4),
                value: text("d"),
            },
        ];
        assert_eq!(
            validate_title_preview_request(&too_large),
            Err(TitlePreviewError::ContentTooLarge {
                bytes: 4_096 * 3 + 1,
                maximum: MAX_TITLE_CONTENT_BYTES,
            })
        );
    }

    #[test]
    fn scoreboard_validation_covers_team_text_and_external_entries() {
        assert_eq!(
            validate_scoreboard_team_texts("Home", "HOME", "Away", "AWAY"),
            Ok(())
        );
        let long = "x".repeat(MAX_SCOREBOARD_TEXT_CHARS + 1);
        assert_eq!(
            validate_scoreboard_team_texts(&long, "HOME", "Away", "AWAY"),
            Err(ScoreboardInitError::TextTooLong {
                field: ScoreboardTeamField::HomeName,
                chars: MAX_SCOREBOARD_TEXT_CHARS + 1,
                maximum: MAX_SCOREBOARD_TEXT_CHARS,
            })
        );
        assert_eq!(
            validate_scoreboard_team_texts("Home", "HO\nME", "Away", "AWAY"),
            Err(ScoreboardInitError::ControlCharacter {
                field: ScoreboardTeamField::HomeAbbreviation,
            })
        );
        for valid in [
            ("home.name", "Harbor"),
            ("away.abbreviation", "AWY"),
            ("home.score", "42"),
            ("home.score.delta", "-1"),
            ("away.player", ""),
            ("away.player", "23 Jane Doe"),
            ("home.roster.add", "12 Pat"),
            ("home.roster.remove", "0"),
            ("away.roster.select", ""),
            ("away.roster.select", "3"),
            ("home.roster.number", "23"),
            ("away.roster.clear", "true"),
            ("period", "2"),
            ("clock.ms", "600000"),
            ("clock.format", "minutes_seconds_tenths"),
            ("clock.running", "true"),
            ("shot_clock.ms", "24000"),
            ("shot_clock.duration", "24000"),
            ("shot_clock.format", "hours_minutes_seconds"),
            ("shot_clock.running", "false"),
        ] {
            assert_eq!(
                validate_scoreboard_entries(&[entry(valid.0, valid.1)]),
                Ok(()),
                "{valid:?}"
            );
        }
        assert_eq!(validate_scoreboard_entries(&[]), Ok(()));
        assert_eq!(
            validate_scoreboard_entries(&[entry("", "1")]),
            Err(ScoreboardEntryError::EmptyKey { index: 0 })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry(&"k".repeat(MAX_SCOREBOARD_KEY_BYTES + 1), "1")]),
            Err(ScoreboardEntryError::KeyTooLong {
                index: 0,
                bytes: MAX_SCOREBOARD_KEY_BYTES + 1,
                maximum: MAX_SCOREBOARD_KEY_BYTES,
            })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry("home\nscore", "1")]),
            Err(ScoreboardEntryError::KeyControlCharacter { index: 0 })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry(
                "home.score",
                &"v".repeat(MAX_SCOREBOARD_VALUE_BYTES + 1)
            )]),
            Err(ScoreboardEntryError::ValueTooLong {
                index: 0,
                bytes: MAX_SCOREBOARD_VALUE_BYTES + 1,
                maximum: MAX_SCOREBOARD_VALUE_BYTES,
            })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry("home.score", "1\0")]),
            Err(ScoreboardEntryError::ValueControlCharacter { index: 0 })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry(
                "home.name",
                &"x".repeat(MAX_SCOREBOARD_TEXT_CHARS + 1)
            )]),
            Err(ScoreboardEntryError::ValueTextTooLong {
                index: 0,
                chars: MAX_SCOREBOARD_TEXT_CHARS + 1,
                maximum: MAX_SCOREBOARD_TEXT_CHARS,
            })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry("home.unknown", "1")]),
            Err(ScoreboardEntryError::UnknownKey { index: 0 })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry("home.score", "1.5")]),
            Err(ScoreboardEntryError::InvalidValue { index: 0 })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry("clock.running", "yes")]),
            Err(ScoreboardEntryError::InvalidValue { index: 0 })
        );
        assert_eq!(
            validate_scoreboard_entries(&[entry("home.roster.add", "  ")]),
            Err(ScoreboardEntryError::InvalidValue { index: 0 })
        );
        let too_many = vec![entry("home.score", "1"); MAX_SCOREBOARD_ENTRIES + 1];
        assert_eq!(
            validate_scoreboard_entries(&too_many),
            Err(ScoreboardEntryError::TooManyEntries {
                count: MAX_SCOREBOARD_ENTRIES + 1,
                maximum: MAX_SCOREBOARD_ENTRIES,
            })
        );
        let large = vec![entry("home.name", &"x".repeat(MAX_SCOREBOARD_TEXT_CHARS)); 32];
        assert_eq!(validate_scoreboard_entries(&large), Ok(()));
        let huge = vec![
            entry("home.name", &"x".repeat(MAX_SCOREBOARD_TEXT_CHARS));
            MAX_SCOREBOARD_ENTRIES
        ];
        assert!(validate_scoreboard_entries(&huge).is_ok());
    }

    #[test]
    fn crawl_validation_covers_texts_and_document_shape() {
        assert_eq!(
            validate_crawl_texts(&[]),
            Err(CrawlValidationError::EmptyTexts)
        );
        assert_eq!(
            validate_crawl_texts(&["Hello".into(), "World".into()]),
            Ok(())
        );
        assert_eq!(
            validate_crawl_texts(&["  ".into()]),
            Err(CrawlValidationError::BlankText { index: 0 })
        );
        assert_eq!(
            validate_crawl_texts(&["line\nbreak".into()]),
            Err(CrawlValidationError::TextControlCharacter { index: 0 })
        );
        assert_eq!(
            validate_crawl_texts(&["x".repeat(MAX_CRAWL_TEXT_CHARS + 1)]),
            Err(CrawlValidationError::TextTooLong {
                index: 0,
                chars: MAX_CRAWL_TEXT_CHARS + 1,
                maximum: MAX_CRAWL_TEXT_CHARS,
            })
        );
        let too_many = vec!["x".to_owned(); MAX_CRAWL_TEXTS + 1];
        assert_eq!(
            validate_crawl_texts(&too_many),
            Err(CrawlValidationError::TooManyTexts {
                count: MAX_CRAWL_TEXTS + 1,
                maximum: MAX_CRAWL_TEXTS,
            })
        );
        let large = vec!["x".repeat(MAX_CRAWL_TEXT_CHARS); MAX_CRAWL_TEXTS];
        assert_eq!(
            validate_crawl_texts(&large),
            Err(CrawlValidationError::TextsTooLarge {
                bytes: crawl_texts_encoded_len(&large),
                maximum: MAX_FIELD_VALUE_BYTES,
            })
        );
        assert_eq!(
            validate_crawl_document(""),
            Err(CrawlValidationError::EmptyDocument)
        );
        assert_eq!(
            validate_crawl_document(&"x".repeat(MAX_CRAWL_DOCUMENT_BYTES + 1)),
            Err(CrawlValidationError::DocumentTooLarge {
                bytes: MAX_CRAWL_DOCUMENT_BYTES + 1,
                maximum: MAX_CRAWL_DOCUMENT_BYTES,
            })
        );
        assert_eq!(
            validate_crawl_document("freemix-crawl 2\n"),
            Err(CrawlValidationError::InvalidDocumentHeader)
        );
        assert_eq!(
            validate_crawl_document("freemix-crawl 1\nmode crawl\n"),
            Err(CrawlValidationError::InvalidDocument)
        );
        let mut bad_items = crawl_document();
        bad_items = bad_items.replace("items 1", "items 2");
        assert_eq!(
            validate_crawl_document(&bad_items),
            Err(CrawlValidationError::InvalidDocument)
        );
        assert_eq!(validate_crawl_document(&crawl_document()), Ok(()));
    }

    #[test]
    fn invalid_inputs_air_mismatch_and_animation_payloads_are_refused() {
        let off_air = fixture_view(false);
        let on_air = fixture_view(true);
        let gate = gate(StudioConnectionStatus::Ready);
        let title = input(3);
        assert_eq!(
            gate.resolve(
                Some(&off_air),
                TitleIntent::SetCrawlTexts {
                    input: input(99),
                    texts: vec!["Hello".into()],
                }
            ),
            Err(TitleRefusal::UnknownTitle(input(99)))
        );
        assert_eq!(
            gate.resolve(
                Some(&off_air),
                TitleIntent::SetTitleRow {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OnAir,
                    values: row(&[("Home", "Ana")]),
                    keep_live: true,
                }
            ),
            Err(TitleRefusal::OffAir)
        );
        assert_eq!(
            gate.resolve(
                Some(&on_air),
                TitleIntent::CommitTitlePreview {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                }
            ),
            Err(TitleRefusal::OnAir)
        );
        assert_eq!(
            gate.resolve(
                Some(&off_air),
                TitleIntent::SetTitleRow {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                    values: Vec::new(),
                    keep_live: true,
                }
            ),
            Err(TitleRefusal::InvalidRow(TitleRowError::Empty))
        );
        let mut bad_preview = preview_request("p-1", title);
        bad_preview.width = MAX_TITLE_PREVIEW_WIDTH + 1;
        assert_eq!(
            gate.resolve(Some(&off_air), TitleIntent::TitlePreview(bad_preview)),
            Err(TitleRefusal::InvalidPreview(
                TitlePreviewError::WidthOutOfRange {
                    width: MAX_TITLE_PREVIEW_WIDTH + 1,
                    maximum: MAX_TITLE_PREVIEW_WIDTH,
                }
            ))
        );
        assert_eq!(
            gate.resolve(
                Some(&off_air),
                TitleIntent::TitleAnimation(CommandPayload::Cut)
            ),
            Err(TitleRefusal::InvalidAnimationPayload)
        );
        assert_eq!(
            gate.resolve(
                Some(&off_air),
                TitleIntent::TitleRowCursor {
                    input: title,
                    operation: TitleRowCursorOperation::Bind {
                        base_revision: 4,
                        require: TitleAirRequirement::OnAir,
                        keep_live: true,
                    },
                }
            ),
            Err(TitleRefusal::OffAir)
        );
    }

    #[test]
    fn state_aware_resolution_refuses_stale_rows_exposure_and_preview_commits() {
        let off_air = fixture_view(false);
        let on_air = fixture_view(true);
        let gate = gate(StudioConnectionStatus::Ready);
        let state = observed_state();
        let title = input(3);
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &state,
                TitleIntent::SetTitleRow {
                    input: title,
                    base_revision: 3,
                    require: TitleAirRequirement::OffAir,
                    values: row(&[("Home", "Ana")]),
                    keep_live: true,
                }
            ),
            Err(TitleRefusal::StaleTitleRevision {
                expected: 4,
                provided: 3,
            })
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &state,
                TitleIntent::SetTitleRow {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                    values: row(&[("Unknown", "Ana")]),
                    keep_live: true,
                }
            ),
            Err(TitleRefusal::UnknownRowField { index: 0 })
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &state,
                TitleIntent::SetTitleRow {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                    values: row(&[("Home", "Bea")]),
                    keep_live: true,
                }
            ),
            Ok(TitleIntent::SetTitleRow {
                input: title,
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
                values: row(&[("Home", "Bea")]),
                keep_live: true,
            })
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &state,
                TitleIntent::StageTitlePreview {
                    input: title,
                    values: row(&[("Unknown", "Bea")]),
                    policy: TitlePreviewPolicy::RequireComplete,
                }
            ),
            Err(TitleRefusal::UnknownRowField { index: 0 })
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &state,
                TitleIntent::CommitTitlePreview {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                }
            ),
            Err(TitleRefusal::NotStaged)
        );
        let mut staged_state = state.clone();
        staged_state.apply_preview_state_response(preview_state_response(
            "p-1",
            2,
            4,
            false,
            Some((2, Vec::new())),
        ));
        staged_state.apply_preview_state_response(preview_state_response(
            "p-2",
            2,
            4,
            false,
            Some((1, Vec::new())),
        ));
        // The stored preview stage was computed against preview revision 1
        // while live preview is revision 2.
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &staged_state,
                TitleIntent::CommitTitlePreview {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                }
            ),
            Err(TitleRefusal::StalePreview { staged: 1, live: 2 })
        );
        let mut fresh_state = state.clone();
        fresh_state.apply_preview_state_response(preview_state_response(
            "p-3",
            2,
            4,
            false,
            Some((2, Vec::new())),
        ));
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &fresh_state,
                TitleIntent::CommitTitlePreview {
                    input: title,
                    base_revision: 3,
                    require: TitleAirRequirement::OffAir,
                }
            ),
            Err(TitleRefusal::StaleTitleRevision {
                expected: 4,
                provided: 3,
            })
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&on_air),
                &fresh_state,
                TitleIntent::CommitTitlePreview {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                }
            ),
            Err(TitleRefusal::OnAir)
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &fresh_state,
                TitleIntent::CommitTitlePreview {
                    input: title,
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                }
            ),
            Ok(TitleIntent::CommitTitlePreview {
                input: title,
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
            })
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &state,
                TitleIntent::SetTitleFieldExposure {
                    input: title,
                    field: field(99),
                    exposed: false,
                }
            ),
            Err(TitleRefusal::UnknownField(field(99)))
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&off_air),
                &state,
                TitleIntent::SetTitleFieldExposure {
                    input: title,
                    field: field(1),
                    exposed: false,
                }
            ),
            Ok(TitleIntent::SetTitleFieldExposure {
                input: title,
                field: field(1),
                exposed: false,
            })
        );
    }

    #[test]
    fn state_aware_cursor_scoreboard_crawl_animation_and_preview_checks() {
        let view = fixture_view(false);
        let gate = gate(StudioConnectionStatus::Ready);
        let title = input(3);
        let mut state = observed_state();
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitleRowCursor {
                    input: title,
                    operation: TitleRowCursorOperation::Stage {
                        policy: TitlePreviewPolicy::RequireComplete,
                    },
                }
            ),
            Err(TitleRefusal::NoCursorRows)
        );
        state.apply_cursor_response(cursor_response("r-1", true, 3, None));
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitleRowCursor {
                    input: title,
                    operation: TitleRowCursorOperation::Stage {
                        policy: TitlePreviewPolicy::RequireComplete,
                    },
                }
            ),
            Err(TitleRefusal::NoCursorSelection)
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitleRowCursor {
                    input: title,
                    operation: TitleRowCursorOperation::Navigate {
                        navigation: TitleRowCursorNavigation::Index { index: 3 },
                    },
                }
            ),
            Err(TitleRefusal::CursorIndexOutOfRange { index: 3, rows: 3 })
        );
        state.apply_cursor_response(cursor_response("r-2", true, 3, Some(1)));
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitleRowCursor {
                    input: title,
                    operation: TitleRowCursorOperation::Bind {
                        base_revision: 3,
                        require: TitleAirRequirement::OffAir,
                        keep_live: true,
                    },
                }
            ),
            Err(TitleRefusal::StaleTitleRevision {
                expected: 4,
                provided: 3,
            })
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitleRowCursor {
                    input: title,
                    operation: TitleRowCursorOperation::Bind {
                        base_revision: 4,
                        require: TitleAirRequirement::OffAir,
                        keep_live: false,
                    },
                }
            ),
            Ok(TitleIntent::TitleRowCursor {
                input: title,
                operation: TitleRowCursorOperation::Bind {
                    base_revision: 4,
                    require: TitleAirRequirement::OffAir,
                    keep_live: false,
                },
            })
        );

        state.apply_scoreboard_state_response(scoreboard_response("s-1", None));
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::ScoreboardAction {
                    input: title,
                    expected_revision: 1,
                    entries: vec![entry("home.score", "1")],
                }
            ),
            Err(TitleRefusal::NoScoreboard)
        );
        state
            .apply_scoreboard_state_response(scoreboard_response("s-2", Some(scoreboard_state(5))));
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::ScoreboardAction {
                    input: title,
                    expected_revision: 4,
                    entries: vec![entry("home.score", "1")],
                }
            ),
            Err(TitleRefusal::StaleScoreboardRevision {
                expected: 5,
                provided: 4,
            })
        );
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::ScoreboardAction {
                    input: title,
                    expected_revision: 5,
                    entries: vec![entry("home.score", "1")],
                }
            ),
            Ok(TitleIntent::ScoreboardAction {
                input: title,
                expected_revision: 5,
                entries: vec![entry("home.score", "1")],
            })
        );

        state.apply_crawl_state_response(crawl_response("c-1", None));
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::SetCrawlTexts {
                    input: title,
                    texts: vec!["Hello".into()],
                }
            ),
            Err(TitleRefusal::NoCrawl)
        );
        state.apply_crawl_state_response(crawl_response("c-2", Some(crawl_document())));
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::SetCrawlDocument {
                    input: title,
                    document: crawl_document(),
                }
            ),
            Ok(TitleIntent::SetCrawlDocument {
                input: title,
                document: crawl_document(),
            })
        );

        let stale_animation = CommandPayload::SetTitleAnimation {
            input: WireInputId::from_domain(title),
            base_revision: 6,
            clip: Box::new(animation_clip(10)),
        };
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitleAnimation(stale_animation)
            ),
            Err(TitleRefusal::StaleAnimationRevision {
                expected: 7,
                provided: 6,
            })
        );
        let fresh_animation = CommandPayload::SetTitleAnimation {
            input: WireInputId::from_domain(title),
            base_revision: 7,
            clip: Box::new(animation_clip(10)),
        };
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitleAnimation(fresh_animation.clone())
            ),
            Ok(TitleIntent::TitleAnimation(fresh_animation))
        );

        let mut preview = preview_request("p-1", title);
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitlePreview(preview.clone())
            ),
            Ok(TitleIntent::TitlePreview(preview.clone()))
        );
        preview.fields = vec![TitleFieldUpdate {
            field: field(99),
            value: text("x"),
        }];
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitlePreview(preview.clone())
            ),
            Err(TitleRefusal::UnknownPreviewField { index: 0 })
        );
        preview.fields = vec![TitleFieldUpdate {
            field: field(1),
            value: TitleFieldValue::Number(7),
        }];
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitlePreview(preview.clone())
            ),
            Err(TitleRefusal::PreviewFieldTypeMismatch {
                index: 0,
                expected: FieldType::Text,
                actual: FieldType::Number,
            })
        );
        preview.fields = vec![TitleFieldUpdate {
            field: field(1),
            value: text("Bea"),
        }];
        assert_eq!(
            gate.resolve_with_state(
                Some(&view),
                &state,
                TitleIntent::TitlePreview(preview.clone())
            ),
            Ok(TitleIntent::TitlePreview(preview))
        );
    }

    #[test]
    fn pending_reads_commands_and_responses_follow_cancel_and_finish_rules() {
        let view = fixture_view(false);
        let gate = gate(StudioConnectionStatus::Ready);
        let title = input(3);
        let mut state = TitleState::default();
        assert_eq!(
            state.begin_read(TitleRequestKind::TitlePreviewState, title, "bad id"),
            Err(TitleRefusal::InvalidRequestId)
        );
        let read = state
            .begin_read(TitleRequestKind::TitlePreviewState, title, "p-1")
            .unwrap();
        assert_eq!(read.request_id, "p-1");
        assert_eq!(
            state.begin_read(TitleRequestKind::TitlePreviewState, title, "p-2"),
            Err(TitleRefusal::ReadPending(
                TitleRequestKind::TitlePreviewState
            ))
        );
        // A different kind is independent.
        assert!(
            state
                .begin_read(TitleRequestKind::CrawlState, title, "c-1")
                .is_ok()
        );
        let intent = TitleIntent::RequestTitlePreviewState { input: title };
        assert_eq!(
            gate.resolve_with_state(Some(&view), &state, intent.clone()),
            Err(TitleRefusal::ReadPending(
                TitleRequestKind::TitlePreviewState
            ))
        );
        assert!(!state.complete_read(TitleRequestKind::TitlePreviewState, "other"));
        assert!(
            !state.apply_preview_state_response(preview_state_response(
                "p-other", 0, 4, false, None,
            ))
        );
        assert!(
            state
                .pending_read(TitleRequestKind::TitlePreviewState)
                .is_some()
        );
        assert!(
            state.apply_preview_state_response(preview_state_response("p-1", 0, 4, false, None,))
        );
        assert!(
            state
                .pending_read(TitleRequestKind::TitlePreviewState)
                .is_none()
        );
        assert_eq!(
            gate.resolve_with_state(Some(&view), &state, intent.clone()),
            Ok(intent)
        );
        assert_eq!(
            state
                .cancel_read(TitleRequestKind::CrawlState)
                .map(|read| read.request_id),
            Some("c-1".to_owned())
        );
        assert!(
            state
                .begin_read(TitleRequestKind::CrawlState, title, "c-2")
                .is_ok()
        );
        assert!(state.abandon_read(TitleRequestKind::CrawlState, "c-2"));
        assert!(state.pending_read(TitleRequestKind::CrawlState).is_none());

        assert_eq!(
            state.begin_command(title, TitleCommandKind::SetTitleRow),
            Ok(())
        );
        assert_eq!(
            state.begin_command(title, TitleCommandKind::ScoreboardAction),
            Err(TitleRefusal::Pending)
        );
        let command = TitleIntent::SetTitleRow {
            input: title,
            base_revision: 4,
            require: TitleAirRequirement::OffAir,
            values: row(&[("Home", "Ana")]),
            keep_live: true,
        };
        assert_eq!(
            gate.resolve_with_state(Some(&view), &state, command.clone()),
            Err(TitleRefusal::Pending)
        );
        assert!(!state.finish_command(title, TitleCommandKind::ScoreboardAction));
        assert!(state.pending_command(title).is_some());
        assert!(state.finish_command(title, TitleCommandKind::SetTitleRow));
        assert!(state.pending_command(title).is_none());
        assert_eq!(
            gate.resolve_with_state(Some(&view), &state, command),
            Ok(TitleIntent::SetTitleRow {
                input: title,
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
                values: row(&[("Home", "Ana")]),
                keep_live: true,
            })
        );
        assert_eq!(state.cancel_command(title), None);
        state
            .begin_command(title, TitleCommandKind::DiscardTitlePreview)
            .unwrap();
        assert_eq!(
            state.cancel_command(title),
            Some(TitleCommandKind::DiscardTitlePreview)
        );
        assert_eq!(
            TitleRefusal::ReadPending(TitleRequestKind::TitleRowCursor)
                .text(Locale::new(Language::Spanish)),
            "un comando de este título espera al servidor"
        );
    }

    #[test]
    fn exact_preview_requests_replace_supersede_cancel_and_reset() {
        let title = input(3);
        let mut state = TitleState::default();
        assert_eq!(
            state.begin_preview(title, "bad id"),
            Err(TitleRefusal::InvalidRequestId)
        );
        assert_eq!(state.begin_preview(title, "p-1"), Ok(None));
        let ticket = state.pending_preview().unwrap().clone();
        assert_eq!(ticket.input, title);
        assert_eq!(ticket.request_id, "p-1");
        let replaced = state.begin_preview(title, "p-2").unwrap().unwrap();
        assert_eq!(replaced.request_id, "p-1");
        assert_eq!(
            state
                .pending_preview()
                .map(|preview| preview.request_id.as_str()),
            Some("p-2")
        );
        assert_eq!(
            state.complete_preview("p-1"),
            TitlePreviewAnswer::Superseded
        );
        assert_eq!(state.complete_preview("p-1"), TitlePreviewAnswer::Unknown);
        assert_eq!(state.complete_preview("p-2"), TitlePreviewAnswer::Current);
        assert_eq!(
            state
                .delivered_preview()
                .map(|preview| preview.request_id.as_str()),
            Some("p-2")
        );
        assert_eq!(state.complete_preview("p-2"), TitlePreviewAnswer::Unknown);
        assert!(state.begin_preview(title, "p-3").unwrap().is_none());
        assert!(state.fail_preview("p-3"));
        assert!(!state.fail_preview("p-3"));
        assert!(state.begin_preview(title, "p-4").unwrap().is_none());
        let cancelled = state.cancel_preview().unwrap();
        assert_eq!(cancelled.request_id, "p-4");
        assert_eq!(
            state.complete_preview("p-4"),
            TitlePreviewAnswer::Superseded
        );
        assert!(state.begin_preview(title, "p-5").unwrap().is_none());
        assert!(state.abandon_preview("p-5"));
        assert_eq!(
            state.complete_preview("p-5"),
            TitlePreviewAnswer::Superseded
        );
        state.begin_preview(title, "p-6").unwrap();
        state.reset_previews();
        assert!(state.pending_preview().is_none());
        assert!(state.delivered_preview().is_none());
        assert_eq!(state.complete_preview("p-6"), TitlePreviewAnswer::Unknown);
    }

    #[test]
    fn coalescing_replaces_only_adjacent_exact_previews_and_preserves_order() {
        let title = input(3);
        let first = TitleIntent::TitlePreview(preview_request("p-1", title));
        let second = TitleIntent::TitlePreview(preview_request("p-2", title));
        let stage = TitleIntent::StageTitlePreview {
            input: title,
            values: row(&[("Home", "Ana")]),
            policy: TitlePreviewPolicy::RequireComplete,
        };
        let commit = TitleIntent::CommitTitlePreview {
            input: title,
            base_revision: 4,
            require: TitleAirRequirement::OffAir,
        };
        let read = TitleIntent::RequestTitlePreviewState { input: title };
        assert!(first.is_replaceable());
        assert!(!first.is_ordered());
        assert!(stage.is_ordered());
        assert!(!stage.is_replaceable());
        let mut tail = first.clone();
        assert!(coalesce_adjacent(&mut tail, &second));
        assert_eq!(tail, second);
        assert!(!coalesce_adjacent(&mut tail, &stage));
        assert_eq!(tail, second);
        let mut tail = stage.clone();
        assert!(!coalesce_adjacent(&mut tail, &second));
        assert_eq!(tail, stage);
        let mut tail = second.clone();
        assert!(!coalesce_adjacent(&mut tail, &commit));
        assert_eq!(tail, second);
        let mut tail = read.clone();
        assert!(!coalesce_adjacent(&mut tail, &read));
        let mut queue = PendingQueue::new(3);
        for intent in [stage.clone(), read.clone(), first.clone()] {
            assert_eq!(queue.push_with(intent, coalesce_adjacent), Ok(()));
        }
        // The replaceable preview replaces the tail without consuming room.
        assert_eq!(queue.push_with(second.clone(), coalesce_adjacent), Ok(()));
        assert_eq!(queue.len(), 3);
        // The queue is now full; an ordered command saturates rather than
        // dropping or merging.
        assert_eq!(
            queue.push_with(commit.clone(), coalesce_adjacent),
            Err(QueueFull)
        );
        assert_eq!(queue.len(), 3);
        assert_eq!(queue.drain().collect::<Vec<_>>(), vec![stage, read, second]);
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one deterministic fixture across the whole title workflow
    fn title_workflow_fixture_is_deterministic_across_saturation_refusal_and_reset() {
        type FixtureResult = (
            Vec<CommandPayload>,
            Vec<TitleRequest>,
            Vec<TitleRefusal>,
            TitlePreviewAnswer,
            TitlePreviewAnswer,
            Option<PendingTitleRead>,
            usize,
        );

        #[allow(clippy::too_many_lines)] // one deterministic sequence
        fn run() -> FixtureResult {
            let view = fixture_view(false);
            let gate = gate(StudioConnectionStatus::Ready);
            let title = input(3);
            let mut state = observed_state();
            let mut payloads = Vec::new();
            let mut requests = Vec::new();
            let mut refusals = Vec::new();

            let set_row = TitleIntent::SetTitleRow {
                input: title,
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
                values: row(&[("Home", "Ana"), ("Away", "Bea")]),
                keep_live: true,
            };
            let accepted = gate
                .resolve_with_state(Some(&view), &state, set_row)
                .unwrap();
            payloads.push(accepted.command_payload(Some(&view)).unwrap());
            state
                .begin_command(title, TitleCommandKind::SetTitleRow)
                .unwrap();
            let pending = TitleIntent::ScoreboardAction {
                input: title,
                expected_revision: 0,
                entries: vec![entry("home.score", "1")],
            };
            refusals.push(
                gate.resolve_with_state(Some(&view), &state, pending)
                    .unwrap_err(),
            );
            assert!(state.finish_command(title, TitleCommandKind::SetTitleRow));

            let read = TitleIntent::RequestTitlePreviewState { input: title };
            let accepted = gate.resolve_with_state(Some(&view), &state, read).unwrap();
            let request = accepted
                .request_payload("preview-state-1", Some(&view))
                .unwrap();
            requests.push(request);
            state
                .begin_read(
                    TitleRequestKind::TitlePreviewState,
                    title,
                    "preview-state-1",
                )
                .unwrap();
            refusals.push(
                gate.resolve_with_state(
                    Some(&view),
                    &state,
                    TitleIntent::RequestTitlePreviewState { input: title },
                )
                .unwrap_err(),
            );
            state.apply_preview_state_response(preview_state_response(
                "preview-state-1",
                1,
                4,
                false,
                None,
            ));

            let stage_intent = TitleIntent::StageTitlePreview {
                input: title,
                values: row(&[("Home", "Cy")]),
                policy: TitlePreviewPolicy::KeepLiveOnError,
            };
            payloads.push(
                gate.resolve_with_state(Some(&view), &state, stage_intent)
                    .unwrap()
                    .command_payload(Some(&view))
                    .unwrap(),
            );
            let commit = TitleIntent::CommitTitlePreview {
                input: title,
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
            };
            // No staged preview yet.
            refusals.push(
                gate.resolve_with_state(Some(&view), &state, commit)
                    .unwrap_err(),
            );
            state.apply_preview_state_response(preview_state_response(
                "preview-state-2",
                1,
                4,
                false,
                Some((1, Vec::new())),
            ));
            payloads.push(
                gate.resolve_with_state(
                    Some(&view),
                    &state,
                    TitleIntent::CommitTitlePreview {
                        input: title,
                        base_revision: 4,
                        require: TitleAirRequirement::OffAir,
                    },
                )
                .unwrap()
                .command_payload(Some(&view))
                .unwrap(),
            );

            let cursor = TitleIntent::TitleRowCursor {
                input: title,
                operation: TitleRowCursorOperation::Load {
                    rows: vec![row(&[("Home", "Ana")]), row(&[("Home", "Bea")])],
                    edge: TitleRowCursorEdge::Wrap,
                },
            };
            let request = gate
                .resolve_with_state(Some(&view), &state, cursor)
                .unwrap()
                .request_payload("cursor-1", Some(&view))
                .unwrap();
            requests.push(request);
            refusals.push(
                TitleIntent::SetCrawlDocument {
                    input: title,
                    document: "bad".into(),
                }
                .command_payload(Some(&view))
                .unwrap_err(),
            );

            let mut queue = PendingQueue::new(3);
            for intent in [
                TitleIntent::StageTitlePreview {
                    input: title,
                    values: row(&[("Home", "Ana")]),
                    policy: TitlePreviewPolicy::RequireComplete,
                },
                TitleIntent::RequestTitlePreviewState { input: title },
                TitleIntent::TitlePreview(preview_request("p-1", title)),
            ] {
                queue
                    .push_with(intent, coalesce_adjacent)
                    .expect("fixture queue has room");
            }
            assert!(
                queue
                    .push_with(
                        TitleIntent::TitlePreview(preview_request("p-2", title)),
                        coalesce_adjacent,
                    )
                    .is_ok()
            );
            let saturation = usize::from(
                queue
                    .push_with(
                        TitleIntent::ScoreboardAction {
                            input: title,
                            expected_revision: 0,
                            entries: vec![entry("period", "2")],
                        },
                        coalesce_adjacent,
                    )
                    .is_err(),
            );

            state.begin_preview(title, "anim-1").unwrap();
            state.begin_preview(title, "anim-2").unwrap();
            let superseded = state.complete_preview("anim-1");
            let current = state.complete_preview("anim-2");

            state
                .begin_read(TitleRequestKind::ScoreboardState, title, "score-1")
                .unwrap();
            state.apply_scoreboard_state_response(scoreboard_response(
                "score-1",
                Some(scoreboard_state(2)),
            ));
            refusals.push(
                gate.resolve_with_state(
                    Some(&view),
                    &state,
                    TitleIntent::ScoreboardAction {
                        input: title,
                        expected_revision: 1,
                        entries: vec![entry("home.score", "1")],
                    },
                )
                .unwrap_err(),
            );
            state
                .begin_read(TitleRequestKind::CrawlState, title, "crawl-1")
                .unwrap();
            let abandoned = state.cancel_read(TitleRequestKind::CrawlState);

            state.reset_previews();
            (
                payloads, requests, refusals, superseded, current, abandoned, saturation,
            )
        }

        let first = run();
        let second = run();
        assert_eq!(first, second);
        assert_eq!(first.0.len(), 3);
        assert_eq!(
            first.0[0],
            CommandPayload::SetTitleRow {
                input: WireInputId::from_domain(input(3)),
                base_revision: 4,
                require: TitleAirRequirement::OffAir,
                values: row(&[("Home", "Ana"), ("Away", "Bea")]),
                keep_live: true,
            }
        );
        assert_eq!(first.1.len(), 2);
        assert_eq!(first.1[0].kind(), TitleRequestKind::TitlePreviewState);
        assert_eq!(first.1[1].kind(), TitleRequestKind::TitleRowCursor);
        assert_eq!(
            first.2,
            vec![
                TitleRefusal::Pending,
                TitleRefusal::ReadPending(TitleRequestKind::TitlePreviewState),
                TitleRefusal::NotStaged,
                TitleRefusal::InvalidCrawl(CrawlValidationError::InvalidDocumentHeader),
                TitleRefusal::StaleScoreboardRevision {
                    expected: 2,
                    provided: 1,
                },
            ]
        );
        assert_eq!(first.3, TitlePreviewAnswer::Superseded);
        assert_eq!(first.4, TitlePreviewAnswer::Current);
        assert_eq!(
            first.5.as_ref().map(|read| read.request_id.as_str()),
            Some("crawl-1")
        );
        assert_eq!(first.6, 1);
    }
}
