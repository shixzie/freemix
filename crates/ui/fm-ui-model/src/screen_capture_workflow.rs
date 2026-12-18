//! Screen and window capture form drafts, validation, and tile presentation
//! (IN-011).
//!
//! The Add-input capture form picks a screen or follows an application
//! window, configures crop/pointer/fps/stall/audio, and validates with the
//! server's rules. The tile badge, audio badge, and tooltip derive from the
//! replicated config and status. The pure draft state, field problems, labels,
//! and localized presentation live here so any shell can render identical
//! controls and diagnostics.

use crate::i18n::{Arg, Locale, Msg};
use crate::network_stream_workflow::{FieldProblem, StreamBadgeTone};
use fm_protocol::{
    ScreenCaptureAudio, ScreenCaptureAudioState, ScreenCaptureConfig, ScreenCaptureEntry,
    ScreenCaptureError, ScreenCaptureInventory, ScreenCaptureState, ScreenCaptureStatus,
    ScreenCaptureTarget, ScreenInfo, TitleMatch, WindowInfo, WindowRule,
};

/// The capture form of the Add input dialog: the configuration it adds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ScreenCaptureDraft {
    pub config: ScreenCaptureConfig,
}

/// The form field a problem belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScreenCaptureField {
    Target,
    Title,
    Crop,
    Fps,
    Audio,
}

impl ScreenCaptureField {
    /// The field's label, as the form shows it.
    #[must_use]
    pub const fn label(self) -> Msg {
        match self {
            Self::Target => Msg::ScTarget,
            Self::Title => Msg::ScTitle,
            Self::Crop => Msg::ScCrop,
            Self::Fps => Msg::ScFps,
            Self::Audio => Msg::ScAudio,
        }
    }
}

impl ScreenCaptureDraft {
    /// Captures `screen`. A screen has no application, so application audio
    /// falls back to system audio.
    pub fn choose_screen(&mut self, screen: &ScreenInfo) {
        self.config.target = ScreenCaptureTarget::Screen {
            index: screen.index,
        };
        if self.config.audio == ScreenCaptureAudio::Application {
            self.config.audio = ScreenCaptureAudio::System;
        }
    }

    /// Follows `window` by its application and title (keeping how the title
    /// is matched) and by its id while it lives.
    pub fn choose_window(&mut self, window: &WindowInfo) {
        let title_match = match &self.config.target {
            ScreenCaptureTarget::Window(rule) => rule.title_match,
            ScreenCaptureTarget::Screen { .. } => TitleMatch::Exact,
        };
        self.config.target = ScreenCaptureTarget::Window(WindowRule {
            app: window.app.clone(),
            title: window.title.clone(),
            title_match: if window.title.is_empty() && title_match != TitleMatch::Any {
                TitleMatch::Any
            } else {
                title_match
            },
            window_id: Some(window.id),
        });
    }

    /// The window rule, when a window is captured by its rule (not picked
    /// on the server's desktop).
    pub fn rule_mut(&mut self) -> Option<&mut WindowRule> {
        match &mut self.config.target {
            ScreenCaptureTarget::Window(rule) if !rule.is_picked() => Some(rule),
            ScreenCaptureTarget::Window(_) | ScreenCaptureTarget::Screen { .. } => None,
        }
    }

    /// Asks the server's desktop for a screen (`window` false) or a window
    /// when the capture starts.
    pub fn pick_on_server(&mut self, window: bool) {
        self.config.target = if window {
            ScreenCaptureTarget::Window(WindowRule::picked())
        } else {
            ScreenCaptureTarget::Screen { index: 0 }
        };
    }

    /// Whether the server's desktop picks a window.
    #[must_use]
    pub fn picks_window(&self) -> bool {
        matches!(&self.config.target, ScreenCaptureTarget::Window(_))
    }

    /// Whether `screen` is the one captured.
    #[must_use]
    pub fn is_screen(&self, screen: &ScreenInfo) -> bool {
        self.config.target
            == ScreenCaptureTarget::Screen {
                index: screen.index,
            }
    }

    /// Whether `window` is the one followed: its id while the rule holds
    /// it, else the rule matches it.
    #[must_use]
    pub fn is_window(&self, window: &WindowInfo, inventory: &ScreenCaptureInventory) -> bool {
        match &self.config.target {
            ScreenCaptureTarget::Window(rule) => inventory
                .resolve_window(rule)
                .is_some_and(|followed| followed.id == window.id),
            ScreenCaptureTarget::Screen { .. } => false,
        }
    }

    /// The configuration the daemon would accept, or why not (an English
    /// catalog reason).
    ///
    /// # Errors
    ///
    /// Returns the English catalog reason when the form is not valid.
    pub fn config(&self) -> Result<ScreenCaptureConfig, &'static str> {
        self.checked().map_err(|problem| problem.reason)
    }

    /// The configuration, or the field to fix and why.
    ///
    /// # Errors
    ///
    /// Returns the field and English catalog reason of the first invalid
    /// value.
    pub fn checked(&self) -> Result<ScreenCaptureConfig, FieldProblem<ScreenCaptureField>> {
        if let ScreenCaptureTarget::Window(rule) = &self.config.target
            && rule.title_match != TitleMatch::Any
            && rule.title.is_empty()
        {
            return Err(FieldProblem::prompt(
                ScreenCaptureField::Title,
                Msg::ScReasonTitle.en(),
            ));
        }
        self.config.validate().map_err(|error| match error {
            ScreenCaptureError::InvalidScreen => {
                FieldProblem::error(ScreenCaptureField::Target, Msg::ScReasonRule.en())
            }
            ScreenCaptureError::InvalidWindowRule => {
                FieldProblem::error(ScreenCaptureField::Title, Msg::ScReasonRule.en())
            }
            ScreenCaptureError::InvalidCrop => {
                FieldProblem::error(ScreenCaptureField::Crop, Msg::ScReasonCrop.en())
            }
            ScreenCaptureError::InvalidFps => {
                FieldProblem::error(ScreenCaptureField::Fps, Msg::ScReasonFps.en())
            }
            ScreenCaptureError::InvalidAudio => {
                FieldProblem::error(ScreenCaptureField::Audio, Msg::ScReasonAudio.en())
            }
        })?;
        Ok(self.config.clone())
    }

    /// A free input name for the picked target: the window's application,
    /// numbered when taken; `None` for a screen.
    #[must_use]
    pub fn suggested_name(&self, taken: &[&str]) -> Option<String> {
        let ScreenCaptureTarget::Window(rule) = &self.config.target else {
            return None;
        };
        let base = rule.app.trim();
        if base.is_empty() {
            return None;
        }
        (1..100_u32)
            .map(|number| {
                if number == 1 {
                    base.to_owned()
                } else {
                    format!("{base} {number}")
                }
            })
            .find(|name| !taken.iter().any(|taken| taken.eq_ignore_ascii_case(name)))
    }
}

/// `1920x1080` for a screen or frame size.
#[must_use]
pub fn size(width: u32, height: u32) -> String {
    format!("{width}x{height}")
}

/// A listed screen as the picker names it.
#[must_use]
pub fn screen_label(l: Locale, screen: &ScreenInfo) -> String {
    let mut label = l.format(
        Msg::ScScreenOption,
        &[
            ("number", Arg::from(u64::from(screen.index) + 1)),
            ("name", Arg::Str(&screen.name)),
            ("size", Arg::Str(&size(screen.width, screen.height))),
        ],
    );
    if screen.primary {
        label.push_str(" · ");
        label.push_str(l.text(Msg::ScScreenPrimary));
    }
    label
}

/// A listed window as the picker names it: its application and title.
#[must_use]
pub fn window_label(l: Locale, window: &WindowInfo) -> String {
    if window.title.is_empty() {
        l.format(Msg::ScWindowUntitled, &[("app", Arg::Str(&window.app))])
    } else {
        l.format(
            Msg::ScWindowOption,
            &[
                ("app", Arg::Str(&window.app)),
                ("title", Arg::Str(&window.title)),
            ],
        )
    }
}

/// What a configuration captures, in words.
#[must_use]
pub fn target_text(l: Locale, config: &ScreenCaptureConfig) -> String {
    match &config.target {
        ScreenCaptureTarget::Screen { index } => l.format(
            Msg::ScTargetScreen,
            &[("number", Arg::from(u64::from(*index) + 1))],
        ),
        ScreenCaptureTarget::Window(rule) if rule.is_picked() => {
            l.text(Msg::ScTargetPickedWindow).to_owned()
        }
        ScreenCaptureTarget::Window(rule) => {
            let app = if rule.app.is_empty() {
                "?"
            } else {
                rule.app.as_str()
            };
            let args = [("app", Arg::Str(app)), ("title", Arg::Str(&rule.title))];
            match rule.title_match {
                TitleMatch::Exact => l.format(Msg::ScTargetWindow, &args),
                TitleMatch::Contains => l.format(Msg::ScTargetContains, &args),
                TitleMatch::Any => l.format(Msg::ScTargetAny, &args[..1]),
            }
        }
    }
}

/// The line over the picker: the listing state, and whether it reads as a
/// problem (amber).
#[must_use]
pub fn list_line(l: Locale, inventory: Option<&ScreenCaptureInventory>) -> (String, bool) {
    let Some(inventory) = inventory else {
        return (l.text(Msg::ScListUnknown).to_owned(), false);
    };
    if !inventory.supported {
        let reason = inventory.error.as_deref().unwrap_or_default();
        return (
            l.format(Msg::ScListUnsupported, &[("reason", Arg::Str(reason))]),
            true,
        );
    }
    if let Some(error) = &inventory.error {
        return (
            l.format(Msg::ScListError, &[("error", Arg::Str(error))]),
            true,
        );
    }
    let screens = l.format(
        Msg::ScListScreens,
        &[("count", Arg::from(inventory.screens.len() as u64))],
    );
    let windows = l.format(
        Msg::ScListWindows,
        &[("count", Arg::from(inventory.windows.len() as u64))],
    );
    (
        l.format(
            Msg::ScListCount,
            &[
                ("screens", Arg::Str(&screens)),
                ("windows", Arg::Str(&windows)),
                ("backend", Arg::Str(&inventory.backend)),
            ],
        ),
        inventory.screens.is_empty() && inventory.windows.is_empty(),
    )
}

/// Whether the configured target is in the listing.
#[must_use]
pub fn listed(draft: &ScreenCaptureDraft, inventory: &ScreenCaptureInventory) -> bool {
    match &draft.config.target {
        ScreenCaptureTarget::Screen { index } => inventory.screen(*index).is_some(),
        ScreenCaptureTarget::Window(rule) => inventory.resolve_window(rule).is_some(),
    }
}

/// What the form asks of its caller.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FormOutcome {
    /// The operator asked for the target list again.
    pub rescan: bool,
    /// The operator picked this window.
    pub picked: Option<WindowInfo>,
}

/// The tooltip line of a screen capture input's audio, or `None` while
/// its audio is off.
#[must_use]
pub fn audio_line(
    l: Locale,
    audio: ScreenCaptureAudio,
    status: &ScreenCaptureStatus,
) -> Option<String> {
    let source = l.text(match audio {
        ScreenCaptureAudio::Application => Msg::ScAudioApp,
        ScreenCaptureAudio::None | ScreenCaptureAudio::System => Msg::ScAudioSystem,
    });
    let reason = status
        .audio_error
        .as_deref()
        .unwrap_or_else(|| l.text(Msg::ScAudioNoReason));
    let args = [("source", Arg::Str(source)), ("reason", Arg::Str(reason))];
    let line = match status.audio {
        ScreenCaptureAudioState::Off => return None,
        ScreenCaptureAudioState::Opening => l.format(Msg::ScAudioLineOpening, &args[..1]),
        ScreenCaptureAudioState::Live => l.format(Msg::ScAudioLineLive, &args[..1]),
        ScreenCaptureAudioState::NoStream => l.format(Msg::ScAudioLineNoStream, &args[..1]),
        ScreenCaptureAudioState::Unsupported => l.format(Msg::ScAudioLineUnsupported, &args),
        ScreenCaptureAudioState::Failed => l.format(Msg::ScAudioLineFailed, &args),
    };
    Some(line)
}

/// The audio state badge of a screen capture input (its text, tone, and
/// hover help: the state's line with its reason, then what the state
/// means), or `None` while its audio is off.
#[must_use]
pub fn audio_badge(
    l: Locale,
    audio: ScreenCaptureAudio,
    status: &ScreenCaptureStatus,
) -> Option<(String, StreamBadgeTone, String)> {
    let line = audio_line(l, audio, status)?;
    let (text, tone, meaning) = match status.audio {
        ScreenCaptureAudioState::Off => return None,
        ScreenCaptureAudioState::Opening => (
            Msg::ScAudioBadgeOpening,
            StreamBadgeTone::Muted,
            Msg::ScAudioBadgeOpeningHover,
        ),
        ScreenCaptureAudioState::Live => (
            Msg::ScAudioBadgeLive,
            StreamBadgeTone::Live,
            Msg::ScAudioBadgeLiveHover,
        ),
        ScreenCaptureAudioState::NoStream => (
            Msg::ScAudioBadgeNoStream,
            StreamBadgeTone::Pending,
            Msg::ScAudioBadgeNoStreamHover,
        ),
        ScreenCaptureAudioState::Unsupported => (
            Msg::ScAudioBadgeUnsupported,
            StreamBadgeTone::Fault,
            Msg::ScAudioBadgeUnsupportedHover,
        ),
        ScreenCaptureAudioState::Failed => (
            Msg::ScAudioBadgeFailed,
            StreamBadgeTone::Fault,
            Msg::ScAudioBadgeFailedHover,
        ),
    };
    Some((
        l.text(text).to_owned(),
        tone,
        format!("{line}\n{}", l.text(meaning)),
    ))
}

/// Whether `entry` shows an audio state badge (its audio is not off).
#[must_use]
pub fn shows_audio_badge(entry: &ScreenCaptureEntry) -> bool {
    entry.status.audio != ScreenCaptureAudioState::Off
}

/// The tile badge for a screen capture status: its text and tone, or
/// `None` while nothing captures (idle).
#[must_use]
pub fn screen_capture_badge(
    l: Locale,
    status: &ScreenCaptureStatus,
) -> Option<(String, StreamBadgeTone)> {
    Some(match status.state {
        ScreenCaptureState::Idle => return None,
        ScreenCaptureState::Opening => (
            l.text(Msg::SaBadgeOpening).to_owned(),
            StreamBadgeTone::Muted,
        ),
        ScreenCaptureState::AwaitingSelection => (
            l.text(Msg::ScBadgePick).to_owned(),
            StreamBadgeTone::Pending,
        ),
        ScreenCaptureState::Live => (l.text(Msg::Live).to_owned(), StreamBadgeTone::Live),
        ScreenCaptureState::TargetGone => (
            l.text(Msg::ScBadgeGone).to_owned(),
            StreamBadgeTone::Pending,
        ),
        ScreenCaptureState::Reopening { attempt, .. } => (
            l.format(
                Msg::SaBadgeReopening,
                &[("attempt", Arg::from(u64::from(attempt)))],
            ),
            StreamBadgeTone::Pending,
        ),
        ScreenCaptureState::Denied => (
            l.text(Msg::ScBadgeDenied).to_owned(),
            StreamBadgeTone::Fault,
        ),
        ScreenCaptureState::Unsupported => (
            l.text(Msg::ScBadgeUnsupported).to_owned(),
            StreamBadgeTone::Fault,
        ),
        ScreenCaptureState::Failed => (l.text(Msg::ConnFailed).to_owned(), StreamBadgeTone::Fault),
    })
}

/// The tile tooltip line for a screen capture input: the target, the
/// state, the captured size, the reopens, and the last error.
#[must_use]
pub fn screen_capture_details(l: Locale, entry: &ScreenCaptureEntry) -> String {
    let status = &entry.status;
    let state = screen_capture_badge(l, status)
        .map_or_else(|| l.text(Msg::NsBadgeIdle).to_owned(), |(text, _)| text);
    let mut lines = vec![l.format(
        Msg::ScDetail,
        &[
            ("target", Arg::Str(&target_text(l, &entry.config))),
            ("state", Arg::Str(&state)),
        ],
    )];
    if status.width > 0 && status.height > 0 {
        lines.push(l.format(
            Msg::ScDetailSize,
            &[("size", Arg::Str(&size(status.width, status.height)))],
        ));
    }
    if status.reopens > 0 {
        lines.push(l.format(
            Msg::SaDetailReopens,
            &[("count", Arg::from(u64::from(status.reopens)))],
        ));
    }
    if status.state == ScreenCaptureState::AwaitingSelection {
        lines.push(l.text(Msg::ScDetailPick).to_owned());
    }
    if let ScreenCaptureState::Reopening { next_in_ms, .. } = status.state {
        lines.push(l.format(
            Msg::NsDetailNextAttempt,
            &[("seconds", Arg::from(u64::from(next_in_ms.div_ceil(1_000))))],
        ));
    }
    if let Some(error) = &status.last_error {
        lines.push(l.format(Msg::CardLastError, &[("error", Arg::Str(error))]));
    }
    lines.extend(audio_line(l, entry.config.audio, status));
    lines.join(" · ")
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;
    use fm_protocol::{MAX_SCREEN_CAPTURE_CROP, WireInputId};

    use super::*;
    use crate::i18n::Language;

    fn window(id: u64, app: &str, title: &str) -> WindowInfo {
        WindowInfo {
            id,
            app: app.into(),
            title: title.into(),
            pid: None,
            x: 0,
            y: 0,
            width: 1_280,
            height: 720,
        }
    }

    fn inventory() -> ScreenCaptureInventory {
        ScreenCaptureInventory {
            supported: true,
            backend: "x11".into(),
            screens: vec![ScreenInfo {
                index: 0,
                name: "DP-1".into(),
                x: 0,
                y: 0,
                width: 1_920,
                height: 1_080,
                primary: true,
            }],
            windows: vec![
                window(7, "Keynote", "Quarterly deck"),
                window(9, "Firefox", ""),
            ],
            error: None,
        }
    }

    #[test]
    fn the_form_follows_a_picked_window_and_validates_like_the_daemon() {
        let inventory = inventory();
        let mut draft = ScreenCaptureDraft::default();
        assert_eq!(
            draft.config(),
            Ok(ScreenCaptureConfig::new(ScreenCaptureTarget::Screen {
                index: 0
            }))
        );
        assert!(draft.is_screen(&inventory.screens[0]));
        assert_eq!(draft.suggested_name(&[]), None);
        draft.choose_window(&inventory.windows[0]);
        assert!(draft.is_window(&inventory.windows[0], &inventory));
        assert!(!draft.is_window(&inventory.windows[1], &inventory));
        assert_eq!(
            draft.config().unwrap().target,
            ScreenCaptureTarget::Window(WindowRule::exact("Keynote", "Quarterly deck", Some(7)))
        );
        assert_eq!(
            draft.suggested_name(&["keynote"]).as_deref(),
            Some("Keynote 2")
        );
        let rule = draft.rule_mut().unwrap();
        rule.title_match = TitleMatch::Contains;
        rule.title.clear();
        let problem = draft.checked().unwrap_err();
        assert!(problem.prompt);
        assert_eq!(problem.field, ScreenCaptureField::Title);
        draft.rule_mut().unwrap().title = " padded".into();
        let problem = draft.checked().unwrap_err();
        assert!(!problem.prompt);
        assert_eq!(problem.reason, Msg::ScReasonRule.en());
        draft.choose_window(&inventory.windows[1]);
        assert_eq!(
            draft.config().unwrap().target,
            ScreenCaptureTarget::Window(WindowRule {
                app: "Firefox".into(),
                title: String::new(),
                title_match: TitleMatch::Any,
                window_id: Some(9),
            })
        );
        draft.config.crop.left = MAX_SCREEN_CAPTURE_CROP + 1;
        assert_eq!(draft.checked().unwrap_err().field, ScreenCaptureField::Crop);
        draft.config.crop.left = 0;
        draft.config.fps = 0;
        assert_eq!(draft.checked().unwrap_err().field, ScreenCaptureField::Fps);
        draft.config.fps = 30;
        draft.config.audio = ScreenCaptureAudio::Application;
        assert_eq!(
            draft.config().unwrap().audio,
            ScreenCaptureAudio::Application
        );
        draft.choose_screen(&inventory.screens[0]);
        assert!(draft.rule_mut().is_none());
        assert_eq!(draft.config.audio, ScreenCaptureAudio::System);
        draft.config.audio = ScreenCaptureAudio::Application;
        let problem = draft.checked().unwrap_err();
        assert_eq!(problem.field, ScreenCaptureField::Audio);
        assert_eq!(problem.reason, Msg::ScReasonAudio.en());
    }

    #[test]
    fn labels_and_the_list_line_read_the_server_listing() {
        let l = Locale::new(Language::English);
        let inventory = inventory();
        assert_eq!(
            screen_label(l, &inventory.screens[0]),
            "Screen 1 · DP-1 · 1920x1080 · main screen"
        );
        assert_eq!(
            window_label(l, &inventory.windows[0]),
            "Keynote · Quarterly deck"
        );
        assert_eq!(window_label(l, &inventory.windows[1]), "Firefox (no title)");
        assert_eq!(
            list_line(l, Some(&inventory)),
            (
                "The server lists 1 screen and 2 windows (x11)".to_owned(),
                false
            )
        );
        assert_eq!(
            list_line(l, None),
            (l.text(Msg::ScListUnknown).to_owned(), false)
        );
        let (line, problem) = list_line(
            l,
            Some(&ScreenCaptureInventory::unsupported("Wayland session")),
        );
        assert!(problem);
        assert!(line.ends_with("Wayland session"), "{line}");
        let es = Locale::new(Language::Spanish);
        assert_ne!(
            screen_label(es, &inventory.screens[0]),
            screen_label(l, &inventory.screens[0])
        );
    }

    #[test]
    fn badges_and_details_follow_the_status() {
        let l = Locale::new(Language::English);
        assert_eq!(
            screen_capture_badge(l, &ScreenCaptureStatus::default()),
            None
        );
        let entry = ScreenCaptureEntry {
            input: WireInputId::new(NonZeroU128::new(5).unwrap()),
            config: ScreenCaptureConfig::new(ScreenCaptureTarget::Window(WindowRule::exact(
                "Keynote", "Deck", None,
            ))),
            status: ScreenCaptureStatus {
                state: ScreenCaptureState::TargetGone,
                reopens: 2,
                width: 0,
                height: 0,
                window_id: None,
                last_error: Some("no Keynote window titled \"Deck\" is open".into()),
                ..ScreenCaptureStatus::default()
            },
        };
        assert_eq!(
            screen_capture_badge(l, &entry.status).map(|(text, _)| text),
            Some("TARGET GONE".to_owned())
        );
        let details = screen_capture_details(l, &entry);
        assert!(
            details.starts_with("Screen capture of the Keynote window \"Deck\": TARGET GONE"),
            "{details}"
        );
        assert!(details.contains("reopened 2 times"), "{details}");
        let mut live = entry;
        live.status = ScreenCaptureStatus {
            state: ScreenCaptureState::Live,
            width: 1_280,
            height: 720,
            ..ScreenCaptureStatus::default()
        };
        assert!(screen_capture_details(l, &live).contains("capturing 1280x720"));
        assert!(!screen_capture_details(l, &live).contains("audio"));
    }

    #[test]
    fn audio_states_read_clearly_in_both_languages() {
        let l = Locale::new(Language::English);
        let es = Locale::new(Language::Spanish);
        let status = |audio, error: Option<&str>| ScreenCaptureStatus {
            state: ScreenCaptureState::Live,
            audio,
            audio_error: error.map(str::to_owned),
            ..ScreenCaptureStatus::default()
        };
        let app = ScreenCaptureAudio::Application;
        assert_eq!(
            audio_line(l, app, &status(ScreenCaptureAudioState::Off, None)),
            None
        );
        assert_eq!(
            audio_line(l, app, &status(ScreenCaptureAudioState::Live, None)).as_deref(),
            Some("Application audio: live")
        );
        assert_eq!(
            audio_line(
                l,
                ScreenCaptureAudio::System,
                &status(ScreenCaptureAudioState::Opening, None)
            )
            .as_deref(),
            Some("System audio: starting")
        );
        let waiting = audio_line(l, app, &status(ScreenCaptureAudioState::NoStream, None)).unwrap();
        assert!(waiting.contains("no audio stream yet"), "{waiting}");
        let unsupported = audio_line(
            l,
            app,
            &status(
                ScreenCaptureAudioState::Unsupported,
                Some("per-application audio needs Windows 10 2004 or later"),
            ),
        )
        .unwrap();
        assert_eq!(
            unsupported,
            "Application audio unsupported here: per-application audio needs Windows 10 2004 or later"
        );
        let failed = audio_line(l, app, &status(ScreenCaptureAudioState::Failed, None)).unwrap();
        assert_eq!(failed, "Application audio failed: no reason given");
        let spanish =
            audio_line(es, app, &status(ScreenCaptureAudioState::NoStream, None)).unwrap();
        assert_ne!(spanish, waiting);
        let (text, tone, hover) = audio_badge(
            l,
            app,
            &status(
                ScreenCaptureAudioState::Unsupported,
                Some("per-application audio needs Windows 10 2004 or later"),
            ),
        )
        .unwrap();
        assert_eq!(text, "AUDIO UNSUPPORTED");
        assert_eq!(tone, StreamBadgeTone::Fault);
        assert!(hover.contains("per-application audio needs Windows 10 2004 or later"));
    }
}
