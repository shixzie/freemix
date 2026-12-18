//! Strip FX panel presentation and saved-state helpers (AU-005/AU-006).
//!
//! The FX window names presets and EQ bands, summarizes engaged stages, builds
//! plugin-status request ids, reads saved trim/softclip state, shortens
//! reference plugin identifiers, and formats gain-reduction readouts. These
//! helpers live here so any shell presents identical wording and requests.

use fm_protocol::PluginChainSlot;
use fm_types::strip_dsp::{EqBandKind, StripDsp, StripDspPreset, StripDspTarget};

use crate::i18n::{Locale, Msg};

/// The presets in menu order.
pub const PRESETS: [StripDspPreset; 5] = [
    StripDspPreset::Flat,
    StripDspPreset::Voice,
    StripDspPreset::Podcast,
    StripDspPreset::Music,
    StripDspPreset::Master,
];

/// The reference identifiers the UI offers, mirrored from the protocol's
/// wire names (the daemon reports the authoritative list beside the chain).
const TRIM_PLUGIN: &str = "freemix.reference.trim";
const SOFTCLIP_PLUGIN: &str = "freemix.reference.softclip";
const REFERENCE_PREFIX: &str = "freemix.reference.";

/// The name of a preset in the console language.
#[must_use]
pub fn preset_name(l: Locale, preset: StripDspPreset) -> &'static str {
    l.text(match preset {
        StripDspPreset::Flat => Msg::FxPresetFlat,
        StripDspPreset::Voice => Msg::FxPresetVoice,
        StripDspPreset::Podcast => Msg::FxPresetPodcast,
        StripDspPreset::Music => Msg::FxPresetMusic,
        StripDspPreset::Master => Msg::FxPresetMaster,
    })
}

/// The chain's engaged stages in processing order: `DLY`, `POL`, `HPF`,
/// `EQ`, `GATE`, `EXP`, `COMP`, and `LIM`, space separated, `BYPASS` for a
/// bypassed chain, or `-` when every stage is off.
#[must_use]
pub fn stage_summary(chain: &StripDsp) -> String {
    if chain.bypass {
        return "BYPASS".to_owned();
    }
    let mut stages = Vec::new();
    if chain.delay.enabled {
        stages.push("DLY");
    }
    if chain.invert_polarity {
        stages.push("POL");
    }
    if chain.high_pass.enabled {
        stages.push("HPF");
    }
    if chain.eq.enabled {
        stages.push("EQ");
    }
    if chain.gate.enabled {
        stages.push("GATE");
    }
    if chain.expander.enabled {
        stages.push("EXP");
    }
    if chain.compressor.enabled {
        stages.push("COMP");
    }
    if chain.limiter.enabled {
        stages.push("LIM");
    }
    if stages.is_empty() {
        "-".to_owned()
    } else {
        stages.join(" ")
    }
}

/// The localized name of an EQ band kind.
#[must_use]
pub fn kind_name(l: Locale, kind: EqBandKind) -> &'static str {
    l.text(match kind {
        EqBandKind::LowShelf => Msg::FxKindLowShelf,
        EqBandKind::Peak => Msg::FxKindPeak,
        EqBandKind::HighShelf => Msg::FxKindHighShelf,
    })
}

/// The request id a target's plugin status answer carries.
#[must_use]
pub fn plugin_status_request_id(target: StripDspTarget) -> String {
    match target {
        StripDspTarget::Master => "plugin-status-master".to_owned(),
        StripDspTarget::Input(input) => format!("plugin-status-{input}"),
        StripDspTarget::Aux(bus) => format!("plugin-status-aux-{}", bus.letter()),
    }
}

/// The saved trim level in a reference slot, when the slot is a trim.
#[must_use]
pub fn trim_millidb(slot: &PluginChainSlot) -> Option<i32> {
    if slot.plugin != TRIM_PLUGIN {
        return None;
    }
    match slot.state.as_slice() {
        [] => Some(0),
        [a, b, c, d] => Some(i32::from_le_bytes([*a, *b, *c, *d])),
        _ => None,
    }
}

/// A soft clipper's saved threshold in millidB, or `None` when the slot is
/// another plugin or its state is not one little-endian `i32`.
#[must_use]
pub fn softclip_millidb(slot: &PluginChainSlot) -> Option<i32> {
    if slot.plugin != SOFTCLIP_PLUGIN {
        return None;
    }
    match slot.state.as_slice() {
        [] => Some(0),
        [a, b, c, d] => Some(i32::from_le_bytes([*a, *b, *c, *d])),
        _ => None,
    }
}

/// The reference plugin identifiers the wire reports, without the shared
/// `freemix.reference.` prefix where there is one.
#[must_use]
pub fn short_plugin(plugin: &str) -> &str {
    plugin.strip_prefix(REFERENCE_PREFIX).unwrap_or(plugin)
}

/// A gain reduction readout with one decimal: `-3.5 dB`, and `0.0 dB` (not
/// `-0.0 dB`) while the stage reduces less than 0.05 dB.
#[must_use]
pub fn gr_readout(l: Locale, reduction_millidb: u32) -> String {
    let tenths = reduction_millidb.saturating_add(50) / 100;
    let value = l.decimal(f64::from(tenths) / 10.0, 1);
    if tenths == 0 {
        format!("{value} dB")
    } else {
        format!("-{value} dB")
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_types::InputId;

    use super::*;
    use crate::i18n::Language;

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn slot(plugin: &str, state: Vec<u8>) -> PluginChainSlot {
        PluginChainSlot {
            plugin: plugin.to_owned(),
            bypassed: false,
            latency_frames: 0,
            state,
            parameters: Vec::new(),
        }
    }

    #[test]
    fn a_chain_summarizes_its_engaged_stages() {
        assert_eq!(stage_summary(&StripDsp::DEFAULT), "-");
        let mut chain = StripDspPreset::Voice.chain();
        assert_eq!(stage_summary(&chain), "HPF EQ GATE COMP");
        chain.bypass = true;
        assert_eq!(stage_summary(&chain), "BYPASS");
        chain.bypass = false;
        chain.delay.enabled = true;
        chain.invert_polarity = true;
        chain.expander.enabled = true;
        chain.limiter.enabled = true;
        assert_eq!(stage_summary(&chain), "DLY POL HPF EQ GATE EXP COMP LIM");
    }

    #[test]
    fn preset_band_and_plugin_names_are_localized_or_shortened() {
        assert_eq!(
            preset_name(Locale::ENGLISH, StripDspPreset::Voice),
            Locale::ENGLISH.text(Msg::FxPresetVoice)
        );
        assert_eq!(
            kind_name(Locale::ENGLISH, EqBandKind::Peak),
            Locale::ENGLISH.text(Msg::FxKindPeak)
        );
        assert_eq!(short_plugin("freemix.reference.trim"), "trim");
        assert_eq!(short_plugin("vendor.plugin"), "vendor.plugin");
        assert_eq!(
            plugin_status_request_id(StripDspTarget::Master),
            "plugin-status-master"
        );
        assert_eq!(
            plugin_status_request_id(StripDspTarget::Input(input(2))),
            format!("plugin-status-{}", input(2))
        );
        assert!(
            plugin_status_request_id(StripDspTarget::Aux(
                fm_types::audio_bus::AuxBusNumber::ALL[0]
            ))
            .starts_with("plugin-status-aux-")
        );
    }

    #[test]
    fn saved_trim_and_softclip_state_reads_little_endian_millidb() {
        assert_eq!(trim_millidb(&slot(TRIM_PLUGIN, Vec::new())), Some(0));
        assert_eq!(
            trim_millidb(&slot(TRIM_PLUGIN, (-12_000_i32).to_le_bytes().to_vec())),
            Some(-12_000)
        );
        assert_eq!(trim_millidb(&slot(TRIM_PLUGIN, vec![1, 2, 3, 4, 5])), None);
        assert_eq!(trim_millidb(&slot(SOFTCLIP_PLUGIN, Vec::new())), None);
        assert_eq!(
            softclip_millidb(&slot(SOFTCLIP_PLUGIN, Vec::new())),
            Some(0)
        );
        assert_eq!(
            softclip_millidb(&slot(SOFTCLIP_PLUGIN, 500_i32.to_le_bytes().to_vec())),
            Some(500)
        );
        assert_eq!(softclip_millidb(&slot(TRIM_PLUGIN, Vec::new())), None);
    }

    #[test]
    fn gain_reduction_reads_one_decimal_without_negative_zero() {
        assert_eq!(gr_readout(Locale::ENGLISH, 0), "0.0 dB");
        assert_eq!(gr_readout(Locale::ENGLISH, 49), "0.0 dB");
        assert_eq!(gr_readout(Locale::ENGLISH, 50), "-0.1 dB");
        assert_eq!(gr_readout(Locale::ENGLISH, 3_500), "-3.5 dB");
        let spanish = Locale::new(Language::Spanish);
        assert!(gr_readout(spanish, 350).ends_with(" dB"));
    }
}
