//! Operator safe-area and aspect-ratio guides (SW-014).
//!
//! The guides are an operator-view preference: Program, Preview, recordings,
//! and streams never render them unless the project explicitly routes them to
//! outputs. Action and title safe are the centered 93% and 90% SMPTE
//! rectangles; the center cuts are the largest centered rectangles of one
//! aspect ratio, so a 9:16 cut on a landscape canvas outlines the portrait
//! strip a fill crop keeps; custom guides are caller rectangles in basis
//! points of each canvas dimension.
//!
//! All geometry is derived with the compositor's integer rules (truncating
//! percentages, rounded centered cuts, truncating basis points) from the
//! canvas dimensions and then normalized, so the same preset lands on the same
//! relative place at any console size.

use egui::{Color32, Painter, Rect, Stroke, Vec2, pos2};

use crate::theme::{AMBER, PREVIEW, PROGRAM, border_color};

/// Which guides the operator asked to see: the shared project selection.
pub type SafeAreaGuides = fm_types::SafeAreaGuideSelection;

/// This console selection from the project's replicated wire form.
#[must_use]
pub const fn from_wire(guides: fm_protocol::WireSafeAreaGuides) -> SafeAreaGuides {
    guides
}

/// The project wire form of a console selection.
#[must_use]
pub const fn to_wire(guides: SafeAreaGuides) -> fm_protocol::WireSafeAreaGuides {
    guides
}

/// Applies one local preference line; `false` for a key this selection does
/// not own or a value it refuses. Keys are `safe_areas.<name> = on|off` for
/// the presets and `outputs`, and `safe_areas.custom = -|rect:X:Y:W:H,...`.
pub fn apply_preference(guides: &mut SafeAreaGuides, key: &str, value: &str) -> bool {
    let Some(name) = key.strip_prefix("safe_areas.") else {
        return false;
    };
    if name == "custom" {
        let mut custom = fm_types::CustomGuides::NONE;
        if value != "-" {
            for token in value.split(',') {
                let Some(guide) = fm_types::CustomGuide::from_token(token) else {
                    return false;
                };
                if custom.push(guide).is_err() {
                    return false;
                }
            }
        }
        guides.custom = custom;
        return true;
    }
    let on = match value {
        "on" => true,
        "off" => false,
        _ => return false,
    };
    let slot = match name {
        "action" => &mut guides.action,
        "title" => &mut guides.title,
        "center_4_3" => &mut guides.center_4_3,
        "center_16_9" => &mut guides.center_16_9,
        "center_9_16" => &mut guides.center_9_16,
        "outputs" => &mut guides.outputs,
        _ => return false,
    };
    *slot = on;
    true
}

/// The preference lines that reproduce a selection.
#[must_use]
pub fn preference_entries(guides: &SafeAreaGuides) -> Vec<(&'static str, String)> {
    let mut entries: Vec<(&'static str, String)> = [
        ("safe_areas.action", guides.action),
        ("safe_areas.title", guides.title),
        ("safe_areas.center_4_3", guides.center_4_3),
        ("safe_areas.center_16_9", guides.center_16_9),
        ("safe_areas.center_9_16", guides.center_9_16),
        ("safe_areas.outputs", guides.outputs),
    ]
    .into_iter()
    .map(|(key, on)| (key, if on { "on" } else { "off" }.to_owned()))
    .collect();
    let custom = if guides.custom.is_empty() {
        "-".to_owned()
    } else {
        guides
            .custom
            .as_slice()
            .iter()
            .map(|guide| guide.token())
            .collect::<Vec<_>>()
            .join(",")
    };
    entries.push(("safe_areas.custom", custom));
    entries
}

/// The truncated pixel rectangles `[x, y, width, height]` to draw on a
/// `width` x `height` canvas, in operator order: action, title, the center
/// cuts, then each custom rectangle. A custom rectangle that truncates to
/// nothing on this canvas is omitted, exactly where the compositor refuses it.
#[must_use]
pub fn pixel_rects(
    guides: &SafeAreaGuides,
    width: u32,
    height: u32,
) -> Vec<(SafeAreaKind, [u32; 4])> {
    let mut rects = Vec::new();
    if width == 0 || height == 0 {
        return rects;
    }
    if guides.action {
        rects.push((SafeAreaKind::Action, percent(width, height, 93)));
    }
    if guides.title {
        rects.push((SafeAreaKind::Title, percent(width, height, 90)));
    }
    for (enabled, aspect_width, aspect_height) in [
        (guides.center_4_3, 4, 3),
        (guides.center_16_9, 16, 9),
        (guides.center_9_16, 9, 16),
    ] {
        if enabled {
            rects.push((
                SafeAreaKind::CenterCut,
                center_cut(width, height, aspect_width, aspect_height),
            ));
        }
    }
    for guide in guides.custom.as_slice() {
        if let Some(rect) = guide.pixels(width, height) {
            rects.push((SafeAreaKind::Custom, rect));
        }
    }
    rects
}

/// The normalized rectangles to draw, from [`pixel_rects`].
#[must_use]
pub(crate) fn rects(
    guides: &SafeAreaGuides,
    width: u32,
    height: u32,
) -> Vec<(SafeAreaKind, [f32; 4])> {
    pixel_rects(guides, width, height)
        .into_iter()
        .map(|(kind, [x, y, w, h])| (kind, normalize(width, height, x, y, w, h)))
        .collect()
}

/// Which style a guide is drawn in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SafeAreaKind {
    Action,
    Title,
    CenterCut,
    Custom,
}

/// A centered rectangle at `percent` of each canvas dimension, in pixels.
fn percent(width: u32, height: u32, percent: u32) -> [u32; 4] {
    let guide_width = width * percent / 100;
    let guide_height = height * percent / 100;
    [
        (width - guide_width) / 2,
        (height - guide_height) / 2,
        guide_width,
        guide_height,
    ]
}

/// The largest centered rectangle with one aspect ratio, in pixels.
fn center_cut(width: u32, height: u32, aspect_width: u32, aspect_height: u32) -> [u32; 4] {
    let wide = u128::from(width) * u128::from(aspect_height);
    let tall = u128::from(height) * u128::from(aspect_width);
    let (cut_width, cut_height) = match wide.cmp(&tall) {
        core::cmp::Ordering::Greater => (
            rounded_ratio(height, aspect_width, aspect_height, width),
            height,
        ),
        core::cmp::Ordering::Less => (
            width,
            rounded_ratio(width, aspect_height, aspect_width, height),
        ),
        core::cmp::Ordering::Equal => (width, height),
    };
    [
        (width - cut_width) / 2,
        (height - cut_height) / 2,
        cut_width,
        cut_height,
    ]
}

/// `value * numerator / denominator`, rounded half up and clamped into
/// `1..=maximum`.
fn rounded_ratio(value: u32, numerator: u32, denominator: u32, maximum: u32) -> u32 {
    let numerator = u128::from(value) * u128::from(numerator);
    let denominator = u128::from(denominator);
    let rounded = (2 * numerator + denominator) / (2 * denominator);
    u32::try_from(rounded).map_or(maximum, |rounded| rounded.clamp(1, maximum))
}

#[allow(clippy::cast_precision_loss)] // normalized guide geometry needs no more
fn normalize(width: u32, height: u32, x: u32, y: u32, w: u32, h: u32) -> [f32; 4] {
    [
        x as f32 / width as f32,
        y as f32 / height as f32,
        w as f32 / width as f32,
        h as f32 / height as f32,
    ]
}

/// Draws every selected guide over one monitor's canvas area.
pub(crate) fn draw_guides(
    painter: &Painter,
    canvas: Rect,
    guides: SafeAreaGuides,
    size: (u16, u16),
) {
    let stroke = Stroke::new(crate::theme::line_width(), border_color());
    for (kind, [x, y, width, height]) in rects(&guides, u32::from(size.0), u32::from(size.1)) {
        let guide = Rect::from_min_size(
            pos2(
                canvas.min.x + canvas.width() * x,
                canvas.min.y + canvas.height() * y,
            ),
            Vec2::new(canvas.width() * width, canvas.height() * height),
        );
        let color = match kind {
            SafeAreaKind::Action => stroke.color,
            SafeAreaKind::Title => AMBER,
            SafeAreaKind::CenterCut => PROGRAM,
            SafeAreaKind::Custom => PREVIEW,
        };
        match kind {
            SafeAreaKind::CenterCut | SafeAreaKind::Custom => {
                painter.rect_stroke(
                    guide,
                    egui::CornerRadius::ZERO,
                    Stroke::new(stroke.width, color),
                    egui::StrokeKind::Inside,
                );
            }
            SafeAreaKind::Action | SafeAreaKind::Title => {
                let arm = (guide.width().min(guide.height()) * 0.08).max(8.0);
                let color = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 190);
                let stroke = Stroke::new(stroke.width, color);
                for (corner, dx, dy) in [
                    (guide.left_top(), arm, arm),
                    (guide.right_top(), -arm, arm),
                    (guide.left_bottom(), arm, -arm),
                    (guide.right_bottom(), -arm, -arm),
                ] {
                    painter.line_segment([corner, corner + Vec2::new(dx, 0.0)], stroke);
                    painter.line_segment([corner, corner + Vec2::new(0.0, dy)], stroke);
                }
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::float_cmp)] // exact normalized geometry
mod tests {
    use super::*;
    use fm_types::{CustomGuide, CustomGuides};

    fn selection(action: bool, title: bool, cuts: [bool; 3]) -> SafeAreaGuides {
        SafeAreaGuides {
            action,
            title,
            center_4_3: cuts[0],
            center_16_9: cuts[1],
            center_9_16: cuts[2],
            ..SafeAreaGuides::NONE
        }
    }

    #[test]
    fn presets_land_at_the_documented_relative_places() {
        let guides = selection(true, true, [false, false, true]);
        let rects = rects(&guides, 1920, 1080);
        assert_eq!(rects.len(), 3);
        assert_eq!(rects[0].0, SafeAreaKind::Action);
        assert_eq!(
            rects[0].1,
            [
                67.0 / 1920.0,
                38.0 / 1080.0,
                1785.0 / 1920.0,
                1004.0 / 1080.0
            ]
        );
        assert_eq!(rects[1].0, SafeAreaKind::Title);
        assert_eq!(
            rects[1].1,
            [
                96.0 / 1920.0,
                54.0 / 1080.0,
                1728.0 / 1920.0,
                972.0 / 1080.0
            ]
        );
        assert_eq!(rects[2].0, SafeAreaKind::CenterCut);
        assert_eq!(rects[2].1, [656.0 / 1920.0, 0.0, 608.0 / 1920.0, 1.0]);
    }

    #[test]
    fn a_landscape_cut_on_a_portrait_canvas_centers_vertically() {
        let guides = selection(false, false, [true, true, false]);
        let rects = rects(&guides, 1080, 1920);
        assert_eq!(rects.len(), 2);
        assert_eq!(rects[0].1, [0.0, 555.0 / 1920.0, 1.0, 810.0 / 1920.0]);
        assert_eq!(rects[1].1, [0.0, 656.0 / 1920.0, 1.0, 608.0 / 1920.0]);
    }

    #[test]
    fn custom_guides_truncate_in_basis_points_and_skip_empty_rectangles() {
        let mut guides = SafeAreaGuides::NONE;
        guides
            .custom
            .push(CustomGuide::new(500, 250, 9000, 7500).unwrap())
            .unwrap();
        guides
            .custom
            .push(CustomGuide::new(0, 0, 1, 1).unwrap())
            .unwrap();
        // 1080 * 250 / 10000 truncates to 27, and the 1 bp guide truncates to
        // nothing on both canvases, exactly where the compositor refuses it.
        assert_eq!(
            pixel_rects(&guides, 1920, 1080),
            vec![(SafeAreaKind::Custom, [96, 27, 1728, 810])]
        );
        assert_eq!(
            pixel_rects(&guides, 3, 3),
            vec![(SafeAreaKind::Custom, [0, 0, 2, 2])]
        );
        assert!(pixel_rects(&guides, 0, 10).is_empty());
        let normalized = rects(&guides, 1920, 1080);
        assert_eq!(
            normalized[0].1,
            [
                96.0 / 1920.0,
                27.0 / 1080.0,
                1728.0 / 1920.0,
                810.0 / 1080.0
            ]
        );
    }

    #[test]
    fn the_wire_form_round_trips_every_switch() {
        let mut guides = selection(true, false, [true, true, false]);
        guides.outputs = true;
        guides
            .custom
            .push(CustomGuide::new(1, 2, 3, 4).unwrap())
            .unwrap();
        assert_eq!(from_wire(to_wire(guides)), guides);
    }

    #[test]
    fn preference_lines_round_trip_every_switch() {
        let mut guides = selection(true, false, [false, true, true]);
        guides.outputs = true;
        guides
            .custom
            .push(CustomGuide::new(100, 200, 300, 400).unwrap())
            .unwrap();
        guides
            .custom
            .push(CustomGuide::new(5000, 5000, 5000, 5000).unwrap())
            .unwrap();
        let mut parsed = SafeAreaGuides::default();
        for (key, value) in preference_entries(&guides) {
            assert!(apply_preference(&mut parsed, key, &value), "{key}");
        }
        assert_eq!(parsed, guides);
        assert!(!apply_preference(&mut parsed, "layout.program", "on"));
        // A malformed or over-bound custom line is refused and changes nothing.
        let before = parsed;
        for bad in [
            "rect:1:2:3",
            "rect:0:0:0:1",
            "rect:9000:0:2000:1",
            "rect:1:1:1:1,rect:1:1:1:1",
            "",
            "rect:1:1:1:1,",
        ] {
            assert!(
                !apply_preference(&mut parsed, "safe_areas.custom", bad),
                "{bad}"
            );
            assert_eq!(parsed, before, "{bad}");
        }
        assert!(!apply_preference(
            &mut parsed,
            "safe_areas.outputs",
            "maybe"
        ));
        assert!(apply_preference(&mut parsed, "safe_areas.custom", "-"));
        assert_eq!(parsed.custom, CustomGuides::NONE);
    }
}
