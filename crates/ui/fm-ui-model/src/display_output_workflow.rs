//! Pure display-output workflow state and presentation helpers (OR-011).
//!
//! The console's Fullscreen outputs dialog edits one draft per display-output
//! slot and settles applied changes against server answers and replicated
//! state. This module owns that state machine plus the dashboard display
//! selector, mode formatting, and slot-status wording so any shell can render
//! identical controls and states without a UI toolkit.

use fm_protocol::{
    DisplayInventory, DisplayInventoryEntry, DisplayMode, DisplayOutputConfig, DisplayOutputSlot,
    DisplayOutputSource, DisplaySelector, HdrCapability, HdrState, WaitReason,
    WireDisplayOutputState,
};
use fm_types::OutputScaling;

use crate::ClientView;
use crate::health_presentation::HealthTone;
use crate::i18n::{Arg, Locale, Msg};
use crate::switching::StudioConnectionStatus;

/// Number of independently controlled display-output slots.
pub const DISPLAY_OUTPUT_SLOTS: usize = fm_protocol::MAX_DISPLAY_OUTPUTS;

/// The server's answer to this session's latest set or clear of one slot,
/// kept by the host per slot until another answer for that slot arrives.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DisplayOutputAnswer {
    pub command_id: String,
    pub slot: DisplayOutputSlot,
    /// The revision the accepted change lands at, or why it was refused.
    pub outcome: Result<u64, String>,
}

/// One slot's unsaved edit.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlotDraft {
    /// The edited configuration.
    pub config: DisplayOutputConfig,
    /// The live configuration the edit started from (`None`: unconfigured).
    pub base: Option<DisplayOutputConfig>,
}

/// A change this dialog sent for one slot and has not seen settle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Awaiting {
    /// Sent; the server has not answered.
    Set(DisplayOutputConfig),
    /// Accepted at a revision the replicated view has not reached yet.
    Landing {
        config: DisplayOutputConfig,
        revision: u64,
    },
    /// A clear was sent.
    Clear,
}

/// The dialog's open state and per-slot drafts.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct DisplayOutputsDialog {
    /// Whether the dialog is open.
    pub open: bool,
    /// Unsaved edits per slot; `None` follows the replicated configuration.
    pub drafts: [Option<SlotDraft>; DISPLAY_OUTPUT_SLOTS],
    /// The change sent per slot and not settled yet.
    pub awaiting: [Option<Awaiting>; DISPLAY_OUTPUT_SLOTS],
    /// Why the server refused the latest change per slot.
    pub refusals: [Option<String>; DISPLAY_OUTPUT_SLOTS],
    /// The command id of the latest answer handled per slot.
    seen_answers: [Option<String>; DISPLAY_OUTPUT_SLOTS],
}

impl DisplayOutputsDialog {
    /// Settles sent changes against the server's answers and the replicated
    /// slots; run every frame, open or not. `revision` is the replicated
    /// view's, and `live` each slot's configuration.
    pub fn settle(
        &mut self,
        revision: Option<u64>,
        live: [Option<&DisplayOutputConfig>; DISPLAY_OUTPUT_SLOTS],
        answers: &[Option<DisplayOutputAnswer>; DISPLAY_OUTPUT_SLOTS],
    ) {
        for index in 0..DISPLAY_OUTPUT_SLOTS {
            if let Some(answer) = &answers[index]
                && self.seen_answers[index].as_ref() != Some(&answer.command_id)
            {
                self.seen_answers[index] = Some(answer.command_id.clone());
                match (&answer.outcome, self.awaiting[index].take()) {
                    (Err(reason), Some(_)) => self.refusals[index] = Some(reason.clone()),
                    (Ok(revision), Some(Awaiting::Set(config))) => {
                        self.awaiting[index] = Some(Awaiting::Landing {
                            config,
                            revision: *revision,
                        });
                    }
                    (_, awaiting) => self.awaiting[index] = awaiting,
                }
            }
            let landed = match &self.awaiting[index] {
                // The change is on screen (its echo may beat the answer).
                Some(Awaiting::Set(config) | Awaiting::Landing { config, .. })
                    if live[index] == Some(config) =>
                {
                    Some(config.clone())
                }
                // Accepted and replicated, though something newer may have
                // replaced it since.
                Some(Awaiting::Landing {
                    config,
                    revision: at,
                }) if revision.is_some_and(|revision| revision >= *at) => Some(config.clone()),
                Some(Awaiting::Clear) if live[index].is_none() => {
                    self.awaiting[index] = None;
                    None
                }
                _ => None,
            };
            if let Some(config) = landed {
                self.awaiting[index] = None;
                // The applied draft is done; later edits build on it.
                match &mut self.drafts[index] {
                    Some(draft) if draft.config == config => self.drafts[index] = None,
                    Some(draft) => draft.base = Some(config),
                    None => {}
                }
            }
            // A draft equal to the live configuration is no draft.
            if self.awaiting[index].is_none()
                && self.drafts[index]
                    .as_ref()
                    .is_some_and(|draft| Some(&draft.config) == live[index])
            {
                self.drafts[index] = None;
            }
        }
    }

    /// Records an edit of `slot`; a new draft starts from `live`.
    pub fn edit(
        &mut self,
        slot: DisplayOutputSlot,
        live: Option<&DisplayOutputConfig>,
        config: DisplayOutputConfig,
    ) {
        match &mut self.drafts[slot.index()] {
            Some(draft) => draft.config = config,
            draft @ None => {
                *draft = Some(SlotDraft {
                    config,
                    base: live.cloned(),
                });
            }
        }
    }

    /// Whether `slot` changed elsewhere since its draft started.
    #[must_use]
    pub fn changed_elsewhere(
        &self,
        slot: DisplayOutputSlot,
        live: Option<&DisplayOutputConfig>,
    ) -> bool {
        self.awaiting[slot.index()].is_none()
            && self.drafts[slot.index()]
                .as_ref()
                .is_some_and(|draft| draft.base.as_ref() != live)
    }

    /// Whether a change to `slot` was sent and has not settled.
    #[must_use]
    pub const fn applying(&self, slot: DisplayOutputSlot) -> bool {
        self.awaiting[slot.index()].is_some()
    }

    /// Attempts to apply `slot`'s draft, mapping it to a caller-owned value
    /// only while the slot is not already applying and the live slot still
    /// equals the draft's base, unless `overwrite` rebases the draft onto
    /// the live slot first. Marks the slot as applying on success.
    #[must_use]
    pub fn apply_with<T>(
        &mut self,
        slot: DisplayOutputSlot,
        live: Option<&DisplayOutputConfig>,
        overwrite: bool,
        mut map: impl FnMut(&DisplayOutputConfig) -> Option<T>,
    ) -> Option<T> {
        if self.applying(slot) || (!overwrite && self.changed_elsewhere(slot, live)) {
            return None;
        }
        let (resolved, config) = {
            let draft = self.drafts[slot.index()].as_mut()?;
            let resolved = map(&draft.config)?;
            draft.base = live.cloned();
            let config = draft.config.clone();
            (resolved, config)
        };
        self.awaiting[slot.index()] = Some(Awaiting::Set(config));
        self.refusals[slot.index()] = None;
        Some(resolved)
    }

    /// Attempts to clear `slot`, discarding its draft, mapping the request to
    /// a caller-owned value only when clearing is allowed; marks the slot as
    /// applying on success.
    #[must_use]
    pub fn clear_with<T>(
        &mut self,
        slot: DisplayOutputSlot,
        mut map: impl FnMut() -> Option<T>,
    ) -> Option<T> {
        let resolved = map()?;
        self.drafts[slot.index()] = None;
        self.awaiting[slot.index()] = Some(Awaiting::Clear);
        self.refusals[slot.index()] = None;
        Some(resolved)
    }

    /// Discards the draft of `slot` and forgets any change in flight, so
    /// the slot follows the live configuration again.
    pub fn discard(&mut self, slot: DisplayOutputSlot) {
        self.drafts[slot.index()] = None;
        self.awaiting[slot.index()] = None;
        self.refusals[slot.index()] = None;
    }
}

/// The inventory display `selector` resolves to, the way the presenter
/// resolves it: by id, by a unique name, or by desktop index.
#[must_use]
pub fn resolve_display<'a>(
    inventory: Option<&'a DisplayInventory>,
    selector: &DisplaySelector,
) -> Option<&'a DisplayInventoryEntry> {
    let displays = &inventory?.displays;
    let by_name = |name: &str| {
        let mut named = displays.iter().filter(|display| display.name == name);
        let first = named.next()?;
        named.next().is_none().then_some(first)
    };
    match selector {
        DisplaySelector::Id(id) => displays.iter().find(|display| &display.id == id),
        DisplaySelector::IdOrName { id, name } => displays
            .iter()
            .find(|display| &display.id == id)
            .or_else(|| by_name(name)),
        DisplaySelector::Name(name) => by_name(name),
        DisplaySelector::Index(index) => displays.get(*index),
    }
}

/// The display's HDR capability in words.
#[must_use]
pub const fn hdr_capability_text(capability: HdrCapability) -> Msg {
    match capability {
        HdrCapability::Hdr => Msg::HdrCapHdr,
        HdrCapability::Sdr => Msg::HdrCapSdr,
        HdrCapability::Unknown => Msg::HdrCapUnknown,
    }
}

/// The active output's HDR state in words.
#[must_use]
pub const fn hdr_state_text(state: HdrState) -> Msg {
    match state {
        HdrState::Sdr => Msg::HdrStateSdr,
        HdrState::Hdr => Msg::HdrStateHdr,
        HdrState::SdrDisplayNotCapable => Msg::HdrStateNotCapable,
        HdrState::SdrCapabilityUnknown => Msg::HdrStateUnknown,
        HdrState::SdrPresenterLimited => Msg::HdrStatePresenterLimited,
    }
}

/// The operator sentence for a waiting slot.
#[must_use]
pub const fn wait_reason_text(reason: WaitReason) -> Msg {
    match reason {
        WaitReason::DisplayAbsent => Msg::WaitDisplayAbsent,
        WaitReason::DisplayInUse => Msg::WaitDisplayInUse,
        WaitReason::AmbiguousName => Msg::WaitAmbiguousName,
        WaitReason::EnumerationFailed => Msg::WaitEnumerationFailed,
        WaitReason::NoPresenter => Msg::WaitNoPresenter,
    }
}

/// The label and hover help of one output scaling mode.
#[must_use]
pub const fn scaling_text(scaling: OutputScaling) -> (Msg, Msg) {
    match scaling {
        OutputScaling::Fit => (Msg::ScalingFit, Msg::ScalingFitHover),
        OutputScaling::Fill => (Msg::ScalingFill, Msg::ScalingFillHover),
        OutputScaling::Stretch => (Msg::ScalingStretch, Msg::ScalingStretchHover),
        OutputScaling::OneToOne => (Msg::ScalingOneToOne, Msg::ScalingOneToOneHover),
    }
}

/// `1920×1080 @ 59.94 Hz`.
#[must_use]
pub fn mode_text(mode: DisplayMode) -> String {
    let hertz = mode.refresh_millihertz / 1000;
    let fraction = mode.refresh_millihertz % 1000;
    if fraction == 0 {
        format!("{}×{} @ {hertz} Hz", mode.width, mode.height)
    } else {
        let fraction = format!("{fraction:03}");
        format!(
            "{}×{} @ {hertz}.{} Hz",
            mode.width,
            mode.height,
            fraction.trim_end_matches('0')
        )
    }
}

/// A saved display target in words: the display's name, how it is bound
/// when that is not by id (`Projector, by name`), never the raw selector.
#[must_use]
pub fn selector_label(l: Locale, selector: &DisplaySelector) -> String {
    match selector {
        DisplaySelector::IdOrName { name, .. } => name.clone(),
        DisplaySelector::Name(name) => l.format(Msg::DisplayByName, &[("name", Arg::Str(name))]),
        DisplaySelector::Id(id) => l.format(Msg::DisplayById, &[("id", Arg::Str(id.as_str()))]),
        DisplaySelector::Index(index) => l.format(
            Msg::DisplayByIndex,
            &[("number", Arg::Plain(*index as u64 + 1))],
        ),
    }
}

/// The status chip, its tone, and the detail line of one slot. While the
/// console is not synchronized with the server (`connection` not ready)
/// the slot's state is unknown, whatever the last copy said.
#[must_use]
pub fn slot_status(
    l: Locale,
    connection: StudioConnectionStatus,
    configured: bool,
    state: Option<&WireDisplayOutputState>,
) -> (&'static str, HealthTone, String) {
    match connection {
        StudioConnectionStatus::Ready => {}
        StudioConnectionStatus::Launching
        | StudioConnectionStatus::Connecting
        | StudioConnectionStatus::Synchronizing
        | StudioConnectionStatus::Backoff => {
            return (
                Msg::DisplayStatusUnknown.en(),
                HealthTone::Idle,
                l.text(Msg::DisplayUnknownReconnecting).to_owned(),
            );
        }
        StudioConnectionStatus::Disconnected
        | StudioConnectionStatus::Failed
        | StudioConnectionStatus::ProtocolMismatch => {
            return (
                Msg::DisplayStatusUnknown.en(),
                HealthTone::Idle,
                l.text(Msg::DisplayUnknownDisconnected).to_owned(),
            );
        }
    }
    if !configured {
        return (
            Msg::DisplayStatusOff.en(),
            HealthTone::Idle,
            l.text(Msg::DisplayNotConfigured).to_owned(),
        );
    }
    match state {
        Some(WireDisplayOutputState::Active(active)) => {
            let mut detail = l.format(
                Msg::DisplayActiveDetail,
                &[
                    ("name", Arg::Str(&active.name)),
                    ("mode", Arg::Str(&mode_text(active.mode))),
                    ("hdr", Arg::Str(l.text(hdr_state_text(active.hdr)))),
                ],
            );
            if active.mode_fallback {
                detail.push_str(". ");
                detail.push_str(l.text(Msg::DisplayModeFallback));
            }
            (Msg::DisplayStatusActive.en(), HealthTone::Ready, detail)
        }
        // The shared `WAITING` state word; the detail line says why.
        Some(WireDisplayOutputState::Waiting(reason)) => (
            Msg::MediaStateWaiting.en(),
            HealthTone::Pending,
            l.text(wait_reason_text(*reason)).to_owned(),
        ),
        None => (
            Msg::MediaStateWaiting.en(),
            HealthTone::Pending,
            l.text(Msg::WaitNoPresenter).to_owned(),
        ),
    }
}

/// The operator label of one display-output source.
#[must_use]
pub fn source_label(l: Locale, view: &ClientView, source: DisplayOutputSource) -> String {
    match source {
        DisplayOutputSource::Program => l.text(Msg::DisplaySourceProgram).to_owned(),
        DisplayOutputSource::Preview => l.text(Msg::DisplaySourcePreview).to_owned(),
        DisplayOutputSource::Output(output) => view
            .outputs
            .iter()
            .find(|status| status.output == output)
            .map_or_else(|| output.to_string(), |status| status.name.clone()),
        DisplayOutputSource::Multiview(slot) => l.format(
            Msg::DisplaySourceMultiview,
            &[("slot", Arg::Count(u64::from(slot)))],
        ),
        DisplayOutputSource::Confidence(slot) => l.format(
            Msg::DisplaySourceConfidence,
            &[("slot", Arg::Count(u64::from(slot)))],
        ),
    }
}

/// The listing label of one inventoried display, with its current mode.
#[must_use]
pub fn display_label(l: Locale, display: &DisplayInventoryEntry) -> String {
    l.format(
        Msg::DisplayEntry,
        &[
            ("name", Arg::Str(&display.name)),
            ("mode", Arg::Str(&mode_text(display.current_mode))),
        ],
    )
}

/// The inventory summary line: unknown, no presenter, or the display count
/// and any enumeration error.
#[must_use]
pub fn inventory_line(l: Locale, inventory: Option<&DisplayInventory>) -> String {
    match inventory {
        None => l.text(Msg::DisplayInventoryUnknown).to_owned(),
        Some(inventory) if !inventory.presenter => {
            l.text(Msg::DisplayInventoryNoPresenter).to_owned()
        }
        Some(inventory) => {
            #[allow(clippy::cast_possible_truncation)] // at most 16 displays
            let mut line = l.format(
                Msg::DisplayInventoryCount,
                &[("count", Arg::from(inventory.displays.len() as u32))],
            );
            if let Some(error) = &inventory.error {
                line.push_str(". ");
                line.push_str(&l.format(Msg::DisplayInventoryError, &[("error", Arg::Str(error))]));
            }
            line
        }
    }
}

#[cfg(test)]
mod tests {
    use fm_protocol::{DisplayId, WireActiveDisplay};

    use super::*;
    use crate::i18n::Language;

    fn slot(value: u8) -> DisplayOutputSlot {
        DisplayOutputSlot::new(value).unwrap()
    }

    fn config(scaling: OutputScaling) -> DisplayOutputConfig {
        DisplayOutputConfig {
            scaling,
            ..DisplayOutputConfig::program_on(DisplaySelector::Name("Wall".into()))
        }
    }

    fn answer(command_id: &str, outcome: Result<u64, String>) -> [Option<DisplayOutputAnswer>; 2] {
        [
            Some(DisplayOutputAnswer {
                command_id: command_id.into(),
                slot: slot(1),
                outcome,
            }),
            None,
        ]
    }

    fn settle(
        dialog: &mut DisplayOutputsDialog,
        live: Option<&DisplayOutputConfig>,
        revision: Option<u64>,
        answers: &[Option<DisplayOutputAnswer>; 2],
    ) {
        dialog.settle(revision, [live, None], answers);
    }

    #[test]
    fn a_refused_apply_keeps_the_draft_and_says_why() {
        let mut dialog = DisplayOutputsDialog::default();
        let fit = config(OutputScaling::Fit);
        let fill = config(OutputScaling::Fill);
        dialog.edit(slot(1), Some(&fit), fill.clone());
        let intent = dialog.apply_with(slot(1), Some(&fit), false, |config| Some(config.clone()));
        assert_eq!(intent, Some(fill.clone()));
        settle(&mut dialog, Some(&fit), Some(5), &[None, None]);
        assert!(dialog.applying(slot(1)), "the draft waits for the answer");
        assert_eq!(
            dialog.drafts[0].as_ref().map(|draft| &draft.config),
            Some(&fill)
        );
        assert_eq!(
            dialog.apply_with(slot(1), Some(&fit), false, |config| Some(config.clone())),
            None,
            "no second send"
        );

        let refused = answer("cmd-1", Err("the project is locked".into()));
        settle(&mut dialog, Some(&fit), Some(5), &refused);
        assert!(!dialog.applying(slot(1)));
        assert_eq!(dialog.refusals[0].as_deref(), Some("the project is locked"));
        assert_eq!(
            dialog.drafts[0].as_ref().map(|draft| &draft.config),
            Some(&fill),
            "the refused edit is kept"
        );
        // The same answer again changes nothing; Apply can retry.
        settle(&mut dialog, Some(&fit), Some(5), &refused);
        assert!(
            dialog
                .apply_with(slot(1), Some(&fit), false, |config| Some(config.clone()))
                .is_some()
        );
        assert_eq!(dialog.refusals[0], None);
    }

    #[test]
    fn an_accepted_apply_clears_the_draft_once_it_lands() {
        let mut dialog = DisplayOutputsDialog::default();
        let fit = config(OutputScaling::Fit);
        let fill = config(OutputScaling::Fill);
        dialog.edit(slot(1), Some(&fit), fill.clone());
        assert!(
            dialog
                .apply_with(slot(1), Some(&fit), false, |config| Some(config.clone()))
                .is_some()
        );
        // The acceptance can arrive before its echo: the draft stays.
        let accepted = answer("cmd-1", Ok(6));
        settle(&mut dialog, Some(&fit), Some(5), &accepted);
        assert!(dialog.applying(slot(1)));
        assert!(dialog.drafts[0].is_some());
        // The echo lands: the draft is done.
        settle(&mut dialog, Some(&fill), Some(6), &accepted);
        assert!(!dialog.applying(slot(1)));
        assert_eq!(dialog.drafts[0], None);
        assert!(!dialog.changed_elsewhere(slot(1), Some(&fill)));

        // Accepted, but another client's change replaced it in the same
        // update: the applied draft is done all the same.
        let mut dialog = DisplayOutputsDialog::default();
        dialog.edit(slot(1), Some(&fit), fill);
        assert!(
            dialog
                .apply_with(slot(1), Some(&fit), false, |config| Some(config.clone()))
                .is_some()
        );
        let stretch = config(OutputScaling::Stretch);
        let replaced = answer("cmd-2", Ok(6));
        settle(&mut dialog, Some(&stretch), Some(7), &replaced);
        assert!(!dialog.applying(slot(1)));
        assert_eq!(dialog.drafts[0], None);
    }

    #[test]
    fn a_slot_changed_elsewhere_is_not_clobbered_until_overwrite() {
        let mut dialog = DisplayOutputsDialog::default();
        let fit = config(OutputScaling::Fit);
        let fill = config(OutputScaling::Fill);
        let stretch = config(OutputScaling::Stretch);
        dialog.edit(slot(1), Some(&fit), fill.clone());
        settle(&mut dialog, Some(&stretch), Some(6), &[None, None]);
        assert!(dialog.changed_elsewhere(slot(1), Some(&stretch)));
        assert_eq!(
            dialog.apply_with(slot(1), Some(&stretch), false, |config| Some(
                config.clone()
            )),
            None,
            "Apply sends nothing"
        );
        assert!(!dialog.applying(slot(1)));

        // Reload discards the draft and follows the live slot.
        let mut reloaded = dialog.clone();
        reloaded.discard(slot(1));
        assert_eq!(reloaded.drafts[0], None);
        assert!(!reloaded.changed_elsewhere(slot(1), Some(&stretch)));

        // Overwrite sends the draft, rebased onto the live slot.
        let sent = dialog
            .apply_with(slot(1), Some(&stretch), true, |config| Some(config.clone()))
            .expect("overwrite sends the draft");
        assert_eq!(sent, fill);
        assert_eq!(
            dialog.drafts[0]
                .as_ref()
                .and_then(|draft| draft.base.clone()),
            Some(stretch)
        );
        assert!(dialog.applying(slot(1)));
    }

    fn inventory() -> DisplayInventory {
        let entry = |id: &str, name: &str| DisplayInventoryEntry {
            id: DisplayId::new(id).unwrap(),
            name: name.into(),
            x: 0,
            y: 0,
            current_mode: DisplayMode::new(1920, 1080, 60_000),
            modes: vec![DisplayMode::new(1920, 1080, 60_000)],
            hdr: HdrCapability::Sdr,
        };
        DisplayInventory {
            presenter: true,
            error: None,
            displays: vec![
                entry("left", "Studio"),
                entry("right", "Studio"),
                entry("wall", "Wall"),
            ],
        }
    }

    #[test]
    fn selectors_resolve_like_the_presenter() {
        let inventory = inventory();
        let resolve = |text: &str| {
            resolve_display(Some(&inventory), &text.parse().unwrap())
                .map(|display| display.id.as_str().to_owned())
        };
        assert_eq!(resolve("id:right").as_deref(), Some("right"));
        let renumbered = DisplaySelector::IdOrName {
            id: DisplayId::new("gone").unwrap(),
            name: "Wall".into(),
        };
        assert_eq!(
            resolve_display(Some(&inventory), &renumbered).map(|display| display.id.as_str()),
            Some("wall")
        );
        assert_eq!(resolve("name:Wall").as_deref(), Some("wall"));
        assert_eq!(
            resolve("name:Studio"),
            None,
            "an ambiguous name resolves nowhere"
        );
        assert_eq!(resolve("index:1").as_deref(), Some("right"));
        assert_eq!(resolve("index:7"), None);
        assert_eq!(resolve_display(None, &"index:0".parse().unwrap()), None);
    }

    #[test]
    fn modes_and_slot_states_read_in_words() {
        assert_eq!(
            mode_text(DisplayMode::new(1920, 1080, 59_940)),
            "1920×1080 @ 59.94 Hz"
        );
        assert_eq!(
            mode_text(DisplayMode::new(3840, 2160, 50_000)),
            "3840×2160 @ 50 Hz"
        );
        let l = Locale::ENGLISH;
        assert_eq!(
            slot_status(l, StudioConnectionStatus::Ready, false, None),
            ("UNUSED", HealthTone::Idle, "Not configured".to_owned())
        );
        assert_eq!(
            slot_status(l, StudioConnectionStatus::Backoff, false, None),
            (
                "UNKNOWN",
                HealthTone::Idle,
                "Unknown (reconnecting)".to_owned()
            )
        );
        assert_eq!(
            slot_status(
                l,
                StudioConnectionStatus::Ready,
                true,
                Some(&WireDisplayOutputState::Waiting(WaitReason::DisplayInUse))
            ),
            (
                "WAITING",
                HealthTone::Pending,
                "Another output uses this display".to_owned()
            )
        );
        let active = WireDisplayOutputState::Active(WireActiveDisplay {
            id: DisplayId::new("wall").unwrap(),
            name: "Wall".into(),
            mode: DisplayMode::new(1920, 1080, 60_000),
            mode_fallback: true,
            hdr: HdrState::SdrDisplayNotCapable,
        });
        let (chip, tone, detail) =
            slot_status(l, StudioConnectionStatus::Ready, true, Some(&active));
        assert_eq!((chip, tone), ("ACTIVE", HealthTone::Ready));
        assert!(detail.starts_with("On Wall at 1920×1080 @ 60 Hz; SDR, the display"));
        assert!(detail.ends_with("so the current mode is used"), "{detail}");
        let spanish = Locale::new(Language::Spanish);
        assert_eq!(
            selector_label(spanish, &DisplaySelector::Index(1)),
            "Pantalla 2 por posición en el escritorio"
        );
        assert_eq!(hdr_capability_text(HdrCapability::Hdr), Msg::HdrCapHdr);
    }

    #[test]
    fn inventory_lines_and_display_labels_word_each_state() {
        let l = Locale::ENGLISH;
        assert_eq!(
            inventory_line(l, None),
            l.text(Msg::DisplayInventoryUnknown)
        );
        let mut inventory = inventory();
        assert_eq!(
            display_label(l, &inventory.displays[2]),
            "Wall · 1920×1080 @ 60 Hz"
        );
        assert_eq!(inventory_line(l, Some(&inventory)), "3 displays connected");
        inventory.error = Some("permission denied".into());
        let line = inventory_line(l, Some(&inventory));
        assert!(line.starts_with("3 displays connected. "), "{line}");
        assert!(line.contains("permission denied"), "{line}");
        inventory.presenter = false;
        assert_eq!(
            inventory_line(l, Some(&inventory)),
            l.text(Msg::DisplayInventoryNoPresenter)
        );
        let spanish = Locale::new(Language::Spanish);
        assert_ne!(inventory_line(spanish, None), inventory_line(l, None));
    }
}
