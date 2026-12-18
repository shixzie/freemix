//! egui drawing for operator safe-area and aspect-ratio guides (SW-014).
//!
//! The shared preference, wire conversion and normalized geometry live in
//! `fm_ui_model::safe_areas`; this module paints those rectangles in the
//! console palette and re-exports the model helpers so existing
//! `fm_ui_egui::safe_areas::*` paths stay stable.

use egui::{Color32, Painter, Rect, Stroke, Vec2, pos2};

use crate::theme::{AMBER, PREVIEW, PROGRAM, border_color};
pub use fm_ui_model::safe_areas::{
    SafeAreaGuides, SafeAreaKind, apply_preference, from_wire, normalized_rects, pixel_rects,
    preference_entries, to_wire,
};

/// Draws every selected guide over one monitor's canvas area.
pub(crate) fn draw_guides(
    painter: &Painter,
    canvas: Rect,
    guides: SafeAreaGuides,
    size: (u16, u16),
) {
    let stroke = Stroke::new(crate::theme::line_width(), border_color());
    for (kind, [x, y, width, height]) in
        normalized_rects(&guides, u32::from(size.0), u32::from(size.1))
    {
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
