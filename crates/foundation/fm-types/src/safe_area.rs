//! Operator safe-area guide selection shared by the project model, the wire
//! protocol, the compositor, and Studio (SW-014).
//!
//! A selection names the preset guides (action and title safe plus the 4:3,
//! 16:9, and 9:16 center cuts), up to [`MAX_CUSTOM_GUIDES`] caller-positioned
//! custom rectangles in basis points of each canvas dimension, and whether
//! the guides are explicitly routed to non-operator outputs. Guides are
//! operator-only unless `outputs` is set.
//!
//! The canonical token list is `-` for nothing, else comma-separated tokens:
//! `action`, `title`, `4:3`, `16:9`, `9:16`, then each custom rectangle as
//! `rect:X:Y:W:H` (basis points, in the order stored), then `outputs`.

use core::fmt;

/// One complete canvas dimension in basis points (1/100 of a percent).
pub const FULL_BASIS_POINTS: u16 = 10_000;

/// Most custom rectangles one selection stores. With the five presets this
/// stays inside the compositor's sixteen-guide plan bound.
pub const MAX_CUSTOM_GUIDES: usize = 8;

/// One caller-positioned guide rectangle in basis points of each canvas
/// dimension: `x`/`y` are offsets, `width`/`height` are sizes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CustomGuide {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

/// Why a custom rectangle or selection was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CustomGuideError {
    /// A component is above 10,000 basis points.
    OutOfRange,
    /// The width or height is zero.
    Empty,
    /// The rectangle extends past the canvas edge (`x + width` or
    /// `y + height` above 10,000).
    Overflow,
    /// The selection already holds [`MAX_CUSTOM_GUIDES`] rectangles.
    TooMany,
    /// The same rectangle is already in the selection.
    Duplicate,
    /// No custom guide is stored at that index.
    NoSuchGuide,
}

impl fmt::Display for CustomGuideError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::OutOfRange => "custom guide components must be at most 10000 basis points",
            Self::Empty => "custom guide width and height must be nonzero",
            Self::Overflow => "custom guide must fit inside the canvas",
            Self::TooMany => "a selection holds at most 8 custom guides",
            Self::Duplicate => "that custom guide is already selected",
            Self::NoSuchGuide => "there is no custom guide at that index",
        })
    }
}

impl std::error::Error for CustomGuideError {}

impl CustomGuide {
    /// Validates one rectangle: components within 0..=10,000, nonzero size,
    /// and fully inside the canvas.
    ///
    /// # Errors
    ///
    /// The [`CustomGuideError`] naming the first violated bound.
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Result<Self, CustomGuideError> {
        if x > FULL_BASIS_POINTS
            || y > FULL_BASIS_POINTS
            || width > FULL_BASIS_POINTS
            || height > FULL_BASIS_POINTS
        {
            return Err(CustomGuideError::OutOfRange);
        }
        if width == 0 || height == 0 {
            return Err(CustomGuideError::Empty);
        }
        if x as u32 + width as u32 > FULL_BASIS_POINTS as u32
            || y as u32 + height as u32 > FULL_BASIS_POINTS as u32
        {
            return Err(CustomGuideError::Overflow);
        }
        Ok(Self {
            x,
            y,
            width,
            height,
        })
    }

    /// The nearest valid rectangle: size clamped into `1..=10_000` and the
    /// offset clamped so the rectangle stays inside the canvas.
    #[must_use]
    pub fn clamped(x: u16, y: u16, width: u16, height: u16) -> Self {
        let width = width.clamp(1, FULL_BASIS_POINTS);
        let height = height.clamp(1, FULL_BASIS_POINTS);
        Self {
            x: x.min(FULL_BASIS_POINTS - width),
            y: y.min(FULL_BASIS_POINTS - height),
            width,
            height,
        }
    }

    /// The canonical `rect:X:Y:W:H` token.
    #[must_use]
    pub fn token(self) -> String {
        format!("rect:{}:{}:{}:{}", self.x, self.y, self.width, self.height)
    }

    /// Parses a `rect:X:Y:W:H` token; `None` for any malformed or invalid
    /// rectangle (extra, missing, signed, or padded numbers included).
    #[must_use]
    pub fn from_token(token: &str) -> Option<Self> {
        let mut parts = token.strip_prefix("rect:")?.split(':');
        let mut next = || {
            let part = parts.next()?;
            if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            if part.len() > 1 && part.starts_with('0') {
                return None;
            }
            part.parse::<u16>().ok()
        };
        let (x, y, width, height) = (next()?, next()?, next()?, next()?);
        if parts.next().is_some() {
            return None;
        }
        Self::new(x, y, width, height).ok()
    }

    /// The truncated pixel rectangle `(x, y, width, height)` on a canvas:
    /// each component is `canvas * basis_points / 10_000`, truncated. The
    /// rectangle is `None` when it truncates to nothing, exactly where the
    /// compositor refuses the guide.
    #[must_use]
    pub const fn pixels(self, canvas_width: u32, canvas_height: u32) -> Option<[u32; 4]> {
        let x = scale(canvas_width, self.x as u32);
        let y = scale(canvas_height, self.y as u32);
        let width = scale(canvas_width, self.width as u32);
        let height = scale(canvas_height, self.height as u32);
        if width == 0
            || height == 0
            || x as u64 + width as u64 > canvas_width as u64
            || y as u64 + height as u64 > canvas_height as u64
        {
            return None;
        }
        Some([x, y, width, height])
    }
}

/// Exact truncating `value * basis_points / 10_000` without wide integers.
const fn scale(value: u32, basis_points: u32) -> u32 {
    const DENOMINATOR: u32 = FULL_BASIS_POINTS as u32;
    (value / DENOMINATOR) * basis_points + (value % DENOMINATOR) * basis_points / DENOMINATOR
}

/// An ordered, bounded list of custom guides. Unused slots stay zeroed so the
/// derived equality compares only the stored rectangles.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CustomGuides {
    len: u8,
    slots: [CustomGuide; MAX_CUSTOM_GUIDES],
}

impl CustomGuides {
    /// No custom guides.
    pub const NONE: Self = Self {
        len: 0,
        slots: [CustomGuide {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        }; MAX_CUSTOM_GUIDES],
    };

    /// The stored rectangles in order.
    #[must_use]
    pub fn as_slice(&self) -> &[CustomGuide] {
        &self.slots[..usize::from(self.len)]
    }

    /// How many rectangles are stored.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether no rectangle is stored.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends one rectangle.
    ///
    /// # Errors
    ///
    /// [`CustomGuideError::TooMany`] at the bound and
    /// [`CustomGuideError::Duplicate`] for a rectangle already stored.
    pub fn push(&mut self, guide: CustomGuide) -> Result<(), CustomGuideError> {
        let guide = CustomGuide::new(guide.x, guide.y, guide.width, guide.height)?;
        if self.len() >= MAX_CUSTOM_GUIDES {
            return Err(CustomGuideError::TooMany);
        }
        if self.as_slice().contains(&guide) {
            return Err(CustomGuideError::Duplicate);
        }
        self.slots[self.len()] = guide;
        self.len += 1;
        Ok(())
    }

    /// Replaces the rectangle at `index`.
    ///
    /// # Errors
    ///
    /// [`CustomGuideError::NoSuchGuide`] past the end,
    /// [`CustomGuideError::Duplicate`] when another slot already holds the
    /// rectangle, or the rectangle's own validation error.
    pub fn replace(&mut self, index: usize, guide: CustomGuide) -> Result<(), CustomGuideError> {
        let guide = CustomGuide::new(guide.x, guide.y, guide.width, guide.height)?;
        if index >= self.len() {
            return Err(CustomGuideError::NoSuchGuide);
        }
        if self
            .as_slice()
            .iter()
            .enumerate()
            .any(|(other, stored)| other != index && *stored == guide)
        {
            return Err(CustomGuideError::Duplicate);
        }
        self.slots[index] = guide;
        Ok(())
    }

    /// Removes the rectangle at `index`, keeping the order; `false` when
    /// there is none.
    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.len() {
            return false;
        }
        let len = self.len();
        self.slots.copy_within(index + 1..len, index);
        self.len -= 1;
        self.slots[len - 1] = CustomGuide::default();
        true
    }
}

/// One safe-area guide selection.
#[allow(clippy::struct_excessive_bools)] // one independent guide switch each
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SafeAreaGuideSelection {
    /// The centered 93% action-safe rectangle.
    pub action: bool,
    /// The centered 90% title-safe rectangle.
    pub title: bool,
    /// The largest centered 4:3 cut.
    pub center_4_3: bool,
    /// The largest centered 16:9 cut.
    pub center_16_9: bool,
    /// The largest centered 9:16 cut.
    pub center_9_16: bool,
    /// Caller-positioned rectangles in basis points.
    pub custom: CustomGuides,
    /// Whether the selected guides are explicitly routed to non-operator
    /// outputs. Off by default: Program, recordings, streams, and logical
    /// outputs never show a guide unless this is set.
    pub outputs: bool,
}

impl Default for SafeAreaGuideSelection {
    /// Title safe on, operator only, matching the guide the console always
    /// drew.
    fn default() -> Self {
        Self {
            title: true,
            ..Self::NONE
        }
    }
}

impl SafeAreaGuideSelection {
    /// No guides and no output routing.
    pub const NONE: Self = Self {
        action: false,
        title: false,
        center_4_3: false,
        center_16_9: false,
        center_9_16: false,
        custom: CustomGuides::NONE,
        outputs: false,
    };

    /// Whether no guide is selected (output routing aside).
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        !(self.action
            || self.title
            || self.center_4_3
            || self.center_16_9
            || self.center_9_16
            || !self.custom.is_empty())
    }

    /// The canonical token list.
    #[must_use]
    pub fn tokens(&self) -> String {
        let mut tokens = Vec::new();
        for (on, token) in [
            (self.action, "action"),
            (self.title, "title"),
            (self.center_4_3, "4:3"),
            (self.center_16_9, "16:9"),
            (self.center_9_16, "9:16"),
        ] {
            if on {
                tokens.push(token.to_owned());
            }
        }
        tokens.extend(self.custom.as_slice().iter().map(|guide| guide.token()));
        if self.outputs {
            tokens.push("outputs".to_owned());
        }
        if tokens.is_empty() {
            "-".to_owned()
        } else {
            tokens.join(",")
        }
    }

    /// Parses a canonical token list; `None` for an unknown, repeated,
    /// invalid, over-bound, or empty token (use `-` for none). Presets and
    /// `outputs` may appear in any order; custom rectangles keep theirs.
    #[must_use]
    pub fn from_tokens(value: &str) -> Option<Self> {
        if value == "-" {
            return Some(Self::NONE);
        }
        let mut guides = Self::NONE;
        for token in value.split(',') {
            let slot = match token {
                "action" => &mut guides.action,
                "title" => &mut guides.title,
                "4:3" => &mut guides.center_4_3,
                "16:9" => &mut guides.center_16_9,
                "9:16" => &mut guides.center_9_16,
                "outputs" => &mut guides.outputs,
                _ => {
                    guides.custom.push(CustomGuide::from_token(token)?).ok()?;
                    continue;
                }
            };
            if *slot {
                return None;
            }
            *slot = true;
        }
        Some(guides)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_token_list_is_canonical_and_strict() {
        assert_eq!(SafeAreaGuideSelection::default().tokens(), "title");
        assert_eq!(SafeAreaGuideSelection::NONE.tokens(), "-");
        let mut all = SafeAreaGuideSelection {
            action: true,
            title: true,
            center_4_3: true,
            center_16_9: true,
            center_9_16: true,
            ..SafeAreaGuideSelection::NONE
        };
        assert_eq!(all.tokens(), "action,title,4:3,16:9,9:16");
        all.custom
            .push(CustomGuide::new(500, 250, 9000, 7500).unwrap())
            .unwrap();
        all.custom
            .push(CustomGuide::new(0, 0, 10_000, 10_000).unwrap())
            .unwrap();
        all.outputs = true;
        let tokens =
            "action,title,4:3,16:9,9:16,rect:500:250:9000:7500,rect:0:0:10000:10000,outputs";
        assert_eq!(all.tokens(), tokens);
        assert_eq!(SafeAreaGuideSelection::from_tokens(tokens), Some(all));
        let shuffled =
            "outputs,rect:500:250:9000:7500,9:16,action,rect:0:0:10000:10000,title,16:9,4:3";
        assert_eq!(SafeAreaGuideSelection::from_tokens(shuffled), Some(all));
        assert_eq!(
            SafeAreaGuideSelection::from_tokens("-"),
            Some(SafeAreaGuideSelection::NONE)
        );
        let routed_only = SafeAreaGuideSelection::from_tokens("outputs").unwrap();
        assert!(routed_only.is_empty() && routed_only.outputs);
        assert_eq!(routed_only.tokens(), "outputs");
    }

    #[test]
    fn invalid_tokens_are_refused() {
        for invalid in [
            "",
            "action,action",
            "safe",
            "4:2",
            "title,",
            "outputs,outputs",
            "-,title",
            "rect:1:2:3",
            "rect:1:2:3:4:5",
            "rect:1:2:3:",
            "rect:a:2:3:4",
            "rect:-1:2:3:4",
            "rect:+1:2:3:4",
            "rect:01:2:3:4",
            "rect:0:0:0:5",
            "rect:0:0:5:0",
            "rect:10001:0:1:1",
            "rect:5000:0:5001:5",
            "rect:0:5000:5:5001",
            "rect:70000:0:1:1",
            "rect:1:1:1:1,rect:1:1:1:1",
            "RECT:1:1:1:1",
        ] {
            assert_eq!(
                SafeAreaGuideSelection::from_tokens(invalid),
                None,
                "{invalid}"
            );
        }
        let nine = (0..9)
            .map(|index| format!("rect:{index}:0:100:100"))
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(SafeAreaGuideSelection::from_tokens(&nine), None);
        let eight = (0..8)
            .map(|index| format!("rect:{index}:0:100:100"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(SafeAreaGuideSelection::from_tokens(&eight).is_some());
    }

    #[test]
    fn custom_guides_validate_edit_and_clamp() {
        assert_eq!(
            CustomGuide::new(10_001, 0, 1, 1),
            Err(CustomGuideError::OutOfRange)
        );
        assert_eq!(CustomGuide::new(0, 0, 0, 1), Err(CustomGuideError::Empty));
        assert_eq!(
            CustomGuide::new(9_999, 0, 2, 1),
            Err(CustomGuideError::Overflow)
        );
        assert!(CustomGuide::new(9_999, 9_999, 1, 1).is_ok());
        assert_eq!(
            CustomGuide::clamped(9_999, 9_999, 500, 0),
            CustomGuide {
                x: 9_500,
                y: 9_999,
                width: 500,
                height: 1
            }
        );
        let mut list = CustomGuides::NONE;
        let first = CustomGuide::new(1, 1, 10, 10).unwrap();
        let second = CustomGuide::new(2, 2, 10, 10).unwrap();
        list.push(first).unwrap();
        list.push(second).unwrap();
        assert_eq!(list.push(first), Err(CustomGuideError::Duplicate));
        assert_eq!(
            list.replace(1, CustomGuide::new(3, 3, 10, 10).unwrap()),
            Ok(())
        );
        assert_eq!(list.replace(1, first), Err(CustomGuideError::Duplicate));
        assert_eq!(list.replace(2, first), Err(CustomGuideError::NoSuchGuide));
        let invalid = CustomGuide {
            x: 9999,
            y: 0,
            width: 9,
            height: 1,
        };
        assert_eq!(list.replace(0, invalid), Err(CustomGuideError::Overflow));
        assert_eq!(list.push(invalid), Err(CustomGuideError::Overflow));
        assert!(list.remove(0));
        assert!(!list.remove(1));
        assert_eq!(list.len(), 1);
        assert_eq!(list.as_slice()[0], CustomGuide::new(3, 3, 10, 10).unwrap());
        // A removed list equals one built directly (padding is zeroed).
        let mut direct = CustomGuides::NONE;
        direct
            .push(CustomGuide::new(3, 3, 10, 10).unwrap())
            .unwrap();
        assert_eq!(list, direct);
        for index in 0..MAX_CUSTOM_GUIDES {
            let guide = CustomGuide::new(u16::try_from(index).unwrap() + 100, 0, 5, 5).unwrap();
            let _ = list.push(guide);
        }
        assert_eq!(list.len(), MAX_CUSTOM_GUIDES);
        assert_eq!(
            list.push(CustomGuide::new(9000, 9000, 5, 5).unwrap()),
            Err(CustomGuideError::TooMany)
        );
    }

    #[test]
    fn custom_pixels_truncate_and_refuse_empty_rectangles() {
        let guide = CustomGuide::new(500, 250, 9000, 7500).unwrap();
        assert_eq!(guide.pixels(1920, 1080), Some([96, 27, 1728, 810]));
        // 3 * 1 / 10000 truncates to nothing.
        assert_eq!(CustomGuide::new(0, 0, 1, 1).unwrap().pixels(3, 3), None);
        assert_eq!(
            CustomGuide::new(0, 0, 10_000, 10_000).unwrap().pixels(7, 5),
            Some([0, 0, 7, 5])
        );
    }
}
