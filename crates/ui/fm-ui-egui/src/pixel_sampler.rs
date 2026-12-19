//! Pixel sampler for live monitor pictures (SW-010).
//!
//! Reads one pixel at a pointer position inside a letterboxed live monitor
//! picture and reports its RGBA colour, BT.709 limited-range luma/chroma
//! triple, image coordinates, and source frame identity.

use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2};
use fm_protocol::{MonitorImage, MonitorTap};

/// Paints the sampler crosshair under the pointer: a white cross with a
/// dark backing so it stays visible on any live picture.
pub(crate) fn paint_sampler_crosshair(painter: &Painter, at: Pos2) {
    const ARMS: [(f32, f32); 4] = [(8.0, 0.0), (-8.0, 0.0), (0.0, 8.0), (0.0, -8.0)];
    let dark = Stroke::new(2.0, Color32::from_black_alpha(200));
    let white = Stroke::new(1.0, Color32::WHITE);
    for (dx, dy) in ARMS {
        painter.line_segment([at, at + Vec2::new(dx, dy)], dark);
    }
    for (dx, dy) in ARMS {
        painter.line_segment([at, at + Vec2::new(dx, dy)], white);
    }
    painter.circle_stroke(at, 4.0, dark);
    painter.circle_stroke(at, 4.0, white);
}

/// One sampled pixel from a live monitor picture.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct PixelSample {
    pub(crate) tap: MonitorTap,
    pub(crate) x: u16,
    pub(crate) y: u16,
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) red: u8,
    pub(crate) green: u8,
    pub(crate) blue: u8,
    /// BT.709 limited-range luma (`16..=235`).
    pub(crate) luma: u8,
    /// BT.709 limited-range Cb (`16..=240`).
    pub(crate) cb: u8,
    /// BT.709 limited-range Cr (`16..=240`).
    pub(crate) cr: u8,
    pub(crate) frame: u64,
    pub(crate) sequence: u64,
}

impl PixelSample {
    /// The sampled RGB colour as uppercase `#RRGGBB`.
    #[must_use]
    pub(crate) fn hex(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.red, self.green, self.blue)
    }
}

fn clamp_u8(value: i32) -> u8 {
    u8::try_from(value.clamp(0, 255)).unwrap_or(0)
}

/// Maps pointer `pointer` inside the letterboxed image rectangle `image_rect`
/// to an image pixel coordinate `(x, y)` for a `width`x`height` image.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
pub(crate) fn pixel_coordinates(
    pointer: Pos2,
    image_rect: Rect,
    width: u16,
    height: u16,
) -> Option<(u16, u16)> {
    if width == 0 || height == 0 || image_rect.width() <= 0.0 || image_rect.height() <= 0.0 {
        return None;
    }
    if pointer.x < image_rect.left()
        || pointer.x > image_rect.right()
        || pointer.y < image_rect.top()
        || pointer.y > image_rect.bottom()
    {
        return None;
    }
    let fx = ((pointer.x - image_rect.left()) / image_rect.width()).clamp(0.0, 0.999_999);
    let fy = ((pointer.y - image_rect.top()) / image_rect.height()).clamp(0.0, 0.999_999);
    let x = ((fx * f32::from(width)).floor() as u32).min(u32::from(width) - 1);
    let y = ((fy * f32::from(height)).floor() as u32).min(u32::from(height) - 1);
    Some((u16::try_from(x).ok()?, u16::try_from(y).ok()?))
}

/// Samples pixel `(x, y)` of `image` using the same BT.709 limited-range
/// integer luma/chroma mapping as `fm-scopes`' scope analysis.
#[must_use]
pub(crate) fn sample_pixel(
    tap: MonitorTap,
    image: &MonitorImage,
    x: u16,
    y: u16,
) -> Option<PixelSample> {
    if image.tap != tap || x >= image.width || y >= image.height {
        return None;
    }
    let width = usize::from(image.width);
    let height = usize::from(image.height);
    let expected = width.checked_mul(height)?.checked_mul(4)?;
    if image.rgba.len() != expected {
        return None;
    }
    let at = (usize::from(y) * width + usize::from(x)) * 4;
    let red = *image.rgba.get(at)?;
    let green = *image.rgba.get(at + 1)?;
    let blue = *image.rgba.get(at + 2)?;
    let red_i = i32::from(red);
    let green_i = i32::from(green);
    let blue_i = i32::from(blue);
    let luma = clamp_u8(16 + ((47 * red_i + 157 * green_i + 16 * blue_i + 128) >> 8));
    let cb = clamp_u8(128 + ((-26 * red_i - 86 * green_i + 112 * blue_i + 128) >> 8));
    let cr = clamp_u8(128 + ((112 * red_i - 102 * green_i - 10 * blue_i + 128) >> 8));
    Some(PixelSample {
        tap,
        x,
        y,
        width: image.width,
        height: image.height,
        red,
        green,
        blue,
        luma,
        cb,
        cr,
        frame: image.frame,
        sequence: image.sequence,
    })
}

/// Samples pixel `(x, y)` from the newest monitor image of `tap`.
#[must_use]
pub(crate) fn sample_monitor_image(
    tap: MonitorTap,
    images: &[Option<(MonitorImage, std::time::Instant)>; 2],
    x: u16,
    y: u16,
) -> Option<PixelSample> {
    let (image, _) = images.get(tap.index())?.as_ref()?;
    sample_pixel(tap, image, x, y)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use super::*;

    fn image(tap: MonitorTap) -> MonitorImage {
        MonitorImage {
            tap,
            sequence: 9,
            frame: 44,
            input: fm_protocol::WireInputId::new(core::num::NonZeroU128::new(1).unwrap()),
            origin: fm_protocol::MonitorFrameOrigin::Simulated,
            width: 2,
            height: 2,
            rgba: Arc::from(vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255,
            ]),
        }
    }

    #[test]
    fn pointer_maps_inside_the_letterboxed_picture_to_clamped_pixels() {
        let rect = Rect::from_min_max(egui::pos2(10.0, 20.0), egui::pos2(110.0, 70.0));
        assert_eq!(
            pixel_coordinates(egui::pos2(10.0, 20.0), rect, 4, 3),
            Some((0, 0))
        );
        assert_eq!(
            pixel_coordinates(egui::pos2(109.9, 69.9), rect, 4, 3),
            Some((3, 2))
        );
        assert_eq!(
            pixel_coordinates(egui::pos2(60.0, 45.0), rect, 4, 3),
            Some((2, 1))
        );
        assert_eq!(pixel_coordinates(egui::pos2(9.9, 45.0), rect, 4, 3), None);
        assert_eq!(pixel_coordinates(egui::pos2(60.0, 70.1), rect, 4, 3), None);
        assert_eq!(pixel_coordinates(egui::pos2(60.0, 45.0), rect, 0, 3), None);
    }

    #[test]
    fn sample_reports_rgb_and_bt709_limited_luma_chroma() {
        let red = sample_pixel(MonitorTap::Program, &image(MonitorTap::Program), 0, 0).unwrap();
        assert_eq!(
            (red.x, red.y, red.width, red.height, red.frame, red.sequence),
            (0, 0, 2, 2, 44, 9)
        );
        assert_eq!((red.red, red.green, red.blue), (255, 0, 0));
        assert_eq!(red.hex(), "#FF0000");
        assert_eq!((red.luma, red.cb, red.cr), (63, 102, 240));
        let blue = sample_pixel(MonitorTap::Program, &image(MonitorTap::Program), 0, 1).unwrap();
        assert_eq!((blue.red, blue.green, blue.blue), (0, 0, 255));
        assert_eq!(blue.hex(), "#0000FF");
        assert_eq!(blue.luma, 32);
        assert_eq!(blue.cb, 240);
        assert_eq!(blue.cr, 118);

        assert_eq!(
            sample_pixel(MonitorTap::Preview, &image(MonitorTap::Program), 0, 0),
            None
        );
        assert_eq!(
            sample_pixel(MonitorTap::Program, &image(MonitorTap::Program), 2, 0),
            None
        );
        let mut malformed = image(MonitorTap::Program);
        malformed.rgba = Arc::from(vec![1, 2, 3]);
        assert_eq!(sample_pixel(MonitorTap::Program, &malformed, 0, 0), None);
    }

    #[test]
    fn monitor_image_lookup_reads_only_its_tap() {
        let now = Instant::now();
        let images = [
            Some((image(MonitorTap::Preview), now)),
            Some((image(MonitorTap::Program), now)),
        ];
        let sample = sample_monitor_image(MonitorTap::Program, &images, 1, 0).unwrap();
        assert_eq!((sample.red, sample.green, sample.blue), (0, 255, 0));
        assert_eq!(
            sample_monitor_image(MonitorTap::Preview, &[None, None], 0, 0),
            None
        );
    }
}
