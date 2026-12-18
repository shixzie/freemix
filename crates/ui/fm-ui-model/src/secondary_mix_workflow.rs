//! Toolkit-free secondary-mix form state (IN-023, Protocol 2.158/2.159).
//!
//! The egui shell and the upcoming Rune shell share one draft parser,
//! validator, source formatter and live-state summary. Opening the dialog
//! fills a fresh draft from the show's first two inputs, editing a configured
//! mix loads it back into the form, and saving resolves the exact
//! [`WireSecondaryMixConfig`] payload. No module here draws a widget or
//! dispatches a command.

use fm_protocol::{
    AutoTransitionKind, WireInputId, WireMixNumber, WireSecondaryMixConfig, WireSecondaryMixMode,
    WireSecondaryMixSource, WireSecondaryMixState,
};
use fm_types::InputId;

use crate::i18n::{Locale, Msg};

/// Matches the protocol's secondary-mix name bound.
pub const MAX_SECONDARY_MIX_NAME_BYTES: usize = 128;

/// The Secondary mixes dialog's open state and unsaved form.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SecondaryMixesDialog {
    pub open: bool,
    pub draft: SecondaryMixDraft,
    pub error: Option<String>,
    /// The mix the manual T-bar controls act on.
    pub tbar_mix: Option<WireMixNumber>,
    pub tbar_kind: AutoTransitionKind,
    pub tbar_position: u16,
}

impl Default for SecondaryMixesDialog {
    fn default() -> Self {
        Self {
            open: false,
            draft: SecondaryMixDraft::default(),
            error: None,
            tbar_mix: None,
            tbar_kind: AutoTransitionKind::Fade,
            tbar_position: 0,
        }
    }
}

impl SecondaryMixesDialog {
    /// Opens the dialog, seeding an empty draft from `inputs` (the first two
    /// inputs on first use).
    pub fn open(&mut self, inputs: Option<&[InputId]>) {
        self.open = true;
        if self.draft.program.is_empty()
            && let Some(inputs) = inputs
        {
            self.draft.fill_defaults_from_inputs(inputs);
        }
    }

    /// Closes the dialog.
    pub const fn close(&mut self) {
        self.open = false;
    }

    /// Loads a configured mix back into the form and clears the last error.
    pub fn load(&mut self, config: &WireSecondaryMixConfig) {
        self.draft = SecondaryMixDraft::from_config(config);
        self.error = None;
    }
}

/// One unsaved secondary-mix form.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SecondaryMixDraft {
    pub number: u8,
    pub name: String,
    pub mode: WireSecondaryMixMode,
    pub program: String,
    pub preview: String,
}

impl Default for SecondaryMixDraft {
    fn default() -> Self {
        Self {
            number: 2,
            name: "Mix 2".to_owned(),
            mode: WireSecondaryMixMode::PreviewProgram,
            program: String::new(),
            preview: String::new(),
        }
    }
}

impl SecondaryMixDraft {
    /// A draft loaded from one configured mix.
    #[must_use]
    pub fn from_config(config: &WireSecondaryMixConfig) -> Self {
        Self {
            number: config.number.number(),
            name: config.name.clone(),
            mode: config.mode,
            program: source_text(config.program),
            preview: config.preview.map_or_else(String::new, source_text),
        }
    }

    /// Fills an empty Program (and Preview) with the show's first two inputs
    /// when the dialog opens for the first time.
    pub fn fill_defaults_from_inputs(&mut self, inputs: &[InputId]) {
        if !self.program.is_empty() {
            return;
        }
        if let Some(first) = inputs.first() {
            self.program = format!("input:{}", first.get().get());
        }
        if let Some(second) = inputs.get(1) {
            self.preview = format!("input:{}", second.get().get());
        }
    }

    /// The configuration this form describes, or why it is not yet valid.
    ///
    /// # Errors
    ///
    /// Returns the operator-facing reason the draft is incomplete or invalid.
    pub fn config(&self) -> Result<WireSecondaryMixConfig, &'static str> {
        let number = WireMixNumber::new(self.number).ok_or("Mix number must be 2 through 16")?;
        if number.is_main() {
            return Err("Main is not a secondary mix");
        }
        let name = self.name.trim();
        if name.is_empty() {
            return Err("Mix name must not be empty");
        }
        if name.len() > MAX_SECONDARY_MIX_NAME_BYTES {
            return Err("Mix name is too long");
        }
        let program =
            parse_source(&self.program).ok_or("Program source must be input:<id> or mix:<n>")?;
        let preview = match self.mode {
            WireSecondaryMixMode::PreviewProgram => Some(
                parse_source(&self.preview)
                    .ok_or("Preview source must be input:<id> or mix:<n>")?,
            ),
            WireSecondaryMixMode::OutputOnly => None,
        };
        if preview == Some(program) {
            return Err("Preview must differ from Program");
        }
        Ok(WireSecondaryMixConfig {
            number,
            name: name.to_owned(),
            mode: self.mode,
            program,
            preview,
        })
    }
}

/// Parses `input:<id>` or `mix:<n>` into one secondary-mix source.
#[must_use]
pub fn parse_source(value: &str) -> Option<WireSecondaryMixSource> {
    if let Some(input) = value.trim().strip_prefix("input:") {
        let input = input.parse::<u128>().ok()?;
        return Some(WireSecondaryMixSource::Input(WireInputId::new(
            core::num::NonZeroU128::new(input)?,
        )));
    }
    if let Some(mix) = value.trim().strip_prefix("mix:") {
        return Some(WireSecondaryMixSource::Mix(WireMixNumber::new(
            mix.parse::<u8>().ok()?,
        )?));
    }
    None
}

/// Formats one secondary-mix source as its wire text form.
#[must_use]
pub fn source_text(source: WireSecondaryMixSource) -> String {
    match source {
        WireSecondaryMixSource::Input(input) => format!("input:{}", input.get().get()),
        WireSecondaryMixSource::Mix(number) => format!("mix:{}", number.number()),
    }
}

/// The localized label of one secondary-mix mode.
#[must_use]
pub fn mode_text(locale: Locale, mode: WireSecondaryMixMode) -> String {
    locale
        .text(match mode {
            WireSecondaryMixMode::PreviewProgram => Msg::SecondaryMixPreviewProgram,
            WireSecondaryMixMode::OutputOnly => Msg::SecondaryMixOutputOnly,
        })
        .to_owned()
}

/// One configured mix's live Program/Preview and transition progress.
#[must_use]
pub fn live_text(state: &WireSecondaryMixState) -> String {
    format!(
        "live {} / {} · {}/{}",
        state.program.map_or_else(|| "-".to_owned(), source_text),
        state.preview.map_or_else(|| "-".to_owned(), source_text),
        state.numerator,
        state.denominator,
    )
}

/// Keeps the manual T-bar target on a configured mix, falling back to the
/// first configured mix when the current target was cleared or missing.
#[must_use]
pub fn selected_tbar_mix(
    current: Option<WireMixNumber>,
    mixes: &[WireSecondaryMixConfig],
) -> Option<WireMixNumber> {
    if current.is_some() && mixes.iter().any(|config| Some(config.number) == current) {
        current
    } else {
        mixes.first().map(|config| config.number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    fn input(number: u128) -> WireInputId {
        WireInputId::new(core::num::NonZeroU128::new(number).unwrap())
    }

    #[test]
    fn dialog_opens_seeds_once_loads_and_closes() {
        let mut dialog = SecondaryMixesDialog::default();
        assert!(!dialog.open);
        assert_eq!(dialog.tbar_kind, AutoTransitionKind::Fade);
        let inputs = [
            InputId::new(core::num::NonZeroU128::new(4).unwrap()),
            InputId::new(core::num::NonZeroU128::new(5).unwrap()),
        ];
        dialog.open(Some(&inputs));
        assert!(dialog.open);
        assert_eq!(dialog.draft.program, "input:4");
        assert_eq!(dialog.draft.preview, "input:5");
        dialog.draft.program = "input:9".into();
        dialog.open(None);
        assert_eq!(dialog.draft.program, "input:9");
        dialog.error = Some("bad".into());
        let config = WireSecondaryMixConfig {
            number: WireMixNumber::new(3).unwrap(),
            name: "Guest".into(),
            mode: WireSecondaryMixMode::OutputOnly,
            program: WireSecondaryMixSource::Input(input(7)),
            preview: None,
        };
        dialog.load(&config);
        assert_eq!(dialog.draft.name, "Guest");
        assert_eq!(dialog.draft.program, "input:7");
        assert_eq!(dialog.error, None);
        dialog.close();
        assert!(!dialog.open);
    }

    #[test]
    fn a_draft_builds_the_exact_configuration() {
        let draft = SecondaryMixDraft {
            number: 3,
            name: "  Guest mix  ".into(),
            mode: WireSecondaryMixMode::PreviewProgram,
            program: "input:7".into(),
            preview: "mix:2".into(),
        };
        assert_eq!(
            draft.config().unwrap(),
            WireSecondaryMixConfig {
                number: WireMixNumber::new(3).unwrap(),
                name: "Guest mix".into(),
                mode: WireSecondaryMixMode::PreviewProgram,
                program: WireSecondaryMixSource::Input(input(7)),
                preview: Some(WireSecondaryMixSource::Mix(WireMixNumber::new(2).unwrap())),
            }
        );
    }

    #[test]
    fn a_draft_refuses_main_missing_sources_and_preview_equals_program() {
        let mut draft = SecondaryMixDraft {
            number: 1,
            ..SecondaryMixDraft::default()
        };
        assert_eq!(draft.config(), Err("Main is not a secondary mix"));
        draft.number = 2;
        draft.program = "input:0".into();
        assert_eq!(
            draft.config(),
            Err("Program source must be input:<id> or mix:<n>")
        );
        draft.program = "input:1".into();
        draft.name = "   ".into();
        assert_eq!(draft.config(), Err("Mix name must not be empty"));
        draft.name = "x".repeat(MAX_SECONDARY_MIX_NAME_BYTES + 1);
        assert_eq!(draft.config(), Err("Mix name is too long"));
        draft.name = "Guest".into();
        draft.preview = "input:1".into();
        assert_eq!(draft.config(), Err("Preview must differ from Program"));
        draft.preview = "mix:1".into();
        draft.mode = WireSecondaryMixMode::OutputOnly;
        assert_eq!(draft.config().unwrap().preview, None);
        draft.number = 17;
        assert_eq!(draft.config(), Err("Mix number must be 2 through 16"));
    }

    #[test]
    fn drafts_round_trip_configured_mixes_and_default_from_inputs() {
        let config = WireSecondaryMixConfig {
            number: WireMixNumber::new(4).unwrap(),
            name: "Clean".into(),
            mode: WireSecondaryMixMode::OutputOnly,
            program: WireSecondaryMixSource::Input(input(9)),
            preview: None,
        };
        let draft = SecondaryMixDraft::from_config(&config);
        assert_eq!(draft.config().unwrap(), config);
        assert_eq!(draft.preview, "");
        let preview_config = WireSecondaryMixConfig {
            mode: WireSecondaryMixMode::PreviewProgram,
            preview: Some(WireSecondaryMixSource::Mix(WireMixNumber::new(2).unwrap())),
            ..config
        };
        assert_eq!(
            SecondaryMixDraft::from_config(&preview_config)
                .config()
                .unwrap(),
            preview_config
        );

        let mut fresh = SecondaryMixDraft::default();
        let first = InputId::new(core::num::NonZeroU128::new(11).unwrap());
        let second = InputId::new(core::num::NonZeroU128::new(12).unwrap());
        fresh.fill_defaults_from_inputs(&[first, second]);
        assert_eq!(
            (fresh.program.as_str(), fresh.preview.as_str()),
            ("input:11", "input:12")
        );
        fresh.program = "mix:2".into();
        fresh.fill_defaults_from_inputs(&[first, second]);
        assert_eq!(fresh.program, "mix:2");
    }

    #[test]
    fn sources_and_live_summaries_format_and_localize() {
        assert_eq!(
            parse_source(" input:42 "),
            Some(WireSecondaryMixSource::Input(input(42)))
        );
        assert_eq!(
            parse_source("mix:16"),
            Some(WireSecondaryMixSource::Mix(WireMixNumber::new(16).unwrap()))
        );
        for invalid in ["input:0", "input:x", "mix:0", "mix:17", "input:", "other"] {
            assert_eq!(parse_source(invalid), None, "{invalid}");
        }
        assert_eq!(
            source_text(WireSecondaryMixSource::Input(input(42))),
            "input:42"
        );
        assert_eq!(
            source_text(WireSecondaryMixSource::Mix(WireMixNumber::new(16).unwrap())),
            "mix:16"
        );
        assert_eq!(
            mode_text(Locale::ENGLISH, WireSecondaryMixMode::PreviewProgram),
            "Preview and Program"
        );
        assert_eq!(
            mode_text(
                Locale::new(Language::Spanish),
                WireSecondaryMixMode::OutputOnly
            ),
            "Solo salida"
        );
        let state = WireSecondaryMixState {
            number: WireMixNumber::new(2).unwrap(),
            program: Some(WireSecondaryMixSource::Input(input(1))),
            preview: None,
            numerator: 1,
            denominator: 3,
        };
        assert_eq!(live_text(&state), "live input:1 / - · 1/3");
    }

    #[test]
    fn tbar_target_keeps_a_configured_mix_or_falls_back_to_the_first() {
        let mixes = [
            WireSecondaryMixConfig {
                number: WireMixNumber::new(2).unwrap(),
                name: "A".into(),
                mode: WireSecondaryMixMode::OutputOnly,
                program: WireSecondaryMixSource::Input(input(1)),
                preview: None,
            },
            WireSecondaryMixConfig {
                number: WireMixNumber::new(3).unwrap(),
                name: "B".into(),
                mode: WireSecondaryMixMode::OutputOnly,
                program: WireSecondaryMixSource::Input(input(2)),
                preview: None,
            },
        ];
        let first = Some(WireMixNumber::new(2).unwrap());
        let second = Some(WireMixNumber::new(3).unwrap());
        let missing = Some(WireMixNumber::new(4).unwrap());
        assert_eq!(selected_tbar_mix(second, &mixes), second);
        assert_eq!(selected_tbar_mix(None, &mixes), first);
        assert_eq!(selected_tbar_mix(missing, &mixes), first);
        assert_eq!(selected_tbar_mix(second, &[]), None);
    }
}
