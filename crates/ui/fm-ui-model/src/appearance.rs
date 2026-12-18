//! Console display preferences shared by the egui shell, the upcoming Rune
//! shell and the host persistence layer.
//!
//! The appearance is local to this console: a clamped UI scale and the
//! high-contrast theme. It writes and reads the same `ui.scale` and
//! `ui.high_contrast` preference entries the host saves to the operator's
//! preferences file. No module here draws a widget or touches the host.

/// Display preferences: the UI scale and the high-contrast theme.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Appearance {
    /// Interface zoom in percent, within
    /// [`Self::MIN_UI_SCALE_PERCENT`]..=[`Self::MAX_UI_SCALE_PERCENT`].
    pub ui_scale_percent: u16,
    /// Draw with the high-contrast palette.
    pub high_contrast: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            ui_scale_percent: Self::DEFAULT_UI_SCALE_PERCENT,
            high_contrast: false,
        }
    }
}

impl Appearance {
    /// Smallest UI scale, in percent.
    pub const MIN_UI_SCALE_PERCENT: u16 = 90;
    /// Largest UI scale, in percent.
    pub const MAX_UI_SCALE_PERCENT: u16 = 150;
    /// The UI scale of a fresh console, in percent.
    pub const DEFAULT_UI_SCALE_PERCENT: u16 = 100;
    /// The scales offered in Preferences and stepped by Ctrl+= / Ctrl+-.
    pub const UI_SCALE_PRESETS: [u16; 5] = [90, 100, 110, 125, 150];

    /// Preference keys, in the order [`Self::preference_entries`] writes them.
    pub const PREFERENCE_KEYS: [&'static str; 2] = ["ui.scale", "ui.high_contrast"];

    /// Clamps any requested scale into the supported range.
    #[must_use]
    pub fn clamp_ui_scale(percent: i64) -> u16 {
        let clamped = percent.clamp(
            i64::from(Self::MIN_UI_SCALE_PERCENT),
            i64::from(Self::MAX_UI_SCALE_PERCENT),
        );
        u16::try_from(clamped).unwrap_or(Self::DEFAULT_UI_SCALE_PERCENT)
    }

    /// This appearance with the scale set to `percent`, clamped.
    #[must_use]
    pub fn with_ui_scale(self, percent: i64) -> Self {
        Self {
            ui_scale_percent: Self::clamp_ui_scale(percent),
            ..self
        }
    }

    /// The egui zoom factor for the scale (1.0 at 100 %).
    #[must_use]
    pub fn zoom_factor(self) -> f32 {
        f32::from(Self::clamp_ui_scale(i64::from(self.ui_scale_percent))) / 100.0
    }

    /// The next preset above (`larger`) or below the current scale; the
    /// current scale at either end of the range.
    #[must_use]
    pub fn stepped_ui_scale(self, larger: bool) -> u16 {
        let current = Self::clamp_ui_scale(i64::from(self.ui_scale_percent));
        let next = if larger {
            Self::UI_SCALE_PRESETS
                .iter()
                .copied()
                .find(|preset| *preset > current)
        } else {
            Self::UI_SCALE_PRESETS
                .iter()
                .rev()
                .copied()
                .find(|preset| *preset < current)
        };
        next.unwrap_or(current)
    }

    /// Reads a saved scale: a whole percent, optionally ending in `%`,
    /// clamped into range. `None` when it is not a number.
    #[must_use]
    pub fn parse_ui_scale(value: &str) -> Option<u16> {
        let value = value.trim();
        let digits = value.strip_suffix('%').unwrap_or(value).trim_end();
        digits.parse::<i64>().ok().map(Self::clamp_ui_scale)
    }

    /// Reads a saved contrast choice. `None` for an unknown value.
    #[must_use]
    pub fn parse_high_contrast(value: &str) -> Option<bool> {
        match value.trim() {
            "on" | "true" | "high" => Some(true),
            "off" | "false" | "standard" => Some(false),
            _ => None,
        }
    }

    /// `key = value` pairs that reproduce this appearance in a preferences
    /// file.
    #[must_use]
    pub fn preference_entries(&self) -> [(&'static str, String); 2] {
        let [scale, contrast] = Self::PREFERENCE_KEYS;
        [
            (scale, self.ui_scale_percent.to_string()),
            (
                contrast,
                if self.high_contrast { "on" } else { "off" }.to_owned(),
            ),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_scale_clamps_parses_and_steps_through_presets() {
        assert_eq!(Appearance::clamp_ui_scale(40), 90);
        assert_eq!(Appearance::clamp_ui_scale(-5), 90);
        assert_eq!(Appearance::clamp_ui_scale(120), 120);
        assert_eq!(Appearance::clamp_ui_scale(400), 150);
        assert_eq!(Appearance::clamp_ui_scale(i64::MAX), 150);
        assert_eq!(Appearance::parse_ui_scale("125"), Some(125));
        assert_eq!(Appearance::parse_ui_scale(" 110% "), Some(110));
        assert_eq!(Appearance::parse_ui_scale("300"), Some(150));
        assert_eq!(Appearance::parse_ui_scale("big"), None);
        assert_eq!(Appearance::parse_ui_scale("1.5"), None);
        assert_eq!(Appearance::parse_high_contrast("on"), Some(true));
        assert_eq!(Appearance::parse_high_contrast("off"), Some(false));
        assert_eq!(Appearance::parse_high_contrast("maybe"), None);

        let at = |percent| Appearance::default().with_ui_scale(percent);
        assert_eq!(at(100).stepped_ui_scale(true), 110);
        assert_eq!(at(100).stepped_ui_scale(false), 90);
        assert_eq!(at(150).stepped_ui_scale(true), 150);
        assert_eq!(at(90).stepped_ui_scale(false), 90);
        // A hand-edited scale between presets steps to the neighbours.
        assert_eq!(at(120).stepped_ui_scale(true), 125);
        assert_eq!(at(120).stepped_ui_scale(false), 110);
        assert!((at(125).zoom_factor() - 1.25).abs() < f32::EPSILON);
        assert!((Appearance::default().zoom_factor() - 1.0).abs() < f32::EPSILON);
        // An out-of-range value set directly still zooms within range.
        let wild = Appearance {
            ui_scale_percent: 900,
            high_contrast: false,
        };
        assert!((wild.zoom_factor() - 1.5).abs() < f32::EPSILON);
    }

    #[test]
    fn appearance_preference_entries_round_trip() {
        let appearance = Appearance {
            ui_scale_percent: 125,
            high_contrast: true,
        };
        let entries = appearance.preference_entries();
        assert_eq!(entries[0], ("ui.scale", "125".to_owned()));
        assert_eq!(entries[1], ("ui.high_contrast", "on".to_owned()));
        assert_eq!(Appearance::parse_ui_scale(&entries[0].1), Some(125));
        assert_eq!(Appearance::parse_high_contrast(&entries[1].1), Some(true));
    }
}
