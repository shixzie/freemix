//! Media transport presentation helpers (IN-003).
//!
//! Speed multipliers, transport state chips and audio-track labels are pure
//! presentation shared by shells.

use core::fmt::Write as _;

use fm_protocol::{MediaAudioTrack, MediaTransportState};

use crate::health_presentation::HealthTone;
use crate::i18n::{Locale, Msg};

/// The speed menu, in basis points: 0.25× to 4×.
pub const MEDIA_SPEEDS: [u32; 9] = [
    2_500, 5_000, 7_500, 10_000, 12_500, 15_000, 20_000, 30_000, 40_000,
];

/// Formats a speed in basis points as a multiplier (`0.25×`, `1×`, `4×`).
#[must_use]
pub fn speed_label(speed_basis_points: u32) -> String {
    let whole = speed_basis_points / 10_000;
    let fraction = speed_basis_points % 10_000;
    if fraction == 0 {
        format!("{whole}×")
    } else {
        let digits = format!("{fraction:04}");
        format!("{whole}.{}×", digits.trim_end_matches('0'))
    }
}

/// The transport state's chip label and tone.
#[must_use]
pub const fn state_chip(state: MediaTransportState) -> (Msg, HealthTone) {
    match state {
        MediaTransportState::Stopped => (Msg::Stopped, HealthTone::Idle),
        MediaTransportState::Playing => (Msg::PlaylistStatePlaying, HealthTone::OnAir),
        MediaTransportState::Paused => (Msg::PlaylistStatePaused, HealthTone::Pending),
        MediaTransportState::Waiting => (Msg::MediaStateWaiting, HealthTone::Pending),
        MediaTransportState::Ended => (Msg::MediaStateEnded, HealthTone::Ready),
    }
}

/// The localized name of an ISO 639-2 language tag, or the tag itself.
#[must_use]
pub fn language_name(l: Locale, tag: &str) -> String {
    let msg = match tag {
        "eng" | "en" => Msg::MediaLanguageEnglish,
        "spa" | "es" => Msg::MediaLanguageSpanish,
        "fra" | "fre" | "fr" => Msg::MediaLanguageFrench,
        "deu" | "ger" | "de" => Msg::MediaLanguageGerman,
        "ita" | "it" => Msg::MediaLanguageItalian,
        "por" | "pt" => Msg::MediaLanguagePortuguese,
        _ => return tag.to_owned(),
    };
    l.text(msg).to_owned()
}

/// `2 · Spanish · Commentary (2 ch)`.
#[must_use]
pub fn track_label(l: Locale, track: &MediaAudioTrack) -> String {
    let mut label = track.stream_index.to_string();
    if let Some(language) = &track.language {
        label.push_str(" · ");
        label.push_str(&language_name(l, language));
    }
    if let Some(title) = &track.title {
        label.push_str(" · ");
        label.push_str(title);
    }
    let _ = write!(label, " ({} ch)", track.channels);
    label
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;

    #[test]
    fn speeds_read_as_exact_multipliers() {
        let labels = MEDIA_SPEEDS.map(speed_label);
        assert_eq!(
            labels,
            [
                "0.25×", "0.5×", "0.75×", "1×", "1.25×", "1.5×", "2×", "3×", "4×"
            ]
        );
        assert_eq!(speed_label(0), "0×");
        assert_eq!(speed_label(10_500), "1.05×");
    }

    #[test]
    fn track_labels_name_the_language_in_the_console_language() {
        let track = MediaAudioTrack {
            stream_index: 2,
            sample_rate: 48_000,
            channels: 2,
            language: Some("spa".into()),
            title: Some("Comentario".into()),
            default: false,
        };
        assert_eq!(
            track_label(Locale::ENGLISH, &track),
            "2 · Spanish · Comentario (2 ch)"
        );
        assert_eq!(
            track_label(Locale::new(Language::Spanish), &track),
            "2 · Español · Comentario (2 ch)"
        );
        let unknown = MediaAudioTrack {
            language: Some("tlh".into()),
            title: None,
            ..track
        };
        assert_eq!(track_label(Locale::ENGLISH, &unknown), "2 · tlh (2 ch)");
        assert_eq!(language_name(Locale::ENGLISH, "fra"), "French");
        assert_eq!(language_name(Locale::ENGLISH, "de"), "German");
        assert_eq!(language_name(Locale::ENGLISH, "pt"), "Portuguese");
    }

    #[test]
    fn transport_states_word_their_chip_and_tone() {
        assert_eq!(
            state_chip(MediaTransportState::Stopped),
            (Msg::Stopped, HealthTone::Idle)
        );
        assert_eq!(
            state_chip(MediaTransportState::Playing),
            (Msg::PlaylistStatePlaying, HealthTone::OnAir)
        );
        assert_eq!(
            state_chip(MediaTransportState::Paused),
            (Msg::PlaylistStatePaused, HealthTone::Pending)
        );
        assert_eq!(
            state_chip(MediaTransportState::Waiting),
            (Msg::MediaStateWaiting, HealthTone::Pending)
        );
        assert_eq!(
            state_chip(MediaTransportState::Ended),
            (Msg::MediaStateEnded, HealthTone::Ready)
        );
    }
}
