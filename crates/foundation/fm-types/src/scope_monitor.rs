//! Scope monitor session configuration persisted with a project (SW-010).
//!
//! Canonical token form:
//! `<point>;<scopes>;<split>;<cadence_frames>`
//! where `point` is `program`, `preview`, or `input:<id>`, `scopes` is `-`
//! or comma-separated canonical kinds (`waveform`, `parade`, `vectorscope`,
//! `histogram`), `split` is `-` or `horizontal|vertical:<video>:<scope>` in
//! nonzero basis points summing to 10,000, and cadence is 1..=3,600.

use core::fmt;
use core::num::NonZeroU128;

use crate::InputId;

/// Minimum analysis cadence in frames.
pub const MIN_SCOPE_CADENCE_FRAMES: u32 = 1;
/// Maximum analysis cadence in frames.
pub const MAX_SCOPE_CADENCE_FRAMES: u32 = 3_600;
/// Basis points in a complete split surface.
pub const SCOPE_SPLIT_FULL_BASIS_POINTS: u16 = 10_000;

/// The video point a scope monitor analyses.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScopeMonitorPoint {
    Program,
    Preview,
    Input(InputId),
}

impl ScopeMonitorPoint {
    fn token(self) -> String {
        match self {
            Self::Program => "program".to_owned(),
            Self::Preview => "preview".to_owned(),
            Self::Input(input) => format!("input:{input}"),
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "program" => Some(Self::Program),
            "preview" => Some(Self::Preview),
            _ => {
                let id = value.strip_prefix("input:")?;
                if id.is_empty()
                    || id.starts_with('0')
                    || !id.bytes().all(|byte| byte.is_ascii_digit())
                {
                    return None;
                }
                let value = id.parse::<u128>().ok()?;
                NonZeroU128::new(value).map(|id| Self::Input(InputId::new(id)))
            }
        }
    }
}

/// Orientation of a video/scope split.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScopeSplitOrientation {
    Horizontal,
    Vertical,
}

/// Video and scope share of a split surface, in basis points.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScopeMonitorSplit {
    pub orientation: ScopeSplitOrientation,
    pub video_basis_points: u16,
    pub scope_basis_points: u16,
}

impl ScopeMonitorSplit {
    #[must_use]
    pub const fn is_valid(self) -> bool {
        self.video_basis_points != 0
            && self.scope_basis_points != 0
            && self.video_basis_points as u32 + self.scope_basis_points as u32
                == SCOPE_SPLIT_FULL_BASIS_POINTS as u32
    }

    fn token(self) -> String {
        let orientation = match self.orientation {
            ScopeSplitOrientation::Horizontal => "horizontal",
            ScopeSplitOrientation::Vertical => "vertical",
        };
        format!(
            "{orientation}:{}:{}",
            self.video_basis_points, self.scope_basis_points
        )
    }

    fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split(':');
        let orientation = match parts.next()? {
            "horizontal" => ScopeSplitOrientation::Horizontal,
            "vertical" => ScopeSplitOrientation::Vertical,
            _ => return None,
        };
        let video = parse_basis(parts.next()?)?;
        let scope = parse_basis(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        let split = Self {
            orientation,
            video_basis_points: video,
            scope_basis_points: scope,
        };
        split.is_valid().then_some(split)
    }
}

fn parse_basis(value: &str) -> Option<u16> {
    if value.is_empty()
        || value.starts_with('0')
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    value.parse::<u16>().ok()
}

/// Persisted scope monitor session settings.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScopeMonitorSettings {
    pub point: ScopeMonitorPoint,
    /// Waveform, parade, vectorscope, and histogram selected flags.
    pub scopes: [bool; 4],
    pub split: Option<ScopeMonitorSplit>,
    pub cadence_frames: u32,
}

impl Default for ScopeMonitorSettings {
    fn default() -> Self {
        Self {
            point: ScopeMonitorPoint::Program,
            scopes: [true; 4],
            split: None,
            cadence_frames: MIN_SCOPE_CADENCE_FRAMES,
        }
    }
}

impl ScopeMonitorSettings {
    /// Whether the split and cadence satisfy the session bounds.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.split.is_none_or(ScopeMonitorSplit::is_valid)
            && (MIN_SCOPE_CADENCE_FRAMES..=MAX_SCOPE_CADENCE_FRAMES).contains(&self.cadence_frames)
    }

    /// Canonical token form.
    #[must_use]
    pub fn tokens(&self) -> String {
        let mut kinds = Vec::new();
        for (selected, name) in
            self.scopes
                .iter()
                .zip(["waveform", "parade", "vectorscope", "histogram"])
        {
            if *selected {
                kinds.push(name);
            }
        }
        let scopes = if kinds.is_empty() {
            "-".to_owned()
        } else {
            kinds.join(",")
        };
        let split = self
            .split
            .map_or_else(|| "-".to_owned(), ScopeMonitorSplit::token);
        format!(
            "{};{};{};{}",
            self.point.token(),
            scopes,
            split,
            self.cadence_frames
        )
    }

    /// Parses the canonical token form; `None` for malformed or
    /// non-canonical values.
    #[must_use]
    pub fn from_tokens(value: &str) -> Option<Self> {
        let mut parts = value.split(';');
        let point = ScopeMonitorPoint::parse(parts.next()?)?;
        let scopes_token = parts.next()?;
        let mut scopes = [false; 4];
        if scopes_token != "-" {
            let mut next_kind = 0_usize;
            for token in scopes_token.split(',') {
                let index = match token {
                    "waveform" => 0,
                    "parade" => 1,
                    "vectorscope" => 2,
                    "histogram" => 3,
                    _ => return None,
                };
                if index < next_kind {
                    return None;
                }
                scopes[index] = true;
                next_kind = index + 1;
            }
        }
        let split_token = parts.next()?;
        let split = if split_token == "-" {
            None
        } else {
            Some(ScopeMonitorSplit::parse(split_token)?)
        };
        let cadence_token = parts.next()?;
        if cadence_token.is_empty()
            || cadence_token.starts_with('0')
            || !cadence_token.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        let cadence_frames = cadence_token.parse::<u32>().ok()?;
        if !(MIN_SCOPE_CADENCE_FRAMES..=MAX_SCOPE_CADENCE_FRAMES).contains(&cadence_frames) {
            return None;
        }
        if parts.next().is_some() {
            return None;
        }
        let settings = Self {
            point,
            scopes,
            split,
            cadence_frames,
        };
        (settings.tokens() == value).then_some(settings)
    }
}

impl fmt::Display for ScopeMonitorSettings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.tokens())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_round_trip_and_refuse_noncanonical_values() {
        let default = ScopeMonitorSettings::default();
        assert_eq!(
            default.tokens(),
            "program;waveform,parade,vectorscope,histogram;-;1"
        );
        assert_eq!(
            ScopeMonitorSettings::from_tokens(&default.tokens()),
            Some(default)
        );
        let custom = ScopeMonitorSettings {
            point: ScopeMonitorPoint::Input(InputId::new(NonZeroU128::new(7).unwrap())),
            scopes: [true, false, true, false],
            split: Some(ScopeMonitorSplit {
                orientation: ScopeSplitOrientation::Horizontal,
                video_basis_points: 6_000,
                scope_basis_points: 4_000,
            }),
            cadence_frames: 15,
        };
        let tokens = custom.tokens();
        assert_eq!(
            tokens,
            "input:7;waveform,vectorscope;horizontal:6000:4000;15"
        );
        assert_eq!(ScopeMonitorSettings::from_tokens(&tokens), Some(custom));
        for bad in [
            "",
            "program",
            "program;-;-;0",
            "program;-;-;3601",
            "program;parade,waveform;-;1",
            "program;waveform,waveform;-;1",
            "program;-;horizontal:0:10000;1",
            "program;-;horizontal:9999:0;1",
            "program;-;horizontal:5000:5000;01",
            "program;-;horizontal:5000:5000;1;x",
            "input:0;-;-;1",
            "input:07;-;-;1",
        ] {
            assert!(ScopeMonitorSettings::from_tokens(bad).is_none(), "{bad}");
        }
    }
}
