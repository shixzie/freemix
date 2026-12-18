//! Pure `egui` presentation for the native `FreeMix` studio shell.
//!
//! This crate translates immutable client views into operator-facing controls
//! and returns intents. It performs no command dispatch, persistence, or I/O.
//!
//! Drawing is split by console region: `theme` (palette and style),
//! `chrome` (top and status bars), `monitors` (Preview/Program wells),
//! `transitions` (transition column, T-bar, FTB), `input_bank` (source
//! tiles), `mixer` (channel strips), `outputs` (recorder and stream status
//! rows), `panels`/`overlays` (side panel),
//! `menu` (menu bar and Help windows), `connection_overlay` (the status card
//! over the monitors), and `toasts` (transient notices). Pure helpers live in
//! `gating` (disabled-control reasons),
//! `stream_control` (per-target stream Start/Stop gating), and
//! `stinger_config` (Stinger slot assignment and clearing), and
//! `input_catalogue` (live input add and remove, with its dialogs), and
//! `input_lifecycle` (IN-026: colour labels, category filter, badges,
//! duplicate, replace source, pause, close, and batch import).

use egui::{CentralPanel, Event, Frame, Key, Margin, Modifiers, Panel, Stroke, Ui, Vec2};
use fm_protocol::{
    AudioMetersMessage, AudioPluginStatusRequest, CommandPayload, LiveInputSource,
    ManualTransitionKind, ManualTransitionPosition, MonitorImage, MultiviewFrameImage,
    MultiviewFrameRequest, RecorderStatusSample, ReplayPreviewRequest, ScenePreviewRequest,
    StreamStatusMessage, TitlePreviewImage, TitlePreviewRequest, WireOverlayChannelId,
    WireStingerSlotId, WireStreamTargetId,
};
use fm_protocol::{
    AutoTransitionKind, MediaOperation, OverlayTransitionKind, TransitionFavoriteStatus,
};
use fm_types::{InputId, OutputId};
use fm_ui_model::device_workflow::{
    ConsoleActionContext, ConsoleIntent, DeviceFeedbackState, ExternalDeviceAction, ExternalIntent,
    ExternalResolutionContext,
};
pub use fm_ui_model::fade_to_black::{
    FadeToBlackAvailability, FadeToBlackGate, FadeToBlackIntent, fade_to_black_availability,
};
use fm_ui_model::grade_editor::GradeCommand;
use fm_ui_model::i18n::{Locale, Msg};
pub use fm_ui_model::input_workflow::{
    InputGate, InputIntent, InputMoveDirection, InputRefusal, InputUsage, InputWorkflowState,
    MAX_LIVE_INPUTS, allocate_input_ids, check_input_lifecycle,
    coalesce_adjacent as coalesce_adjacent_input, input_move_payload, input_usage,
    next_free_input_id,
};
pub use fm_ui_model::manual_transition::{
    ManualTransitionAvailability, ManualTransitionGate, ManualTransitionIntent, TBarGesture,
    manual_transition_availability,
};
use fm_ui_model::meter_ballistics;
pub use fm_ui_model::output_workflow::{
    OutputGate, OutputIntent, OutputRefusal, RecorderSlotState, RecordingAction,
    RecordingAvailability, RecordingSlotAvailability, RecordingState, StreamRowAvailability,
    StreamTargetIntent, StreamWorkflowState, StreamingAvailability,
};
pub use fm_ui_model::overlay_workflow::{
    MAX_OVERLAY_QUEUE_DEPTH, MAX_OVERLAY_TRANSITION_DURATION_FRAMES,
    MIN_OVERLAY_TRANSITION_DURATION_FRAMES, OVERLAY_CHANNEL_COUNT, OverlayChannelAvailability,
    OverlayGate, OverlayIntent, OverlayRefusal, coalesce_adjacent as coalesce_adjacent_overlay,
    desired_overlay, desired_overlay_output_included, next_overlay_border, next_overlay_position,
    overlay_channel_availability, overlay_queue_depth_valid, overlay_queue_has_room,
    preview_source, queue_depth, queued_sources, realized_overlay, toggle_intent,
};
pub use fm_ui_model::playback_workflow::{
    MAX_PLAYLIST_SCHEDULE_FRAMES, MediaAction, MediaIntent, MediaListIntent, PageIntent,
    PlaybackAvailability, PlaybackContext, PlaybackGate, PlaybackIntent, PlaybackRefusal,
    PlaylistEdit, SlideshowWindowIntent, coalesce_adjacent as coalesce_adjacent_playback,
};
use fm_ui_model::title_editor::{TitleAccess, TitleCommand};
pub use fm_ui_model::title_workflow::{
    CrawlValidationError, MAX_CRAWL_DOCUMENT_BYTES, MAX_CRAWL_TEXT_CHARS, MAX_CRAWL_TEXTS,
    MAX_REQUEST_ID_BYTES, MAX_SCOREBOARD_ENTRIES, MAX_SCOREBOARD_KEY_BYTES,
    MAX_SCOREBOARD_TEXT_CHARS, MAX_SCOREBOARD_VALUE_BYTES, MAX_SUPERSEDED_PREVIEWS,
    MAX_TITLE_ROW_BYTES, MAX_TITLE_ROW_CURSOR_BYTES, MAX_TITLE_ROW_CURSOR_ROWS,
    MAX_TITLE_ROW_FIELD_BYTES, MAX_TITLE_ROW_VALUE_BYTES, MAX_TITLE_ROW_VALUES, ObservedTitle,
    ObservedTitleField, PendingTitleRead, ScoreboardEntryError, ScoreboardInitError,
    ScoreboardTeamField, TitleAvailability, TitleCommandKind, TitleCursorError, TitleGate,
    TitleIntent, TitlePreviewAnswer, TitlePreviewError, TitlePreviewTicket, TitleRefusal,
    TitleRequest, TitleRequestKind, TitleRowError, TitleState,
    coalesce_adjacent as coalesce_adjacent_title, request_id_is_valid, title_on_air,
    validate_crawl_document, validate_crawl_texts, validate_scoreboard_entries,
    validate_scoreboard_team_texts, validate_title_cursor_rows, validate_title_preview_request,
    validate_title_row, validate_title_row_cursor_operation,
};
use fm_ui_model::{ClientView, ManualTransitionStatus, ProjectState, StreamStatus, SwitcherState};
pub use fm_ui_model::{
    ControlGate, ControlPermission, ReconnectStatus, Refusal, SessionPermissions,
    StudioConnectionStatus, SwitchingIntent, switching_availability,
};

pub mod animation_timeline;
mod bundle_ops;
mod capture_input_ui;
mod chrome;
mod clocks;
pub mod color_panel;
mod connection_overlay;
mod console_keymap;
mod cue_preview;
mod cues;
mod daemon_health_ui;
mod display_outputs;
mod dock;
mod documents_ui;
mod edit_history;
mod fade_to_black;
mod gating;
mod health;
mod health_alerts;
mod hid_bindings;
#[doc(hidden)]
pub mod hover_audit;
mod input_bank;
mod input_catalogue;
mod input_lifecycle;
mod input_thumbnail_ui;
mod key_profiles_ui;
mod keymap;
mod l10n;
mod live_lan;
mod media_list_ui;
mod media_transport;
mod menu;
mod midi_bindings;
mod mixer;
mod monitors;
mod multiview_ui;
mod network_stream_ui;
#[cfg(test)]
mod offscreen;
mod outputs;
mod overlay_status;
mod overlays;
mod panels;
mod playlist;
mod preferences;
mod preset_files;
mod project_switch;
mod recorder_tracks;
#[allow(dead_code)]
// Replay lamp helpers remain for replay_ui's own tests; device lamps use fm_ui_model.
mod replay_ui;
pub mod safe_areas;
mod scene_designer;
mod screen_capture_ui;
mod scripts;
mod secondary_mixes;
mod selection;
mod shortcut_keys;
mod source_sync_ui;
mod still_input_ui;
mod stinger_config;
mod stream_control;
mod stream_targets;
mod strip_fx;
mod studio_animation;
mod studio_color;
mod system_audio_ui;
mod theme;
mod titles;
mod toasts;
mod transitions;
mod user_shortcuts;
mod web_access;
mod workspace;

pub use console_keymap::{
    BuiltinProfile, ConsoleAction, ConsoleKeyProfiles, ConsoleKeymap, ConsoleStroke, CustomProfile,
    KeyFileError, KeyRefusal, MAX_CUSTOM_PROFILES, MAX_KEY_FILE_BYTES, MAX_PROFILE_NAME_BYTES,
    ProfileChoice, profile_name_is_valid,
};
pub use cues::{
    ActionKind as CueActionKind, CueIntent, CueKey, CueRole, control_block as cue_control_block,
    edit_block as cue_edit_block, go_intent as cue_go_intent,
    list_edit_block as cue_list_edit_block, new_cue_id, new_list_id as new_cue_list_id,
};
pub use display_outputs::{
    DisplayOutputAnswer, display_output_block_reason, display_output_clear_intent,
    display_output_set_intent,
};
pub use dock::{
    Axis, DockError, DockLayout, DockNode, DropZone, LayoutNameProblem, LayoutPreset, NamedLayout,
    PanelId, PopOut, ScreenRect, ToolWindow, WindowGeometry, check_layout_name,
};
pub use edit_history::{
    CommandRefusalNotice, EditHistoryAvailability, EditLockSummary, HistoryActionAvailability,
    HistoryVerb, PadlockToggle, REDO_SHORTCUT, UNDO_SHORTCUT, command_rejection_message,
    edit_history_availability, edit_lock_summary, input_edit_lock_reason, padlock_toggle,
    stinger_edit_lock_reason,
};
pub use fm_ui_model::ConsoleLayout;
pub use hid_bindings::{HidBindings, HidInput, HidTrigger, MAX_HID_BINDINGS};
pub use input_catalogue::{
    CatalogueAvailability, CatalogueRefusal, CatalogueRequest, NewInputKind,
    add_input_availability, catalogue_refusal_code, catalogue_refusal_message, input_name_problem,
    input_usage_reason, remove_input_availability, suggested_input_name,
};
pub use live_lan::{live_lan_block_reason, live_lan_set_intent};
pub use media_transport::{
    MEDIA_SPEEDS, media_settings_block, media_transport_block, speed_label as media_speed_label,
};
pub use midi_bindings::{
    MAX_MIDI_BINDINGS, MidiBindings, MidiControlKind, MidiFeedback, MidiInput, MidiTrigger,
    MidiValueTarget,
};
pub use network_stream_ui::OmtSource;
pub use playlist::{
    Countdown, EntryForm, EntryRole, ListEdit, PlaylistIntent, PlaylistPhase,
    TransportAvailability, control_block as playlist_control_block,
    countdown as playlist_countdown, edit_block as playlist_edit_block,
    entry_role as playlist_entry_role, list_edit as playlist_list_edit,
    next_entry as playlist_next_entry, parse_duration as parse_playlist_duration,
    row_take as playlist_row_take, timecode,
    transport_availability as playlist_transport_availability,
};
pub use preferences::Appearance;
pub use preset_files::{ExportLut, ExportedLut, ImportedLut, PresetFileAnswer, PresetFileRequest};
pub use scene_designer::SCENE_DESIGNER_SHORTCUT;
pub use scripts::{ScriptIntent, run_block as script_run_block, save_block as script_save_block};
pub use shortcut_keys::{MAX_KEY_OVERRIDES, ShortcutKeyOverrides};
pub use stinger_config::{
    default_stinger_cut_point_frames, stinger_assign_intent, stinger_configuration_available,
    stinger_remove_intent, stinger_setup_block_reason,
};
pub use stream_control::{
    StreamAction, StreamGroupAction, stream_action, stream_command_pending, stream_group_action,
};
pub use studio_animation::{ANIMATION_SHORTCUT, TitleAnimationRefusal};
pub use studio_color::{COLOR_SHORTCUT, GradeLutFile, GradeLutRequest, GradeRefusal};
pub use titles::TitleUpdate;
pub use transitions::{
    T_BAR_KEY_STEP_BASIS_POINTS, manual_kind_for, next_overlay_transition, t_bar_intents,
    t_bar_key_gesture,
};
pub use user_shortcuts::{
    ImportRefusal as ShortcutImportRefusal, ShortcutIntent, fire_block as user_shortcut_fire_block,
    import_plan as user_shortcut_import_plan, key_text as user_shortcut_key_text,
};
pub use web_access::{web_access_block_reason, web_access_intent};

pub use fm_ui_model::mixer::InputAudioStripUpdate;

use theme::{border_color, graphite_color, panel_color};

/// Operator actions emitted by [`StudioShell`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StudioIntent {
    /// Moves one input by one position in the current project order.
    MoveInput {
        input: InputId,
        direction: InputMoveDirection,
    },
    /// Renames one input using the exact submitted text.
    RenameInput { input: InputId, name: String },
    /// Freezes or resumes one input's picture (SW-016, Protocol 2.161).
    SetInputFreeze { input: InputId, frozen: bool },
    /// Exports one frozen input's latched picture as a PNG (SW-016,
    /// Protocol 2.164); the answer updates
    /// [`StudioUiState::frozen_still`].
    CaptureFrozenStill { input: InputId },
    /// Reads one alias's current effects (IN-024, Protocol 2.168).
    RequestAliasEffects { input: InputId },
    /// Replaces one alias's effects (IN-024). A project edit.
    SetAliasEffects {
        input: InputId,
        effects: Vec<fm_protocol::WireLayerEffect>,
    },
    /// Maps one raw data row onto a title's template fields (GX-005,
    /// Protocol 2.165).
    SetTitleRow {
        input: InputId,
        base_revision: u64,
        require: fm_protocol::TitleAirRequirement,
        values: Vec<fm_protocol::TitleRowValue>,
        keep_live: bool,
    },
    /// Reads one title's data-binding preview state (GX-005, Protocol
    /// 2.175); the reply updates [`StudioUiState::title_preview_states`].
    RequestTitlePreviewState { input: InputId },
    /// Stages one raw data row as a title data-binding preview (GX-005,
    /// Protocol 2.175).
    StageTitlePreview {
        input: InputId,
        values: Vec<fm_protocol::TitleRowValue>,
        policy: fm_protocol::TitlePreviewPolicy,
    },
    /// Commits a staged title data-binding preview into the live title
    /// fields (GX-005).
    CommitTitlePreview {
        input: InputId,
        base_revision: u64,
        require: fm_protocol::TitleAirRequirement,
    },
    /// Discards a staged title data-binding preview (GX-005).
    DiscardTitlePreview { input: InputId },
    /// Operates one title's data-row cursor (GX-005, Protocol 2.183).
    TitleRowCursor {
        input: InputId,
        operation: fm_protocol::TitleRowCursorOperation,
    },
    /// Reads one title's scoreboard state (GX-003, Protocol 2.176); the
    /// reply updates [`StudioUiState::scoreboard_states`].
    RequestScoreboardState { input: InputId },
    /// Initializes a title's scoreboard from a sport preset (GX-003).
    InitScoreboard {
        input: InputId,
        preset: fm_protocol::ScoreboardPreset,
        home_name: String,
        home_abbreviation: String,
        away_name: String,
        away_abbreviation: String,
    },
    /// Applies external scoreboard actions at the current revision (GX-003).
    ScoreboardAction {
        input: InputId,
        expected_revision: u64,
        entries: Vec<fm_protocol::ScoreboardEntry>,
    },
    /// Reads one title's crawl state (GX-003, Protocol 2.175).
    RequestCrawlState { input: InputId },
    /// Replaces a title's crawl item texts (GX-003).
    SetCrawlTexts { input: InputId, texts: Vec<String> },
    /// Replaces a title's whole crawl from its canonical document (GX-003,
    /// Protocol 2.181).
    SetCrawlDocument { input: InputId, document: String },
    /// Reads the daemon's two independent multiview definitions (SW-011,
    /// Protocol 2.182); the reply updates [`StudioUiState::multiviews`].
    RequestMultiviewState,
    /// Creates or replaces one multiview slot (SW-011, Protocol 2.182).
    SetMultiview {
        slot: u8,
        definition: fm_protocol::WireMultiviewDefinition,
    },
    /// Clears one multiview slot (SW-011, Protocol 2.182).
    ClearMultiview { slot: u8 },
    /// Delays one input's video in frames (IN-022, Protocol 2.160); a
    /// padlocked, undoable project edit.
    SetInputVideoDelay { input: InputId, frames: u32 },
    /// Replaces the project's operator safe-area guide selection (SW-014,
    /// Protocol 2.173); a padlocked, undoable project edit.
    SetSafeAreaGuides {
        guides: fm_protocol::WireSafeAreaGuides,
    },
    /// Updates changed Master-strip controls on one input.
    SetInputAudioStrip {
        input: InputId,
        update: InputAudioStripUpdate,
    },
    /// Labels one input's mixer strip; empty shows the input name (AU-001).
    SetAudioStripLabel { input: InputId, label: String },
    /// Assigns one input's strip to a group (`1..=4`) or to none (AU-001).
    SetAudioStripGroup { input: InputId, group: Option<u8> },
    /// Renames one strip group (AU-001).
    RenameAudioGroup { group: u8, name: String },
    /// Moves one strip group's fader or mute (AU-001).
    SetAudioGroupLevel {
        group: u8,
        gain_millidb: i32,
        muted: bool,
    },
    /// Any other mixer operation, sent as is (AU-001, Protocol 2.44: group
    /// solo, group parent, and the solo mode).
    AudioMixer(fm_protocol::AudioMixerOperation),
    /// Chooses whether Fade to Black fades one output (SW-004).
    SetFadeToBlackOutput { output: OutputId, affected: bool },
    /// Gives one output its own Fade-to-Black duration, or (`None`) makes
    /// it follow the shared one (SW-004, Protocol 2.48).
    SetFadeToBlackOutputDuration {
        output: OutputId,
        duration_frames: Option<u32>,
    },
    /// Chooses the Fade-to-Black curve (SW-004, Protocol 2.48).
    SetFadeToBlackCurve {
        curve: fm_protocol::FadeToBlackCurve,
    },
    /// Configures or replaces one secondary mix (IN-023, Protocol 2.158).
    /// A padlocked, undoable project edit.
    SetSecondaryMix {
        config: Box<fm_protocol::WireSecondaryMixConfig>,
    },
    /// Removes one secondary mix (IN-023). A project edit.
    ClearSecondaryMix { number: fm_protocol::WireMixNumber },
    /// Cuts one secondary mix from Program to Preview (IN-023, Protocol
    /// 2.159). A live operation.
    SecondaryMixCut { number: fm_protocol::WireMixNumber },
    /// Starts a timed transition of one secondary mix (IN-023).
    SecondaryMixTransition {
        number: fm_protocol::WireMixNumber,
        kind: fm_protocol::AutoTransitionKind,
        duration_frames: u32,
    },
    /// Fades one secondary mix to Black (`active`) or back to Live (IN-023).
    SecondaryMixFadeToBlack {
        number: fm_protocol::WireMixNumber,
        active: bool,
        duration_frames: u32,
    },
    /// Starts one secondary mix's manual T-bar (IN-023).
    SecondaryMixTBarStart {
        number: fm_protocol::WireMixNumber,
        kind: fm_protocol::AutoTransitionKind,
    },
    /// Moves one secondary mix's T-bar (IN-023).
    SecondaryMixTBarPosition {
        number: fm_protocol::WireMixNumber,
        position: fm_protocol::ManualTransitionPosition,
    },
    /// Commits one secondary mix's T-bar (IN-023).
    SecondaryMixTBarCommit { number: fm_protocol::WireMixNumber },
    /// Cancels one secondary mix's T-bar (IN-023).
    SecondaryMixTBarCancel { number: fm_protocol::WireMixNumber },
    /// Saves one fullscreen display-output slot (OR-011, Protocol 2.42).
    SetDisplayOutput {
        slot: fm_protocol::DisplayOutputSlot,
        config: Box<fm_protocol::DisplayOutputConfig>,
    },
    /// Stores the `LiveLAN` viewer stream's settings (OR-017, Protocol 2.57).
    /// The PIN edit keeps, clears, or replaces the stored PIN; its `Debug`
    /// form never shows a new PIN.
    SetLiveLan {
        config: fm_protocol::LiveLanEntry,
        pin: fm_protocol::SecretEdit,
    },
    /// Clears one fullscreen display-output slot (OR-011, Protocol 2.42).
    ClearDisplayOutput {
        slot: fm_protocol::DisplayOutputSlot,
    },
    /// Asks the server for its connected displays (Protocol 2.42); the
    /// reply updates [`fm_ui_model::ClientView::display_inventory`].
    RequestDisplayInventory,
    /// Asks the server for its capture devices (IN-001, Protocol 2.47);
    /// the reply updates [`fm_ui_model::ClientView::capture_inventory`].
    RequestCaptureDevices,
    /// Asks the server for its system audio capture devices (AU-011,
    /// Protocol 2.68); the reply updates
    /// [`fm_ui_model::ClientView::system_audio_inventory`].
    RequestSystemAudioDevices,
    /// Asks the server for its headphone output devices (AU-001, Protocol
    /// 2.102); the reply updates the view's output device list.
    RequestAudioOutputDevices,
    /// Asks the daemon for every production clock's reading (SW-013,
    /// Protocol 2.149); the reply updates [`StudioUiState::clocks`].
    RequestClocks,
    /// Runs one on-demand project recovery operation (RC-012, Protocol 2.189):
    /// status, autosave, or save.
    RequestProjectRecovery {
        operation: fm_protocol::ProjectRecoveryOperation,
    },
    /// Runs one remote host-side project bundle file operation (RC-012,
    /// Protocol 2.190).
    ProjectBundle {
        operation: fm_protocol::ProjectBundleOperation,
    },
    /// Runs one controlled live project switch (RC-012, Protocol 2.191):
    /// reload the durable manifest, restore the newest autosave, or open
    /// another host bundle.
    ProjectSwitch {
        operation: fm_protocol::ProjectSwitchOperation,
    },
    /// Re-reads the supervised project bundle's recorder track maps
    /// (AU-010); the result updates [`StudioUiState::recorder_track_maps`].
    RefreshRecorderTracks,
    /// Validates and saves one recorder slot's canonical track-map document
    /// into the supervised project bundle (AU-010).
    SaveRecorderTrackMap { slot: u8, document: String },
    /// Saves the project's track-file rollover limits (AU-010) into the
    /// supervised project bundle.
    SaveRecorderTrackLimits {
        max_seconds: Option<u32>,
        max_bytes: Option<u64>,
    },
    /// Saves the project's track loudness metadata (AU-010); `None` removes
    /// the published document.
    SaveRecorderTrackLoudness {
        loudness: Option<RecorderTrackLoudnessView>,
    },
    /// Operates one project production clock (SW-013, Protocol 2.150); the
    /// answer carries the reading afterwards or the daemon's refusal.
    ClockControl {
        name: String,
        operation: fm_protocol::ClockControlOperation,
    },
    /// Manages the web gateway's pairing and paired devices (RC-007,
    /// Protocol 2.71); the answer updates
    /// [`fm_ui_model::ClientView::web_access`].
    WebAccess(fm_protocol::WebAccessAction),
    /// Acknowledges, silences, or unsilences one daemon alert rule
    /// (RC-015, Protocol 2.109); the daemon's answering `health_status`
    /// updates [`StudioUiState::health`].
    HealthAlert {
        rule: fm_protocol::HealthAlertRule,
        action: fm_protocol::HealthAlertAction,
    },
    /// Sets one health alert rule's setting for the show (RC-015, Protocol
    /// 2.112): an undoable project edit.
    SetAlertRule(fm_protocol::AlertRuleSetting),
    /// Asks the server for the screens and windows it can capture
    /// (IN-011); the reply updates
    /// [`fm_ui_model::ClientView::screen_capture_inventory`].
    RequestScreenCaptureTargets,
    /// Asks the server's desktop to pick screen capture input `input`'s
    /// screen or window again (IN-011, Protocol 2.85); a Wayland desktop
    /// shows its sharing dialog on the server's screen.
    PickScreenCapture { input: InputId },
    /// Turns the live input thumbnail feed on while the input bank is
    /// shown and off when it is not (Protocol 2.59); the thumbnails arrive
    /// in [`StudioUiState::input_thumbnails`].
    InputThumbnails { enabled: bool },
    /// Asks for one document page's presenter notes or thumbnail (IN-014);
    /// the answer arrives in [`StudioUiState::paged_pages`].
    PagedPage(fm_protocol::PagedPageRequest),
    /// One instant replay command (OR-012).
    Replay(fm_protocol::ReplayOperation),
    /// One highlight reel command (OR-013).
    Reel(fm_protocol::ReelOperation),
    /// A toolkit-free Preview, Cut or Fade intent
    /// ([`fm_ui_model::switching::SwitchingIntent`]).
    Switching(SwitchingIntent),
    /// Performs an `AlphaFade` transition with a duration in frames.
    AlphaFade { duration_frames: u32 },
    /// Performs a horizontal Slide transition with a duration in frames.
    Slide { duration_frames: u32 },
    /// Performs a centered Zoom transition with a duration in frames.
    Zoom { duration_frames: u32 },
    /// Performs any automatic mix by kind with a duration in frames
    /// (Protocol 2.36).
    Transition {
        kind: AutoTransitionKind,
        duration_frames: u32,
    },
    /// Assigns one favourite transition button (slot 1 through 4).
    AssignTransitionFavorite {
        slot: u8,
        favorite: TransitionFavoriteStatus,
    },
    /// Fires one of eight configured Stinger slots.
    Stinger {
        slot: WireStingerSlotId,
        duration_frames: u32,
    },
    /// Takes the current Preview source on one independent overlay channel.
    TakeOverlay {
        channel: WireOverlayChannelId,
        source: InputId,
    },
    /// Updates the source on one active independent overlay channel.
    UpdateOverlay {
        channel: WireOverlayChannelId,
        source: InputId,
    },
    /// Removes one overlay channel from Program.
    OverlayOff { channel: WireOverlayChannelId },
    /// Steps one overlay channel to the next kind of the transition family
    /// (Cut, Fade, then each motion, then Cut again).
    CycleOverlayTransition {
        channel: WireOverlayChannelId,
        duration_frames: u32,
    },
    /// Sets one overlay channel's transition kind.
    SetOverlayTransition {
        channel: WireOverlayChannelId,
        transition: OverlayTransitionKind,
        duration_frames: u32,
    },
    /// Cycles one overlay channel's position preset.
    CycleOverlayPosition { channel: WireOverlayChannelId },
    /// Cycles one overlay channel's border preset.
    CycleOverlayBorder { channel: WireOverlayChannelId },
    /// Appends the current Preview source to one overlay queue.
    QueueOverlay {
        channel: WireOverlayChannelId,
        source: InputId,
    },
    /// Takes and removes the head of one overlay queue.
    TakeNextOverlay { channel: WireOverlayChannelId },
    /// Toggles one overlay channel's inclusion on one configured output.
    ToggleOverlayOutput {
        channel: WireOverlayChannelId,
        output: OutputId,
    },
    /// Performs a Wipe transition with a duration in frames.
    Wipe { duration_frames: u32 },
    /// Fades realized Program video and audio to black or back to live, or
    /// toggles from the latest confirmed desired target.
    FadeToBlack(FadeToBlackIntent),
    /// Starts, moves, commits or cancels a manual T-bar transition.
    ManualTransition(ManualTransitionIntent),
    /// Starts or stops the configured program recorder.
    Recording(RecordingAction),
    /// Starts, stops, or retries one configured stream target.
    Stream(StreamAction),
    /// Starts or stops every configured stream target (Protocol 2.52);
    /// recording is not affected.
    StreamGroup(StreamGroupAction),
    /// Adds or reconfigures one stream destination (Protocol 2.52). The
    /// key edit keeps, clears, or replaces the stored key; its `Debug`
    /// form never shows a new key.
    SetStreamTarget {
        target: WireStreamTargetId,
        config: Box<fm_protocol::StreamTargetConfig>,
        stream_key: fm_protocol::SecretEdit,
        /// The SRT passphrase edit (Protocol 2.54), a secret like the key.
        srt_passphrase: fm_protocol::SecretEdit,
    },
    /// Removes one stopped stream destination no cue list names
    /// (Protocol 2.52).
    RemoveStreamTarget { target: WireStreamTargetId },
    /// Assigns one input as a Stinger slot's media. A configured slot keeps
    /// its other settings; an unconfigured slot is preloaded, mixes with
    /// Program audio, falls back to Cut, and uses
    /// `default_cut_point_frames` as its cut point.
    AssignStingerMedia {
        slot: WireStingerSlotId,
        media_input: InputId,
        default_cut_point_frames: u32,
    },
    /// Clears one configured Stinger slot.
    RemoveStinger { slot: WireStingerSlotId },
    /// Reverts the shared history's top project edit, which must be the edit
    /// first accepted at `expected_edit` (the one the operator saw).
    Undo { expected_edit: u64 },
    /// Reapplies the most recently undone project edit, which must be the
    /// edit first accepted at `expected_edit`.
    Redo { expected_edit: u64 },
    /// Engages or releases the project-wide edit padlock.
    SetProjectLock { locked: bool },
    /// Appends a live generator input with a Studio-chosen unused identifier.
    AddInput {
        input: InputId,
        name: String,
        source: LiveInputSource,
    },
    /// Removes one input nothing on air or configured references.
    RemoveInput { input: InputId },
    /// Sends one input lifecycle command (Protocol 2.38, IN-026): a
    /// duplicate or batch import (with Studio-chosen unused identifiers),
    /// a source replacement, a category or colour label, pause, close, or
    /// the project's category list.
    InputLifecycle(fm_protocol::InputLifecycleOperation),
    /// Sends one title-editor command (save, take, update live, off air).
    /// The editor already marked the title pending; the worker answers with
    /// a [`TitleUpdate`] for `command.request`.
    Title(TitleCommand),
    /// Shows one template field in the browser title editor, or hides it
    /// from web pages (GX-006, Protocol 2.90): every title naming the
    /// template follows.
    SetTitleFieldExposure {
        input: InputId,
        field: fm_protocol::WireTitleFieldId,
        exposed: bool,
    },
    /// Sends one playlist command: a list edit or transport.
    Playlist(PlaylistIntent),
    /// Sends one cue list command: a list edit or a cue control (RC-017).
    Cue(CueIntent),
    /// Sends one project script command: an edit or a run (RC-011).
    Script(ScriptIntent),
    /// Sends one user shortcut command: an edit or a fire (RC-004).
    Shortcut(ShortcutIntent),
    /// Drives one media-file input's transport (operator control) or edits
    /// its persisted playback settings (project edit) (Protocol 2.37).
    Media {
        input: InputId,
        operation: MediaOperation,
    },
    /// Steps a paged input to another page: a slideshow's slide (IN-009)
    /// or a document's page (IN-014). An operator control like a media
    /// transport.
    PageNavigate {
        input: InputId,
        navigation: fm_protocol::PagedNavigation,
    },
    /// Asks the server for a window of a slideshow's slide list, from
    /// `offset` (IN-009); the reply fills
    /// [`fm_ui_model::StillInputStatus::listing`].
    RequestSlideshowSlides { input: InputId, offset: u32 },
    /// Creates a media list input (a project edit, with a Studio-chosen
    /// unused identifier), edits its items and options (a project edit), or
    /// steps through it (an operator control) (IN-006).
    MediaList {
        input: InputId,
        operation: fm_protocol::MediaListOperation,
    },
    /// Sends one grade command from the Colour window: a target's grade,
    /// a library save, or a LUT import.
    Grade(GradeCommand),
    /// Saves a title template's animation from the Animation window: a
    /// `title_animation_set`, `title_animation_preset`, or
    /// `title_animation_stretch` payload that carries its own base
    /// revision.
    TitleAnimation(CommandPayload),
    /// Saves a scene's layer animation from the Animation window (GX-011
    /// stage 5): a `scene_animation_set` payload that carries its own base
    /// revision.
    SceneAnimation(CommandPayload),
    /// Sends one live scene layer edit from the layer designer (Protocol
    /// 2.39, SW-006): a layer's geometry, appearance, crop, mask, z-order,
    /// or stacking position, by layer id. A drag's later edits continue
    /// its first, so the server undoes the gesture at once.
    SceneLayer(fm_protocol::SceneLayerEdit),
    /// Edits the project's animation preset library (Protocol 2.34): an
    /// `animation_preset_add`, `_rename`, or `_remove` payload. Each names
    /// its preset by id, so the server checks it against the current
    /// library rather than a base revision.
    AnimationPreset(CommandPayload),
    /// Asks for an exact title preview. Not a command: the worker sends it
    /// as a `title_preview_request` (latest wins) and the answer arrives as
    /// [`StudioUiState::title_preview`] or
    /// [`StudioUiState::title_preview_failed`].
    TitlePreview(TitlePreviewRequest),
    /// Asks for an exact scene preview (Protocol 2.32), answered like
    /// [`Self::TitlePreview`]: the image arrives in
    /// [`StudioUiState::title_preview`], a refusal in
    /// [`StudioUiState::title_preview_failed`].
    ScenePreview(ScenePreviewRequest),
    /// Asks for a Replay input's multiview (Protocol 2.126, eight angles in
    /// 2.127). Not a
    /// command: the answer arrives in [`StudioUiState::replay_preview`] or
    /// [`StudioUiState::replay_preview_failed`].
    ReplayPreview(ReplayPreviewRequest),
    /// Asks for one configured multiview slot's live output frame (SW-011,
    /// Protocol 2.184). Not a command: the answer arrives in
    /// [`StudioUiState::multiview_frames`].
    MultiviewFrame(MultiviewFrameRequest),
    /// Click or touch pixel `(x, y)` of a configured multiview slot's
    /// rendered frame to select its input cell on Preview (SW-011, Protocol
    /// 2.185). Not a command: the answer updates the multiview error state.
    MultiviewPreview {
        slot: u8,
        view: fm_protocol::WireMultiviewView,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    },
    /// Asks for one audio target's plugin chain (Protocol 2.129, AU-006).
    /// Not a command: the answer arrives in
    /// [`StudioUiState::audio_plugin_status`].
    AudioPluginStatus(AudioPluginStatusRequest),
}

impl StudioIntent {
    /// Selects an input on the Preview bus.
    #[must_use]
    pub const fn select_preview(input: InputId) -> Self {
        Self::Switching(SwitchingIntent::SelectPreview(input))
    }

    /// Performs an immediate Cut transition.
    #[must_use]
    pub const fn cut() -> Self {
        Self::Switching(SwitchingIntent::Cut)
    }

    /// Performs a Fade transition with a duration in frames.
    #[must_use]
    pub const fn fade(duration_frames: u32) -> Self {
        Self::Switching(SwitchingIntent::Fade { duration_frames })
    }

    /// Requests an explicit Fade-to-Black target.
    #[must_use]
    pub const fn fade_to_black(active: bool, duration_frames: u32) -> Self {
        Self::FadeToBlack(FadeToBlackIntent::Set {
            active,
            duration_frames,
        })
    }

    /// Toggles Fade-to-Black from the latest confirmed desired target.
    #[must_use]
    pub const fn toggle_fade_to_black(duration_frames: u32) -> Self {
        Self::FadeToBlack(FadeToBlackIntent::Toggle { duration_frames })
    }

    /// Starts a held manual transition of `kind`.
    #[must_use]
    pub const fn start_manual_transition(kind: ManualTransitionKind) -> Self {
        Self::ManualTransition(ManualTransitionIntent::Start { kind })
    }

    /// Sets the exact manual-transition position.
    #[must_use]
    pub const fn set_manual_transition_position(position: ManualTransitionPosition) -> Self {
        Self::ManualTransition(ManualTransitionIntent::SetPosition { position })
    }

    /// Commits the active manual transition.
    #[must_use]
    pub const fn commit_manual_transition() -> Self {
        Self::ManualTransition(ManualTransitionIntent::Commit)
    }

    /// Cancels the active manual transition.
    #[must_use]
    pub const fn cancel_manual_transition() -> Self {
        Self::ManualTransition(ManualTransitionIntent::Cancel)
    }

    /// The Fade-to-Black intent this carries, if any.
    #[must_use]
    pub const fn fade_to_black_intent(&self) -> Option<FadeToBlackIntent> {
        match self {
            Self::FadeToBlack(intent) => Some(*intent),
            _ => None,
        }
    }

    /// The manual-transition intent this carries, if any.
    #[must_use]
    pub const fn manual_transition_intent(&self) -> Option<ManualTransitionIntent> {
        match self {
            Self::ManualTransition(intent) => Some(*intent),
            _ => None,
        }
    }

    /// The toolkit-free switching intent this carries, if any.
    #[must_use]
    pub const fn switching(&self) -> Option<SwitchingIntent> {
        match self {
            Self::Switching(intent) => Some(*intent),
            _ => None,
        }
    }

    /// Wraps one toolkit-free switching intent.
    #[must_use]
    pub const fn from_switching(intent: SwitchingIntent) -> Self {
        Self::Switching(intent)
    }

    /// The intent with `selected` as its fire's selected input (RC-004),
    /// in place of any it names, when it is a shortcut fire or a cue GO or
    /// arm (an OSC message naming its own selection). Other intents are
    /// unchanged.
    #[must_use]
    pub fn with_selected_input(mut self, selected: InputId) -> Self {
        match &mut self {
            Self::Shortcut(intent) => {
                fm_ui_model::selection::set_shortcut_selection(selected, intent);
            }
            Self::Cue(intent) => {
                fm_ui_model::selection::set_cue_selection(selected, intent);
            }
            _ => {}
        }
        self
    }

    /// The title-editor request this intent carries, if any.
    #[must_use]
    pub const fn title_request(&self) -> Option<u64> {
        match self {
            Self::Title(command) => Some(command.request),
            _ => None,
        }
    }
}

impl From<FadeToBlackIntent> for StudioIntent {
    fn from(intent: FadeToBlackIntent) -> Self {
        Self::FadeToBlack(intent)
    }
}

impl From<ManualTransitionIntent> for StudioIntent {
    fn from(intent: ManualTransitionIntent) -> Self {
        Self::ManualTransition(intent)
    }
}

impl From<InputIntent> for StudioIntent {
    fn from(intent: InputIntent) -> Self {
        match intent {
            InputIntent::Move { input, direction } => Self::MoveInput { input, direction },
            InputIntent::Rename { input, name } => Self::RenameInput { input, name },
            InputIntent::Freeze { input, frozen } => Self::SetInputFreeze { input, frozen },
            InputIntent::CaptureStill { input } => Self::CaptureFrozenStill { input },
            InputIntent::VideoDelay { input, frames } => Self::SetInputVideoDelay { input, frames },
            InputIntent::RequestAliasEffects { input } => Self::RequestAliasEffects { input },
            InputIntent::SetAliasEffects { input, effects } => {
                Self::SetAliasEffects { input, effects }
            }
            InputIntent::Add {
                input,
                name,
                source,
            } => Self::AddInput {
                input,
                name,
                source,
            },
            InputIntent::Remove { input } => Self::RemoveInput { input },
            InputIntent::Lifecycle(operation) => Self::InputLifecycle(operation),
            InputIntent::PickScreenCapture { input } => Self::PickScreenCapture { input },
            InputIntent::PageNavigate { input, navigation } => {
                Self::PageNavigate { input, navigation }
            }
            InputIntent::MediaList { input, operation } => Self::MediaList { input, operation },
            InputIntent::RequestCaptureDevices => Self::RequestCaptureDevices,
            InputIntent::RequestSystemAudioDevices => Self::RequestSystemAudioDevices,
            InputIntent::RequestScreenCaptureTargets => Self::RequestScreenCaptureTargets,
            InputIntent::InputThumbnails { enabled } => Self::InputThumbnails { enabled },
        }
    }
}

impl From<OverlayIntent> for StudioIntent {
    fn from(intent: OverlayIntent) -> Self {
        match intent {
            OverlayIntent::TakeOverlay { channel, source } => Self::TakeOverlay { channel, source },
            OverlayIntent::UpdateOverlay { channel, source } => {
                Self::UpdateOverlay { channel, source }
            }
            OverlayIntent::OverlayOff { channel } => Self::OverlayOff { channel },
            OverlayIntent::CycleOverlayTransition {
                channel,
                duration_frames,
            } => Self::CycleOverlayTransition {
                channel,
                duration_frames,
            },
            OverlayIntent::SetOverlayTransition {
                channel,
                transition,
                duration_frames,
            } => Self::SetOverlayTransition {
                channel,
                transition,
                duration_frames,
            },
            OverlayIntent::CycleOverlayPosition { channel } => {
                Self::CycleOverlayPosition { channel }
            }
            OverlayIntent::CycleOverlayBorder { channel } => Self::CycleOverlayBorder { channel },
            OverlayIntent::QueueOverlay { channel, source } => {
                Self::QueueOverlay { channel, source }
            }
            OverlayIntent::TakeNextOverlay { channel } => Self::TakeNextOverlay { channel },
            OverlayIntent::ToggleOverlayOutput { channel, output } => {
                Self::ToggleOverlayOutput { channel, output }
            }
        }
    }
}

impl From<MediaIntent> for StudioIntent {
    fn from(intent: MediaIntent) -> Self {
        Self::Media {
            input: intent.input,
            operation: intent.action.operation(),
        }
    }
}

impl From<PageIntent> for StudioIntent {
    fn from(intent: PageIntent) -> Self {
        Self::PageNavigate {
            input: intent.input,
            navigation: intent.navigation,
        }
    }
}

impl From<MediaListIntent> for StudioIntent {
    fn from(intent: MediaListIntent) -> Self {
        Self::MediaList {
            input: intent.input,
            operation: intent.operation,
        }
    }
}

impl From<TitleIntent> for StudioIntent {
    fn from(intent: TitleIntent) -> Self {
        match intent {
            TitleIntent::SetTitleRow {
                input,
                base_revision,
                require,
                values,
                keep_live,
            } => Self::SetTitleRow {
                input,
                base_revision,
                require,
                values,
                keep_live,
            },
            TitleIntent::RequestTitlePreviewState { input } => {
                Self::RequestTitlePreviewState { input }
            }
            TitleIntent::StageTitlePreview {
                input,
                values,
                policy,
            } => Self::StageTitlePreview {
                input,
                values,
                policy,
            },
            TitleIntent::CommitTitlePreview {
                input,
                base_revision,
                require,
            } => Self::CommitTitlePreview {
                input,
                base_revision,
                require,
            },
            TitleIntent::DiscardTitlePreview { input } => Self::DiscardTitlePreview { input },
            TitleIntent::TitleRowCursor { input, operation } => {
                Self::TitleRowCursor { input, operation }
            }
            TitleIntent::RequestScoreboardState { input } => Self::RequestScoreboardState { input },
            TitleIntent::InitScoreboard {
                input,
                preset,
                home_name,
                home_abbreviation,
                away_name,
                away_abbreviation,
            } => Self::InitScoreboard {
                input,
                preset,
                home_name,
                home_abbreviation,
                away_name,
                away_abbreviation,
            },
            TitleIntent::ScoreboardAction {
                input,
                expected_revision,
                entries,
            } => Self::ScoreboardAction {
                input,
                expected_revision,
                entries,
            },
            TitleIntent::RequestCrawlState { input } => Self::RequestCrawlState { input },
            TitleIntent::SetCrawlTexts { input, texts } => Self::SetCrawlTexts { input, texts },
            TitleIntent::SetCrawlDocument { input, document } => {
                Self::SetCrawlDocument { input, document }
            }
            TitleIntent::SetTitleFieldExposure {
                input,
                field,
                exposed,
            } => Self::SetTitleFieldExposure {
                input,
                field,
                exposed,
            },
            TitleIntent::TitlePreview(request) => Self::TitlePreview(request),
            TitleIntent::TitleAnimation(payload) => Self::TitleAnimation(payload),
        }
    }
}

/// External control actions accepted by native Studio ingress.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalStudioAction {
    SelectPreview(u8),
    Cut,
    Fade,
    AlphaFade,
    Slide,
    Zoom,
    Wipe,
    FadeToBlack {
        active: bool,
    },
    /// Starts the manual form of an effect; a Stinger's clip spans the
    /// shared transition duration (SW-004).
    StartManualTransition(fm_protocol::TransitionFavoriteEffect),
    /// Moves the active manual transition's lever (SW-004).
    SetManualTransitionPosition(ManualTransitionPosition),
    CommitManualTransition,
    CancelManualTransition,
}

/// Owned render input for a terminally uncertain command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalUncertaintyNotice {
    pub command_id: String,
    pub received_command_id: String,
}

/// One recorder track map's file layout (AU-010).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecorderTrackLayout {
    /// One WAV carrying every track's channels in map order.
    Interleaved,
    /// One WAV per track.
    SplitPerTrack,
}

/// Whether a track session is recording, finished, or failed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecorderTrackRecordingState {
    Recording,
    Stopped,
    Failed,
    Recovered,
}

/// One live track WAV file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecorderTrackFileState {
    Open,
    Closed,
    Failed,
    Recovered,
    Lost,
}

/// One live track file reported by the daemon.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderTrackFileView {
    pub path: String,
    pub bytes: u64,
    pub state: RecorderTrackFileState,
}

/// The daemon's live track-file status for one recorder slot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderTrackStatusView {
    pub state: RecorderTrackRecordingState,
    pub files: Vec<RecorderTrackFileView>,
}

/// A bus a recorder track can take a channel from.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum RecorderTrackBus {
    Master,
    /// Aux bus A through G, numbered 1 through 7.
    Aux(u8),
}

/// One bus channel in a recorder track, in output channel order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RecorderTrackSource {
    pub bus: RecorderTrackBus,
    pub channel: u16,
}

/// The project's authored track-file rollover limits (AU-010).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RecorderTrackLimitsView {
    /// Close a track file after this many seconds of audio.
    pub max_seconds: Option<u32>,
    /// Close a track file before its data reaches this many bytes.
    pub max_bytes: Option<u64>,
}

/// The project's authored track loudness metadata (AU-010), in hundredths of
/// LUFS, LU, and dBTP.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecorderTrackLoudnessView {
    pub integrated_lufs: i16,
    pub range_lu: i16,
    pub max_true_peak_dbtp: i16,
    pub max_momentary_lufs: i16,
    pub max_short_term_lufs: i16,
}

/// One recorded track in a recorder track map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderTrackView {
    pub name: String,
    /// Channels in this track.
    pub channels: u16,
    /// Typed source channels in output order.
    pub source_refs: Vec<RecorderTrackSource>,
    /// Source labels in channel order, such as `master 0` or `aux A 1`.
    pub sources: Vec<String>,
}

/// A recorder slot's authored track map, as the console displays it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecorderTrackMapView {
    /// One-based recorder slot.
    pub slot: u8,
    pub layout: RecorderTrackLayout,
    pub tracks: Vec<RecorderTrackView>,
    /// Total channels across every track.
    pub channels: u16,
}

/// One frozen input's exported PNG (SW-016, Protocol 2.164): the daemon
/// wrote it into its bundle and named it by asset URI.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrozenStillCapture {
    pub input: InputId,
    pub width: u32,
    pub height: u32,
    pub asset_uri: String,
    pub path: String,
}

/// Owned render input for one studio frame.
#[allow(clippy::struct_excessive_bools)] // each bool is a distinct operator permission gate
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StudioUiState {
    pub connection_status: StudioConnectionStatus,
    /// The console key profile's keys (RC-004); `None` answers the `FreeMix`
    /// profile. Studio copies the shell's choice in with
    /// [`StudioShell::sync_console_keymap`].
    pub console_keys: Option<ConsoleKeymap>,
    pub view: Option<ClientView>,
    pub can_select_preview: bool,
    pub can_transition: bool,
    pub can_control_audio: bool,
    pub can_edit_project: bool,
    pub pending_commands: usize,
    pub notice: Option<String>,
    pub external_notice: Option<String>,
    pub error: Option<String>,
    pub terminal_uncertainties: Vec<TerminalUncertaintyNotice>,
    pub audio_meters: Option<AudioMetersMessage>,
    pub streams: Vec<StreamStatus>,
    pub stream_status: Option<StreamStatusMessage>,
    /// Authoritative desired recording flag per recorder slot, slot order.
    pub recording_desired: [bool; RECORDER_SLOT_COUNT],
    /// Whether one recorder slot's record command is still unresolved.
    pub recording_pending: [bool; RECORDER_SLOT_COUNT],
    /// Each slot's newest realized sample from a daemon that reports one
    /// (`recorder_status`, Protocol 2.66): whether it is configured, records,
    /// or failed and why. `None` when the daemon does not report it.
    pub recorder_realized: [Option<RecorderStatusSample>; RECORDER_SLOT_COUNT],
    /// Each recorder slot's authored track map (AU-010), read from the
    /// supervised project bundle.
    pub recorder_track_maps: [Option<RecorderTrackMapView>; RECORDER_SLOT_COUNT],
    /// Each slot's canonical track-map document, exactly as stored.
    pub recorder_track_documents: [Option<String>; RECORDER_SLOT_COUNT],
    /// The daemon-written live track-file status per slot.
    pub recorder_track_status: [Option<RecorderTrackStatusView>; RECORDER_SLOT_COUNT],
    /// The project's authored track-file rollover limits (AU-010).
    pub recorder_track_limits: RecorderTrackLimitsView,
    /// The project's authored track loudness metadata, when it publishes any.
    pub recorder_track_loudness: Option<RecorderTrackLoudnessView>,
    /// Whether this Studio has the supervised project bundle locally, so its
    /// recorder track maps can be read.
    pub recorder_tracks_local: bool,
    /// Why the local bundle's track maps could not be read, if they could
    /// not.
    pub recorder_track_error: Option<String>,
    /// The latest live source drift telemetry (`source_sync_status`,
    /// Protocol 2.76): one sample per running live source. `None` when the
    /// daemon reports none.
    pub source_sync: Option<fm_protocol::SourceSyncStatusMessage>,
    /// The daemon's latest utilization and alerts (`health_status`,
    /// RC-015). `None` when the daemon reports none.
    pub health: Option<Box<fm_protocol::HealthStatusMessage>>,
    /// Every project production clock's latest reading (SW-013), in name
    /// order. Empty until the daemon answers.
    pub clocks: Vec<fm_protocol::ProductionClockStatus>,
    /// The latest clock refusal or request failure the clocks window
    /// shows, if any.
    pub clocks_error: Option<String>,
    /// The served project's latest autosave and startup-recovery status
    /// (RC-012, Protocol 2.188/2.189), from an initial sync record or an
    /// on-demand status/autosave/save answer.
    pub project_recovery: Option<fm_protocol::ProjectRecoveryStatusMessage>,
    /// The latest project recovery refusal or request failure, if any.
    pub project_recovery_error: Option<String>,
    /// Whether an on-demand project recovery request is awaiting its answer.
    pub project_recovery_pending: bool,
    /// The latest remote project bundle outcome (RC-012, Protocol 2.190).
    pub project_bundle_outcome: Option<fm_protocol::ProjectBundleOutcome>,
    /// The latest remote project bundle refusal or request failure.
    pub project_bundle_error: Option<String>,
    /// Whether a remote project bundle operation is awaiting its answer.
    pub project_bundle_pending: bool,
    /// The latest accepted controlled project switch (RC-012, Protocol
    /// 2.191), carrying the target bundle, identity, and revision.
    pub project_switch: Option<fm_protocol::ProjectSwitchResponse>,
    /// The latest project switch refusal or request failure.
    pub project_switch_error: Option<String>,
    /// Whether a controlled project switch request is awaiting its answer.
    pub project_switch_pending: bool,
    /// The latest frozen-input PNG the daemon exported (SW-016).
    pub frozen_still: Option<FrozenStillCapture>,
    /// The latest frozen-still request refusal, if any.
    pub frozen_still_error: Option<String>,
    /// Every alias's current effect list (IN-024), learned by a read or an
    /// applied edit.
    pub alias_effects: std::collections::BTreeMap<InputId, Vec<fm_protocol::WireLayerEffect>>,
    /// The latest alias-effect read refusal, with its input.
    pub alias_effects_error: Option<(InputId, String)>,
    /// The latest title data-binding preview state per title (GX-005,
    /// Protocol 2.175), learned by a read or refreshed after an operation.
    pub title_preview_states:
        std::collections::BTreeMap<InputId, fm_protocol::TitlePreviewStateResponse>,
    /// The latest title preview state read refusal, with its input.
    pub title_preview_state_error: Option<(InputId, String)>,
    /// The latest title row-cursor state per title (GX-005, Protocol 2.183).
    pub title_row_cursors: std::collections::BTreeMap<InputId, fm_protocol::TitleRowCursorResponse>,
    /// The latest title row-cursor refusal, with its input.
    pub title_row_cursor_error: Option<(InputId, String)>,
    /// The latest scoreboard state per title (GX-003, Protocol 2.176).
    pub scoreboard_states:
        std::collections::BTreeMap<InputId, fm_protocol::ScoreboardStateResponse>,
    /// The latest scoreboard state read refusal, with its input.
    pub scoreboard_state_error: Option<(InputId, String)>,
    /// The latest crawl state per title (GX-003, Protocol 2.175).
    pub crawl_states: std::collections::BTreeMap<InputId, fm_protocol::CrawlStateResponse>,
    /// The latest crawl state read refusal, with its input.
    pub crawl_state_error: Option<(InputId, String)>,
    /// The daemon's two independent multiview definitions (SW-011,
    /// Protocol 2.182), ascending by slot.
    pub multiviews: Vec<fm_protocol::WireMultiviewSlot>,
    /// The latest multiview read or edit refusal, if any.
    pub multiview_error: Option<String>,
    /// Whether a multiview request is awaiting its answer.
    pub multiview_pending: bool,
    /// The latest assembled live output frame per multiview slot (SW-011,
    /// Protocol 2.184), slot order.
    pub multiview_frames: [Option<MultiviewFrameImage>; 2],
    /// The latest title animation phases (`title_phases`, Protocol 2.90):
    /// what the TITLES timeline strip's playhead follows. `None` until the
    /// daemon sends one.
    pub title_phases: Option<fm_protocol::TitlePhasesMessage>,
    /// The latest instant replay status (`replay_status`, OR-012): the
    /// recording, marks, events, and Replay inputs. `None` until the daemon
    /// sends one.
    pub replay: Option<Box<fm_protocol::ReplayStatusMessage>>,
    /// Every highlight reel (`reel_status`, OR-013), ascending by id.
    pub reels: Vec<fm_protocol::ReelStatus>,
    /// Every highlight reel export job (`reel_status`, OR-013), in server
    /// order.
    pub reel_exports: Vec<fm_protocol::ReelExportStatus>,
    /// Stream targets whose start/stop command is still unresolved.
    pub stream_pending: Vec<WireStreamTargetId>,
    /// Whether a Start all or Stop all command is still unresolved.
    pub stream_group_pending: bool,
    /// Reconnect attempt and delay while the connection is in backoff.
    pub reconnect: Option<ReconnectStatus>,
    /// Latest decoded encoded-fallback monitor frame per
    /// [`MonitorTap::index`] and when the client completed it.
    pub monitor_images: [Option<(MonitorImage, std::time::Instant)>; 2],
    /// Latest decoded live input thumbnail per input and when the client
    /// received it (Protocol 2.59), while the bank is subscribed.
    pub input_thumbnails: std::collections::BTreeMap<
        fm_protocol::WireInputId,
        (fm_protocol::InputThumbnailImage, std::time::Instant),
    >,
    /// The answered document page requests (IN-014): presenter notes and
    /// page thumbnails, by input, page, and kind.
    pub paged_pages:
        std::collections::BTreeMap<fm_protocol::PagedPageKey, fm_protocol::PagedPageAnswer>,
    /// Latest decoded picture of each media list item (IN-006, Protocol
    /// 2.80), by list input and item id, while the feed is subscribed.
    pub item_thumbnails: std::collections::BTreeMap<
        (fm_protocol::WireInputId, u32),
        (fm_protocol::InputThumbnailImage, std::time::Instant),
    >,
    /// Live input adds and removes sent by this client and not yet resolved,
    /// in send order.
    pub catalogue_pending: Vec<CatalogueRequest>,
    /// The latest refused input add or remove, published once with its
    /// rejection.
    pub catalogue_refusal: Option<CatalogueRefusal>,
    /// Refused commands in arrival order, each published once with its
    /// rejection (refusals that land before the UI's next frame queue up
    /// here rather than replacing each other); a typed reason (Protocol
    /// 2.45) words each one's toast in the console language.
    pub command_refusals: Vec<CommandRefusalNotice>,
    /// The replicated authoritative project state while control is ready;
    /// the title editor syncs its titles from it.
    pub project_state: Option<ProjectState>,
    /// Title access from the granted session permissions.
    pub title_access: TitleAccess,
    /// Title command answers in arrival order. Each is published once;
    /// the host hands them to [`StudioShell::receive_title_updates`].
    pub title_updates: Vec<TitleUpdate>,
    /// The latest refused grade command, published once with its rejection.
    pub grade_refusal: Option<GradeRefusal>,
    /// The latest refused title animation save (kept until another one is
    /// refused; the Animation window acts on each command id once).
    pub title_animation_refusal: Option<TitleAnimationRefusal>,
    /// The server's latest answer per display-output slot to this
    /// session's set or clear (kept until the next answer for that slot;
    /// the Fullscreen outputs dialog acts on each command id once).
    pub display_output_answers: [Option<DisplayOutputAnswer>; fm_protocol::MAX_DISPLAY_OUTPUTS],
    /// Whether this connection carries exact title and scene previews (raw
    /// TCP only).
    pub title_previews: bool,
    /// The latest assembled exact title or scene preview of this session.
    pub title_preview: Option<TitlePreviewImage>,
    /// The `request_id` of the latest refused or lost exact title preview.
    pub title_preview_failed: Option<String>,
    /// The latest assembled Replay multiview of this session (OR-014).
    pub replay_preview: Option<TitlePreviewImage>,
    /// The latest audio plugin status of this session (2.129, AU-006).
    pub audio_plugin_status: Option<fm_protocol::AudioPluginStatusMessage>,
    /// The `request_id` of the latest refused or lost Replay multiview.
    pub replay_preview_failed: Option<String>,
}

impl StudioUiState {
    /// The session permissions carried by this UI state.
    #[must_use]
    pub const fn permissions(&self) -> SessionPermissions {
        SessionPermissions {
            select_preview: self.can_select_preview,
            transition: self.can_transition,
            control_audio: self.can_control_audio,
            edit_project: self.can_edit_project,
        }
    }

    /// The toolkit-free control gate for the current connection and view.
    #[must_use]
    pub const fn control_gate(&self) -> ControlGate {
        ControlGate::from_switcher(
            self.connection_status,
            self.view.as_ref(),
            self.permissions(),
        )
    }

    /// The toolkit-free Fade-to-Black gate for the current session.
    #[must_use]
    pub const fn fade_to_black_gate(&self) -> FadeToBlackGate {
        FadeToBlackGate::from_control(self.control_gate())
    }

    /// The toolkit-free manual T-bar gate for the current session.
    #[must_use]
    pub const fn manual_transition_gate(&self) -> ManualTransitionGate {
        ManualTransitionGate::from_control(self.control_gate())
    }

    /// The keys of the console key profile this console answers.
    #[must_use]
    pub fn console_keymap(&self) -> &ConsoleKeymap {
        self.console_keys
            .as_ref()
            .unwrap_or_else(|| console_keymap::freemix())
    }

    /// Creates a state without a replicated client view.
    #[must_use]
    pub const fn new(connection_status: StudioConnectionStatus) -> Self {
        Self {
            connection_status,
            console_keys: None,
            view: None,
            can_select_preview: false,
            can_transition: false,
            can_control_audio: false,
            can_edit_project: false,
            pending_commands: 0,
            notice: None,
            external_notice: None,
            error: None,
            terminal_uncertainties: Vec::new(),
            audio_meters: None,
            streams: Vec::new(),
            stream_status: None,
            recording_desired: [false; RECORDER_SLOT_COUNT],
            recording_pending: [false; RECORDER_SLOT_COUNT],
            recorder_realized: [None, None],
            recorder_track_maps: [None, None],
            recorder_track_documents: [None, None],
            recorder_track_status: [None, None],
            recorder_track_limits: RecorderTrackLimitsView {
                max_seconds: None,
                max_bytes: None,
            },
            recorder_track_loudness: None,
            recorder_tracks_local: false,
            recorder_track_error: None,
            source_sync: None,
            health: None,
            clocks: Vec::new(),
            clocks_error: None,
            project_recovery: None,
            project_recovery_error: None,
            project_recovery_pending: false,
            project_bundle_outcome: None,
            project_bundle_error: None,
            project_bundle_pending: false,
            project_switch: None,
            project_switch_error: None,
            project_switch_pending: false,
            frozen_still: None,
            frozen_still_error: None,
            alias_effects: std::collections::BTreeMap::new(),
            alias_effects_error: None,
            title_preview_states: std::collections::BTreeMap::new(),
            title_preview_state_error: None,
            title_row_cursors: std::collections::BTreeMap::new(),
            title_row_cursor_error: None,
            scoreboard_states: std::collections::BTreeMap::new(),
            scoreboard_state_error: None,
            crawl_states: std::collections::BTreeMap::new(),
            crawl_state_error: None,
            multiviews: Vec::new(),
            multiview_error: None,
            multiview_pending: false,
            multiview_frames: [None, None],
            title_phases: None,
            replay: None,
            reels: Vec::new(),
            reel_exports: Vec::new(),
            stream_pending: Vec::new(),
            stream_group_pending: false,
            reconnect: None,
            monitor_images: [None, None],
            input_thumbnails: std::collections::BTreeMap::new(),
            paged_pages: std::collections::BTreeMap::new(),
            item_thumbnails: std::collections::BTreeMap::new(),
            catalogue_pending: Vec::new(),
            catalogue_refusal: None,
            command_refusals: Vec::new(),
            project_state: None,
            title_access: TitleAccess::new(false, false, false),
            title_updates: Vec::new(),
            grade_refusal: None,
            title_animation_refusal: None,
            display_output_answers: [const { None }; fm_protocol::MAX_DISPLAY_OUTPUTS],
            title_previews: false,
            title_preview: None,
            title_preview_failed: None,
            replay_preview: None,
            replay_preview_failed: None,
            audio_plugin_status: None,
        }
    }

    /// Attaches an owned client view.
    #[must_use]
    pub fn with_view(mut self, view: ClientView) -> Self {
        self.view = Some(view);
        self
    }

    /// Applies the switcher permissions granted for the active session.
    #[must_use]
    pub const fn with_switcher_permissions(
        mut self,
        can_select_preview: bool,
        can_transition: bool,
    ) -> Self {
        self.can_select_preview = can_select_preview;
        self.can_transition = can_transition;
        self
    }

    /// Applies the granted audio-control permission.
    #[must_use]
    pub const fn with_audio_permission(mut self, can_control_audio: bool) -> Self {
        self.can_control_audio = can_control_audio;
        self
    }

    /// Applies the granted project-edit permission.
    #[must_use]
    pub const fn with_edit_project_permission(mut self, can_edit_project: bool) -> Self {
        self.can_edit_project = can_edit_project;
        self
    }

    /// Replaces the highlight reel and export status (`reel_status`,
    /// OR-013), keeping the reels in id order for the panel's list.
    pub fn set_reel_status(&mut self, status: fm_protocol::ReelStatusMessage) {
        self.reels = status.reels;
        self.reels.sort_by_key(|reel| reel.id);
        self.reel_exports = status.exports;
    }
}

/// The daemon's fixed number of independently controllable recorder slots.
pub const RECORDER_SLOT_COUNT: usize = 2;

/// Projects the UI state's recorder fields into the toolkit-free
/// [`RecordingState`] the output gate resolves against.
#[must_use]
pub(crate) fn recording_state(state: &StudioUiState) -> RecordingState {
    RecordingState::new(core::array::from_fn(|index| {
        RecorderSlotState::new(
            state.recording_desired[index],
            state.recording_pending[index],
            state.recorder_realized[index]
                .as_ref()
                .map(|sample| sample.realized),
        )
    }))
}

/// Whether the daemon reports recorder slot `slot` (zero-based) as having no
/// output configured.
#[must_use]
pub fn recorder_unconfigured(state: &StudioUiState, slot: usize) -> bool {
    slot < RECORDER_SLOT_COUNT && recording_state(state).slots[slot].unconfigured()
}

/// Validates one requested recording action against the session gates and the
/// addressed slot's authoritative desired flag, returning it only when the
/// current state permits exactly that action.
#[must_use]
pub fn recording_action(
    state: &StudioUiState,
    requested: RecordingAction,
) -> Option<RecordingAction> {
    crate::stream_control::output_gate(state)
        .resolve_recording(&recording_state(state), requested)
        .ok()
}

/// Why `requested` is unavailable, or the current-state text when it is
/// allowed (matching the existing disabled-tooltip call sites).
#[must_use]
pub(crate) fn recording_unavailable_reason(
    state: &StudioUiState,
    requested: RecordingAction,
) -> &'static str {
    crate::stream_control::output_gate(state)
        .resolve_recording(&recording_state(state), requested)
        .err()
        .map_or(Msg::ReasonStateDisallows.en(), OutputRefusal::english)
}

/// Pure transition-control availability derived from one UI state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TransitionAvailability {
    base: TransitionBaseAvailability,
    pub alpha_fade: bool,
    pub wipe: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TransitionBaseAvailability {
    basic: bool,
    slide: bool,
    additive: AdditiveTransitionAvailability,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AdditiveTransitionAvailability {
    zoom: bool,
    stinger: bool,
}

impl TransitionAvailability {
    /// Returns whether protocol-independent Cut and Fade controls are available.
    #[must_use]
    pub const fn basic(self) -> bool {
        self.base.basic
    }

    /// Returns whether automatic Slide is available.
    #[must_use]
    pub const fn slide(self) -> bool {
        self.base.slide
    }

    /// Returns whether automatic Zoom is available.
    #[must_use]
    pub const fn zoom(self) -> bool {
        self.base.additive.zoom
    }

    /// Returns whether numbered Stinger controls are available.
    #[must_use]
    pub const fn stinger(self) -> bool {
        self.base.additive.stinger
    }
}

/// Session gates for automatic transition controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(clippy::struct_excessive_bools)] // independent session and state gates
pub struct TransitionGate {
    pub connection_status: StudioConnectionStatus,
    pub has_view: bool,
    pub can_transition: bool,
    pub manual_transition_in_flight: bool,
    /// A timed transition (or a scheduled take) the daemon accepted is
    /// still being realized: Cut, transitions, Preview selection, and a
    /// T-bar start are refused until it ends (Protocol 2.86).
    pub transition_in_flight: bool,
}

impl TransitionGate {
    #[must_use]
    pub const fn from_state(state: &StudioUiState) -> Self {
        let gate = state.control_gate();
        Self {
            connection_status: gate.connection,
            has_view: gate.has_view,
            can_transition: gate.permissions.transition,
            manual_transition_in_flight: gate.manual_transition_in_flight,
            transition_in_flight: gate.transition_in_flight,
        }
    }

    /// The model gate this adapter represents.
    #[must_use]
    pub const fn control_gate(self) -> ControlGate {
        ControlGate {
            connection: self.connection_status,
            has_view: self.has_view,
            permissions: SessionPermissions {
                select_preview: true,
                transition: self.can_transition,
                control_audio: false,
                edit_project: false,
            },
            manual_transition_in_flight: self.manual_transition_in_flight,
            transition_in_flight: self.transition_in_flight,
        }
    }
}

#[cfg(test)]
const fn manual_transition_in_flight(switcher: SwitcherState) -> bool {
    matches!(
        switcher.desired_manual_transition,
        ManualTransitionStatus::Active(_)
    ) || matches!(
        switcher.realized_manual_transition,
        ManualTransitionStatus::Active(_)
    )
}

/// Computes transition availability without drawing or dispatching intents.
#[must_use]
pub const fn transition_availability(gate: TransitionGate) -> TransitionAvailability {
    let base = gate.control_gate().transition_available();
    TransitionAvailability {
        base: TransitionBaseAvailability {
            basic: base,
            slide: base,
            additive: AdditiveTransitionAvailability {
                zoom: base,
                stinger: base,
            },
        },
        alpha_fade: base,
        wipe: base,
    }
}

pub(crate) const fn preview_selection_available(
    gate: TransitionGate,
    can_select_preview: bool,
) -> bool {
    ControlGate {
        connection: gate.connection_status,
        has_view: gate.has_view,
        permissions: SessionPermissions {
            select_preview: can_select_preview,
            transition: gate.can_transition,
            control_audio: false,
            edit_project: false,
        },
        manual_transition_in_flight: gate.manual_transition_in_flight,
        transition_in_flight: gate.transition_in_flight,
    }
    .preview_available()
}

/// Maps one Studio external action onto the shared device workflow action.
const fn external_device_action(action: ExternalStudioAction) -> ExternalDeviceAction {
    match action {
        ExternalStudioAction::SelectPreview(number) => ExternalDeviceAction::SelectPreview(number),
        ExternalStudioAction::Cut => ExternalDeviceAction::Cut,
        ExternalStudioAction::Fade => ExternalDeviceAction::Fade,
        ExternalStudioAction::AlphaFade => ExternalDeviceAction::AlphaFade,
        ExternalStudioAction::Slide => ExternalDeviceAction::Slide,
        ExternalStudioAction::Zoom => ExternalDeviceAction::Zoom,
        ExternalStudioAction::Wipe => ExternalDeviceAction::Wipe,
        ExternalStudioAction::FadeToBlack { active } => {
            ExternalDeviceAction::FadeToBlack { active }
        }
        ExternalStudioAction::StartManualTransition(effect) => {
            ExternalDeviceAction::StartManualTransition(effect)
        }
        ExternalStudioAction::SetManualTransitionPosition(position) => {
            ExternalDeviceAction::SetManualTransitionPosition(position)
        }
        ExternalStudioAction::CommitManualTransition => {
            ExternalDeviceAction::CommitManualTransition
        }
        ExternalStudioAction::CancelManualTransition => {
            ExternalDeviceAction::CancelManualTransition
        }
    }
}

/// Converts one external action using the latest replicated state and current operator gates.
#[must_use]
pub fn external_intent(
    state: &StudioUiState,
    action: ExternalStudioAction,
    transition_duration_frames: u32,
    fade_to_black_duration_frames: u32,
) -> Option<StudioIntent> {
    let context = ExternalResolutionContext {
        inputs: state.view.as_ref().map(|view| view.inputs.as_slice()),
        desired_fade_to_black: state
            .view
            .as_ref()
            .map(|view| view.switcher.desired_fade_to_black),
        desired_manual_transition: state
            .view
            .as_ref()
            .map_or(ManualTransitionStatus::Inactive, |view| {
                view.switcher.desired_manual_transition
            }),
        transition_duration_frames,
        fade_to_black_duration_frames,
    };
    let intent = fm_ui_model::device_workflow::resolve_external_action(
        state.control_gate(),
        context,
        external_device_action(action),
    )
    .ok()?;
    Some(match intent {
        ExternalIntent::Switching(intent) => StudioIntent::from_switching(intent),
        ExternalIntent::Transition {
            kind,
            duration_frames,
        } => match kind {
            AutoTransitionKind::AlphaFade => StudioIntent::AlphaFade { duration_frames },
            AutoTransitionKind::Slide => StudioIntent::Slide { duration_frames },
            AutoTransitionKind::Zoom => StudioIntent::Zoom { duration_frames },
            AutoTransitionKind::Wipe => StudioIntent::Wipe { duration_frames },
            kind => StudioIntent::Transition {
                kind,
                duration_frames,
            },
        },
        ExternalIntent::FadeToBlack(intent) => StudioIntent::from(intent),
        ExternalIntent::ManualTransition(intent) => StudioIntent::from(intent),
    })
}

/// Section of the keyboard shortcuts reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ShortcutGroup {
    Switching,
    Transitions,
    Editing,
    InputBank,
    Cues,
    Output,
    Windows,
    Console,
}

impl ShortcutGroup {
    /// Every group in reference order.
    pub(crate) const ALL: [Self; 8] = [
        Self::Switching,
        Self::Transitions,
        Self::Editing,
        Self::InputBank,
        Self::Cues,
        Self::Output,
        Self::Windows,
        Self::Console,
    ];

    pub(crate) const fn title(self) -> &'static str {
        match self {
            Self::Console => Msg::ShortcutGroupConsole.en(),
            Self::Switching => Msg::ShortcutGroupSwitching.en(),
            Self::Transitions => Msg::ShortcutGroupTransitions.en(),
            Self::Editing => Msg::ShortcutGroupEditing.en(),
            Self::InputBank => Msg::ShortcutGroupInputBank.en(),
            Self::Cues => Msg::ShortcutGroupCues.en(),
            Self::Output => Msg::ShortcutGroupOutput.en(),
            Self::Windows => Msg::ShortcutGroupWindows.en(),
        }
    }
}

/// One entry of the keyboard shortcuts reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ShortcutEntry {
    pub(crate) group: ShortcutGroup,
    pub(crate) keys: &'static str,
    pub(crate) action: &'static str,
    /// The key handled by [`studio_shortcuts`], when this is a global key.
    pub(crate) key: Option<Key>,
}

/// The shortcuts reference shown in Help; global keys are verified against
/// [`studio_shortcuts`] by unit test.
pub(crate) const STUDIO_SHORTCUTS: [ShortcutEntry; 45] = [
    ShortcutEntry {
        group: ShortcutGroup::Switching,
        keys: "1 – 8",
        action: Msg::ShortcutSelectPreview.en(),
        key: Some(Key::Num1),
    },
    ShortcutEntry {
        group: ShortcutGroup::Switching,
        keys: "Shift+Left",
        action: Msg::CueActSlidePrevious.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Switching,
        keys: "Shift+Right",
        action: Msg::CueActSlideNext.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Switching,
        keys: "C",
        action: Msg::ShortcutCut.en(),
        key: Some(Key::C),
    },
    ShortcutEntry {
        group: ShortcutGroup::Transitions,
        keys: "F",
        action: Msg::ShortcutFade.en(),
        key: Some(Key::F),
    },
    ShortcutEntry {
        group: ShortcutGroup::Transitions,
        keys: "F5 – F8",
        action: Msg::ShortcutFavorite.en(),
        key: Some(Key::F5),
    },
    ShortcutEntry {
        group: ShortcutGroup::Transitions,
        keys: "B",
        action: Msg::ShortcutFadeToBlack.en(),
        key: Some(Key::B),
    },
    ShortcutEntry {
        group: ShortcutGroup::Transitions,
        keys: "T",
        action: Msg::ShortcutStartTBar.en(),
        key: Some(Key::T),
    },
    ShortcutEntry {
        group: ShortcutGroup::Transitions,
        keys: "PgUp / PgDn",
        action: Msg::ShortcutStepTBar.en(),
        key: Some(Key::PageUp),
    },
    ShortcutEntry {
        group: ShortcutGroup::Transitions,
        keys: "End",
        action: Msg::ShortcutCommitManual.en(),
        key: Some(Key::End),
    },
    ShortcutEntry {
        group: ShortcutGroup::Transitions,
        keys: "Esc",
        action: Msg::ShortcutCancelManual.en(),
        key: Some(Key::Escape),
    },
    ShortcutEntry {
        group: ShortcutGroup::Editing,
        keys: UNDO_SHORTCUT,
        action: Msg::ShortcutUndo.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Editing,
        keys: REDO_SHORTCUT,
        action: Msg::ShortcutRedo.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::InputBank,
        keys: Msg::KeyClick.en(),
        action: Msg::ShortcutTileClick.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::InputBank,
        keys: Msg::KeyDoubleClick.en(),
        action: Msg::ShortcutTileDoubleClick.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::InputBank,
        keys: Msg::KeyRightClick.en(),
        action: Msg::ShortcutTileMenu.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::InputBank,
        keys: Msg::KeyTabEnter.en(),
        action: Msg::ShortcutTileFocus.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Cues,
        keys: "G",
        action: Msg::ShortcutCueGo.en(),
        key: Some(Key::G),
    },
    ShortcutEntry {
        group: ShortcutGroup::Cues,
        keys: ",",
        action: Msg::ShortcutCuePrevious.en(),
        key: Some(Key::Comma),
    },
    ShortcutEntry {
        group: ShortcutGroup::Cues,
        keys: ".",
        action: Msg::ShortcutCueNext.en(),
        key: Some(Key::Period),
    },
    // Handled by [`keymap::output_chord_intents`].
    ShortcutEntry {
        group: ShortcutGroup::Cues,
        keys: keymap::CUE_ARM_SHORTCUT,
        action: Msg::ShortcutCueArm.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Cues,
        keys: keymap::CUE_DISARM_SHORTCUT,
        action: Msg::ShortcutCueDisarm.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Cues,
        keys: keymap::CUE_STOP_SHORTCUT,
        action: Msg::ShortcutCueStop.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Cues,
        keys: keymap::CUE_RESET_SHORTCUT,
        action: Msg::ShortcutCueReset.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: keymap::RECORD_SHORTCUT,
        action: Msg::ShortcutRecord.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: keymap::START_STREAMS_SHORTCUT,
        action: Msg::ShortcutStartStreams.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: keymap::STOP_STREAMS_SHORTCUT,
        action: Msg::ShortcutStopStreams.en(),
        key: None,
    },
    // Handled by [`StudioShell::toggle_color_on_key`].
    ShortcutEntry {
        group: ShortcutGroup::Windows,
        keys: studio_color::COLOR_SHORTCUT,
        action: Msg::ShortcutColor.en(),
        key: None,
    },
    // Handled by [`StudioShell::toggle_animation_on_key`].
    ShortcutEntry {
        group: ShortcutGroup::Windows,
        keys: studio_animation::ANIMATION_SHORTCUT,
        action: Msg::ShortcutAnimation.en(),
        key: None,
    },
    // Handled by [`StudioShell::toggle_designer_on_key`].
    ShortcutEntry {
        group: ShortcutGroup::Windows,
        keys: scene_designer::SCENE_DESIGNER_SHORTCUT,
        action: Msg::ShortcutSceneDesigner.en(),
        key: None,
    },
    // Handled by [`StudioShell::toggle_chord_windows`].
    ShortcutEntry {
        group: ShortcutGroup::Windows,
        keys: keymap::SCRIPTS_SHORTCUT,
        action: Msg::ShortcutScripts.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Windows,
        keys: keymap::LIVE_LAN_SHORTCUT,
        action: Msg::ShortcutLiveLan.en(),
        key: None,
    },
    // Handled by [`help_key`], which works whatever the connection state.
    ShortcutEntry {
        group: ShortcutGroup::Console,
        keys: Msg::KeyHelp.en(),
        action: Msg::ShortcutHelp.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Console,
        keys: "Esc",
        action: Msg::ShortcutCloseDialog.en(),
        key: None,
    },
    // Handled by [`preferences::preference_key`] in every connection state.
    ShortcutEntry {
        group: ShortcutGroup::Console,
        keys: preferences::PREFERENCES_SHORTCUT,
        action: Msg::ShortcutPreferences.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Console,
        keys: preferences::UI_SCALE_SHORTCUT,
        action: Msg::ShortcutUiScale.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Console,
        keys: preferences::UI_SCALE_RESET_SHORTCUT,
        action: Msg::ShortcutUiScaleReset.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: "I",
        action: Msg::ConsoleActionReplayMarkIn.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: "O",
        action: Msg::ConsoleActionReplayMarkOut.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: "E",
        action: Msg::ConsoleActionReplayCapture.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: "K",
        action: Msg::ConsoleActionReplayPlayPause.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: "Left",
        action: Msg::ConsoleActionReplayStepBack.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: "Right",
        action: Msg::ConsoleActionReplayStepForward.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: "J",
        action: Msg::ConsoleActionReplayShuttleBack.en(),
        key: None,
    },
    ShortcutEntry {
        group: ShortcutGroup::Output,
        keys: "L",
        action: Msg::ConsoleActionReplayShuttleForward.en(),
        key: None,
    },
];

/// Whether a key press toggles the keyboard reference: `?` (any Shift
/// state, so it works on layouts where `?` needs Shift) or a bare F1.
pub(crate) fn help_key(key: Key, modifiers: Modifiers) -> bool {
    let plain = !(modifiers.ctrl || modifiers.alt || modifiers.command || modifiers.mac_cmd);
    match key {
        Key::Questionmark => plain,
        Key::F1 => modifiers.is_none(),
        _ => false,
    }
}

/// The T-bar the console keys drive: the replicated desired manual
/// transition, its availability, and the selected kind `T` starts.
#[derive(Clone, Copy, Debug)]
struct TBarKeys {
    desired: ManualTransitionStatus,
    availability: ManualTransitionAvailability,
    kind: ManualTransitionKind,
}

/// The intent one continuous MIDI control sends for `target`: its value
/// maps onto the target's range under the shared mixer gate.
fn value_intent(
    state: &StudioUiState,
    target: MidiValueTarget,
    input: MidiInput,
) -> Option<StudioIntent> {
    let monitor_muted = state
        .view
        .as_ref()
        .is_some_and(|view| view.audio_mixer.monitor.muted);
    let intent = fm_ui_model::device_workflow::resolve_midi_value(
        state.control_gate(),
        target,
        input,
        monitor_muted,
    )
    .ok()?;
    Some(StudioIntent::AudioMixer(intent.audio_mixer_operation()))
}

/// The replicated device-feedback state for the console's shared lamps.
fn device_feedback_state(state: &StudioUiState) -> DeviceFeedbackState {
    DeviceFeedbackState::from_view_and_replay(state.view.as_ref(), state.replay.as_deref())
}

/// The shared control gate for a console action, including the Preview
/// permission the transition adapter does not carry.
const fn console_control_gate(gate: TransitionGate, can_select_preview: bool) -> ControlGate {
    ControlGate {
        connection: gate.connection_status,
        has_view: gate.has_view,
        permissions: SessionPermissions {
            select_preview: can_select_preview,
            transition: gate.can_transition,
            control_audio: false,
            edit_project: false,
        },
        manual_transition_in_flight: gate.manual_transition_in_flight,
        transition_in_flight: gate.transition_in_flight,
    }
}

/// What a console action sends, resolved by the shared device workflow and
/// mapped to Studio's intents.
fn console_action_intents(
    action: ConsoleAction,
    gate: ControlGate,
    context: ConsoleActionContext<'_>,
    (cue_key, live_key): StateKeys<'_>,
) -> Vec<StudioIntent> {
    let Ok(intents) = fm_ui_model::device_workflow::resolve_console_action(gate, action, context)
    else {
        return Vec::new();
    };
    let mut studio = Vec::new();
    for intent in intents {
        match intent {
            ConsoleIntent::Switching(intent) => studio.push(StudioIntent::from_switching(intent)),
            ConsoleIntent::Transition {
                kind,
                duration_frames,
            } => studio.push(StudioIntent::Transition {
                kind,
                duration_frames,
            }),
            ConsoleIntent::Stinger {
                slot,
                duration_frames,
            } => studio.push(StudioIntent::Stinger {
                slot,
                duration_frames,
            }),
            ConsoleIntent::FadeToBlack(intent) => studio.push(StudioIntent::from(intent)),
            // GO on the Cues panel's list (RC-017), gated like the panel's keys.
            ConsoleIntent::CueGo => {
                studio.extend(cue_key(CueKey::Go).map(StudioIntent::Cue));
            }
            // The overlay toggles and replay marks read the session's state,
            // gated like their panels' keys.
            ConsoleIntent::OverlayToggle { .. }
            | ConsoleIntent::Slide { .. }
            | ConsoleIntent::Replay { .. } => studio.extend(live_key(action)),
        }
    }
    studio
}

/// What the console keys read from the session: the cue keys' intents
/// ([`CueKey`]) and the overlay and replay actions' (see
/// [`live_console_intents`]).
type StateKeys<'a> = (
    &'a dyn Fn(CueKey) -> Option<CueIntent>,
    &'a dyn Fn(ConsoleAction) -> Vec<StudioIntent>,
);

/// The intents of a profile action that reads the session's state: an
/// overlay channel's toggle, or a replay mark or capture.
#[allow(clippy::too_many_lines)] // one arm per state-reading console action
fn live_console_intents(state: &StudioUiState, action: ConsoleAction) -> Vec<StudioIntent> {
    let replay = |operation| replay_ui::key_intent(state, operation);
    match action {
        ConsoleAction::Overlay(n) => overlays::toggle_intent(state, n),
        ConsoleAction::ReplayMarkIn => replay(fm_protocol::ReplayOperation::MarkIn),
        ConsoleAction::ReplayMarkOut => replay(fm_protocol::ReplayOperation::MarkOut),
        ConsoleAction::ReplayCapture => {
            replay(fm_protocol::ReplayOperation::CaptureMarks { name: None })
        }
        ConsoleAction::ReplayPlayPause => replay_ui::transport_player(state).and_then(|player| {
            let operation = if player.playing {
                fm_protocol::ReplayOperation::Pause {
                    input: player.input,
                }
            } else {
                fm_protocol::ReplayOperation::Play {
                    input: player.input,
                    speed: fm_protocol::ReplaySpeed::Full,
                }
            };
            replay_ui::transport_intent(state, operation)
        }),
        ConsoleAction::ReplayStepBack => replay_ui::transport_player(state).and_then(|player| {
            replay_ui::transport_intent(
                state,
                fm_protocol::ReplayOperation::Step {
                    input: player.input,
                    frames: replay_ui::jog_frames(action, -1),
                },
            )
        }),
        ConsoleAction::ReplayStepForward => replay_ui::transport_player(state).and_then(|player| {
            replay_ui::transport_intent(
                state,
                fm_protocol::ReplayOperation::Step {
                    input: player.input,
                    frames: replay_ui::jog_frames(action, 1),
                },
            )
        }),
        ConsoleAction::ReplayShuttleBack => replay_ui::transport_player(state).and_then(|player| {
            replay_ui::transport_intent(
                state,
                fm_protocol::ReplayOperation::Shuttle {
                    input: player.input,
                    rate_milli: -2_000,
                },
            )
        }),
        ConsoleAction::ReplayShuttleForward => {
            replay_ui::transport_player(state).and_then(|player| {
                replay_ui::transport_intent(
                    state,
                    fm_protocol::ReplayOperation::Shuttle {
                        input: player.input,
                        rate_milli: 2_000,
                    },
                )
            })
        }
        ConsoleAction::ReplayPlayPauseB => {
            replay_ui::transport_player_for(state, true).and_then(|player| {
                let operation = if player.playing {
                    fm_protocol::ReplayOperation::Pause {
                        input: player.input,
                    }
                } else {
                    fm_protocol::ReplayOperation::Play {
                        input: player.input,
                        speed: fm_protocol::ReplaySpeed::Full,
                    }
                };
                replay_ui::transport_intent_for(state, true, operation)
            })
        }
        ConsoleAction::ReplayStepBackB => {
            replay_ui::transport_player_for(state, true).and_then(|player| {
                replay_ui::transport_intent_for(
                    state,
                    true,
                    fm_protocol::ReplayOperation::Step {
                        input: player.input,
                        frames: replay_ui::jog_frames(action, -1),
                    },
                )
            })
        }
        ConsoleAction::ReplayStepForwardB => {
            replay_ui::transport_player_for(state, true).and_then(|player| {
                replay_ui::transport_intent_for(
                    state,
                    true,
                    fm_protocol::ReplayOperation::Step {
                        input: player.input,
                        frames: replay_ui::jog_frames(action, 1),
                    },
                )
            })
        }
        ConsoleAction::ReplayShuttleBackB => {
            replay_ui::transport_player_for(state, true).and_then(|player| {
                replay_ui::transport_intent_for(
                    state,
                    true,
                    fm_protocol::ReplayOperation::Shuttle {
                        input: player.input,
                        rate_milli: -2_000,
                    },
                )
            })
        }
        ConsoleAction::ReplayShuttleForwardB => replay_ui::transport_player_for(state, true)
            .and_then(|player| {
                replay_ui::transport_intent_for(
                    state,
                    true,
                    fm_protocol::ReplayOperation::Shuttle {
                        input: player.input,
                        rate_milli: 2_000,
                    },
                )
            }),
        ConsoleAction::ReplayLive => replay_ui::transport_player(state).and_then(|player| {
            replay_ui::transport_intent(
                state,
                fm_protocol::ReplayOperation::Live {
                    input: player.input,
                    live: !player.live,
                },
            )
        }),
        ConsoleAction::ReplayLiveB => {
            replay_ui::transport_player_for(state, true).and_then(|player| {
                replay_ui::transport_intent_for(
                    state,
                    true,
                    fm_protocol::ReplayOperation::Live {
                        input: player.input,
                        live: !player.live,
                    },
                )
            })
        }
        ConsoleAction::ReplayAngle(slot) => replay_ui::angle_intent(state, false, slot),
        ConsoleAction::ReplayAngleB(slot) => replay_ui::angle_intent(state, true, slot),
        ConsoleAction::ReplayPlaySpeed(percent) => {
            replay_ui::play_speed_intent(state, false, percent)
        }
        ConsoleAction::ReplayPlaySpeedB(percent) => {
            replay_ui::play_speed_intent(state, true, percent)
        }
        ConsoleAction::SlideNext => slideshow_step(state, fm_protocol::PagedNavigation::Next),
        ConsoleAction::SlidePrevious => {
            slideshow_step(state, fm_protocol::PagedNavigation::Previous)
        }
        _ => None,
    }
    .into_iter()
    .collect()
}

/// Steps the paged input on Program, else Preview, one page (IN-009,
/// IN-014): a document or a slideshow.
fn slideshow_step(
    state: &StudioUiState,
    navigation: fm_protocol::PagedNavigation,
) -> Option<StudioIntent> {
    let view = state.view.as_ref()?;
    let input = [view.switcher.desired.program, view.switcher.desired.preview]
        .into_iter()
        .find(|input| {
            view.paged_status(*input)
                .is_some_and(|paged| paged.count > 1)
                || view
                    .still_input(*input)
                    .is_some_and(|still| still.status.page.count > 1)
        })?;
    Some(StudioIntent::PageNavigate { input, navigation })
}

#[allow(clippy::too_many_arguments)] // the console keys' gates and parameters
fn studio_shortcuts(
    ui: &mut Ui,
    gate: TransitionGate,
    can_select_preview: bool,
    t_bar: TBarKeys,
    (inputs, favorites, keymap): (&[InputId], &[TransitionFavoriteStatus], &ConsoleKeymap),
    durations: (u32, u32),
    (cue_key, live_key): StateKeys<'_>,
) -> Vec<StudioIntent> {
    if ui.ctx().egui_wants_keyboard_input() {
        return Vec::new();
    }
    let preview_available = preview_selection_available(gate, can_select_preview);
    let transition_available = transition_availability(gate).basic();
    let control = console_control_gate(gate, can_select_preview);
    let manual_available = t_bar.availability.start || t_bar.availability.active_controls;
    if !preview_available && !transition_available && !manual_available {
        return Vec::new();
    }
    // Space and Enter press a focused control rather than its profile
    // action.
    let focused = ui.memory(|memory| memory.focused().is_some());
    ui.input_mut(|input| {
        let mut intents = Vec::new();
        // `,` and `.` count by the character they type, so a layout that
        // needs Shift for them (AZERTY's `.`) reaches them too.
        let mut steps = keymap::cue_steps(&input.events).into_iter();
        input.events.retain(|event| {
            if let Some(step) = steps.next().flatten() {
                // Standby previous/next on the Cues panel's list (RC-017),
                // gated like the panel's keys; a held key acts once.
                let Event::Key { repeat: false, .. } = event else {
                    return true;
                };
                let Some(intent) = cue_key(step).filter(|_| transition_available) else {
                    return true;
                };
                intents.push(StudioIntent::Cue(intent));
                return false;
            }
            let Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            // The active profile's actions (RC-004 key profiles).
            if let Some(action) = keymap.action(*key, *modifiers).filter(|action| {
                !(focused
                    && keymap
                        .stroke(*action)
                        .is_some_and(ConsoleStroke::presses_focus))
            }) {
                let sent = console_action_intents(
                    action,
                    control,
                    ConsoleActionContext {
                        inputs,
                        favorites,
                        transition_duration_frames: durations.0,
                        fade_to_black_duration_frames: durations.1,
                    },
                    (cue_key, live_key),
                );
                let handled = !sent.is_empty();
                intents.extend(sent);
                return !handled;
            }
            if *modifiers != Modifiers::NONE {
                return true;
            }
            match key {
                Key::T | Key::PageUp | Key::PageDown | Key::End | Key::Escape
                    if manual_available =>
                {
                    let sent = transitions::t_bar_key_gesture(*key, t_bar.kind)
                        .map(|gesture| t_bar_intents(t_bar.desired, t_bar.availability, gesture))
                        .unwrap_or_default();
                    let handled = !sent.is_empty();
                    intents.extend(sent);
                    !handled
                }
                _ => true,
            }
        });
        intents
    })
}

/// Independent tally facts for one input.
///
/// Desired flags are set only when the corresponding bus has not yet realized
/// that desired input. Separate flags preserve unusual but valid cases where
/// one input occupies more than one role.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct TallyState(u8);

impl TallyState {
    const REALIZED_PROGRAM: u8 = 1 << 0;
    const REALIZED_PREVIEW: u8 = 1 << 1;
    const DESIRED_PROGRAM: u8 = 1 << 2;
    const DESIRED_PREVIEW: u8 = 1 << 3;

    /// Returns true when the input is realized on the Program bus.
    #[must_use]
    pub const fn is_realized_program(self) -> bool {
        self.0 & Self::REALIZED_PROGRAM != 0
    }

    /// Returns true when the input is realized on the Preview bus.
    #[must_use]
    pub const fn is_realized_preview(self) -> bool {
        self.0 & Self::REALIZED_PREVIEW != 0
    }

    /// Returns true when the input is desired, but not realized, on Program.
    #[must_use]
    pub const fn is_desired_program(self) -> bool {
        self.0 & Self::DESIRED_PROGRAM != 0
    }

    /// Returns true when the input is desired, but not realized, on Preview.
    #[must_use]
    pub const fn is_desired_preview(self) -> bool {
        self.0 & Self::DESIRED_PREVIEW != 0
    }

    /// Returns true when the input has no realized or pending bus role.
    #[must_use]
    pub const fn is_none(self) -> bool {
        self.0 == 0
    }

    /// Returns a compact, deterministic operator label for this tally.
    #[must_use]
    pub fn operator_label(self, locale: Locale) -> String {
        let mut labels = Vec::with_capacity(4);
        if self.is_realized_program() {
            labels.push(locale.text(Msg::TallyProgram));
        }
        if self.is_realized_preview() {
            labels.push(locale.text(Msg::TallyPreview));
        }
        if self.is_desired_program() {
            labels.push(locale.text(Msg::TallyProgramDesired));
        }
        if self.is_desired_preview() {
            labels.push(locale.text(Msg::TallyPreviewDesired));
        }
        if labels.is_empty() {
            locale.text(Msg::TallyNone).to_owned()
        } else {
            labels.join(" / ")
        }
    }
}

/// Formats a stable input label from its one-based ordinal and domain ID.
#[must_use]
pub fn input_label(ordinal: usize, input: InputId) -> String {
    format!("{ordinal:02} | Input {input}")
}

/// Computes realized and not-yet-realized desired tallies for an input.
#[must_use]
pub const fn tally_state(input: InputId, switcher: SwitcherState) -> TallyState {
    let mut flags = 0;
    if switcher.realized.program.get().get() == input.get().get() {
        flags |= TallyState::REALIZED_PROGRAM;
    }
    if switcher.realized.preview.get().get() == input.get().get() {
        flags |= TallyState::REALIZED_PREVIEW;
    }
    if switcher.desired.program.get().get() == input.get().get()
        && switcher.desired.program.get().get() != switcher.realized.program.get().get()
    {
        flags |= TallyState::DESIRED_PROGRAM;
    }
    if switcher.desired.preview.get().get() == input.get().get()
        && switcher.desired.preview.get().get() != switcher.realized.preview.get().get()
    {
        flags |= TallyState::DESIRED_PREVIEW;
    }
    TallyState(flags)
}

/// Stateful controller for the pure studio presentation.
#[allow(clippy::struct_excessive_bools)] // each bool is one independent dialog or drag state
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StudioShell {
    transition_duration_frames: u32,
    fade_to_black_duration_frames: u32,
    /// The kind the T-bar starts when dragged idle or on `T` (SW-004);
    /// local to this console.
    t_bar_kind: ManualTransitionKind,
    /// The input selected on this console (RC-004): the input tile last
    /// clicked, right-clicked, or reached with the keyboard. Shortcuts and
    /// cues aimed at the selected input act on it.
    selected_input: Option<InputId>,
    rename_draft: Option<RenameDraft>,
    /// The input whose alias-effect editor is open, its draft text, and the
    /// input the draft was last loaded for (IN-024).
    alias_effects_open: Option<InputId>,
    alias_effects_draft: String,
    alias_effects_loaded: Option<InputId>,
    /// Whether the last Apply parsed no valid effect list (IN-024).
    alias_effects_invalid: bool,
    stinger_editor: stinger_config::StingerEditor,
    layout: ConsoleLayout,
    /// This console's operator safe-area guides (SW-014); local to the
    /// console and never part of Program or any output.
    safe_area_guides: safe_areas::SafeAreaGuides,
    /// Custom guides being dragged or typed in the safe-area menu, committed
    /// as one edit when the control is released.
    custom_guide_draft: Option<fm_types::CustomGuides>,
    show_shortcuts: bool,
    show_about: bool,
    toasts: toasts::ToastQueue,
    meters: meter_ballistics::MeterBallistics,
    /// The strip or Master FX window (AU-005).
    strip_fx: strip_fx::StripFxPanel,
    monitor_textures: monitors::MonitorTextures,
    /// Uploaded live input thumbnails (Protocol 2.59).
    thumbnail_textures: input_thumbnail_ui::ThumbnailTextures,
    /// Whether the input bank was drawn this frame, so the shell keeps the
    /// thumbnail feed on exactly while it is shown.
    input_bank_drawn: bool,
    /// The work area below the top bar (and above the status bar) last
    /// frame: floating tool windows stay inside it.
    work_area: Option<egui::Rect>,
    /// The thumbnail feed state last asked of the host.
    input_thumbnails_requested: bool,
    /// Canvas shape of the latest monitor frame, kept while frames lapse.
    canvas: (u16, u16),
    /// The open Add input dialog.
    add_input: Option<input_catalogue::AddInputDraft>,
    /// OMT sources the host's `_omt._tcp` browse found (IN-019), for the
    /// Add Input network form.
    omt_sources: Vec<network_stream_ui::OmtSource>,
    /// The open Remove input confirmation.
    remove_input: Option<input_catalogue::RemoveConfirm>,
    /// Sent input adds and removes awaiting their outcome.
    catalogue: input_catalogue::CatalogueTracker,
    /// The bank's category filter and the input lifecycle dialogs.
    lifecycle: input_lifecycle::LifecyclePanel,
    /// The operator's UI language and clock; local to this console.
    locale: Locale,
    /// The Titles tab and its title editor.
    titles: titles::TitlesPanel,
    /// The Playlist tab: selection, entry form, and countdown anchor.
    playlist: playlist::PlaylistPanel,
    /// The Cues tab: the shown list, the expanded cue, and the working copy.
    cues: cues::CuePanel,
    /// Meter and stream message arrival times for the status bar strip.
    health: health::HealthTracker,
    /// UI scale and contrast; local to this console.
    appearance: preferences::Appearance,
    /// The locale "Reset to defaults" returns to.
    default_locale: Locale,
    /// Whether the Preferences window is open.
    show_preferences: bool,
    /// The Colour window and its grade draft.
    color: studio_color::ColorWindow,
    /// The Animation window and its title animation drafts.
    animation: studio_animation::AnimationWindow,
    /// The layer designer and its scene layout drafts (SW-006).
    designer: scene_designer::DesignerWindow,
    /// The Fullscreen outputs dialog and its slot drafts (OR-011).
    display_outputs: display_outputs::DisplayOutputsDialog,
    /// The Outputs panel's two multiview editors (SW-011).
    multiview_editor: multiview_ui::MultiviewEditor,
    /// The Secondary mixes dialog and its unsaved form (IN-023).
    secondary_mixes: secondary_mixes::SecondaryMixesDialog,
    /// The `LiveLAN` viewers window and the PIN being typed (OR-017).
    live_lan: live_lan::LiveLanWindow,
    web_access: web_access::WebAccessWindow,
    health_alerts: health_alerts::HealthAlertsWindow,
    /// The Production clocks window and its value drafts (SW-013).
    clocks: clocks::ClocksWindow,
    /// The remote project bundle operations dialog (RC-012).
    bundle_ops: bundle_ops::BundleOpsWindow,
    /// The controlled live project switch dialog (RC-012, Protocol 2.191).
    project_switch: project_switch::ProjectSwitchWindow,
    /// The Recorder tracks window (AU-010).
    recorder_tracks: recorder_tracks::RecorderTracksWindow,
    scripts: scripts::ScriptsWindow,
    user_shortcuts: user_shortcuts::ShortcutsWindow,
    /// This console's own keys for project shortcuts, a console
    /// preference (RC-004).
    shortcut_keys: ShortcutKeyOverrides,
    /// The console key profiles and the one the console answers (RC-004).
    key_profiles: ConsoleKeyProfiles,
    key_profiles_window: key_profiles_ui::KeyProfilesWindow,
    /// The Aux buses window (AU-002) is open.
    bus_mixer_open: bool,
    /// The MIDI controllers the host reads (RC-005), by name.
    midi_devices: Vec<String>,
    /// The HID button panels the host reads (RC-005), by name.
    hid_devices: Vec<String>,
    /// The panel the operator last clicked, which scoped project shortcut
    /// keys answer in (RC-004).
    focused_panel: Option<dock::PanelId>,
    /// The window inside the main window the operator last clicked (an
    /// embedded pop-out or a tool window), whose scoped project shortcut
    /// keys answer there (RC-004); `None` after a click in a docked panel.
    focused_window: Option<user_shortcuts::KeyWindow>,
    /// A project shortcut chord's first key, waiting for its second.
    chord: Option<user_shortcuts::PendingChord>,
    /// The Add / Edit destination dialog and Remove confirmation (OR-006).
    stream_targets: stream_targets::StreamTargetsUi,
    /// Tab drags, native window placement, and the layout name dialog.
    dock_ui: workspace::DockUi,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct RenameDraft {
    input: InputId,
    name: String,
    confirmed_name: String,
    /// The editor takes keyboard focus once, on the frame it opens.
    focus_pending: bool,
}

impl RenameDraft {
    fn new(input: InputId, name: &str) -> Self {
        Self {
            input,
            name: name.to_owned(),
            confirmed_name: name.to_owned(),
            focus_pending: true,
        }
    }
}

impl StudioShell {
    pub const MIN_TRANSITION_DURATION_FRAMES: u32 = 1;
    pub const MAX_TRANSITION_DURATION_FRAMES: u32 = 3_600;
    pub const DEFAULT_TRANSITION_DURATION_FRAMES: u32 = 30;

    /// Returns the current transition duration in frames.
    #[must_use]
    pub const fn transition_duration_frames(&self) -> u32 {
        self.transition_duration_frames
    }

    /// Sets and clamps the transition duration to the supported frame range.
    pub fn set_transition_duration_frames(&mut self, duration_frames: u32) {
        self.transition_duration_frames = duration_frames.clamp(
            Self::MIN_TRANSITION_DURATION_FRAMES,
            Self::MAX_TRANSITION_DURATION_FRAMES,
        );
    }

    /// Returns the current Fade-to-Black duration in frames.
    #[must_use]
    pub const fn fade_to_black_duration_frames(&self) -> u32 {
        self.fade_to_black_duration_frames
    }

    /// Sets and clamps the Fade-to-Black duration to the supported frame range.
    pub fn set_fade_to_black_duration_frames(&mut self, duration_frames: u32) {
        self.fade_to_black_duration_frames = duration_frames.clamp(
            Self::MIN_TRANSITION_DURATION_FRAMES,
            Self::MAX_TRANSITION_DURATION_FRAMES,
        );
    }

    /// Returns the kind the T-bar starts when dragged idle or on `T`.
    #[must_use]
    pub const fn t_bar_kind(&self) -> ManualTransitionKind {
        self.t_bar_kind
    }

    /// Selects the kind the T-bar starts when dragged idle or on `T`, as
    /// the MANUAL keys, MORE, and a favourite's `Start on T-bar` do.
    pub const fn set_t_bar_kind(&mut self, kind: ManualTransitionKind) {
        self.t_bar_kind = kind;
    }

    /// Returns the console layout: docked and popped-out panels, saved
    /// layouts, and the disclosure toggles.
    #[must_use]
    pub const fn layout(&self) -> &ConsoleLayout {
        &self.layout
    }

    /// Replaces the console layout, for example with the one restored
    /// from preferences. A layout flagged [`ConsoleLayout::rejected`] is
    /// announced on the next frame.
    /// This console's operator safe-area guides (SW-014).
    #[must_use]
    pub const fn safe_area_guides(&self) -> safe_areas::SafeAreaGuides {
        self.safe_area_guides
    }

    pub fn set_layout(&mut self, layout: ConsoleLayout) {
        self.layout = layout;
    }

    /// Whether the animation timelines snap drags without Shift (their
    /// Snapping toggle), a console preference.
    #[must_use]
    pub const fn timeline_snapping(&self) -> bool {
        self.animation.snapping()
    }

    /// Sets the animation timelines' Snapping toggle, for example to the
    /// one restored from preferences.
    pub const fn set_timeline_snapping(&mut self, snapping: bool) {
        self.animation.set_snapping(snapping);
    }

    /// This console's own keys for project shortcuts, a console
    /// preference the host saves (RC-004).
    #[must_use]
    pub const fn shortcut_key_overrides(&self) -> &ShortcutKeyOverrides {
        &self.shortcut_keys
    }

    /// Restores this console's own keys for project shortcuts, for
    /// example from preferences.
    pub fn set_shortcut_key_overrides(&mut self, overrides: ShortcutKeyOverrides) {
        self.shortcut_keys = overrides;
    }

    /// The console key profiles (RC-004), to save with the preferences.
    #[must_use]
    pub const fn console_key_profiles(&self) -> &ConsoleKeyProfiles {
        &self.key_profiles
    }

    /// Replaces the console key profiles, as saved preferences restore
    /// them.
    pub fn set_console_key_profiles(&mut self, profiles: ConsoleKeyProfiles) {
        self.key_profiles = profiles;
    }

    /// Copies the keys of the profile this console answers into `state`,
    /// which every key handler and hover hint reads.
    pub fn sync_console_keymap(&self, state: &mut StudioUiState) {
        let keymap = self.key_profiles.active_keymap();
        let keys = (keymap != *console_keymap::freemix()).then_some(keymap);
        if state.console_keys != keys {
            state.console_keys = keys;
        }
    }

    /// Shows the OMT sources the host's LAN browse found in the Add Input
    /// network form (IN-019).
    pub fn set_omt_sources(&mut self, sources: Vec<network_stream_ui::OmtSource>) {
        self.omt_sources = sources;
    }

    /// Returns to the Default layout and default sizes, docking every
    /// panel and tool window back; saved layouts are kept.
    pub(crate) fn reset_layout(&mut self, _context: &egui::Context) {
        self.layout = ConsoleLayout {
            saved_layouts: core::mem::take(&mut self.layout.saved_layouts),
            ..ConsoleLayout::default()
        };
        self.dock_ui.maximized = None;
    }

    /// Returns the console's UI language and clock preference.
    #[must_use]
    pub const fn locale(&self) -> Locale {
        self.locale
    }

    /// Switches the UI language or clock; the next frame draws in it. The
    /// choice is local to this console and never sent to the daemon.
    pub const fn set_locale(&mut self, locale: Locale) {
        self.locale = locale;
    }

    /// The intents this console's MIDI controllers' `inputs` press
    /// (RC-005): each press drives its binding's console action under the
    /// same gates as the action's key. While an action learns (the Key
    /// profiles window's Learn), the first press binds it instead.
    pub fn receive_midi(
        &mut self,
        state: &StudioUiState,
        inputs: &[MidiInput],
    ) -> Vec<StudioIntent> {
        let mut intents = Vec::new();
        let mut action_inputs = Vec::new();
        for input in inputs {
            if let Some(target) = self.key_profiles_window.midi_value_learning {
                // A continuous value is learned from a controller change,
                // not from a note.
                if input.trigger.kind == MidiControlKind::Control {
                    self.key_profiles.midi.bind_value(input.trigger, target);
                    self.key_profiles_window.midi_value_learning = None;
                }
                continue;
            }
            if let Some(target) = self.key_profiles.midi.value_target(input.trigger) {
                if let Some(intent) = value_intent(state, target, *input) {
                    intents.push(intent);
                }
                continue;
            }
            action_inputs.push(*input);
        }
        let presses = self.key_profiles.midi.presses(&action_inputs);
        for trigger in presses {
            if let Some(action) = self.key_profiles_window.midi_learning.take() {
                self.key_profiles.midi.bind(trigger, action);
                continue;
            }
            if let Some(action) = self.key_profiles.midi.action(trigger) {
                intents.extend(self.console_action(state, action));
            }
        }
        intents
    }

    /// The MIDI lamps the console's bindings should show for `state`
    /// (RC-005): the selected Preview and Program inputs, an active Fade to
    /// Black or overlay, and the Replay player's transport. Bindings whose
    /// action has no visible state report nothing.
    #[must_use]
    pub fn midi_feedback(&self, state: &StudioUiState) -> Vec<MidiFeedback> {
        fm_ui_model::device_workflow::midi_feedback(
            &self.key_profiles.midi,
            &device_feedback_state(state),
        )
    }

    /// Tells the console which MIDI controllers the host reads, by name.
    pub fn set_midi_devices(&mut self, devices: Vec<String>) {
        self.midi_devices = devices;
    }

    /// Tells the console which HID button panels the host reads, by name.
    pub fn set_hid_devices(&mut self, devices: Vec<String>) {
        self.hid_devices = devices;
    }

    /// The intents this console's HID button panels' `inputs` press
    /// (RC-005): each press drives its binding's console action under the
    /// same gates as the action's key. While an action learns (the Key
    /// profiles window's Learn), the first press binds it instead.
    pub fn receive_hid(
        &mut self,
        state: &StudioUiState,
        inputs: &[crate::hid_bindings::HidInput],
    ) -> Vec<StudioIntent> {
        let presses = self.key_profiles.hid.presses(inputs);
        let mut intents = Vec::new();
        for trigger in presses {
            if let Some(action) = self.key_profiles_window.hid_learning.take() {
                self.key_profiles.hid.bind(trigger, action);
                continue;
            }
            if let Some(action) = self.key_profiles.hid.action(&trigger) {
                intents.extend(self.console_action(state, action));
            }
        }
        intents
    }

    /// The intents console action `action` sends now, gated as its key.
    fn console_action(&self, state: &StudioUiState, action: ConsoleAction) -> Vec<StudioIntent> {
        let inputs = state
            .view
            .as_ref()
            .map_or(&[] as &[InputId], |view| view.inputs.as_slice());
        let favorites = state
            .view
            .as_ref()
            .map_or(&[] as &[TransitionFavoriteStatus], |view| {
                view.transition_favorites.as_slice()
            });
        console_action_intents(
            action,
            state.control_gate(),
            ConsoleActionContext {
                inputs,
                favorites,
                transition_duration_frames: self.transition_duration_frames,
                fade_to_black_duration_frames: self.fade_to_black_duration_frames,
            },
            (&|key| self.cues.key_intent(state, key), &|action| {
                live_console_intents(state, action)
            }),
        )
    }

    /// Collects this frame's global keyboard shortcuts in UI order: switcher
    /// shortcuts first, then edit history (Ctrl+Z / Ctrl+Shift+Z).
    fn keyboard_intents(
        &self,
        ui: &mut Ui,
        state: &StudioUiState,
        manual_transition_controls: ManualTransitionAvailability,
    ) -> Vec<StudioIntent> {
        if self.console_keys_blocked(ui.ctx()) {
            return Vec::new();
        }
        let inputs = state
            .view
            .as_ref()
            .map_or(&[] as &[InputId], |view| view.inputs.as_slice());
        let favorites = state
            .view
            .as_ref()
            .map_or(&[] as &[TransitionFavoriteStatus], |view| {
                view.transition_favorites.as_slice()
            });
        let mut intents = studio_shortcuts(
            ui,
            TransitionGate::from_state(state),
            state.can_select_preview,
            TBarKeys {
                desired: state
                    .view
                    .as_ref()
                    .map_or(ManualTransitionStatus::Inactive, |view| {
                        view.switcher.desired_manual_transition
                    }),
                availability: manual_transition_controls,
                kind: self.t_bar_kind,
            },
            (inputs, favorites, state.console_keymap()),
            (
                self.transition_duration_frames,
                self.fade_to_black_duration_frames,
            ),
            (&|key| self.cues.key_intent(state, key), &|action| {
                live_console_intents(state, action)
            }),
        );
        intents.extend(edit_history::history_shortcuts(
            ui,
            edit_history_availability(state),
        ));
        intents.extend(keymap::output_chord_intents(ui, state, &|key| {
            self.cues.key_intent(state, key)
        }));
        intents
    }

    /// This frame's console keys, then the project's shortcut keys
    /// (RC-004), answering in `popout`'s pop-out window or the main window.
    pub(crate) fn console_and_user_keys(
        &mut self,
        ui: &mut Ui,
        state: &StudioUiState,
        popout: Option<dock::PanelId>,
        manual_transition_controls: ManualTransitionAvailability,
        intents: &mut Vec<StudioIntent>,
    ) {
        // A pending chord's second stroke is the chord's, even a console key.
        self.end_user_shortcut_chord(ui, state, popout, intents);
        intents.extend(self.keyboard_intents(ui, state, manual_transition_controls));
        // The project's own keys come after the console's.
        self.fire_user_shortcut_keys(ui, state, popout, intents);
    }

    /// The intent an external control's cue `key` sends (Studio's OSC
    /// `/freemix/cue/...` messages): the Cues panel's shown list, gated
    /// exactly like the panel's keys. `None` when that key is disabled.
    /// A GO or arm carries this console's selected input, as the panel's
    /// does (RC-004): it is sent outside [`Self::draw`], which binds it.
    #[must_use]
    pub fn cue_key_intent(&self, state: &StudioUiState, key: CueKey) -> Option<StudioIntent> {
        let mut intent = StudioIntent::Cue(self.cues.key_intent(state, key)?);
        selection::bind(self.selected_input, core::slice::from_mut(&mut intent));
        Some(intent)
    }

    /// The intent an external control's `key` sends for cue list `list` by
    /// its id (RC-017's `/freemix/cue/list/<n>/<key>`), whether or not the
    /// Cues panel shows it, gated exactly like the panel's keys. A GO or arm
    /// carries this console's selected input, as the panel's does (RC-004).
    #[must_use]
    pub fn cue_list_key_intent(
        &self,
        state: &StudioUiState,
        list: u64,
        key: CueKey,
    ) -> Option<StudioIntent> {
        let mut intent = StudioIntent::Cue(self.cues.list_key_intent(state, list, key)?);
        selection::bind(self.selected_input, core::slice::from_mut(&mut intent));
        Some(intent)
    }

    /// The intent an external control's `key` sends for cue `cue` (1-based
    /// position) of list `list` (RC-017's
    /// `/freemix/cue/list/<n>/cue/<m>/<key>`), firing or arming that cue
    /// directly, gated exactly like the panel's keys. A GO or arm carries
    /// this console's selected input, as the panel's does (RC-004).
    #[must_use]
    pub fn cue_at_key_intent(
        &self,
        state: &StudioUiState,
        list: u64,
        cue: usize,
        key: CueKey,
    ) -> Option<StudioIntent> {
        let mut intent = StudioIntent::Cue(self.cues.cue_at_index_intent(state, list, cue, key)?);
        selection::bind(self.selected_input, core::slice::from_mut(&mut intent));
        Some(intent)
    }

    /// `?` or F1 opens the keyboard reference, and closes it again, unless
    /// a text field, another dialog, or a menu owns the keyboard. Works in
    /// every connection state, unlike the console keys.
    fn toggle_help_on_key(&mut self, ui: &mut Ui) {
        let context = ui.ctx().clone();
        let other_owner = self.show_preferences
            || self.modal_dialog_open()
            || (!self.show_shortcuts && egui::Popup::is_any_open(&context));
        if other_owner || context.egui_wants_keyboard_input() {
            return;
        }
        let pressed = ui.input_mut(|input| {
            let mut pressed = false;
            input.events.retain(|event| match event {
                Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if help_key(*key, *modifiers) => {
                    pressed = true;
                    false
                }
                _ => true,
            });
            pressed
        });
        if pressed {
            self.show_shortcuts = !self.show_shortcuts;
        }
    }

    /// The keys that open and close the keyboard reference and the tool
    /// windows.
    fn toggle_windows_on_keys(&mut self, ui: &mut Ui, state: &StudioUiState) {
        self.toggle_help_on_key(ui);
        self.toggle_color_on_key(ui);
        self.toggle_animation_on_key(ui);
        self.toggle_designer_on_key(ui);
        self.toggle_chord_windows(ui, state);
    }

    /// Whether a dialog, menu, or popup owns the keyboard. Dialogs are modal
    /// and an open menu or popup closes on Esc, so Esc must not also cancel a
    /// live manual transition, nor may console keys act behind them.
    fn console_keys_blocked(&self, context: &egui::Context) -> bool {
        self.window_keys_blocked()
            || self.color_owns_keyboard()
            || self.animation_owns_keyboard()
            || self.designer_owns_keyboard()
            || egui::Popup::is_any_open(context)
    }

    /// Applies the worker's title command answers to the title editor, in
    /// order. Call once per received [`StudioUiState`] with its
    /// [`StudioUiState::title_updates`] before drawing it, and with an
    /// [`TitleUpdate::Abandoned`] for a [`StudioIntent::Title`] that could
    /// not be handed to the worker.
    pub fn receive_title_updates(&mut self, updates: impl IntoIterator<Item = TitleUpdate>) {
        self.titles.receive(updates);
    }

    /// Unblocks every title command still awaiting an answer. Call when the
    /// worker that would answer them has stopped.
    pub fn abandon_title_requests(&mut self) {
        self.titles.abandon_all();
    }

    /// Reconciles console-local drafts and dialogs with the latest state.
    fn reconcile_local_state(&mut self, state: &StudioUiState) {
        // A selected input the show no longer holds is no selection.
        if self.selected_input.is_some_and(|input| {
            state
                .view
                .as_ref()
                .is_none_or(|view| !view.inputs.contains(&input))
        }) {
            self.selected_input = None;
        }
        self.reconcile_rename_draft(state);
        self.reconcile_catalogue_dialogs(state);
        self.reconcile_lifecycle(state);
        self.titles.sync(state);
        let now = std::time::Instant::now();
        self.playlist.sync(state, now);
        self.cues.sync(state, now);
    }

    /// Publishes the console locale to this frame's drawing code and to the
    /// queues that word their own toasts.
    fn apply_locale(&mut self, context: &egui::Context) {
        l10n::set_locale(context, self.locale);
        self.toasts.locale = self.locale;
        self.catalogue.locale = self.locale;
    }

    /// Uploads the monitor images and keeps their stale lamps ageing.
    fn sync_monitor_images(&mut self, context: &egui::Context, state: &StudioUiState) {
        self.monitor_textures.sync_state(context, state);
        self.thumbnail_textures
            .sync(context, &state.input_thumbnails);
        self.canvas = self.monitor_textures.canvas_shape(self.canvas);
        if self.monitor_textures.has_frames() {
            // Frames age into STALE without any new state arriving.
            context.request_repaint_after(monitors::MONITOR_REPAINT_INTERVAL);
        }
        if !self.thumbnail_textures.is_empty() {
            context.request_repaint_after(input_thumbnail_ui::THUMBNAIL_REPAINT_INTERVAL);
        }
    }

    /// Draws one complete shell frame and returns operator intents in UI order.
    ///
    /// The UI must belong to an active `egui` pass, as is customary for
    /// immediate-mode drawing.
    #[allow(clippy::too_many_lines)]
    pub fn draw(&mut self, ui: &mut Ui, state: &StudioUiState) -> Vec<StudioIntent> {
        self.handle_preference_keys(ui);
        theme::apply_console_visuals(ui.ctx(), self.appearance.high_contrast);
        self.apply_ui_scale(ui.ctx());
        self.apply_locale(ui.ctx());
        self.sync_monitor_images(ui.ctx(), state);
        self.set_transition_duration_frames(self.transition_duration_frames);
        self.set_fade_to_black_duration_frames(self.fade_to_black_duration_frames);

        self.reconcile_local_state(state);
        selection::publish(ui.ctx(), self.selected_input);
        self.input_bank_drawn = false;
        let manual_transition_controls = manual_transition_availability(
            state.manual_transition_gate(),
            state.view.as_ref().is_some_and(|view| {
                matches!(
                    view.switcher.desired_manual_transition,
                    ManualTransitionStatus::Active(_)
                )
            }),
        );
        self.toggle_windows_on_keys(ui, state);
        let mut intents = Vec::new();
        self.console_and_user_keys(ui, state, None, manual_transition_controls, &mut intents);
        self.restore_tiles_on_escape(ui);
        // Studio repaints on timers, so egui's `stable_dt` stays at its 1/60 s
        // prediction however long a frame gap really is; toasts and meter
        // ballistics age by the measured time since the previous frame.
        let dt_ms = meter_ballistics::frame_dt_ms(ui.input(|input| input.unstable_dt));
        // Age existing toasts before announcing new messages, so a message
        // arriving after a long idle gap still gets its full lifetime.
        self.toasts.tick(dt_ms);
        self.observe_toasts(state, dt_ms);
        let bar_frame = Frame::new()
            .fill(panel_color())
            .stroke(Stroke::new(crate::theme::line_width(), border_color()))
            .inner_margin(Margin::symmetric(14, 0));
        Panel::top("studio-menu-bar")
            .exact_size(26.0)
            .frame(
                Frame::new()
                    .fill(theme::graphite_color())
                    .stroke(Stroke::new(crate::theme::line_width(), border_color()))
                    .inner_margin(Margin::symmetric(8, 0)),
            )
            .show(ui, |ui| {
                self.draw_menu_bar(ui, state, manual_transition_controls, &mut intents);
            });
        Panel::top("studio-top-bar")
            .exact_size(46.0)
            .frame(bar_frame)
            .show(ui, |ui| chrome::draw_top_bar(ui, state, &mut intents));
        let now = std::time::Instant::now();
        self.health.observe(state, now);
        if self.layout.show_status_bar {
            // The lamps age with the monitor, meter, and clock repaints.
            let monitor_statuses = self.monitor_textures.statuses(now);
            let health = health::health_items_with_monitors(
                self.locale,
                state,
                &self.health,
                now,
                &monitor_statuses,
            );
            Panel::bottom("studio-status-bar")
                .exact_size(26.0)
                .frame(bar_frame)
                .show(ui, |ui| chrome::draw_status_bar(ui, state, &health));
        }
        // Docked, the Animation window spans the whole console width below
        // the monitors; it also follows the authority here every frame.
        self.draw_animation_dock(ui, state, &mut intents);
        self.announce_rejected_layout();
        let frame = workspace::panel_frame(self, state, manual_transition_controls, dt_ms);
        let central = CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(graphite_color())
                    .inner_margin(Margin::same(8)),
            )
            .show(ui, |ui| {
                let monitors = self.draw_workspace(ui, state, &frame, &mut intents);
                if let Some(card) = connection_overlay::connection_card(self.locale, state) {
                    connection_overlay::paint_connection_card(ui, monitors, &card);
                }
            });
        self.work_area = Some(central.response.rect);
        self.draw_panel_popouts(ui.ctx(), state, &frame, &mut intents);
        self.draw_toasts(ui.ctx(), central.response.rect);
        self.draw_help_windows(ui.ctx(), state);
        self.draw_preferences_window(ui.ctx());
        self.draw_key_profiles_window(ui.ctx());
        if let Some(target) =
            mixer::draw_bus_mixer_window(&mut self.bus_mixer_open, ui.ctx(), state, &mut intents)
        {
            self.strip_fx.open(target);
        }
        self.draw_display_outputs_dialog(ui.ctx(), state, &mut intents);
        self.draw_secondary_mixes_window(ui.ctx(), state, &mut intents);
        self.draw_live_lan_window(ui.ctx(), state, &mut intents);
        self.draw_web_access_window(ui.ctx(), state, &mut intents);
        self.draw_health_alerts_window(ui.ctx(), state, &mut intents);
        self.draw_clocks_window(ui.ctx(), state, &mut intents);
        self.draw_bundle_ops_window(ui.ctx(), state, &mut intents);
        self.draw_project_switch_window(ui.ctx(), state, &mut intents);
        self.draw_recorder_tracks_window(ui.ctx(), state, &mut intents);
        self.draw_scripts_window(ui.ctx(), state, &mut intents);
        self.draw_user_shortcuts_window(ui.ctx(), state, &mut intents);
        self.draw_catalogue_dialogs(ui.ctx(), state, &mut intents);
        self.draw_stream_target_dialogs(ui.ctx(), state, &mut intents);
        self.draw_lifecycle_dialogs(ui.ctx(), state, &mut intents);
        self.draw_tool_windows(ui.ctx(), state, &mut intents);
        self.draw_strip_fx_window(ui.ctx(), state, &mut intents);
        self.draw_layout_name_dialog(ui.ctx());
        self.track_catalogue_intents(ui.ctx(), state, &intents);
        self.follow_input_bank_visibility(ui.ctx(), state, &mut intents);
        theme::paint_focus_ring(ui.ctx());
        // Every fire carries this console's selected input (RC-004).
        selection::bind(self.selected_input, &mut intents);
        intents
    }

    /// The input selected on this console (RC-004), if any.
    #[must_use]
    pub const fn selected_input(&self) -> Option<InputId> {
        self.selected_input
    }

    /// Keeps the live input thumbnail feed on exactly while the input bank
    /// is drawn on a ready connection (Protocol 2.59). The host re-asks after
    /// every reconnect, so only changes are sent.
    fn follow_input_bank_visibility(
        &mut self,
        context: &egui::Context,
        state: &StudioUiState,
        intents: &mut Vec<StudioIntent>,
    ) {
        // The layer designer's auto key samples them too (SW-008), and a
        // media list card shows its items' pictures (IN-006).
        let requested = (self.input_bank_drawn
            || self.designer.open
            || media_list_ui::take_item_thumbnails_drawn(context))
            && InputGate::from_control(state.control_gate())
                .intent_refusal(&InputIntent::InputThumbnails { enabled: true })
                .is_none();
        if requested != self.input_thumbnails_requested {
            self.input_thumbnails_requested = requested;
            intents.push(StudioIntent::from(InputIntent::InputThumbnails {
                enabled: requested,
            }));
        }
    }

    /// Drops the input-bank thumbnail subscription intent from one frame's
    /// intents, for panel tests that assert a frame sends no commands.
    #[cfg(test)]
    pub(crate) fn without_thumbnail_subscription(
        mut intents: Vec<StudioIntent>,
    ) -> Vec<StudioIntent> {
        intents.retain(|intent| !matches!(intent, StudioIntent::InputThumbnails { .. }));
        intents
    }

    /// Announces this frame's new messages and input add/remove outcomes.
    fn observe_toasts(&mut self, state: &StudioUiState, dt_ms: u32) {
        let catalogue = self.catalogue.observe(state, dt_ms);
        if catalogue.refusal_announced {
            // The refusal toast below already explains this rejection; any
            // other error text joined onto it is still toasted.
            let command_id = state
                .catalogue_refusal
                .as_ref()
                .map(|refusal| refusal.command_id.as_str());
            if command_id.is_some_and(|id| {
                state
                    .command_refusals
                    .iter()
                    .any(|refusal| refusal.command_id == id)
            }) {
                self.toasts.acknowledge_refusal(command_id);
            } else {
                self.toasts.acknowledge_error(state.error.as_ref());
            }
        }
        self.toasts.observe(state);
        for toast in catalogue.toasts {
            self.toasts
                .upsert_detailed(&toast.key, toast.kind, toast.message, toast.detail);
        }
    }

    /// Starts tracking this frame's input adds and removes with a pending
    /// toast each.
    fn track_catalogue_intents(
        &mut self,
        context: &egui::Context,
        state: &StudioUiState,
        intents: &[StudioIntent],
    ) {
        let pending = self.catalogue.submit_intents(intents, state.view.as_ref());
        if pending.is_empty() {
            return;
        }
        for toast in pending {
            self.toasts.upsert(&toast.key, toast.kind, toast.message);
        }
        context.request_repaint_after(std::time::Duration::from_millis(100));
    }

    /// Stacked toasts at the bottom-right of the console area.
    fn draw_toasts(&mut self, context: &egui::Context, area: egui::Rect) {
        if self.toasts.is_empty() {
            return;
        }
        context.request_repaint_after(std::time::Duration::from_millis(100));
        let mut dismissed = None;
        egui::Area::new(egui::Id::new("studio-toasts"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::RIGHT_BOTTOM)
            .fixed_pos(area.right_bottom() - Vec2::new(16.0, 16.0))
            .interactable(true)
            .show(context, |ui| {
                ui.set_width(380.0);
                for toast in self.toasts.iter() {
                    if chrome::draw_toast(ui, toast) {
                        dismissed = Some(toast.id);
                    }
                    ui.add_space(6.0);
                }
            });
        if let Some(id) = dismissed {
            self.toasts.dismiss(id);
        }
    }
}

impl Default for StudioShell {
    fn default() -> Self {
        Self {
            transition_duration_frames: Self::DEFAULT_TRANSITION_DURATION_FRAMES,
            fade_to_black_duration_frames: Self::DEFAULT_TRANSITION_DURATION_FRAMES,
            t_bar_kind: ManualTransitionKind::Fade,
            selected_input: None,
            rename_draft: None,
            alias_effects_open: None,
            alias_effects_draft: String::new(),
            alias_effects_loaded: None,
            alias_effects_invalid: false,
            stinger_editor: stinger_config::StingerEditor::default(),
            layout: ConsoleLayout::default(),
            safe_area_guides: safe_areas::SafeAreaGuides::default(),
            custom_guide_draft: None,
            show_shortcuts: false,
            show_about: false,
            toasts: toasts::ToastQueue::default(),
            meters: meter_ballistics::MeterBallistics::default(),
            strip_fx: strip_fx::StripFxPanel::default(),
            monitor_textures: monitors::MonitorTextures::default(),
            thumbnail_textures: input_thumbnail_ui::ThumbnailTextures::default(),
            input_bank_drawn: false,
            work_area: None,
            input_thumbnails_requested: false,
            canvas: monitors::DEFAULT_CANVAS,
            add_input: None,
            omt_sources: Vec::new(),
            remove_input: None,
            catalogue: input_catalogue::CatalogueTracker::default(),
            lifecycle: input_lifecycle::LifecyclePanel::default(),
            locale: Locale::ENGLISH,
            titles: titles::TitlesPanel::default(),
            playlist: playlist::PlaylistPanel::default(),
            cues: cues::CuePanel::default(),
            health: health::HealthTracker::default(),
            appearance: preferences::Appearance::default(),
            default_locale: Locale::ENGLISH,
            show_preferences: false,
            color: studio_color::ColorWindow::default(),
            animation: studio_animation::AnimationWindow::default(),
            designer: scene_designer::DesignerWindow::default(),
            display_outputs: display_outputs::DisplayOutputsDialog::default(),
            multiview_editor: multiview_ui::MultiviewEditor::default(),
            secondary_mixes: secondary_mixes::SecondaryMixesDialog::default(),
            live_lan: live_lan::LiveLanWindow::default(),
            web_access: web_access::WebAccessWindow::default(),
            health_alerts: health_alerts::HealthAlertsWindow::default(),
            clocks: clocks::ClocksWindow::default(),
            bundle_ops: bundle_ops::BundleOpsWindow::default(),
            project_switch: project_switch::ProjectSwitchWindow::default(),
            recorder_tracks: recorder_tracks::RecorderTracksWindow::default(),
            scripts: scripts::ScriptsWindow::default(),
            user_shortcuts: user_shortcuts::ShortcutsWindow::default(),
            shortcut_keys: ShortcutKeyOverrides::default(),
            key_profiles: ConsoleKeyProfiles::default(),
            key_profiles_window: key_profiles_ui::KeyProfilesWindow::default(),
            bus_mixer_open: false,
            midi_devices: Vec::new(),
            hid_devices: Vec::new(),
            focused_panel: None,
            focused_window: None,
            chord: None,
            stream_targets: stream_targets::StreamTargetsUi::default(),
            dock_ui: workspace::DockUi::default(),
        }
    }
}

/// Lays `add` out top-down in a column exactly `width` wide and advances
/// the parent past it. Content wider than the column is clipped instead of
/// widening it, so a long label can never push its neighbours (the
/// Program monitor beside the transition column) out of place.
fn fixed_width_column(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui)) {
    let top_left = ui.cursor().min;
    let rect = egui::Rect::from_min_size(top_left, Vec2::new(width, ui.available_height()));
    let mut column = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    // A little slack keeps focus rings and key outlines whole.
    let clip = column.clip_rect();
    column.set_clip_rect(clip.intersect(egui::Rect::from_x_y_ranges(
        (rect.min.x - 3.0)..=(rect.max.x + 3.0),
        clip.y_range(),
    )));
    add(&mut column);
    let height = column.min_rect().height();
    ui.advance_cursor_after_rect(egui::Rect::from_min_size(
        top_left,
        Vec2::new(width, height),
    ));
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{MonitorFrameOrigin, MonitorTap};
    use fm_protocol::{
        OverlayBorderPreset, OverlayPositionPreset, OverlayTransitionKind, StingerReadiness,
        StreamRealizedState, StreamStatusSample, WireRecorderSlot,
    };
    use fm_ui_model::{ActiveManualTransition, BusSelection, FrameState, ProjectCursor};

    use super::*;
    use crate::monitors::monitor_routing;
    use crate::overlays::overlay_update_intent;
    use crate::panels::{
        STREAMS_NONE_CONFIGURED, StingerSlotPresentation, StingerSlotState, latest_stream_sample,
        stinger_slot_presentation, stinger_slot_state, stream_row_text,
        streams_show_none_configured,
    };
    use crate::theme::{AMBER, ERROR, PREVIEW, muted_color, routing_color};
    use crate::transitions::{desired_manual_position, manual_transition_label};
    use fm_ui_model::output_presentation::recording_status_label;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn switcher(desired: (u128, u128), realized: (u128, u128)) -> SwitcherState {
        SwitcherState {
            desired: BusSelection::new(input(desired.0), input(desired.1)),
            realized: BusSelection::new(input(realized.0), input(realized.1)),
            desired_manual_transition: ManualTransitionStatus::Inactive,
            realized_manual_transition: ManualTransitionStatus::Inactive,
            desired_fade_to_black: fm_protocol::FadeToBlackState {
                target_active: false,
                position: fm_protocol::FadeToBlackPosition::LIVE,
            },
            realized_fade_to_black: fm_protocol::FadeToBlackState {
                target_active: false,
                position: fm_protocol::FadeToBlackPosition::LIVE,
            },
            runtime_generation: None,
        }
    }

    #[test]
    fn only_ready_enables_connection_controls() {
        let statuses = [
            StudioConnectionStatus::Launching,
            StudioConnectionStatus::Connecting,
            StudioConnectionStatus::Synchronizing,
            StudioConnectionStatus::Backoff,
            StudioConnectionStatus::Disconnected,
            StudioConnectionStatus::Failed,
            StudioConnectionStatus::ProtocolMismatch,
        ];
        assert!(StudioConnectionStatus::Ready.controls_enabled());
        assert_eq!(
            StudioConnectionStatus::Ready.operator_label(),
            "CONTROL READY"
        );
        for status in statuses {
            assert!(!status.controls_enabled(), "{status:?}");
            assert_ne!(status.operator_label(), "");
        }
    }

    #[test]
    fn switcher_permissions_are_explicit_and_separate() {
        let state = StudioUiState::new(StudioConnectionStatus::Ready)
            .with_switcher_permissions(true, false);
        assert!(state.can_select_preview);
        assert!(!state.can_transition);
    }

    #[test]
    fn input_labels_preserve_ordinal_and_full_width_id() {
        let full_width = input(u128::MAX);
        assert_eq!(
            input_label(1, full_width),
            format!("01 | Input {}", u128::MAX)
        );
        assert_eq!(input_label(128, input(7)), "128 | Input 7");
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn fade_to_black_shortcut_preserves_order_durations_and_operator_gates() {
        let inputs = [11, 12, 13, 14, 15, 16, 17, 18].map(input);
        let gate = TransitionGate {
            connection_status: StudioConnectionStatus::Ready,
            has_view: true,
            can_transition: true,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        };
        let key = |key, modifiers, repeat| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat,
            modifiers,
        };
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        shell.set_transition_duration_frames(42);
        let duration = shell.transition_duration_frames();
        shell.set_fade_to_black_duration_frames(84);
        let fade_to_black_duration = shell.fade_to_black_duration_frames();
        let run = |events, gate, can_select_preview, manual_transition_active_controls, focused| {
            context.begin_pass(egui::RawInput {
                events,
                ..Default::default()
            });
            if focused {
                context.memory_mut(|memory| memory.request_focus(egui::Id::new("text-editor")));
            }
            let mut ui = egui::Ui::new(
                context.clone(),
                egui::Id::new("studio-shortcut"),
                egui::UiBuilder::new()
                    .layer_id(egui::LayerId::background())
                    .max_rect(context.viewport_rect()),
            );
            let intents = studio_shortcuts(
                &mut ui,
                gate,
                can_select_preview,
                TBarKeys {
                    desired: ManualTransitionStatus::Inactive,
                    availability: ManualTransitionAvailability {
                        start: false,
                        alpha_fade_start_exposed: true,
                        active_controls: manual_transition_active_controls,
                    },
                    kind: ManualTransitionKind::Fade,
                },
                (
                    &inputs,
                    &TransitionFavoriteStatus::defaults(),
                    console_keymap::freemix(),
                ),
                (duration, fade_to_black_duration),
                (&|_| None, &|_| Vec::new()),
            );
            let remaining = context.input(|input| input.events.clone());
            drop(ui);
            let _ = context.end_pass();
            (intents, remaining)
        };
        let shifted = Modifiers {
            shift: true,
            ..Modifiers::NONE
        };
        let (intents, remaining) = run(
            vec![
                key(Key::Escape, Modifiers::NONE, false),
                key(Key::B, Modifiers::NONE, false),
                key(Key::C, Modifiers::NONE, false),
                key(Key::F, Modifiers::NONE, false),
                key(Key::Num1, Modifiers::NONE, false),
                key(Key::B, shifted, false),
                key(Key::Num2, shifted, false),
                key(Key::Escape, shifted, false),
                key(Key::Num8, Modifiers::NONE, false),
                key(Key::Num9, Modifiers::NONE, false),
            ],
            gate,
            true,
            true,
            false,
        );
        assert_eq!(
            intents,
            vec![
                StudioIntent::cancel_manual_transition(),
                StudioIntent::toggle_fade_to_black(fade_to_black_duration),
                StudioIntent::cut(),
                StudioIntent::fade(duration),
                StudioIntent::select_preview(input(11)),
                StudioIntent::select_preview(input(18)),
            ]
        );
        assert!(matches!(
            remaining.as_slice(),
            [
                Event::Key { key: Key::B, .. },
                Event::Key { key: Key::Num2, .. },
                Event::Key {
                    key: Key::Escape,
                    ..
                },
                Event::Key { key: Key::Num9, .. }
            ]
        ));

        context.begin_pass(egui::RawInput {
            events: vec![key(Key::Num3, Modifiers::NONE, false)],
            ..Default::default()
        });
        let _ = context.end_pass();
        let (intents, remaining) = run(
            vec![
                key(Key::B, Modifiers::NONE, true),
                key(Key::Num3, Modifiers::NONE, false),
            ],
            gate,
            true,
            true,
            false,
        );
        assert_eq!(intents, Vec::new());
        assert!(matches!(
            remaining.as_slice(),
            [
                Event::Key {
                    key: Key::B,
                    repeat: true,
                    ..
                },
                Event::Key {
                    key: Key::Num3,
                    repeat: true,
                    ..
                }
            ]
        ));

        let blocked = TransitionGate {
            manual_transition_in_flight: true,
            ..gate
        };
        let rejected_events = vec![
            key(Key::Escape, Modifiers::NONE, false),
            key(Key::B, Modifiers::NONE, false),
            key(Key::C, Modifiers::NONE, false),
            key(Key::F, Modifiers::NONE, false),
        ];
        let (intents, remaining) = run(rejected_events.clone(), blocked, true, false, false);
        assert_eq!(intents, Vec::new());
        assert!(matches!(
            remaining.as_slice(),
            [
                Event::Key {
                    key: Key::Escape,
                    ..
                },
                Event::Key { key: Key::B, .. },
                Event::Key { key: Key::C, .. },
                Event::Key { key: Key::F, .. }
            ]
        ));

        let (intents, remaining) = run(
            vec![key(Key::Num1, Modifiers::NONE, false)],
            gate,
            false,
            false,
            false,
        );
        assert_eq!(intents, Vec::new());
        assert_eq!(remaining.len(), 1);

        for blocked in [
            TransitionGate {
                connection_status: StudioConnectionStatus::Synchronizing,
                ..gate
            },
            TransitionGate {
                has_view: false,
                ..gate
            },
            TransitionGate {
                can_transition: false,
                ..gate
            },
        ] {
            let (intents, remaining) = run(
                vec![key(Key::B, Modifiers::NONE, false)],
                blocked,
                true,
                false,
                false,
            );
            assert_eq!(intents, Vec::new());
            assert_eq!(remaining.len(), 1);
        }

        let (intents, remaining) = run(rejected_events, gate, true, true, true);
        assert_eq!(intents, Vec::new());
        assert!(matches!(
            remaining.as_slice(),
            [
                Event::Key {
                    key: Key::Escape,
                    ..
                },
                Event::Key { key: Key::B, .. },
                Event::Key { key: Key::C, .. },
                Event::Key { key: Key::F, .. }
            ]
        ));
    }

    #[test]
    fn open_menus_and_dialogs_keep_esc_for_themselves() {
        let context = egui::Context::default();
        let state = StudioUiState::new(StudioConnectionStatus::Ready);
        let manual = ManualTransitionAvailability {
            start: false,
            alpha_fade_start_exposed: true,
            active_controls: true,
        };
        let run = |shell: &StudioShell, popup: bool| {
            context.begin_pass(egui::RawInput {
                events: vec![Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            });
            if popup {
                egui::Popup::open_id(&context, egui::Id::new("studio-menu-under-test"));
            }
            let mut ui = egui::Ui::new(
                context.clone(),
                egui::Id::new("studio-blocked-keys"),
                egui::UiBuilder::new()
                    .layer_id(egui::LayerId::background())
                    .max_rect(context.viewport_rect()),
            );
            let intents = shell.keyboard_intents(&mut ui, &state, manual);
            let remaining = context.input(|input| input.events.len());
            drop(ui);
            egui::Popup::close_all(&context);
            let _ = context.end_pass();
            (intents, remaining)
        };
        let mut shell = StudioShell::default();
        assert_eq!(
            run(&shell, false),
            (vec![StudioIntent::cancel_manual_transition()], 0)
        );
        // An open menu or context menu closes on Esc instead.
        assert_eq!(run(&shell, true), (Vec::new(), 1));
        // So do the modal input dialogs.
        shell.remove_input = Some(input_catalogue::RemoveConfirm {
            input: input(3),
            name: "Graphics".to_owned(),
        });
        assert_eq!(run(&shell, false), (Vec::new(), 1));
        shell.remove_input = None;
        shell.show_shortcuts = true;
        assert_eq!(run(&shell, false), (Vec::new(), 1));
    }

    #[test]
    fn shortcut_reference_lists_exactly_the_handled_keys() {
        let inputs = [11, 12].map(input);
        let gate = TransitionGate {
            connection_status: StudioConnectionStatus::Ready,
            has_view: true,
            can_transition: true,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        };
        let context = egui::Context::default();
        let press = |key| {
            context.begin_pass(egui::RawInput {
                events: vec![Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                }],
                ..Default::default()
            });
            let mut ui = egui::Ui::new(
                context.clone(),
                egui::Id::new("studio-shortcut-reference"),
                egui::UiBuilder::new()
                    .layer_id(egui::LayerId::background())
                    .max_rect(context.viewport_rect()),
            );
            let favorites = TransitionFavoriteStatus::defaults();
            let intents = studio_shortcuts(
                &mut ui,
                gate,
                true,
                TBarKeys {
                    desired: ManualTransitionStatus::Inactive,
                    availability: ManualTransitionAvailability {
                        start: true,
                        alpha_fade_start_exposed: true,
                        active_controls: true,
                    },
                    kind: ManualTransitionKind::Fade,
                },
                (&inputs, &favorites, console_keymap::freemix()),
                (30, 30),
                (
                    &|_| {
                        Some(CueIntent::Control {
                            list: 1,
                            operation: fm_protocol::CueOperation::Skip,
                        })
                    },
                    &|_| Vec::new(),
                ),
            );
            drop(ui);
            let _ = context.end_pass();
            intents
        };
        let listed: Vec<Key> = STUDIO_SHORTCUTS
            .iter()
            .filter_map(|entry| entry.key)
            .collect();
        for key in &listed {
            assert_eq!(press(*key).len(), 1, "{key:?} is listed but not handled");
        }
        // The numbered row is listed once as "1 – 8"; other keys stay unbound.
        assert_eq!(press(Key::Num2).len(), 1);
        for key in [Key::A, Key::D, Key::E, Key::Space, Key::Enter, Key::Num9] {
            assert!(press(key).is_empty(), "{key:?} is handled but not listed");
        }
        assert!(
            STUDIO_SHORTCUTS
                .iter()
                .all(|entry| !entry.action.is_empty())
        );
    }

    #[test]
    fn console_layout_defaults_to_every_region_and_round_trips() {
        let mut shell = StudioShell::default();
        assert_eq!(shell.layout(), &ConsoleLayout::default());
        assert!(shell.layout().is_default_arrangement());
        for panel in PanelId::ALL {
            assert!(shell.layout().dock.is_docked(panel), "{panel:?}");
        }
        // Progressive disclosure: the advanced mixer and manual T-bar
        // controls start hidden.
        assert!(!shell.layout().show_mixer_details);
        assert!(!shell.layout().show_manual_details);
        let mut layout = ConsoleLayout::default();
        layout.dock.close(PanelId::Mixer);
        shell.set_layout(layout.clone());
        assert_eq!(shell.layout(), &layout);
    }

    #[test]
    fn console_layout_preferences_round_trip_key_by_key() {
        let mut layout = ConsoleLayout {
            show_mixer_details: true,
            show_manual_details: true,
            show_status_bar: false,
            ..ConsoleLayout::default()
        };
        layout.dock.close(PanelId::InputBank);
        layout
            .dock
            .move_panel(PanelId::Titles, PanelId::Preview, DropZone::Bottom);
        layout.dock.pop_out(
            PanelId::Mixer,
            Some(WindowGeometry {
                size: (700, 480),
                position: Some((1_700, 40)),
                maximized: false,
            }),
        );
        layout.set_tool_popped(ToolWindow::Designer, true);
        layout.saved_layouts.push(NamedLayout {
            name: "Interview".into(),
            layout: LayoutPreset::Compact.layout(),
        });
        layout.saved_layouts.push(NamedLayout {
            name: "Música".into(),
            layout: LayoutPreset::AudioFocus.layout(),
        });
        let mut read = ConsoleLayout::default();
        for (key, value) in layout.preference_entries() {
            assert!(read.apply_preference(key, &value), "{key} = {value}");
        }
        assert_eq!(read, layout);
        let keys: Vec<_> = layout
            .preference_entries()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        let mut expected = ConsoleLayout::PREFERENCE_KEYS.to_vec();
        expected.push("layout.saved");
        assert_eq!(keys, expected);
        // Unknown keys and unusable values leave the layout unchanged.
        let mut unchanged = ConsoleLayout::default();
        for (key, value) in [
            ("layout.unknown", "hidden"),
            ("layout.dock_width", "400"),
            ("layout.status_bar", "sometimes"),
            ("layout.animation", "sideways"),
            ("language", "es"),
        ] {
            assert!(!unchanged.apply_preference(key, value), "{key} = {value}");
        }
        assert_eq!(unchanged, ConsoleLayout::default());
        assert!(unchanged.apply_preference("layout.status_bar", "off"));
        assert!(!unchanged.show_status_bar);
        // A dock, pop-out, tool window, or saved layout entry this version
        // does not write falls back to the default and is flagged.
        for (key, value) in [
            ("layout.dock", "[preview|nonsense]"),
            ("layout.popouts", "mixer:1x1"),
            ("layout.tool_windows", "palette"),
            ("layout.saved", "no tree"),
        ] {
            let mut layout = ConsoleLayout::default();
            layout.dock.close(PanelId::Media);
            assert!(layout.apply_preference(key, value), "{key} = {value}");
            assert!(layout.rejected, "{key} = {value}");
            if key != "layout.tool_windows" && key != "layout.saved" {
                assert_eq!(layout.dock, DockLayout::default(), "{key}");
            }
        }
    }

    #[test]
    fn reset_layout_restores_the_default_and_keeps_saved_layouts() {
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let mut layout = ConsoleLayout {
            show_status_bar: false,
            ..ConsoleLayout::default()
        };
        layout.dock.pop_out(PanelId::Program, None);
        layout.set_tool_popped(ToolWindow::Color, true);
        layout.saved_layouts.push(NamedLayout {
            name: "Mine".into(),
            layout: LayoutPreset::Compact.layout(),
        });
        shell.set_layout(layout.clone());
        shell.reset_layout(&context);
        assert!(shell.layout().is_default_arrangement());
        assert_eq!(shell.layout().saved_layouts, layout.saved_layouts);
    }

    #[test]
    fn question_mark_and_f1_toggle_the_keyboard_reference() {
        let shift = Modifiers::SHIFT;
        assert!(help_key(Key::Questionmark, Modifiers::NONE));
        assert!(help_key(Key::Questionmark, shift));
        assert!(help_key(Key::F1, Modifiers::NONE));
        assert!(!help_key(Key::F1, shift));
        assert!(!help_key(Key::Questionmark, Modifiers::CTRL));
        assert!(!help_key(Key::Slash, Modifiers::NONE));
        // The reference lists the help key in its own Console group, which
        // the key handler does not own (it works in every connection state).
        let console: Vec<_> = STUDIO_SHORTCUTS
            .iter()
            .filter(|entry| entry.group == ShortcutGroup::Console)
            .collect();
        assert_eq!(console.len(), 5);
        assert_eq!(console[0].keys, Msg::KeyHelp.en());
        assert!(console.iter().all(|entry| entry.key.is_none()));
        // Every group has entries, and every entry's group is drawn.
        for group in ShortcutGroup::ALL {
            assert!(STUDIO_SHORTCUTS.iter().any(|entry| entry.group == group));
        }

        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let press = |shell: &mut StudioShell, key| {
            let event = |pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: shift,
            };
            context.begin_pass(egui::RawInput {
                // Released in the same pass, so the next press is not a repeat.
                events: vec![event(true), event(false)],
                ..Default::default()
            });
            let mut ui = egui::Ui::new(
                context.clone(),
                egui::Id::new("studio-help-key"),
                egui::UiBuilder::new()
                    .layer_id(egui::LayerId::background())
                    .max_rect(context.viewport_rect()),
            );
            shell.toggle_help_on_key(&mut ui);
            drop(ui);
            let _ = context.end_pass();
        };
        press(&mut shell, Key::Questionmark);
        assert!(shell.show_shortcuts);
        press(&mut shell, Key::Questionmark);
        assert!(!shell.show_shortcuts);
        // Another dialog owns the keyboard.
        shell.show_about = true;
        press(&mut shell, Key::Questionmark);
        assert!(!shell.show_shortcuts);
    }

    #[test]
    fn monitor_routing_projects_preview_and_program_names() {
        let inputs = [input(1), input(2), input(3)];
        let names = [
            "Camera A".to_owned(),
            "Camera B".to_owned(),
            "Graphics".to_owned(),
        ];
        let switcher = switcher((3, 2), (1, 2));
        let preview = monitor_routing(Locale::ENGLISH, switcher, &inputs, &names, |selection| {
            selection.preview
        });
        let program = monitor_routing(Locale::ENGLISH, switcher, &inputs, &names, |selection| {
            selection.program
        });

        assert_eq!(preview.desired, (input(2), "Camera B".to_owned()));
        assert_eq!(preview.realized, (input(2), "Camera B".to_owned()));
        assert_eq!(program.desired, (input(3), "Graphics".to_owned()));
        assert_eq!(program.realized, (input(1), "Camera A".to_owned()));
        assert_eq!(
            routing_color(preview.desired.0, preview.realized.0),
            muted_color()
        );
        assert_eq!(routing_color(program.desired.0, program.realized.0), AMBER);
    }

    #[test]
    fn tally_reports_realized_program_and_preview() {
        let state = switcher((1, 2), (1, 2));
        let program = tally_state(input(1), state);
        assert!(program.is_realized_program());
        assert!(!program.is_realized_preview());
        assert!(!program.is_desired_program());
        assert!(!program.is_desired_preview());

        let preview = tally_state(input(2), state);
        assert!(preview.is_realized_preview());
        assert!(!preview.is_realized_program());
        assert!(!preview.is_desired_program());
        assert!(!preview.is_desired_preview());
        assert!(tally_state(input(3), state).is_none());
    }

    #[test]
    fn tally_reports_desired_buses_until_each_is_realized() {
        let state = switcher((3, 4), (1, 2));
        assert!(tally_state(input(3), state).is_desired_program());
        assert!(tally_state(input(4), state).is_desired_preview());
        assert!(tally_state(input(1), state).is_realized_program());
        assert!(tally_state(input(2), state).is_realized_preview());
    }

    #[test]
    fn tally_preserves_combined_roles() {
        let state = switcher((2, 3), (1, 2));
        let tally = tally_state(input(2), state);
        assert!(tally.is_realized_preview());
        assert!(tally.is_desired_program());
        assert!(!tally.is_realized_program());
        assert!(!tally.is_desired_preview());
        assert_eq!(
            tally.operator_label(Locale::ENGLISH),
            "PREVIEW / PROGRAM DESIRED"
        );
        assert_eq!(
            tally.operator_label(Locale::new(fm_ui_model::i18n::Language::Spanish)),
            "PREVIO / PROGRAMA PEDIDO"
        );
    }

    #[test]
    fn transition_duration_is_shared_and_bounded() {
        let mut shell = StudioShell::default();
        assert_eq!(
            shell.transition_duration_frames(),
            StudioShell::DEFAULT_TRANSITION_DURATION_FRAMES
        );
        shell.set_transition_duration_frames(0);
        assert_eq!(
            shell.transition_duration_frames(),
            StudioShell::MIN_TRANSITION_DURATION_FRAMES
        );
        shell.set_transition_duration_frames(u32::MAX);
        assert_eq!(
            shell.transition_duration_frames(),
            StudioShell::MAX_TRANSITION_DURATION_FRAMES
        );
        assert_eq!(
            shell.fade_to_black_duration_frames(),
            StudioShell::DEFAULT_TRANSITION_DURATION_FRAMES
        );
        shell.set_fade_to_black_duration_frames(0);
        assert_eq!(
            shell.fade_to_black_duration_frames(),
            StudioShell::MIN_TRANSITION_DURATION_FRAMES
        );
        shell.set_fade_to_black_duration_frames(u32::MAX);
        assert_eq!(
            shell.fade_to_black_duration_frames(),
            StudioShell::MAX_TRANSITION_DURATION_FRAMES
        );
    }

    #[test]
    fn transition_availability_requires_ready_view_and_permission() {
        let base = TransitionGate {
            connection_status: StudioConnectionStatus::Ready,
            has_view: true,
            can_transition: true,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        };
        assert_eq!(
            transition_availability(base),
            TransitionAvailability {
                base: TransitionBaseAvailability {
                    basic: true,
                    slide: true,
                    additive: AdditiveTransitionAvailability {
                        zoom: true,
                        stinger: true,
                    },
                },
                alpha_fade: true,
                wipe: true,
            }
        );
        let supported = transition_availability(base);
        assert!(supported.wipe);
        assert!(supported.alpha_fade);
        assert!(supported.slide());
        assert!(supported.zoom());
        assert!(supported.stinger());
        assert!(supported.basic());
        for gate in [
            TransitionGate {
                connection_status: StudioConnectionStatus::Connecting,
                ..base
            },
            TransitionGate {
                has_view: false,
                ..base
            },
            TransitionGate {
                can_transition: false,
                ..base
            },
        ] {
            assert_eq!(
                transition_availability(gate),
                TransitionAvailability {
                    base: TransitionBaseAvailability {
                        basic: false,
                        slide: false,
                        additive: AdditiveTransitionAvailability {
                            zoom: false,
                            stinger: false,
                        },
                    },
                    alpha_fade: false,
                    wipe: false,
                }
            );
        }
    }

    #[test]
    fn manual_transition_in_flight_blocks_conflicting_operator_controls() {
        let active = ManualTransitionStatus::Active(ActiveManualTransition {
            kind: ManualTransitionKind::Fade,
            from: input(1),
            to: input(2),
            interval_start: ManualTransitionPosition::START,
            position: ManualTransitionPosition::START,
        });
        let mut desired_active = switcher((1, 2), (1, 2));
        desired_active.desired_manual_transition = active;
        let mut realized_active = switcher((1, 2), (1, 2));
        realized_active.realized_manual_transition = active;
        for (switcher, desired_active) in [(desired_active, true), (realized_active, false)] {
            let gate = TransitionGate {
                connection_status: StudioConnectionStatus::Ready,
                has_view: true,
                can_transition: true,
                manual_transition_in_flight: manual_transition_in_flight(switcher),
                transition_in_flight: false,
            };
            assert!(gate.manual_transition_in_flight);
            assert!(!transition_availability(gate).basic());
            assert!(!preview_selection_available(gate, true));
            let manual = manual_transition_availability(
                ManualTransitionGate {
                    connection_status: StudioConnectionStatus::Ready,
                    has_view: true,
                    can_transition: true,
                    manual_transition_in_flight: true,
                    transition_in_flight: false,
                },
                desired_active,
            );
            assert!(!manual.start);
            assert_eq!(manual.active_controls, desired_active);
        }
        let fade_to_black = fade_to_black_availability(
            FadeToBlackGate {
                connection_status: StudioConnectionStatus::Ready,
                has_view: true,
                can_transition: true,
                manual_transition_in_flight: false,
                transition_in_flight: false,
            },
            Some(desired_active.desired_fade_to_black),
        );
        assert!(fade_to_black.to_black);
    }

    /// A timed transition in flight (its desired buses accepted, not yet
    /// realized) disables what the daemon would refuse as a conflict, Cut,
    /// the transitions, Preview selection, and a T-bar start, and says why,
    /// while Fade to Black stays available.
    #[test]
    fn timed_transition_in_flight_blocks_switcher_controls_with_a_reason() {
        let mut view = recording_view([false, false]);
        view.inputs = vec![input(1), input(2)];
        view.switcher = switcher((2, 1), (1, 2));
        let state = StudioUiState::new(StudioConnectionStatus::Ready)
            .with_view(view.clone())
            .with_switcher_permissions(true, true);
        let gate = TransitionGate::from_state(&state);
        assert!(gate.transition_in_flight);
        assert!(!gate.manual_transition_in_flight);
        assert!(!transition_availability(gate).basic());
        assert!(!transition_availability(gate).wipe);
        assert!(!preview_selection_available(gate, true));
        assert!(!manual_transition_availability(state.manual_transition_gate(), false).start);
        for action in [
            ExternalStudioAction::Cut,
            ExternalStudioAction::Fade,
            ExternalStudioAction::SelectPreview(2),
        ] {
            assert_eq!(external_intent(&state, action, 25, 25), None);
        }
        assert!(
            external_intent(
                &state,
                ExternalStudioAction::FadeToBlack { active: true },
                25,
                25
            )
            .is_some()
        );
        for capability in [
            gating::Capability::Transition,
            gating::Capability::SelectPreview,
        ] {
            assert_eq!(
                gating::unavailable_reason(&state, capability),
                "a transition is in progress; wait for it to finish"
            );
        }

        // Once realized, the controls come back.
        view.switcher = switcher((2, 1), (2, 1));
        let state = StudioUiState::new(StudioConnectionStatus::Ready)
            .with_view(view)
            .with_switcher_permissions(true, true);
        let gate = TransitionGate::from_state(&state);
        assert!(!gate.transition_in_flight);
        assert!(transition_availability(gate).basic());
        assert_eq!(
            external_intent(&state, ExternalStudioAction::Cut, 25, 25),
            Some(StudioIntent::cut())
        );
    }

    fn stream_roster_entry(value: u128, name: &str, desired_running: bool) -> StreamStatus {
        StreamStatus {
            target: NonZeroU128::new(value).unwrap(),
            name: name.to_owned(),
            desired_running,
            realized: StreamRealizedState::Stopped,
            detail: None,
        }
    }

    fn stream_sample(
        target: u128,
        failure: Option<fm_protocol::OutputFailure>,
    ) -> StreamStatusSample {
        StreamStatusSample {
            target: fm_protocol::WireStreamTargetId::new(NonZeroU128::new(target).unwrap()),
            realized: StreamRealizedState::Live,
            connected: true,
            muxed_bytes: 2048,
            enqueued_pairs: 12,
            dropped_pairs: 3,
            failure,
            local: None,
            bitrate_kbps: 0,
            reconnects: 0,
            uptime_ms: 0,
        }
    }

    #[test]
    fn streams_placeholder_applies_only_when_ready_with_view_and_empty_roster() {
        assert_eq!(STREAMS_NONE_CONFIGURED, "No stream targets configured");
        let empty: [StreamStatus; 0] = [];
        assert!(streams_show_none_configured(
            StudioConnectionStatus::Ready,
            true,
            &empty
        ));
        assert!(!streams_show_none_configured(
            StudioConnectionStatus::Ready,
            false,
            &empty
        ));
        for status in [
            StudioConnectionStatus::Launching,
            StudioConnectionStatus::Connecting,
            StudioConnectionStatus::Synchronizing,
            StudioConnectionStatus::Backoff,
            StudioConnectionStatus::Disconnected,
            StudioConnectionStatus::Failed,
            StudioConnectionStatus::ProtocolMismatch,
        ] {
            assert!(
                !streams_show_none_configured(status, true, &empty),
                "{status:?}"
            );
        }
        let roster = [stream_roster_entry(40, "RTMP Primary", true)];
        assert!(!streams_show_none_configured(
            StudioConnectionStatus::Ready,
            true,
            &roster
        ));
    }

    fn empty_overlays() -> Vec<fm_ui_model::OverlayStatus> {
        (1..=8)
            .map(|channel| fm_ui_model::OverlayStatus {
                channel,
                source: None,
                active: false,
                opacity: 0,
                transition: fm_protocol::OverlayTransitionKind::Cut,
                duration_frames: 1,
                position: fm_protocol::OverlayPositionPreset::FullFrame,
                border: fm_protocol::OverlayBorderPreset::None,
                queued_sources: Vec::new(),
                included_outputs: Vec::new(),
            })
            .collect()
    }

    pub(crate) fn recording_view(recordings: [bool; RECORDER_SLOT_COUNT]) -> ClientView {
        ClientView {
            audio_mixer: fm_protocol::AudioMixerStatus::default(),
            fade_to_black_excluded_outputs: Vec::new(),
            fade_to_black_output_durations: Vec::new(),
            fade_to_black_curve: fm_protocol::FadeToBlackCurve::default(),
            safe_area_guides: fm_protocol::WireSafeAreaGuides::default(),
            logical_outputs: Vec::new(),
            secondary_mixes: Vec::new(),
            secondary_mix_states: Vec::new(),
            input_video_delays: Vec::new(),
            frozen_inputs: Vec::new(),
            display_outputs: Vec::new(),
            display_output_states: Vec::new(),
            display_inventory: None,
            network_streams: Vec::new(),
            system_audio_inputs: Vec::new(),
            screen_capture_inputs: Vec::new(),
            capture_inputs: Vec::new(),
            still_inputs: std::collections::BTreeMap::new(),
            paged: std::collections::BTreeMap::new(),
            capture_inventory: None,
            system_audio_inventory: None,
            audio_output_inventory: None,
            web_access: None,
            screen_capture_inventory: None,
            cursor: ProjectCursor::from_resume_cursor(
                fm_types::ProjectId::new(NonZeroU128::new(1).unwrap()),
                fm_protocol::ResumeCursor {
                    server: fm_protocol::ServerIdentity {
                        engine_id: "e".to_owned(),
                        project_id: "1".to_owned(),
                        state_epoch: 1,
                        log_id: "l".to_owned(),
                    },
                    revision: 1,
                },
            )
            .unwrap(),
            show_name: "show".to_owned(),
            inputs: vec![input(1)],
            input_names: vec!["Input 1".to_owned()],
            outputs: Vec::new(),
            input_audio_strips: Vec::new(),
            stingers: Vec::new(),
            streams: Vec::new(),
            recordings: vec![
                fm_protocol::RecordingStatus {
                    recorder: REC_1,
                    desired_active: recordings[0],
                },
                fm_protocol::RecordingStatus {
                    recorder: REC_2,
                    desired_active: recordings[1],
                },
            ],
            desired_overlays: empty_overlays(),
            realized_overlays: empty_overlays(),
            switcher: switcher((1, 1), (1, 1)),
            edit_locks: fm_ui_model::EditLocks::default(),
            edit_history: fm_protocol::EditHistoryStatus::EMPTY,
            transition_favorites: TransitionFavoriteStatus::defaults(),
            input_lifecycle: vec![fm_ui_model::InputLifecycleStatus::default()],
            input_categories: Vec::new(),
            stream_targets: Vec::new(),
            live_lan: fm_protocol::LiveLanEntry::default(),
            live_lan_status: fm_protocol::LiveLanStatus::default(),
            alert_rules: Vec::new(),
        }
    }

    fn recording_state(desired: [bool; RECORDER_SLOT_COUNT], pending: bool) -> StudioUiState {
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready)
            .with_view(recording_view(desired))
            .with_switcher_permissions(true, true);
        state.recording_desired = desired;
        state.recording_pending = [pending; RECORDER_SLOT_COUNT];
        state
    }

    const REC_1: WireRecorderSlot = WireRecorderSlot::new(1).expect("slot one exists");
    const REC_2: WireRecorderSlot = WireRecorderSlot::new(2).expect("slot two exists");

    #[test]
    fn recording_controls_require_ready_view_and_transition_permission() {
        let available = recording_state([false, false], false);
        assert_eq!(
            recording_action(&available, RecordingAction::Start(REC_1)),
            Some(RecordingAction::Start(REC_1))
        );
        let denied = vec![
            // The transition permission is missing.
            StudioUiState::new(StudioConnectionStatus::Ready)
                .with_view(recording_view([false, false]))
                .with_switcher_permissions(true, false),
            // No replicated view is present.
            StudioUiState::new(StudioConnectionStatus::Ready).with_switcher_permissions(true, true),
            // The lifecycle is not ready.
            StudioUiState::new(StudioConnectionStatus::Connecting)
                .with_view(recording_view([false, false]))
                .with_switcher_permissions(true, true),
        ]
        .into_boxed_slice();
        for state in denied {
            assert_eq!(
                recording_action(&state, RecordingAction::Start(REC_1)),
                None
            );
            assert_eq!(recording_action(&state, RecordingAction::Stop(REC_2)), None);
        }
    }

    #[test]
    fn recording_action_follows_the_authoritative_desired_flag_per_slot() {
        let state = recording_state([false, true], false);
        assert_eq!(
            recording_action(&state, RecordingAction::Start(REC_1)),
            Some(RecordingAction::Start(REC_1))
        );
        assert_eq!(
            recording_action(&state, RecordingAction::Stop(REC_2)),
            Some(RecordingAction::Stop(REC_2))
        );
        // Slot two is recording, so its Start is wrong; slot one is stopped,
        // so its Stop is wrong.
        assert_eq!(recording_action(&state, RecordingAction::Stop(REC_1)), None);
        assert_eq!(
            recording_action(&state, RecordingAction::Start(REC_2)),
            None
        );
        assert_eq!(recording_status_label(false), "STOPPED");
        assert_eq!(recording_status_label(true), "RECORDING");
    }

    #[test]
    fn recording_pending_blocks_a_second_intent_per_slot() {
        for (desired, action) in [
            ([false, false], RecordingAction::Start(REC_1)),
            ([true, true], RecordingAction::Stop(REC_2)),
        ] {
            assert_eq!(
                recording_action(&recording_state(desired, true), action),
                None
            );
        }
        // A pending slot does not disable the other slot's action.
        let mut state = recording_state([false, false], false);
        state.recording_pending = [true, false];
        assert_eq!(
            recording_action(&state, RecordingAction::Start(REC_1)),
            None
        );
        assert_eq!(
            recording_action(&state, RecordingAction::Start(REC_2)),
            Some(RecordingAction::Start(REC_2))
        );
    }

    #[test]
    fn recording_click_must_match_the_authoritative_desired_flag() {
        assert_eq!(
            recording_action(
                &recording_state([false, false], false),
                RecordingAction::Stop(REC_1)
            ),
            None
        );
        assert_eq!(
            recording_action(
                &recording_state([true, false], false),
                RecordingAction::Start(REC_1)
            ),
            None
        );
    }

    fn stream_target(value: u128) -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(value).unwrap())
    }

    fn stream_state(roster: Vec<StreamStatus>) -> StudioUiState {
        let mut view = recording_view([false, false]);
        view.streams.clone_from(&roster);
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready)
            .with_view(view)
            .with_switcher_permissions(true, true);
        state.streams = roster;
        state
    }

    #[test]
    fn stream_controls_require_ready_view_transition_permission_and_a_roster_entry() {
        let roster = vec![stream_roster_entry(40, "RTMP Primary", false)];
        let start = StreamAction::Start(stream_target(40));
        assert_eq!(
            stream_action(&stream_state(roster.clone()), start),
            Some(start)
        );
        let mut no_permission = stream_state(roster.clone());
        no_permission.can_transition = false;
        let mut no_view = stream_state(roster.clone());
        no_view.view = None;
        let mut connecting = stream_state(roster.clone());
        connecting.connection_status = StudioConnectionStatus::Backoff;
        for state in vec![no_permission, no_view, connecting].into_boxed_slice() {
            assert_eq!(stream_action(&state, start), None);
        }
        // A target missing from the replicated roster is never offered.
        assert_eq!(
            stream_action(
                &stream_state(roster),
                StreamAction::Start(stream_target(41))
            ),
            None
        );
        assert_eq!(
            gating::unavailable_reason(
                &StudioUiState::new(StudioConnectionStatus::Ready)
                    .with_view(recording_view([false, false])),
                gating::Capability::Transition
            ),
            "this session lacks the transition permission"
        );
    }

    #[test]
    fn stream_action_follows_the_desired_flag_and_pending_target() {
        let state = stream_state(vec![
            stream_roster_entry(40, "RTMP Primary", true),
            stream_roster_entry(41, "HLS", false),
        ]);
        assert_eq!(
            StreamAction::for_stream(&state.streams[0]),
            StreamAction::Stop(stream_target(40))
        );
        assert_eq!(
            StreamAction::for_stream(&state.streams[1]),
            StreamAction::Start(stream_target(41))
        );
        assert_eq!(
            stream_action(&state, StreamAction::Start(stream_target(40))),
            None
        );
        assert_eq!(
            stream_action(&state, StreamAction::Stop(stream_target(41))),
            None
        );
        let mut pending = state.clone();
        pending.stream_pending = vec![stream_target(40)];
        assert!(stream_command_pending(&pending, stream_target(40)));
        assert_eq!(
            stream_action(&pending, StreamAction::Stop(stream_target(40))),
            None
        );
        // A pending target does not block another target.
        assert_eq!(
            stream_action(&pending, StreamAction::Start(stream_target(41))),
            Some(StreamAction::Start(stream_target(41)))
        );
        assert_eq!(
            crate::stream_control::stream_unavailable_reason(&pending, &pending.streams[0]),
            "an earlier command for this stream target is still pending"
        );
        assert_eq!(
            crate::stream_control::stream_action_text(
                crate::l10n::Locale::ENGLISH,
                StreamAction::Stop(stream_target(40)),
                "RTMP Primary"
            ),
            "Stop stream target \"RTMP Primary\""
        );
        assert!(StreamAction::Start(stream_target(1)).starts());
        assert_eq!(
            StreamAction::Stop(stream_target(9)).target(),
            stream_target(9)
        );
    }

    fn stinger_state(stingers: Vec<fm_ui_model::StingerStatus>) -> StudioUiState {
        let mut view = recording_view([false, false]);
        view.inputs = vec![input(1), input(2)];
        view.input_names = vec!["Camera".to_owned(), "Clip".to_owned()];
        view.switcher = switcher((1, 2), (1, 2));
        view.stingers = stingers;
        StudioUiState::new(StudioConnectionStatus::Ready)
            .with_view(view)
            .with_switcher_permissions(true, true)
    }

    fn configured_slot(slot: u8, media: u128) -> fm_ui_model::StingerStatus {
        fm_ui_model::StingerStatus {
            slot,
            media_input: input(media),
            preload: true,
            cut_point_frames: 10,
            audio_policy: fm_protocol::StingerAudioPolicy::StingerOnly,
            missing_media_fallback: fm_protocol::StingerMissingMediaFallback::Fade,
            readiness: StingerReadiness::Ready,
        }
    }

    const S3: WireStingerSlotId = WireStingerSlotId::new(3).expect("slot three exists");

    #[test]
    fn stinger_configuration_requires_transition_gates_and_known_media() {
        let state = stinger_state(Vec::new());
        assert!(stinger_configuration_available(&state));
        assert_eq!(default_stinger_cut_point_frames(30), 15);
        assert_eq!(
            stinger_assign_intent(&state, S3, input(2), 30),
            Some(StudioIntent::AssignStingerMedia {
                slot: S3,
                media_input: input(2),
                default_cut_point_frames: 15,
            })
        );
        // Media that is not in the replicated view is never offered.
        assert_eq!(stinger_assign_intent(&state, S3, input(9), 30), None);
        let mut no_permission = state.clone();
        no_permission.can_transition = false;
        let mut not_ready = state.clone();
        not_ready.connection_status = StudioConnectionStatus::Synchronizing;
        let mut manual = state;
        if let Some(view) = manual.view.as_mut() {
            view.switcher.desired_manual_transition =
                ManualTransitionStatus::Active(ActiveManualTransition {
                    kind: ManualTransitionKind::Fade,
                    from: input(1),
                    to: input(2),
                    interval_start: ManualTransitionPosition::START,
                    position: ManualTransitionPosition::START,
                });
        }
        for blocked in vec![no_permission, not_ready, manual].into_boxed_slice() {
            assert!(!stinger_configuration_available(&blocked));
            assert_eq!(stinger_assign_intent(&blocked, S3, input(2), 30), None);
        }
    }

    #[test]
    fn stinger_clear_requires_a_configured_slot() {
        let state = stinger_state(vec![configured_slot(3, 2)]);
        assert_eq!(
            stinger_remove_intent(&state, S3),
            Some(StudioIntent::RemoveStinger { slot: S3 })
        );
        assert_eq!(
            stinger_remove_intent(&state, WireStingerSlotId::new(4).unwrap()),
            None
        );
        let mut no_permission = state;
        no_permission.can_transition = false;
        assert_eq!(stinger_remove_intent(&no_permission, S3), None);
    }

    #[test]
    fn project_padlock_blocks_stinger_setup_but_names_its_reason() {
        let mut state = stinger_state(vec![configured_slot(3, 2)]);
        assert_eq!(stinger_setup_block_reason(&state), None);
        if let Some(view) = state.view.as_mut() {
            view.edit_locks.project = true;
        }
        // The session gates still pass; only the padlock blocks setup.
        assert!(stinger_configuration_available(&state));
        assert_eq!(
            stinger_setup_block_reason(&state),
            Some("the project is locked against edits")
        );
        assert_eq!(stinger_assign_intent(&state, S3, input(2), 30), None);
        assert_eq!(stinger_remove_intent(&state, S3), None);
        // A session gate is reported before the padlock.
        state.can_transition = false;
        assert_eq!(
            stinger_setup_block_reason(&state),
            Some("this session lacks the transition permission")
        );
    }

    #[test]
    fn stinger_editor_media_prefers_choice_then_slot_media_then_preview() {
        use crate::stinger_config::{StingerEditor, stinger_editor_media, stinger_summary};
        let state = stinger_state(vec![configured_slot(3, 1)]);
        let view = state.view.as_ref().unwrap();
        let editor = |slot, media| StingerEditor { slot, media };
        // Unconfigured slot without a choice: the desired Preview input.
        assert_eq!(stinger_editor_media(view, editor(1, None)), Some(input(2)));
        // Configured slot without a choice: its current media.
        assert_eq!(stinger_editor_media(view, editor(3, None)), Some(input(1)));
        // An explicit choice wins while it still exists.
        assert_eq!(
            stinger_editor_media(view, editor(3, Some(input(2)))),
            Some(input(2))
        );
        assert_eq!(
            stinger_editor_media(view, editor(3, Some(input(9)))),
            Some(input(1))
        );
        let en = crate::l10n::Locale::ENGLISH;
        assert_eq!(
            stinger_summary(en, view, 3),
            "S3: Camera · cut point 10 fr · preload yes · audio stinger only · fallback fade"
        );
        assert_eq!(stinger_summary(en, view, 4), "S4 is not configured");
        let spanish = crate::l10n::Locale::new(fm_ui_model::i18n::Language::Spanish);
        assert_eq!(
            stinger_summary(spanish, view, 3),
            "S3: Camera · punto de corte 10 fr · precarga sí · audio solo stinger · \
             alternativa fundido"
        );
    }

    #[test]
    fn stinger_details_show_replicated_settings_or_assign_defaults() {
        use crate::stinger_config::stinger_details;
        let state = stinger_state(vec![configured_slot(3, 1)]);
        let view = state.view.as_ref().unwrap();
        assert_eq!(
            stinger_details(crate::l10n::Locale::ENGLISH, view, 3, 30),
            [
                ("Cut point", "10 fr".to_owned()),
                ("Preload", "yes".to_owned()),
                ("Audio", "stinger only".to_owned()),
                ("Fallback", "fade".to_owned()),
            ]
        );
        // An empty slot lists exactly what ASSIGN would configure.
        assert_eq!(
            stinger_details(crate::l10n::Locale::ENGLISH, view, 4, 30),
            [
                ("Cut point", "15 fr (default)".to_owned()),
                ("Preload", "yes (default)".to_owned()),
                ("Audio", "mixed with Program (default)".to_owned()),
                ("Fallback", "cut (default)".to_owned()),
            ]
        );
    }

    #[test]
    fn stinger_cards_fire_only_when_ready_and_allowed_and_otherwise_configure() {
        use crate::panels::{StingerCardClick, stinger_card_click, stinger_slot_tone};
        use crate::theme::Tone;
        assert_eq!(stinger_card_click(true, true), StingerCardClick::Fire);
        assert_eq!(stinger_card_click(true, false), StingerCardClick::Configure);
        assert_eq!(stinger_card_click(false, true), StingerCardClick::Configure);
        for (state, tone) in [
            (StingerSlotState::Unavailable, Tone::Idle),
            (StingerSlotState::Unconfigured, Tone::Idle),
            (
                StingerSlotState::Readiness(StingerReadiness::Ready),
                Tone::Ready,
            ),
            (
                StingerSlotState::Readiness(StingerReadiness::NotRequested),
                Tone::Pending,
            ),
            (
                StingerSlotState::Readiness(StingerReadiness::Missing),
                Tone::Fault,
            ),
        ] {
            assert_eq!(stinger_slot_tone(state), tone, "{state:?}");
            // The lamp tone and the presentation color always agree.
            assert_eq!(
                tone.color(),
                stinger_slot_presentation(state).color,
                "{state:?}"
            );
        }
    }

    #[test]
    fn stream_rows_report_desired_only_without_samples_and_counters_with_samples() {
        let en = Locale::ENGLISH;
        let idle = stream_roster_entry(40, "RTMP Primary", true);
        assert_eq!(stream_row_text(en, None), "No transport sample yet");

        let sample = stream_sample(
            40,
            Some(fm_protocol::OutputFailureCode::StreamKeyRejected.into()),
        );
        assert_eq!(
            stream_row_text(en, Some(&sample)),
            "Transport: connected · 2.0 KB sent · 12 queued · 3 dropped\nLast error: Server refused the stream key"
        );
        assert_eq!(
            stream_row_text(
                Locale::new(fm_ui_model::i18n::Language::Spanish),
                Some(&sample)
            ),
            "Transporte: conectado · 2,0 KB enviados · 12 en cola · 3 descartados\nÚltimo error: El servidor rechazó la clave de transmisión"
        );

        let clean = StreamStatusSample {
            failure: None,
            ..sample
        };
        assert!(!stream_row_text(en, Some(&clean)).contains('\n'));

        // Local HLS output health adds one line after the counters.
        let local = StreamStatusSample {
            local: Some(fm_protocol::StreamLocalStatus {
                segments: 6,
                target_duration_ms: 6_000,
                free_bytes: 1_073_741_824,
            }),
            ..clean
        };
        assert_eq!(
            stream_row_text(en, Some(&local)),
            "Transport: connected · 2.0 KB sent · 12 queued · 3 dropped\n\
             Local HLS: 6 segments of 6.0 s · 1.0 GB free"
        );
        let spanish = Locale::new(fm_ui_model::i18n::Language::Spanish);
        assert_eq!(
            stream_row_text(spanish, Some(&local)),
            "Transporte: conectado · 2,0 KB enviados · 12 en cola · 3 descartados\n\
             HLS local: 6 segmentos de 6,0 s · 1,0 GB libres"
        );

        // Samples for targets outside the roster never leak into other rows.
        let status = StreamStatusMessage {
            server: fm_protocol::ServerIdentity {
                engine_id: "e".to_owned(),
                project_id: "1".to_owned(),
                state_epoch: 1,
                log_id: "l".to_owned(),
            },
            sequence: 7,
            samples: vec![stream_sample(99, None)],
        };
        assert_eq!(latest_stream_sample(Some(&status), idle.target), None);
        assert_eq!(
            latest_stream_sample(Some(&status), NonZeroU128::new(99).unwrap())
                .map(|sample| sample.muxed_bytes),
            Some(2048)
        );
        assert_eq!(latest_stream_sample(None, idle.target), None);
    }

    #[test]
    fn stinger_slot_presentation_uses_replicated_readiness() {
        assert_eq!(stinger_slot_state(None, 1), StingerSlotState::Unavailable);
        assert_eq!(
            stinger_slot_state(Some(&[]), 1),
            StingerSlotState::Unconfigured
        );
        for (state, label, color, ready) in [
            (
                StingerSlotState::Unavailable,
                "STATE UNAVAILABLE",
                muted_color(),
                false,
            ),
            (
                StingerSlotState::Unconfigured,
                "UNCONFIGURED",
                muted_color(),
                false,
            ),
            (
                StingerSlotState::Readiness(StingerReadiness::NotRequested),
                "NOT REQUESTED",
                AMBER,
                false,
            ),
            (
                StingerSlotState::Readiness(StingerReadiness::Ready),
                "READY",
                PREVIEW,
                true,
            ),
            (
                StingerSlotState::Readiness(StingerReadiness::Missing),
                "MISSING",
                ERROR,
                false,
            ),
        ] {
            assert_eq!(
                stinger_slot_presentation(state),
                StingerSlotPresentation {
                    label,
                    color,
                    ready,
                }
            );
        }
    }

    #[test]
    fn manual_t_bar_availability_requires_ready_view_permission_and_active_state() {
        let available = ManualTransitionGate {
            connection_status: StudioConnectionStatus::Ready,
            has_view: true,
            can_transition: true,
            manual_transition_in_flight: false,
            transition_in_flight: false,
        };
        assert_eq!(
            manual_transition_availability(available, false),
            ManualTransitionAvailability {
                start: true,
                alpha_fade_start_exposed: true,
                active_controls: false,
            }
        );
        assert_eq!(
            manual_transition_availability(available, true),
            ManualTransitionAvailability {
                start: true,
                alpha_fade_start_exposed: true,
                active_controls: true,
            }
        );
        for gate in [
            ManualTransitionGate {
                connection_status: StudioConnectionStatus::Connecting,
                ..available
            },
            ManualTransitionGate {
                has_view: false,
                ..available
            },
            ManualTransitionGate {
                can_transition: false,
                ..available
            },
        ] {
            assert_eq!(
                manual_transition_availability(gate, true),
                ManualTransitionAvailability {
                    start: false,
                    alpha_fade_start_exposed: true,
                    active_controls: false,
                }
            );
        }
    }

    #[test]
    fn manual_t_bar_labels_and_positions_come_from_replicated_model() {
        let active = ManualTransitionStatus::Active(ActiveManualTransition {
            kind: ManualTransitionKind::Wipe,
            from: input(1),
            to: input(2),
            interval_start: ManualTransitionPosition::new(8_000).unwrap(),
            position: ManualTransitionPosition::new(2_500).unwrap(),
        });
        assert_eq!(desired_manual_position(active).basis_points(), 2_500);
        let en = crate::l10n::Locale::ENGLISH;
        assert_eq!(manual_transition_label(en, active), "WIPE 1->2 @ 2500 BP");
        let alpha_fade = ManualTransitionStatus::Active(ActiveManualTransition {
            kind: ManualTransitionKind::AlphaFade,
            from: input(1),
            to: input(2),
            interval_start: ManualTransitionPosition::new(8_000).unwrap(),
            position: ManualTransitionPosition::new(2_500).unwrap(),
        });
        assert_eq!(
            manual_transition_label(en, alpha_fade),
            "ALPHA FADE 1->2 @ 2500 BP"
        );
        assert_eq!(
            desired_manual_position(ManualTransitionStatus::Inactive),
            ManualTransitionPosition::START
        );
        assert_eq!(
            manual_transition_label(en, ManualTransitionStatus::Inactive),
            "INACTIVE"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn intents_are_typed_and_comparable() {
        assert_eq!(
            StudioIntent::SetInputAudioStrip {
                input: input(9),
                update: InputAudioStripUpdate {
                    gain_millidb: Some(-6_000),
                    balance_basis_points: Some(2_500),
                    pan_basis_points: Some(-1_000),
                    muted: Some(true),
                    soloed: Some(true),
                    follow_video: Some(false),
                    delay_samples: Some(2_400),
                    sends: None,
                },
            },
            StudioIntent::SetInputAudioStrip {
                input: input(9),
                update: InputAudioStripUpdate {
                    gain_millidb: Some(-6_000),
                    balance_basis_points: Some(2_500),
                    pan_basis_points: Some(-1_000),
                    muted: Some(true),
                    soloed: Some(true),
                    follow_video: Some(false),
                    delay_samples: Some(2_400),
                    sends: None,
                },
            }
        );
        assert_eq!(
            StudioIntent::select_preview(input(9)),
            StudioIntent::select_preview(input(9))
        );
        assert_ne!(StudioIntent::cut(), StudioIntent::fade(1));
        assert_ne!(
            StudioIntent::fade(30),
            StudioIntent::AlphaFade {
                duration_frames: 30
            }
        );
        assert_ne!(
            StudioIntent::AlphaFade {
                duration_frames: 30
            },
            StudioIntent::Slide {
                duration_frames: 30
            }
        );
        assert_ne!(
            StudioIntent::Slide {
                duration_frames: 30
            },
            StudioIntent::Zoom {
                duration_frames: 30
            }
        );
        assert_ne!(
            StudioIntent::Zoom {
                duration_frames: 30
            },
            StudioIntent::Stinger {
                slot: WireStingerSlotId::new(1).unwrap(),
                duration_frames: 30
            }
        );
        assert_ne!(
            StudioIntent::Stinger {
                slot: WireStingerSlotId::new(1).unwrap(),
                duration_frames: 30
            },
            StudioIntent::Wipe {
                duration_frames: 30
            }
        );
        assert_ne!(
            StudioIntent::fade_to_black(true, 30),
            StudioIntent::fade_to_black(false, 30)
        );
        assert_eq!(
            StudioIntent::set_manual_transition_position(ManualTransitionPosition::START),
            StudioIntent::set_manual_transition_position(ManualTransitionPosition::new(0).unwrap())
        );
        assert_ne!(
            StudioIntent::set_manual_transition_position(ManualTransitionPosition::END),
            StudioIntent::set_manual_transition_position(
                ManualTransitionPosition::new(2_500).unwrap()
            )
        );
        assert_eq!(StudioIntent::fade(30), StudioIntent::fade(30));
    }

    #[test]
    fn draw_smoke_test_without_client_state() {
        let context = egui::Context::default();
        let state = StudioUiState::new(StudioConnectionStatus::Launching);
        let mut shell = StudioShell::default();
        context.begin_pass(egui::RawInput::default());
        let mut ui = egui::Ui::new(
            context.clone(),
            egui::Id::new("fm-ui-egui-smoke-test"),
            egui::UiBuilder::new()
                .layer_id(egui::LayerId::background())
                .max_rect(context.viewport_rect()),
        );
        let intents = shell.draw(&mut ui, &state);
        let _output = context.end_pass();
        assert_eq!(intents, Vec::new());
    }

    #[test]
    fn overlay_update_availability_uses_desired_active_channel_and_preview_source() {
        let channel = WireOverlayChannelId::new(3).unwrap();
        let preview = input(42);
        let desired_active = overlay_status(true);
        let realized_only_active = (overlay_status(false), overlay_status(true));
        let desired_active_realized_inactive = (overlay_status(true), overlay_status(false));
        assert!(realized_only_active.1.active);
        assert!(!desired_active_realized_inactive.1.active);
        let enabled = |status: StudioConnectionStatus, has_view: bool, can_transition: bool| {
            status.controls_enabled() && has_view && can_transition
        };
        let ready = enabled(StudioConnectionStatus::Ready, true, true);

        assert_eq!(
            overlay_update_intent(ready, channel, Some(&desired_active), Some(preview)),
            Some(StudioIntent::UpdateOverlay {
                channel,
                source: preview,
            })
        );
        // A realized-only active channel must not enable UPDATE.
        assert!(
            overlay_update_intent(ready, channel, Some(&realized_only_active.0), Some(preview),)
                .is_none()
        );
        assert!(overlay_update_intent(ready, channel, Some(&desired_active), None,).is_none());
        assert!(
            overlay_update_intent(
                enabled(StudioConnectionStatus::Ready, false, true),
                channel,
                Some(&desired_active),
                Some(preview),
            )
            .is_none()
        );
        assert!(
            overlay_update_intent(
                enabled(StudioConnectionStatus::Ready, true, false),
                channel,
                Some(&desired_active),
                Some(preview),
            )
            .is_none()
        );
        assert!(
            overlay_update_intent(
                enabled(StudioConnectionStatus::Connecting, true, true),
                channel,
                Some(&desired_active_realized_inactive.0),
                Some(preview),
            )
            .is_none()
        );
        // A desired active channel remains allowed while realized state is inactive.
        assert_eq!(
            overlay_update_intent(
                ready,
                channel,
                Some(&desired_active_realized_inactive.0),
                Some(preview),
            ),
            Some(StudioIntent::UpdateOverlay {
                channel,
                source: preview
            })
        );
    }

    fn overlay_status(active: bool) -> fm_ui_model::OverlayStatus {
        fm_ui_model::OverlayStatus {
            channel: 3,
            source: Some(input(7)),
            active,
            opacity: 255,
            transition: OverlayTransitionKind::Cut,
            duration_frames: 1,
            position: OverlayPositionPreset::FullFrame,
            border: OverlayBorderPreset::None,
            queued_sources: Vec::new(),
            included_outputs: Vec::new(),
        }
    }

    fn wire(value: u128) -> fm_protocol::WireInputId {
        fm_protocol::WireInputId::new(NonZeroU128::new(value).unwrap())
    }

    fn monitor_image(
        tap: MonitorTap,
        origin: MonitorFrameOrigin,
        input: fm_protocol::WireInputId,
        (width, height): (u16, u16),
    ) -> MonitorImage {
        let pixels = usize::from(width) * usize::from(height);
        MonitorImage {
            tap,
            sequence: 1,
            frame: 7,
            input,
            origin,
            width,
            height,
            rgba: std::iter::repeat_n([200_u8, 40, 30, 255], pixels)
                .flatten()
                .collect::<Vec<_>>()
                .into(),
        }
    }

    fn facts(origin: MonitorFrameOrigin, input: u128, age_ms: u64) -> crate::monitors::FrameFacts {
        crate::monitors::FrameFacts {
            origin,
            input: wire(input),
            width: 640,
            height: 360,
            age: std::time::Duration::from_millis(age_ms),
        }
    }

    #[test]
    fn monitor_wells_follow_the_canvas_shape_and_keep_it_while_frames_lapse() {
        use crate::monitors::{DEFAULT_CANVAS, canvas_shape, monitor_video_height};
        let now = std::time::Instant::now();
        let image = |tap, size| {
            Some((
                monitor_image(tap, MonitorFrameOrigin::Simulated, wire(1), size),
                now,
            ))
        };
        // No frame yet: the default 16:9 shape.
        assert_eq!(canvas_shape(&[None, None], DEFAULT_CANVAS), (16, 9));
        // Program wins over Preview; Preview stands in when Program is absent.
        let portrait = [
            image(MonitorTap::Preview, (640, 360)),
            image(MonitorTap::Program, (202, 360)),
        ];
        assert_eq!(canvas_shape(&portrait, DEFAULT_CANVAS), (202, 360));
        let preview_only = [image(MonitorTap::Preview, (360, 360)), None];
        assert_eq!(canvas_shape(&preview_only, DEFAULT_CANVAS), (360, 360));
        // Frames lapse: the last shape is kept so the layout does not jump.
        assert_eq!(canvas_shape(&[None, None], (202, 360)), (202, 360));

        // 16:9 always fills the width, whatever the budget.
        assert!((monitor_video_height(640.0, (16, 9), 900.0) - 360.0).abs() < f32::EPSILON);
        assert!((monitor_video_height(640.0, (1920, 1080), 100.0) - 360.0).abs() < f32::EPSILON);
        // Portrait grows into the height budget instead of a 16:9 box...
        assert!((monitor_video_height(640.0, (1080, 1920), 540.0) - 540.0).abs() < f32::EPSILON);
        // ...but never below the 16:9 height, and never beyond its own shape.
        assert!((monitor_video_height(640.0, (1080, 1920), 100.0) - 360.0).abs() < f32::EPSILON);
        assert!((monitor_video_height(640.0, (1, 1), 5_000.0) - 640.0).abs() < f32::EPSILON);
        // Wider canvases get a shorter well; a zero shape falls back to 16:9.
        assert!((monitor_video_height(640.0, (64, 27), 900.0) - 270.0).abs() < f32::EPSILON);
        assert!((monitor_video_height(640.0, (0, 0), 900.0) - 360.0).abs() < f32::EPSILON);
    }

    // The layout values are exact: integer pixels scaled by rational factors.
    #[allow(clippy::float_cmp)]
    #[test]
    fn letterbox_fits_and_centers_every_aspect() {
        use crate::monitors::letterbox;
        let video = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), Vec2::new(320.0, 180.0));
        // 16:9 fills the well exactly.
        assert_eq!(letterbox(video, 640, 360), video);
        // 4:3 pillarboxes: full height, centered horizontally.
        let pillar = letterbox(video, 480, 360);
        assert_eq!(pillar.size(), Vec2::new(240.0, 180.0));
        assert_eq!(pillar.center(), video.center());
        assert_eq!(pillar.min.x, 50.0);
        // 9:16 portrait is a narrow centered column.
        let portrait = letterbox(video, 202, 360);
        assert!((portrait.height() - 180.0).abs() < 1e-3);
        assert!((portrait.width() - 101.0).abs() < 1e-3);
        assert_eq!(portrait.center(), video.center());
        // A wider-than-16:9 image letterboxes top and bottom.
        let wide = letterbox(video, 640, 200);
        assert_eq!(wide.width(), 320.0);
        assert!((wide.height() - 100.0).abs() < 1e-3);
        assert_eq!(wide.center(), video.center());
        // Degenerate sizes never produce NaN rectangles.
        assert_eq!(letterbox(video, 0, 360), video);
    }

    #[test]
    fn picture_visibility_requires_fresh_frames_of_the_realized_source() {
        use crate::monitors::picture_visible;
        use std::time::Duration;
        let fresh = Duration::from_millis(999);
        let stale = Duration::from_secs(1);
        let cases = [
            (MonitorFrameOrigin::Simulated, 1, Some(1), fresh, true),
            (MonitorFrameOrigin::Simulated, 1, Some(2), fresh, false),
            (MonitorFrameOrigin::Simulated, 1, None, fresh, false),
            (MonitorFrameOrigin::Simulated, 1, Some(1), stale, false),
            (MonitorFrameOrigin::Native, 1, Some(2), fresh, true),
            (MonitorFrameOrigin::Native, 1, None, fresh, true),
            (MonitorFrameOrigin::Native, 1, Some(1), stale, false),
        ];
        for (origin, frame, realized, age, expected) in cases {
            assert_eq!(
                picture_visible(origin, wire(frame), realized.map(wire), age),
                expected,
                "{origin:?} frame={frame} realized={realized:?} age={age:?}"
            );
        }
    }

    #[test]
    fn monitor_captions_state_origin_size_staleness_and_absence() {
        use crate::monitors::{Bus, PictureMode, monitor_caption};
        let caption_of = |bus, frame, native_runtime| {
            monitor_caption(Locale::ENGLISH, bus, frame, Some(wire(1)), native_runtime)
        };
        let sim = MonitorFrameOrigin::Simulated;
        let native = MonitorFrameOrigin::Native;
        #[allow(clippy::type_complexity)]
        let cases: [(
            Bus,
            Option<crate::monitors::FrameFacts>,
            bool,
            PictureMode,
            &[&str],
            &str,
        ); 9] = [
            (
                Bus::Program,
                Some(facts(sim, 1, 100)),
                false,
                PictureMode::Live,
                &["SIMULATED"],
                "SIMULATED RENDER · 640×360 encoded preview",
            ),
            (
                Bus::Preview,
                Some(facts(sim, 1, 100)),
                false,
                PictureMode::Live,
                &["SIMULATED"],
                "SIMULATED RENDER · 640×360 encoded preview",
            ),
            (
                Bus::Program,
                Some(facts(native, 9, 100)),
                true,
                PictureMode::Live,
                &[],
                "ENCODED PREVIEW 640×360 · CPU readback",
            ),
            (
                Bus::Program,
                Some(facts(sim, 1, 2_500)),
                false,
                PictureMode::Stale,
                &["SIMULATED", "STALE"],
                "STALE · last encoded frame 2.5 s old",
            ),
            (
                Bus::Program,
                Some(facts(native, 1, 1_000)),
                true,
                PictureMode::Stale,
                &["STALE"],
                "STALE · last encoded frame 1.0 s old",
            ),
            (
                Bus::Preview,
                Some(facts(sim, 2, 100)),
                false,
                PictureMode::Stale,
                &["SIMULATED", "STALE"],
                "STALE · encoded frame does not match the realized source",
            ),
            (
                Bus::Program,
                None,
                false,
                PictureMode::Hidden,
                &[],
                "NO VIDEO FEED · waiting for encoded preview",
            ),
            (
                Bus::Program,
                None,
                true,
                PictureMode::Hidden,
                &[],
                "NO VIDEO FEED · waiting for encoded preview",
            ),
            (
                Bus::Preview,
                None,
                true,
                PictureMode::Hidden,
                &[],
                "NO PREVIEW TAP · waiting for the native Preview frame",
            ),
        ];
        for (bus, frame, native_runtime, picture, badges, text) in cases {
            let caption = caption_of(bus, frame, native_runtime);
            assert_eq!(caption.picture, picture, "{bus:?} {frame:?}");
            assert_eq!(caption.badges, badges, "{bus:?} {frame:?}");
            assert_eq!(caption.text, text, "{bus:?} {frame:?}");
            assert_ne!(caption.note, "");
        }
        // A simulated frame says what it composites, and never FTB.
        let note = caption_of(Bus::Program, Some(facts(sim, 1, 0)), false).note;
        for part in ["scene layers", "overlays", "Fade to Black is not"] {
            assert!(note.contains(part), "{note}");
        }
    }

    fn run_frame(
        context: &egui::Context,
        shell: &mut StudioShell,
        state: &StudioUiState,
    ) -> egui::FullOutput {
        context.begin_pass(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1600.0, 1000.0),
            )),
            ..egui::RawInput::default()
        });
        let mut ui = egui::Ui::new(
            context.clone(),
            egui::Id::new("fm-ui-egui-monitor-test"),
            egui::UiBuilder::new()
                .layer_id(egui::LayerId::background())
                .max_rect(context.viewport_rect()),
        );
        let _intents = shell.draw(&mut ui, state);
        context.end_pass()
    }

    /// Every string painted in one frame's output.
    fn painted_text(output: &egui::FullOutput) -> Vec<String> {
        fn collect(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            collect(&clipped.shape, &mut out);
        }
        out
    }

    /// Where one exact painted string sits, if it was painted.
    fn painted_at(output: &egui::FullOutput, wanted: &str) -> Option<egui::Pos2> {
        fn find(shape: &egui::Shape, wanted: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == wanted => Some(text.pos),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| find(shape, wanted)),
                _ => None,
            }
        }
        output
            .shapes
            .iter()
            .find_map(|clipped| find(&clipped.shape, wanted))
    }

    #[test]
    fn starting_a_manual_transition_keeps_the_lower_row_and_its_keys_in_place() {
        let context = egui::Context::default();
        let idle = recording_state([false, false], false);
        let mut flying = idle.clone();
        let view = flying.view.as_mut().unwrap();
        let active = |position| {
            ManualTransitionStatus::Active(ActiveManualTransition {
                kind: ManualTransitionKind::Fade,
                from: view.switcher.desired.program,
                to: view.switcher.desired.preview,
                interval_start: ManualTransitionPosition::START,
                position,
            })
        };
        let early = active(ManualTransitionPosition::new(5).unwrap());
        let late = active(ManualTransitionPosition::new(9_500).unwrap());
        view.switcher.desired_manual_transition = early;
        view.switcher.realized_manual_transition = early;
        let mut later = flying.clone();
        let later_view = later.view.as_mut().unwrap();
        later_view.switcher.desired_manual_transition = late;
        later_view.switcher.realized_manual_transition = late;

        let mut shell = StudioShell::default();
        let mut settle = |state: &StudioUiState| {
            let _ = run_frame(&context, &mut shell, state);
            run_frame(&context, &mut shell, state)
        };
        let bank = |output: &egui::FullOutput| painted_at(output, "INPUT BANK").unwrap();
        let idle_bank = bank(&settle(&idle));
        let early_output = settle(&flying);
        assert_eq!(bank(&early_output), idle_bank, "the lower row moved");
        // The position readout keeps its width, so COMMIT does not shift
        // as the value grows.
        let commit = painted_at(&early_output, "COMMIT").unwrap();
        let late_output = settle(&later);
        assert_eq!(painted_at(&late_output, "COMMIT").unwrap(), commit);
        assert_eq!(bank(&late_output), idle_bank);
    }

    #[test]
    fn the_console_draws_in_the_chosen_language_from_the_next_frame() {
        use fm_ui_model::i18n::Language;
        let context = egui::Context::default();
        let state = recording_state([true, false], false);
        let mut shell = StudioShell::default();
        assert_eq!(shell.locale(), Locale::ENGLISH);
        let english = painted_text(&run_frame(&context, &mut shell, &state));
        for expected in ["File", "Inputs", "INPUT BANK", "CONTROL READY", "REC"] {
            assert!(
                english.iter().any(|text| text == expected),
                "missing {expected:?} in {english:?}"
            );
        }
        shell.set_locale(Locale::new(Language::Spanish));
        let spanish = painted_text(&run_frame(&context, &mut shell, &state));
        for expected in [
            "Archivo",
            "Entradas",
            "Ayuda",
            "BANCO DE ENTRADAS",
            "CONTROL LISTO",
            "DESBLOQUEADO",
        ] {
            assert!(
                spanish.iter().any(|text| text == expected),
                "missing {expected:?} in {spanish:?}"
            );
        }
        for english_only in ["File", "Help", "CONTROL READY", "UNLOCKED"] {
            assert!(
                !spanish.iter().any(|text| text == english_only),
                "{english_only:?} still painted in Spanish: {spanish:?}"
            );
        }
        // The language is presentation only: the same state yields the same
        // (empty) intents in both languages.
        assert_eq!(l10n::locale(&context).language, Language::Spanish);
    }

    #[test]
    fn monitor_textures_upload_once_per_frame_buffer_and_free_on_absence() {
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
        let now = std::time::Instant::now();
        let first = monitor_image(
            MonitorTap::Program,
            MonitorFrameOrigin::Simulated,
            wire(1),
            (64, 36),
        );
        state.monitor_images[MonitorTap::Program.index()] = Some((first.clone(), now));

        let output = run_frame(&context, &mut shell, &state);
        let program = shell
            .monitor_textures
            .texture_id(MonitorTap::Program)
            .expect("program texture uploaded");
        assert_eq!(shell.monitor_textures.texture_id(MonitorTap::Preview), None);
        let uploads = |output: &egui::FullOutput| {
            output
                .textures_delta
                .set
                .iter()
                .filter(|(id, _)| *id == program)
                .count()
        };
        assert_eq!(uploads(&output), 1);
        assert_eq!(output.textures_delta.free, Vec::<egui::TextureId>::new());

        // The same Arc (even inside a cloned state) is never re-uploaded.
        let output = run_frame(&context, &mut shell, &state.clone());
        assert_eq!(uploads(&output), 0);
        assert_eq!(
            shell.monitor_textures.texture_id(MonitorTap::Program),
            Some(program)
        );

        // Equal pixels in a new Arc are a new frame: one in-place upload.
        let mut second = first.clone();
        second.sequence = 2;
        second.rgba = first.rgba.to_vec().into();
        state.monitor_images[MonitorTap::Program.index()] = Some((second, now));
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(uploads(&output), 1);
        assert_eq!(
            shell.monitor_textures.texture_id(MonitorTap::Program),
            Some(program)
        );

        // No frame for the tap frees its texture.
        state.monitor_images[MonitorTap::Program.index()] = None;
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(shell.monitor_textures.texture_id(MonitorTap::Program), None);
        assert!(output.textures_delta.free.contains(&program));
        assert_eq!(uploads(&output), 0);

        // A malformed buffer is never uploaded.
        let mut malformed = first;
        malformed.rgba = vec![0_u8; 3].into();
        state.monitor_images[MonitorTap::Program.index()] = Some((malformed, now));
        let _output = run_frame(&context, &mut shell, &state);
        assert_eq!(shell.monitor_textures.texture_id(MonitorTap::Program), None);
    }

    #[test]
    fn monitors_draw_live_stale_and_absent_frames_without_panicking() {
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let view = recording_view([false, false]);
        let program = fm_protocol::WireInputId::from_domain(view.switcher.realized.program);
        let preview = fm_protocol::WireInputId::from_domain(view.switcher.realized.preview);
        let now = std::time::Instant::now();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready).with_view(view);
        state.monitor_images = [
            Some((
                monitor_image(
                    MonitorTap::Preview,
                    MonitorFrameOrigin::Simulated,
                    preview,
                    (48, 36),
                ),
                now.checked_sub(std::time::Duration::from_secs(3))
                    .unwrap_or(now),
            )),
            Some((
                monitor_image(
                    MonitorTap::Program,
                    MonitorFrameOrigin::Simulated,
                    program,
                    (64, 36),
                ),
                now,
            )),
        ];
        let output = run_frame(&context, &mut shell, &state);
        assert!(output.textures_delta.set.len() >= 2);
        // A frame on screen keeps the UI repainting so it can age into STALE.
        let repaint = output
            .viewport_output
            .values()
            .map(|viewport| viewport.repaint_delay)
            .min()
            .unwrap();
        assert!(repaint <= crate::monitors::MONITOR_REPAINT_INTERVAL);

        state.monitor_images[MonitorTap::Program.index()] = Some((
            monitor_image(
                MonitorTap::Program,
                MonitorFrameOrigin::Native,
                program,
                (64, 36),
            ),
            now,
        ));
        state.monitor_images[MonitorTap::Preview.index()] = None;
        let _output = run_frame(&context, &mut shell, &state);
    }

    #[test]
    fn monitor_textures_reject_stale_and_duplicate_sequences_without_uploading() {
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
        let now = std::time::Instant::now();
        let mut first = monitor_image(
            MonitorTap::Program,
            MonitorFrameOrigin::Simulated,
            wire(1),
            (16, 9),
        );
        first.sequence = 5;
        state.monitor_images[MonitorTap::Program.index()] = Some((first.clone(), now));

        let output = run_frame(&context, &mut shell, &state);
        let program = shell
            .monitor_textures
            .texture_id(MonitorTap::Program)
            .expect("program texture uploaded");
        let uploads = |output: &egui::FullOutput| {
            output
                .textures_delta
                .set
                .iter()
                .filter(|(id, _)| *id == program)
                .count()
        };
        assert_eq!(uploads(&output), 1);

        let pixels: std::sync::Arc<[u8]> = std::iter::repeat_n([1_u8, 2, 3, 255], 16 * 9)
            .flatten()
            .collect::<Vec<_>>()
            .into();
        let mut duplicate = first.clone();
        duplicate.sequence = 4;
        duplicate.rgba = std::sync::Arc::clone(&pixels);
        state.monitor_images[MonitorTap::Program.index()] = Some((duplicate, now));
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(uploads(&output), 0);
        assert_eq!(
            shell.monitor_textures.texture_id(MonitorTap::Program),
            Some(program)
        );
        let status = shell
            .monitor_textures
            .status(MonitorTap::Program, now)
            .status;
        assert_eq!(status.state, FrameState::Simulated);
        assert_eq!(status.sequence, Some(5));

        let mut duplicate = first;
        duplicate.rgba = pixels;
        state.monitor_images[MonitorTap::Program.index()] = Some((duplicate, now));
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(uploads(&output), 0);
        assert_eq!(
            shell
                .monitor_textures
                .status(MonitorTap::Program, now)
                .status
                .sequence,
            Some(5)
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one epoch, disconnect, and reconnect walk
    fn monitor_textures_invalidate_frames_on_epoch_and_disconnect() {
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let view = recording_view([false, false]);
        let now = std::time::Instant::now();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready).with_view(view);
        state.monitor_images[MonitorTap::Program.index()] = Some((
            monitor_image(
                MonitorTap::Program,
                MonitorFrameOrigin::Simulated,
                wire(1),
                (16, 9),
            ),
            now,
        ));

        let _ = run_frame(&context, &mut shell, &state);
        let first = shell
            .monitor_textures
            .texture_id(MonitorTap::Program)
            .expect("program texture uploaded");

        // A new connection epoch invalidates the lingering old picture.
        state.view.as_mut().unwrap().cursor.engine.state_epoch = 2;
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(shell.monitor_textures.texture_id(MonitorTap::Program), None);
        assert!(output.textures_delta.free.contains(&first));
        assert_eq!(
            shell
                .monitor_textures
                .status(MonitorTap::Program, now)
                .status
                .state,
            FrameState::Unavailable
        );

        // A frame in the new epoch uploads with its new sequence floor.
        let mut next = monitor_image(
            MonitorTap::Program,
            MonitorFrameOrigin::Native,
            wire(1),
            (16, 9),
        );
        next.sequence = 1;
        state.monitor_images[MonitorTap::Program.index()] = Some((next.clone(), now));
        let _ = run_frame(&context, &mut shell, &state);
        let second = shell
            .monitor_textures
            .texture_id(MonitorTap::Program)
            .expect("new epoch texture uploaded");
        assert_eq!(
            shell
                .monitor_textures
                .status(MonitorTap::Program, now)
                .status
                .state,
            FrameState::Current
        );

        // Losing the connection frees the texture; reconnecting cannot revive
        // the same lingering frame.
        state.connection_status = StudioConnectionStatus::Disconnected;
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(shell.monitor_textures.texture_id(MonitorTap::Program), None);
        assert!(output.textures_delta.free.contains(&second));
        assert_eq!(
            shell
                .monitor_textures
                .status(MonitorTap::Program, now)
                .status
                .state,
            FrameState::Disconnected
        );
        state.connection_status = StudioConnectionStatus::Ready;
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(shell.monitor_textures.texture_id(MonitorTap::Program), None);
        assert_eq!(
            output
                .textures_delta
                .set
                .iter()
                .filter(|(id, _)| *id == second)
                .count(),
            0
        );
        assert_eq!(
            shell
                .monitor_textures
                .status(MonitorTap::Program, now)
                .status
                .state,
            FrameState::Unavailable
        );

        // A fresh frame after reconnect uploads normally.
        let mut recovered = next;
        recovered.sequence = 2;
        recovered.rgba = std::iter::repeat_n([7_u8, 8, 9, 255], 16 * 9)
            .flatten()
            .collect::<Vec<_>>()
            .into();
        state.monitor_images[MonitorTap::Program.index()] = Some((recovered, now));
        let _ = run_frame(&context, &mut shell, &state);
        assert!(
            shell
                .monitor_textures
                .texture_id(MonitorTap::Program)
                .is_some()
        );
        assert_eq!(
            shell
                .monitor_textures
                .status(MonitorTap::Program, now)
                .status
                .state,
            FrameState::Current
        );
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one source-change, late frame, and recovery walk
    fn monitor_textures_invalidate_source_and_reject_late_old_source_frames() {
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let view = recording_view([false, false]);
        let now = std::time::Instant::now();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready).with_view(view);
        let mut first = monitor_image(
            MonitorTap::Program,
            MonitorFrameOrigin::Simulated,
            wire(1),
            (16, 9),
        );
        first.sequence = 1;
        state.monitor_images[MonitorTap::Program.index()] = Some((first.clone(), now));
        let _ = run_frame(&context, &mut shell, &state);
        let program = shell
            .monitor_textures
            .texture_id(MonitorTap::Program)
            .expect("program texture uploaded");

        // Program now realizes another input; the old stored frame is stale
        // but remains visible dimmed.
        state.view.as_mut().unwrap().switcher.realized.program = input(2);
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(
            shell.monitor_textures.texture_id(MonitorTap::Program),
            Some(program)
        );
        assert_eq!(
            output
                .textures_delta
                .set
                .iter()
                .filter(|(id, _)| *id == program)
                .count(),
            0
        );
        let expired = shell
            .monitor_textures
            .status(MonitorTap::Program, now)
            .status;
        assert_eq!(expired.state, FrameState::Stale);
        assert_eq!(expired.sequence, Some(1));

        // A late frame from the old source is rejected, not uploaded.
        let mut late = first.clone();
        late.sequence = 2;
        late.rgba = std::iter::repeat_n([1_u8, 2, 3, 255], 16 * 9)
            .flatten()
            .collect::<Vec<_>>()
            .into();
        state.monitor_images[MonitorTap::Program.index()] = Some((late, now));
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(
            output
                .textures_delta
                .set
                .iter()
                .filter(|(id, _)| *id == program)
                .count(),
            0
        );
        assert_eq!(
            shell
                .monitor_textures
                .status(MonitorTap::Program, now)
                .status
                .sequence,
            Some(1)
        );

        // The new source's frame replaces it and uploads in place.
        let mut current = first;
        current.input = wire(2);
        current.sequence = 2;
        current.rgba = std::iter::repeat_n([40_u8, 50, 60, 255], 16 * 9)
            .flatten()
            .collect::<Vec<_>>()
            .into();
        state.monitor_images[MonitorTap::Program.index()] = Some((current, now));
        let output = run_frame(&context, &mut shell, &state);
        assert_eq!(
            output
                .textures_delta
                .set
                .iter()
                .filter(|(id, _)| *id == program)
                .count(),
            1
        );
        assert_eq!(
            shell.monitor_textures.texture_id(MonitorTap::Program),
            Some(program)
        );
        let live = shell
            .monitor_textures
            .status(MonitorTap::Program, now)
            .status;
        assert_eq!(live.state, FrameState::Simulated);
        assert_eq!(live.sequence, Some(2));
    }

    #[test]
    fn monitor_textures_bound_pending_uploads_and_reject_oversized_frames() {
        let context = egui::Context::default();
        let mut shell = StudioShell {
            monitor_textures: crate::monitors::MonitorTextures::with_upload_budget(8),
            ..StudioShell::default()
        };
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
        let now = std::time::Instant::now();

        // 3x1 RGBA is 12 bytes, over the 8-byte budget.
        let oversized = monitor_image(
            MonitorTap::Program,
            MonitorFrameOrigin::Simulated,
            wire(1),
            (3, 1),
        );
        state.monitor_images[MonitorTap::Program.index()] = Some((oversized, now));
        let _ = run_frame(&context, &mut shell, &state);
        assert_eq!(shell.monitor_textures.texture_id(MonitorTap::Program), None);

        // Two 2x1 frames are 8 bytes each: one fits the pending budget at a
        // time; the other retries after the first upload releases it.
        let preview = monitor_image(
            MonitorTap::Preview,
            MonitorFrameOrigin::Simulated,
            wire(1),
            (2, 1),
        );
        let program = monitor_image(
            MonitorTap::Program,
            MonitorFrameOrigin::Simulated,
            wire(1),
            (2, 1),
        );
        state.monitor_images = [Some((preview, now)), Some((program, now))];
        let _ = run_frame(&context, &mut shell, &state);
        assert!(
            shell
                .monitor_textures
                .texture_id(MonitorTap::Preview)
                .is_some()
        );
        assert_eq!(shell.monitor_textures.texture_id(MonitorTap::Program), None);

        let output = run_frame(&context, &mut shell, &state);
        let program_id = shell
            .monitor_textures
            .texture_id(MonitorTap::Program)
            .expect("program upload retried after budget drained");
        assert_eq!(
            output
                .textures_delta
                .set
                .iter()
                .filter(|(id, _)| *id == program_id)
                .count(),
            1
        );
        assert!(
            shell
                .monitor_textures
                .texture_id(MonitorTap::Preview)
                .is_some()
        );
    }

    fn run_timed_frame(
        context: &egui::Context,
        shell: &mut StudioShell,
        state: &StudioUiState,
        time: f64,
        events: Vec<egui::Event>,
    ) -> Vec<StudioIntent> {
        context.begin_pass(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1600.0, 1000.0),
            )),
            time: Some(time),
            events,
            ..egui::RawInput::default()
        });
        let mut ui = egui::Ui::new(
            context.clone(),
            egui::Id::new("fm-ui-egui-timed-test"),
            egui::UiBuilder::new()
                .layer_id(egui::LayerId::background())
                .max_rect(context.viewport_rect()),
        );
        let intents = shell.draw(&mut ui, state);
        let _output = context.end_pass();
        intents
    }

    #[test]
    fn toasts_expire_by_wall_clock_time_between_frames() {
        // Studio repaints on timers (`request_repaint_after`), so egui's
        // `stable_dt` stays at its 1/60 s prediction however long the gap
        // between frames really is. Toasts and meter ballistics must age by
        // the real time between frames.
        let context = egui::Context::default();
        let mut shell = StudioShell::default();
        let mut state = StudioUiState::new(StudioConnectionStatus::Ready);
        state.notice = Some("saved".to_owned());
        let mut time = 10.0;
        for _ in 0..3 {
            run_timed_frame(&context, &mut shell, &state, time, Vec::new());
            time += 0.1;
        }
        assert_eq!(shell.toasts.iter().count(), 1);
        // Six seconds of 100 ms repaint ticks outlive the 5 s notice.
        for _ in 0..60 {
            run_timed_frame(&context, &mut shell, &state, time, Vec::new());
            time += 0.1;
        }
        assert!(shell.toasts.is_empty(), "{:?}", shell.toasts);
        // A message arriving after a long idle gap keeps its full lifetime.
        state.notice = Some("rejected".to_owned());
        run_timed_frame(&context, &mut shell, &state, time + 30.0, Vec::new());
        assert_eq!(
            shell
                .toasts
                .iter()
                .map(|toast| toast.remaining_ms)
                .collect::<Vec<_>>(),
            [crate::toasts::NOTICE_TOAST_MS]
        );
    }

    #[test]
    fn console_keys_do_not_act_behind_an_open_help_dialog() {
        // Esc closes the Help dialogs; it must not also cancel a live manual
        // transition, and switching keys must not act on the hidden console.
        let state = StudioUiState::new(StudioConnectionStatus::Ready);
        let manual = ManualTransitionAvailability {
            start: false,
            alpha_fade_start_exposed: true,
            active_controls: true,
        };
        let escape = || egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        let run = |shell: &StudioShell| {
            // A fresh context per run, so each Esc is a new press.
            let context = egui::Context::default();
            context.begin_pass(egui::RawInput {
                events: vec![escape()],
                ..Default::default()
            });
            let mut ui = egui::Ui::new(
                context.clone(),
                egui::Id::new("studio-modal-keys"),
                egui::UiBuilder::new()
                    .layer_id(egui::LayerId::background())
                    .max_rect(context.viewport_rect()),
            );
            let intents = shell.keyboard_intents(&mut ui, &state, manual);
            let remaining = context.input(|input| input.events.len());
            drop(ui);
            let _ = context.end_pass();
            (intents, remaining)
        };
        let mut shell = StudioShell::default();
        assert_eq!(
            run(&shell),
            (vec![StudioIntent::cancel_manual_transition()], 0)
        );
        shell.show_shortcuts = true;
        assert_eq!(run(&shell), (Vec::new(), 1));
        shell.show_shortcuts = false;
        shell.show_about = true;
        assert_eq!(run(&shell), (Vec::new(), 1));
    }
    /// RC-005: bound MIDI controls light the selected Preview and Program
    /// inputs, and report nothing for actions without a visible state.
    #[test]
    fn midi_feedback_lights_bound_controls() {
        let mut shell = StudioShell::default();
        let mut state = crate::hover_audit::bank_fixture();
        let trigger = MidiTrigger::new(MidiControlKind::Note, 1, 60).unwrap();
        assert!(
            shell
                .key_profiles
                .midi
                .bind(trigger, ConsoleAction::Preview(1))
        );
        let first = state.view.as_ref().unwrap().inputs[0];
        let second = state.view.as_ref().unwrap().inputs[1];
        state.view.as_mut().unwrap().switcher.desired.preview = second;
        assert_eq!(
            shell.midi_feedback(&state),
            [MidiFeedback { trigger, value: 0 }]
        );
        state.view.as_mut().unwrap().switcher.desired.preview = first;
        assert_eq!(
            shell.midi_feedback(&state),
            [MidiFeedback {
                trigger,
                value: 127
            }]
        );
        assert!(shell.key_profiles.midi.bind(trigger, ConsoleAction::Cut));
        assert!(shell.midi_feedback(&state).is_empty());
    }
    /// RC-005: a controller bound to a value maps its 0-127 range onto the
    /// monitor level and sends the matching live mixer operation.
    #[test]
    fn a_bound_midi_controller_drives_the_monitor_level() {
        let mut shell = StudioShell::default();
        let state = crate::hover_audit::bank_fixture();
        let trigger = MidiTrigger::new(MidiControlKind::Control, 1, 7).unwrap();
        assert!(
            shell
                .key_profiles
                .midi
                .bind_value(trigger, MidiValueTarget::MonitorLevel)
        );
        let intents = shell.receive_midi(
            &state,
            &[MidiInput {
                trigger,
                value: 127,
            }],
        );
        match &intents[..] {
            [
                StudioIntent::AudioMixer(fm_protocol::AudioMixerOperation::SetMonitorLevel {
                    gain_millidb,
                    ..
                }),
            ] => assert_eq!(*gain_millidb, 24_000),
            other => panic!("unexpected intents: {other:?}"),
        }
    }
    /// RC-005: a controller bound to the monitor level receives the current
    /// level as a 0-127 value, so a motor fader follows the console.
    #[test]
    fn midi_value_feedback_maps_the_monitor_level() {
        let mut shell = StudioShell::default();
        let mut state = crate::hover_audit::bank_fixture();
        let trigger = MidiTrigger::new(MidiControlKind::Control, 1, 7).unwrap();
        assert!(
            shell
                .key_profiles
                .midi
                .bind_value(trigger, MidiValueTarget::MonitorLevel)
        );
        state
            .view
            .as_mut()
            .unwrap()
            .audio_mixer
            .monitor
            .gain_millidb = 0;
        assert_eq!(
            shell.midi_feedback(&state),
            [MidiFeedback {
                trigger,
                value: 101
            }]
        );
        state
            .view
            .as_mut()
            .unwrap()
            .audio_mixer
            .monitor
            .gain_millidb = 24_000;
        assert_eq!(shell.midi_feedback(&state)[0].value, 127);
        state
            .view
            .as_mut()
            .unwrap()
            .audio_mixer
            .monitor
            .gain_millidb = -96_000;
        assert_eq!(shell.midi_feedback(&state)[0].value, 0);
    }

    #[test]
    fn midi_feedback_matches_shared_device_lamps() {
        let mut shell = StudioShell::default();
        let mut state = crate::hover_audit::bank_fixture();
        {
            let view = state.view.as_mut().unwrap();
            let first = view.inputs[0];
            let second = view.inputs[1];
            view.switcher.desired.preview = first;
            view.switcher.desired.program = second;
            view.switcher.desired_fade_to_black.target_active = true;
            view.desired_overlays[0].active = false;
            view.desired_overlays[1].active = true;
            view.audio_mixer.monitor.gain_millidb = 0;
        }
        let cases = [
            (60u16, ConsoleAction::Preview(1), 127),
            (61, ConsoleAction::Take(2), 127),
            (62, ConsoleAction::QuickPlay(1), 0),
            (63, ConsoleAction::FadeToBlack, 127),
            (64, ConsoleAction::Overlay(1), 0),
            (65, ConsoleAction::Overlay(2), 127),
            (66, ConsoleAction::ReplayPlayPause, 127),
            (67, ConsoleAction::ReplayPlayPauseB, 0),
            (68, ConsoleAction::ReplayAngle(2), 127),
            (69, ConsoleAction::ReplayAngleB(2), 0),
            (70, ConsoleAction::ReplayLive, 0),
            (71, ConsoleAction::ReplayLiveB, 127),
            (72, ConsoleAction::ReplayPlaySpeed(50), 127),
            (73, ConsoleAction::ReplayPlaySpeedB(50), 0),
        ];
        let mut expected = Vec::new();
        for (number, action, value) in cases {
            let trigger = MidiTrigger::new(MidiControlKind::Note, 1, number).unwrap();
            assert!(shell.key_profiles.midi.bind(trigger, action));
            expected.push(MidiFeedback { trigger, value });
        }
        // Actions with no visible state report nothing.
        for (number, action) in [
            (74u16, ConsoleAction::Cut),
            (75, ConsoleAction::ReplayMarkIn),
        ] {
            let trigger = MidiTrigger::new(MidiControlKind::Note, 1, number).unwrap();
            assert!(shell.key_profiles.midi.bind(trigger, action));
        }
        let motor = MidiTrigger::new(MidiControlKind::Control, 1, 7).unwrap();
        assert!(
            shell
                .key_profiles
                .midi
                .bind_value(motor, MidiValueTarget::MonitorLevel)
        );
        expected.push(MidiFeedback {
            trigger: motor,
            value: 101,
        });
        assert_eq!(shell.midi_feedback(&state), expected);
        // A view-less state reports no lamps or motor value, even with replay.
        let mut viewless = state.clone();
        viewless.view = None;
        assert!(shell.midi_feedback(&viewless).is_empty());
    }

    #[test]
    fn receive_midi_delegates_console_action_gating_and_intents() {
        let mut shell = StudioShell::default();
        shell.set_transition_duration_frames(42);
        shell.set_fade_to_black_duration_frames(84);
        let state = crate::hover_audit::bank_fixture();
        let inputs = state.view.as_ref().unwrap().inputs.clone();
        let slots = [
            (60u16, ConsoleAction::Preview(1)),
            (61, ConsoleAction::Take(2)),
            (62, ConsoleAction::QuickPlay(3)),
            (63, ConsoleAction::Cut),
            (64, ConsoleAction::Fade),
            (65, ConsoleAction::FadeToBlack),
            (66, ConsoleAction::Favorite(1)),
        ];
        let mut midi_inputs = Vec::new();
        for (number, action) in slots {
            let trigger = MidiTrigger::new(MidiControlKind::Note, 1, number).unwrap();
            assert!(shell.key_profiles.midi.bind(trigger, action));
            midi_inputs.push(MidiInput {
                trigger,
                value: 127,
            });
        }
        let mut denied_shell = shell.clone();
        let intents = shell.receive_midi(&state, &midi_inputs);
        assert_eq!(
            intents,
            vec![
                StudioIntent::select_preview(inputs[0]),
                StudioIntent::select_preview(inputs[1]),
                StudioIntent::cut(),
                StudioIntent::select_preview(inputs[2]),
                StudioIntent::fade(42),
                StudioIntent::cut(),
                StudioIntent::fade(42),
                StudioIntent::toggle_fade_to_black(84),
                StudioIntent::Transition {
                    kind: AutoTransitionKind::Fade,
                    duration_frames: 30,
                },
            ]
        );
        let stinger_slot = WireStingerSlotId::new(1).unwrap();
        let mut stinger = state.clone();
        stinger.view.as_mut().unwrap().transition_favorites[0] = TransitionFavoriteStatus {
            effect: fm_protocol::TransitionFavoriteEffect::Stinger(stinger_slot),
            duration_frames: 45,
        };
        assert_eq!(
            shell.console_action(&stinger, ConsoleAction::Favorite(1)),
            vec![StudioIntent::Stinger {
                slot: stinger_slot,
                duration_frames: 45,
            }]
        );
        let mut denied = state;
        denied.can_transition = false;
        assert_eq!(
            denied_shell.receive_midi(&denied, &midi_inputs),
            vec![StudioIntent::select_preview(inputs[0])]
        );
    }

    #[test]
    fn external_intent_delegates_manual_actions_to_the_shared_resolver() {
        let mut view = recording_view([false, false]);
        view.inputs = vec![input(1), input(2)];
        view.switcher = switcher((2, 1), (2, 1));
        let state = StudioUiState::new(StudioConnectionStatus::Ready)
            .with_view(view)
            .with_switcher_permissions(true, true);
        let effect = fm_protocol::TransitionFavoriteEffect::Mix(AutoTransitionKind::Fade);
        let start = StudioIntent::start_manual_transition(manual_kind_for(effect, 42).unwrap());
        assert_eq!(
            external_intent(
                &state,
                ExternalStudioAction::StartManualTransition(effect),
                42,
                84
            ),
            Some(start)
        );
        assert_eq!(
            external_intent(
                &state,
                ExternalStudioAction::StartManualTransition(
                    fm_protocol::TransitionFavoriteEffect::Cut
                ),
                42,
                84
            ),
            None
        );
        let position = ManualTransitionPosition::new(2_500).unwrap();
        let mut active = state.clone();
        active
            .view
            .as_mut()
            .unwrap()
            .switcher
            .desired_manual_transition = ManualTransitionStatus::Active(ActiveManualTransition {
            kind: ManualTransitionKind::Fade,
            from: input(1),
            to: input(2),
            interval_start: ManualTransitionPosition::START,
            position: ManualTransitionPosition::START,
        });
        // A controller always sends its lever position, even one already shown.
        assert_eq!(
            external_intent(
                &active,
                ExternalStudioAction::SetManualTransitionPosition(position),
                42,
                84
            ),
            Some(StudioIntent::set_manual_transition_position(position))
        );
        assert_eq!(
            external_intent(
                &active,
                ExternalStudioAction::CommitManualTransition,
                42,
                84
            ),
            Some(StudioIntent::commit_manual_transition())
        );
        assert_eq!(
            external_intent(
                &active,
                ExternalStudioAction::CancelManualTransition,
                42,
                84
            ),
            Some(StudioIntent::cancel_manual_transition())
        );
        assert_eq!(
            external_intent(&state, ExternalStudioAction::CommitManualTransition, 42, 84),
            None
        );
    }
}
