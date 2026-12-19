//! Preview and Program monitor wells.
//!
//! Each well is a dark 16:9 surface. When the server delivers an encoded
//! fallback frame for the well's tap (Protocol 2.21 `monitor_frame`), the
//! decoded image is letterboxed into the surface with an explicit caption
//! naming its origin and size; otherwise the well shows the routed source
//! name and states that no video feed has arrived. A simulated frame shows
//! the realized source with its scene layers and, on Program, the active
//! overlays; Fade to Black is not composited into it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::{
    Align2, Color32, ColorImage, CornerRadius, FontFamily, FontId, Rect, Sense, Stroke, StrokeKind,
    TextureHandle, TextureId, TextureOptions, Ui, Vec2, pos2,
};
use fm_protocol::{MonitorFrameOrigin, MonitorImage, MonitorTap, WireInputId};
pub(crate) use fm_ui_model::monitor_frames::MonitorTapStatus;
#[cfg(test)]
pub(crate) use fm_ui_model::monitor_presentation::monitor_video_height;
pub(crate) use fm_ui_model::monitor_presentation::{
    Bus, DEFAULT_CANVAS, FrameFacts, MONITOR_HEADER_HEIGHT, MONITOR_METER_HEIGHT, PictureMode,
    fallback_input_name, input_name, label_for_input, monitor_caption_for_state,
};
#[cfg(test)]
pub(crate) use fm_ui_model::monitor_presentation::{
    monitor_caption, monitor_routing, picture_visible,
};
use fm_ui_model::{
    ClientView, FramePicture, FrameRejection, FrameState, MONITOR_STALE_AFTER_MS, MonitorFrames,
    StoredFrame,
};

use crate::l10n::{self, Arg, Msg};
use crate::pixel_sampler::{paint_sampler_crosshair, pixel_coordinates};
use crate::theme::{
    AMBER, MONITOR_BLACK, PREVIEW, PROGRAM, border_color, muted_color, raised_color, routing_color,
    text_color, text_dim_color,
};
use crate::{StudioConnectionStatus, StudioUiState};

/// A delivered frame older than this is shown dimmed and marked STALE.
#[allow(dead_code)] // mirrors the model threshold for callers comparing frame ages
pub(crate) const MONITOR_STALE_AFTER: Duration = Duration::from_millis(MONITOR_STALE_AFTER_MS);

/// Repaint cadence while any monitor shows a frame, so staleness is noticed
/// even when no new state arrives.
pub(crate) const MONITOR_REPAINT_INTERVAL: Duration = Duration::from_millis(250);

/// The tally colour of a monitor well's bus.
fn bus_color(bus: Bus) -> Color32 {
    match bus {
        Bus::Preview => PREVIEW,
        Bus::Program => PROGRAM,
    }
}

/// An uploaded monitor frame ready to paint.
#[derive(Clone, Copy, Debug)]
pub(crate) struct MonitorPicture {
    pub(crate) texture: TextureId,
    pub(crate) facts: FrameFacts,
    pub(crate) state: FrameState,
}

/// Largest rectangle with the image's aspect ratio centered inside `video`.
pub(crate) fn letterbox(video: Rect, width: u16, height: u16) -> Rect {
    if width == 0 || height == 0 || video.width() <= 0.0 || video.height() <= 0.0 {
        return video;
    }
    let (width, height) = (f32::from(width), f32::from(height));
    let scale = (video.width() / width).min(video.height() / height);
    Rect::from_center_size(video.center(), Vec2::new(width * scale, height * scale))
}

/// Fill of the well outside the canvas (pillar- or letterbox bars), a shade
/// apart from the canvas black so the canvas edge stays visible.
const PILLAR_BLACK: Color32 = Color32::from_rgb(13, 14, 17);

/// The canvas shape the monitor wells follow: the latest Program frame's
/// dimensions, else the latest Preview frame's, else the previous shape. The
/// client receives no project video settings, and the encoded fallback frames
/// keep the canvas aspect, so the frames are the shape's only source; keeping
/// the previous shape when frames lapse keeps the layout stable.
#[cfg(test)]
pub(crate) fn canvas_shape(
    images: &[Option<(MonitorImage, std::time::Instant)>; 2],
    previous: (u16, u16),
) -> (u16, u16) {
    [MonitorTap::Program, MonitorTap::Preview]
        .into_iter()
        .filter_map(|tap| images[tap.index()].as_ref())
        .map(|(image, _)| (image.width, image.height))
        .find(|(width, height)| *width > 0 && *height > 0)
        .unwrap_or(previous)
}

#[derive(Clone, Eq, PartialEq)]
struct UploadedMonitorFrame {
    pixels: Arc<[u8]>,
    handle: TextureHandle,
}

#[derive(Clone, Debug)]
struct ObservedMonitorFrame {
    sequence: u64,
    frame: u64,
    input: WireInputId,
    origin: MonitorFrameOrigin,
    width: u16,
    height: u16,
    received_at: Instant,
    pixels: Arc<[u8]>,
}

impl PartialEq for ObservedMonitorFrame {
    fn eq(&self, other: &Self) -> bool {
        self.sequence == other.sequence
            && self.frame == other.frame
            && self.input == other.input
            && self.origin == other.origin
            && self.width == other.width
            && self.height == other.height
            && self.received_at == other.received_at
            && Arc::ptr_eq(&self.pixels, &other.pixels)
    }
}

impl Eq for ObservedMonitorFrame {}

impl ObservedMonitorFrame {
    fn of(image: &MonitorImage, received_at: Instant) -> Self {
        Self {
            sequence: image.sequence,
            frame: image.frame,
            input: image.input,
            origin: image.origin,
            width: image.width,
            height: image.height,
            received_at,
            pixels: Arc::clone(&image.rgba),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct MonitorSession {
    connected: bool,
    view_epoch: Option<u64>,
    sources: [Option<WireInputId>; 2],
}

impl MonitorSession {
    fn from_state(state: &StudioUiState) -> Self {
        if state.connection_status != StudioConnectionStatus::Ready {
            return Self {
                connected: false,
                view_epoch: None,
                sources: [None, None],
            };
        }
        let view_epoch = state
            .view
            .as_ref()
            .map(|view| view.cursor.engine.state_epoch);
        let sources = state.view.as_ref().map_or([None, None], |view| {
            [
                Some(WireInputId::from_domain(view.switcher.realized.preview)),
                Some(WireInputId::from_domain(view.switcher.realized.program)),
            ]
        });
        Self {
            connected: true,
            view_epoch,
            sources,
        }
    }
}

/// Uploaded textures for the latest Preview and Program frames.
///
/// Frames are reduced through [`MonitorFrames`], so stale sequences, epoch and
/// source changes, malformed pictures and upload overflow reject before a
/// texture is touched. A frame is uploaded once per decoded pixel buffer
/// (`Arc` identity) and the texture is freed as soon as its tap has no frame.
#[derive(Clone, Default, Eq, PartialEq)]
pub(crate) struct MonitorTextures {
    slots: [Option<UploadedMonitorFrame>; 2],
    frames: MonitorFrames,
    view_epoch: Option<u64>,
    observed: [Option<ObservedMonitorFrame>; 2],
    origin: Option<Instant>,
}

impl std::fmt::Debug for MonitorTextures {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_list()
            .entries(
                self.slots
                    .iter()
                    .map(|slot| slot.as_ref().map(|slot| slot.handle.id())),
            )
            .finish()
    }
}

impl MonitorTextures {
    #[cfg(test)]
    pub(crate) fn with_upload_budget(upload_byte_budget: usize) -> Self {
        Self {
            frames: MonitorFrames::new(upload_byte_budget),
            ..Self::default()
        }
    }

    /// Uploads changed frames for a studio state, with its connection epoch
    /// and realized routing driving source/epoch invalidation.
    pub(crate) fn sync_state(&mut self, context: &egui::Context, state: &StudioUiState) {
        let session = MonitorSession::from_state(state);
        self.sync_session(context, &state.monitor_images, session);
    }

    #[allow(clippy::too_many_lines)] // one connection/epoch/source/upload pass
    fn sync_session(
        &mut self,
        context: &egui::Context,
        images: &[Option<(MonitorImage, Instant)>; 2],
        session: MonitorSession,
    ) {
        if !session.connected {
            if self.frames.is_connected() {
                self.frames.disconnect();
            }
            self.view_epoch = None;
            for tap in MonitorTap::ALL {
                self.slots[tap.index()] = None;
                self.observed[tap.index()] = images[tap.index()]
                    .as_ref()
                    .map(|(image, received_at)| ObservedMonitorFrame::of(image, *received_at));
            }
            return;
        }
        if !self.frames.is_connected() || self.view_epoch != session.view_epoch {
            let _ = self.frames.connect_monitor_session(session.view_epoch);
            self.view_epoch = session.view_epoch;
            for slot in &mut self.slots {
                *slot = None;
            }
        }
        if self.origin.is_none() {
            self.origin = images
                .iter()
                .flatten()
                .map(|(_, received_at)| *received_at)
                .min();
        }
        let mut changed: [Option<(FramePicture<WireInputId>, Instant)>; 2] = [None, None];
        for tap in MonitorTap::ALL {
            let index = tap.index();
            let observed = images[index]
                .as_ref()
                .map(|(image, received_at)| ObservedMonitorFrame::of(image, *received_at));
            if observed.is_none() {
                self.observed[index] = None;
                self.frames.remove_slot(tap);
                continue;
            }
            if self.observed[index].as_ref() == observed.as_ref() {
                continue;
            }
            self.observed[index] = observed;
            let Some(epoch) = self.frames.epoch() else {
                continue;
            };
            let Some((image, received_at)) = images[index].as_ref() else {
                continue;
            };
            let picture = FramePicture::from_monitor_image_ref(epoch, image);
            changed[index] = Some((picture, *received_at));
        }
        self.frames.route_monitor_sources(session.sources);
        if let Some(origin) = self.origin {
            for tap in MonitorTap::ALL {
                if let Some((picture, received_at)) = changed[tap.index()].take() {
                    let result = self
                        .frames
                        .ingest(tap, picture, instant_ms(origin, received_at));
                    if matches!(result, Err(FrameRejection::UploadBudgetExceeded { .. })) {
                        // The pending buffer is drained below; retry this
                        // unchanged observation once there is room for it.
                        self.observed[tap.index()] = None;
                    }
                }
            }
        }
        for tap in MonitorTap::ALL {
            if let Some(frame) = self.frames.take_upload(tap) {
                self.upload_frame(context, tap, &frame);
            }
            self.retain_only_uploaded_latest(tap);
        }
    }

    fn upload_frame(
        &mut self,
        context: &egui::Context,
        tap: MonitorTap,
        frame: &StoredFrame<WireInputId>,
    ) {
        if !frame.complete {
            return;
        }
        let index = tap.index();
        if self.slots[index]
            .as_ref()
            .is_some_and(|slot| Arc::ptr_eq(&slot.pixels, &frame.rgba))
        {
            return;
        }
        let color = ColorImage::from_rgba_unmultiplied(
            [usize::from(frame.width), usize::from(frame.height)],
            &frame.rgba,
        );
        if let Some(slot) = &mut self.slots[index] {
            slot.handle.set(color, TextureOptions::LINEAR);
            slot.pixels = Arc::clone(&frame.rgba);
        } else {
            let handle = context.load_texture(
                format!("fm-monitor-{}", tap.as_str()),
                color,
                TextureOptions::LINEAR,
            );
            self.slots[index] = Some(UploadedMonitorFrame {
                pixels: Arc::clone(&frame.rgba),
                handle,
            });
        }
    }

    fn retain_only_uploaded_latest(&mut self, tap: MonitorTap) {
        let index = tap.index();
        let keep = match self.frames.latest(tap) {
            Some(latest) if latest.complete => self.slots[index]
                .as_ref()
                .is_some_and(|slot| Arc::ptr_eq(&slot.pixels, &latest.rgba)),
            _ => false,
        };
        if !keep {
            self.slots[index] = None;
        }
    }

    fn now_ms(&self, now: Instant) -> u64 {
        self.origin.map_or(0, |origin| instant_ms(origin, now))
    }

    /// The paintable picture for `tap`, if its uploaded texture matches the
    /// newest stored frame and its classified state has a picture.
    pub(crate) fn picture_now(&self, tap: MonitorTap, now: Instant) -> Option<MonitorPicture> {
        let slot = self.slots[tap.index()].as_ref()?;
        let latest = self.frames.latest(tap)?;
        if !latest.complete || !Arc::ptr_eq(&slot.pixels, &latest.rgba) {
            return None;
        }
        let now_ms = self.now_ms(now);
        let status = self.frames.status(tap, now_ms);
        if !status.state.has_picture() {
            return None;
        }
        let age_ms = status.age_ms.unwrap_or_else(|| latest.age_ms(now_ms));
        Some(MonitorPicture {
            texture: slot.handle.id(),
            facts: FrameFacts {
                origin: latest.origin,
                input: latest.identity.source,
                width: latest.width,
                height: latest.height,
                age: Duration::from_millis(age_ms),
            },
            state: status.state,
        })
    }

    /// Classifies one tap at `now`.
    pub(crate) fn status(&self, tap: MonitorTap, now: Instant) -> MonitorTapStatus {
        MonitorTapStatus::from_frames(&self.frames, tap, self.now_ms(now))
    }

    /// Classifies both taps at `now`, in tap index order.
    pub(crate) fn statuses(&self, now: Instant) -> [MonitorTapStatus; 2] {
        MonitorTap::ALL.map(|tap| self.status(tap, now))
    }

    /// The canvas shape from accepted frames, retaining `previous` when none
    /// are complete.
    pub(crate) fn canvas_shape(&self, previous: (u16, u16)) -> (u16, u16) {
        self.frames
            .program_or_preview_dimensions()
            .unwrap_or(previous)
    }

    /// Whether any tap currently carries a native frame.
    pub(crate) fn native_runtime(&self) -> bool {
        self.frames.any_latest_origin(MonitorFrameOrigin::Native)
    }

    /// Whether a complete frame is stored, so the UI should keep repainting
    /// for stale aging.
    pub(crate) fn has_frames(&self) -> bool {
        self.frames.has_complete_picture()
    }

    #[cfg(test)]
    pub(crate) fn texture_id(&self, tap: MonitorTap) -> Option<TextureId> {
        self.slots[tap.index()]
            .as_ref()
            .map(|slot| slot.handle.id())
    }
}

/// Classifies the images currently held by a studio state at `now`, using
/// the same model, source routing, and upload budget as the shell.
pub(crate) fn state_statuses(state: &StudioUiState, now: Instant) -> [MonitorTapStatus; 2] {
    let session = MonitorSession::from_state(state);
    let mut frames = MonitorFrames::default();
    if !session.connected {
        return MonitorTap::ALL.map(|tap| MonitorTapStatus::from_frames(&frames, tap, 0));
    }
    let epoch = frames.connect_monitor_session(session.view_epoch);
    frames.route_monitor_sources(session.sources);
    let mut base = now;
    for tap in MonitorTap::ALL {
        if let Some((_, received_at)) = &state.monitor_images[tap.index()]
            && *received_at < base
        {
            base = *received_at;
        }
    }
    let to_ms = |instant: Instant| instant_ms(base, instant);
    for tap in MonitorTap::ALL {
        if let Some((image, received_at)) = &state.monitor_images[tap.index()] {
            let picture = FramePicture::from_monitor_image_ref(epoch, image);
            let _ = frames.ingest(tap, picture, to_ms(*received_at));
        }
    }
    let now_ms = to_ms(now);
    MonitorTap::ALL.map(|tap| MonitorTapStatus::from_frames(&frames, tap, now_ms))
}

/// Canvas shape from a studio state's images, retaining `previous` when the
/// state is disconnected or no complete frame is present.
pub(crate) fn state_canvas_shape(state: &StudioUiState, previous: (u16, u16)) -> (u16, u16) {
    let session = MonitorSession::from_state(state);
    if !session.connected {
        return previous;
    }
    let mut frames = MonitorFrames::default();
    let epoch = frames.connect_monitor_session(session.view_epoch);
    for tap in MonitorTap::ALL {
        if let Some((image, _)) = &state.monitor_images[tap.index()] {
            let picture = FramePicture::from_monitor_image_ref(epoch, image);
            let _ = frames.ingest(tap, picture, 0);
        }
    }
    frames.program_or_preview_dimensions().unwrap_or(previous)
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn instant_ms(origin: Instant, instant: Instant) -> u64 {
    duration_ms(instant.saturating_duration_since(origin))
}

/// Size and shape of one monitor well.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct WellShape {
    pub(crate) width: f32,
    pub(crate) video_height: f32,
    pub(crate) canvas: (u16, u16),
}

/// Draws one monitor well: its header plus a video area of
/// `shape.video_height`, with the canvas pillar- or letterboxed inside it.
#[allow(clippy::too_many_lines)] // one immediate-mode region
#[allow(clippy::too_many_arguments)] // monitor shape, picture, routing, guides, and sampler
pub(crate) fn draw_monitor(
    ui: &mut Ui,
    bus: Bus,
    view: Option<&ClientView>,
    shape: WellShape,
    picture: Option<MonitorPicture>,
    native_runtime: bool,
    safe_areas: crate::safe_areas::SafeAreaGuides,
    sampler_active: bool,
) -> Option<(u16, u16)> {
    let WellShape {
        width,
        video_height,
        canvas,
    } = shape;
    let routing = view.map(|view| bus.routing(l10n::locale(ui.ctx()), view));
    let fade_to_black = bus == Bus::Program
        && view.is_some_and(|view| view.switcher.desired_fade_to_black.target_active);
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(width, MONITOR_HEADER_HEIGHT + video_height),
        Sense::hover(),
    );
    if !ui.is_rect_visible(rect) {
        return None;
    }
    let l = l10n::locale(ui.ctx());
    let painter = ui.painter_at(rect.expand(1.0));
    let color = bus_color(bus);
    let header = Rect::from_min_size(rect.min, Vec2::new(width, MONITOR_HEADER_HEIGHT));
    let video = Rect::from_min_max(pos2(rect.min.x, header.max.y), rect.max);

    painter.rect_filled(
        header,
        CornerRadius {
            nw: 4,
            ne: 4,
            sw: 0,
            se: 0,
        },
        raised_color(),
    );
    // Tally bar along the top edge of the header.
    painter.rect_filled(
        Rect::from_min_size(header.min, Vec2::new(width, 3.0)),
        CornerRadius {
            nw: 4,
            ne: 4,
            sw: 0,
            se: 0,
        },
        color,
    );
    // The bus name sits on a solid tally chip, legible across the room as
    // on a hardware multiviewer label.
    let label_ink = if bus == Bus::Program {
        Color32::WHITE
    } else {
        Color32::BLACK
    };
    let label_galley = painter.layout_no_wrap(
        bus.label(l).to_owned(),
        FontId::new(12.5, FontFamily::Proportional),
        label_ink,
    );
    let chip = Rect::from_min_size(
        pos2(header.min.x + 6.0, header.center().y + 1.5 - 9.0),
        Vec2::new(label_galley.size().x + 14.0, 18.0),
    );
    painter.rect_filled(chip, CornerRadius::same(3), color);
    painter.galley(
        chip.center() - label_galley.size() / 2.0,
        label_galley,
        label_ink,
    );
    let bus_label = chip;
    // Overlay badges and the source name start after the label, whatever
    // the label's length in the console language.
    let label_end = bus_label.max.x.max(header.min.x + 70.0);
    if bus == Bus::Program
        && let Some(view) = view
    {
        // Confirmed active overlay channels keyed over Program (control state).
        let mut x = label_end + 10.0;
        for overlay in view
            .realized_overlays
            .iter()
            .filter(|overlay| overlay.active)
        {
            let badge =
                Rect::from_min_size(pos2(x, header.center().y - 7.0), Vec2::new(26.0, 15.0));
            painter.rect_filled(badge, CornerRadius::same(3), PROGRAM.gamma_multiply(0.25));
            painter.text(
                badge.center(),
                Align2::CENTER_CENTER,
                format!("O{}", overlay.channel),
                FontId::new(10.0, FontFamily::Proportional),
                PROGRAM,
            );
            x += 30.0;
        }
    }
    if let Some(routing) = &routing {
        // Leave room for the bus label and any overlay badges on the left.
        let overlays = if bus == Bus::Program {
            view.map_or(0, |view| {
                view.realized_overlays
                    .iter()
                    .filter(|overlay| overlay.active)
                    .count()
            })
        } else {
            0
        };
        #[allow(clippy::cast_precision_loss)] // at most eight overlay badges
        let reserved = label_end - header.min.x + 20.0 + overlays as f32 * 30.0;
        let galley = crate::theme::elided(
            &painter,
            &routing.realized.1,
            FontId::new(13.5, FontFamily::Proportional),
            text_color(),
            width - reserved - 10.0,
        );
        painter.galley(
            pos2(
                header.max.x - 10.0 - galley.size().x,
                header.center().y + 1.0 - galley.size().y / 2.0,
            ),
            galley,
            text_color(),
        );
    }

    let caption = monitor_caption_for_state(
        l,
        bus,
        picture.map(|picture| picture.facts),
        picture.map(|picture| picture.state),
        native_runtime,
    );
    // The canvas area inside the well; the rest is a darker pillar or letterbox.
    let canvas_area = letterbox(video, canvas.0, canvas.1);
    painter.rect_filled(video, CornerRadius::ZERO, PILLAR_BLACK);
    painter.rect_filled(canvas_area, CornerRadius::ZERO, MONITOR_BLACK);
    if let Some(picture) = picture.filter(|_| caption.picture != PictureMode::Hidden) {
        let tint = if caption.picture == PictureMode::Live {
            Color32::WHITE
        } else {
            Color32::from_gray(70)
        };
        painter.image(
            picture.texture,
            letterbox(canvas_area, picture.facts.width, picture.facts.height),
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            tint,
        );
    }
    crate::safe_areas::draw_guides(&painter, canvas_area, safe_areas, canvas);
    let live = caption.picture == PictureMode::Live;
    let mut sampled = None;
    let mut sampler_pointer = None;
    if sampler_active
        && live
        && let Some(picture) = picture
    {
        let image_rect = letterbox(canvas_area, picture.facts.width, picture.facts.height);
        if let Some(pointer) = response.hover_pos()
            && image_rect.contains(pointer)
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
            sampler_pointer = Some(pointer);
            sampled = pixel_coordinates(
                pointer,
                image_rect,
                picture.facts.width,
                picture.facts.height,
            );
        }
    }
    let center = video.center();
    let title_size = (width / 22.0).clamp(15.0, 30.0);
    if !live {
        if safe_areas.is_empty() {
            draw_safe_area(&painter, canvas_area);
        }
        let (title, size, title_color) = match &routing {
            Some(routing) => (routing.realized.1.as_str(), title_size, text_dim_color()),
            None => (
                l.text(Msg::RoutingUnavailable),
                title_size * 0.7,
                muted_color(),
            ),
        };
        let galley = crate::theme::elided(
            &painter,
            title,
            FontId::new(size, FontFamily::Proportional),
            title_color,
            video.width() - 48.0,
        );
        painter.galley(
            center - Vec2::new(0.0, title_size * 0.6) - galley.size() / 2.0,
            galley,
            title_color,
        );
    }
    if let Some(routing) = &routing
        && routing.desired.0 != routing.realized.0
    {
        let galley = crate::theme::elided(
            &painter,
            &l.format(
                Msg::MonitorDesired,
                &[("name", Arg::Str(&routing.desired.1))],
            ),
            FontId::new(12.0, FontFamily::Proportional),
            routing_color(routing.desired.0, routing.realized.0),
            video.width() - 48.0,
        );
        let text_rect = Align2::CENTER_CENTER
            .anchor_size(center + Vec2::new(0.0, title_size * 0.45), galley.size());
        if live {
            painter.rect_filled(
                text_rect.expand2(Vec2::new(6.0, 3.0)),
                CornerRadius::same(3),
                Color32::from_black_alpha(190),
            );
        }
        painter.galley(text_rect.min, galley, Color32::WHITE);
    }
    if live {
        let band = Rect::from_min_max(pos2(video.min.x, video.max.y - 22.0), video.max);
        painter.rect_filled(band, CornerRadius::ZERO, Color32::from_black_alpha(170));
        centered_line(
            &painter,
            band.center(),
            &caption.text,
            FontId::new(10.5, FontFamily::Proportional),
            text_dim_color(),
            video.width() - 16.0,
        );
    } else {
        centered_line(
            &painter,
            pos2(center.x, video.max.y - 30.0),
            &caption.text,
            FontId::new(10.5, FontFamily::Proportional),
            muted_color(),
            video.width() - 16.0,
        );
        centered_line(
            &painter,
            pos2(center.x, video.max.y - 16.0),
            l.text(Msg::MonitorRoutingFootnote),
            FontId::new(9.5, FontFamily::Proportional),
            crate::theme::faded(muted_color(), 0.75),
            video.width() - 16.0,
        );
    }
    let mut badge_right = canvas_area.max.x - 10.0;
    for badge in caption.badges.iter().rev() {
        let galley = painter.layout_no_wrap(
            l.tr(badge).to_owned(),
            FontId::new(10.0, FontFamily::Proportional),
            Color32::BLACK,
        );
        let badge_rect = Rect::from_min_max(
            pos2(
                badge_right - galley.size().x - 12.0,
                canvas_area.min.y + 10.0,
            ),
            pos2(badge_right, canvas_area.min.y + 28.0),
        );
        let fill = if *badge == Msg::BadgeStale.en() {
            muted_color()
        } else {
            AMBER
        };
        badge_backing(&painter, badge_rect);
        painter.rect_filled(badge_rect, CornerRadius::same(3), fill);
        painter.galley(
            Align2::CENTER_CENTER
                .anchor_size(badge_rect.center(), galley.size())
                .min,
            galley,
            Color32::BLACK,
        );
        badge_right = badge_rect.min.x - 6.0;
    }
    if fade_to_black {
        let badge = Rect::from_min_size(
            canvas_area.min + Vec2::new(10.0, 10.0),
            Vec2::new(44.0, 18.0),
        );
        badge_backing(&painter, badge);
        painter.rect_filled(badge, CornerRadius::same(3), PROGRAM);
        painter.text(
            badge.center(),
            Align2::CENTER_CENTER,
            "FTB",
            FontId::new(11.0, FontFamily::Proportional),
            Color32::WHITE,
        );
    }
    if let Some(pointer) = sampler_pointer {
        paint_sampler_crosshair(&painter, pointer);
    }
    painter.rect_stroke(
        rect,
        CornerRadius::same(4),
        Stroke::new(1.0, color.gamma_multiply(0.7)),
        StrokeKind::Inside,
    );
    let tooltip = match routing {
        Some(routing) => l.format(
            Msg::MonitorRoutingHover,
            &[
                ("bus", Arg::Str(bus.label(l))),
                ("desired", Arg::Str(&routing.desired.1)),
                ("realized", Arg::Str(&routing.realized.1)),
                ("note", Arg::Str(&caption.note)),
            ],
        ),
        None => caption.note,
    };
    response.on_hover_text(tooltip);
    sampled
}

/// The dB marks along a monitor's level strip.
const METER_MARKS: [i32; 6] = [-50, -40, -30, -20, -10, 0];

/// A level on the strip's 60 dB scale, `0.0..=1.0`, from a linear
/// amplitude in millionths.
fn level_fraction(millionths: u32) -> f32 {
    if millionths == 0 {
        return 0.0;
    }
    #[allow(clippy::cast_precision_loss)] // a meter reading needs no more
    let amplitude = millionths as f32 / 1_000_000.0;
    ((20.0 * amplitude.log10() + 60.0) / 60.0).clamp(0.0, 1.0)
}

/// The meter colour at `fraction` of the 60 dB scale: green to -18 dBFS,
/// amber to -6, red above, as on the mixer's strips.
fn level_color(fraction: f32) -> Color32 {
    if fraction > 54.0 / 60.0 {
        PROGRAM
    } else if fraction > 42.0 / 60.0 {
        AMBER
    } else {
        PREVIEW
    }
}

/// Draws the level strip under a monitor, `width` wide: the bus's audio
/// as horizontal stereo bars (Program: the master mix; Preview: the
/// previewed source's own level) over a dB scale, as a multiviewer shows
/// audio beside each picture. Bars stay empty without a meter feed.
pub(crate) fn draw_monitor_meters(
    ui: &mut Ui,
    bus: Bus,
    width: f32,
    channels: Option<&[fm_protocol::AudioMeterChannel]>,
) {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, MONITOR_METER_HEIGHT), Sense::hover());
    let l = l10n::locale(ui.ctx());
    response.on_hover_text(l.text(match bus {
        Bus::Program => Msg::MonitorMetersProgramHover,
        Bus::Preview => Msg::MonitorMetersPreviewHover,
    }));
    if !ui.is_rect_visible(rect) {
        return;
    }
    if channels.is_some() {
        ui.ctx().request_repaint_after(Duration::from_millis(100));
    }
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(3), raised_color());
    let font = FontId::new(crate::theme::legible(8.5), FontFamily::Monospace);
    let scale = Rect::from_min_max(
        pos2(rect.min.x + 8.0, rect.min.y + 5.0),
        pos2(rect.max.x - 12.0, rect.min.y + 21.0),
    );
    let bar_height = 7.0;
    for row in 0..2_usize {
        #[allow(clippy::cast_precision_loss)] // two rows
        let top = scale.min.y + row as f32 * (bar_height + 2.0);
        let bar = Rect::from_min_size(pos2(scale.min.x, top), Vec2::new(scale.width(), bar_height));
        painter.rect_filled(bar, CornerRadius::same(1), MONITOR_BLACK);
        let channel = channels.and_then(|channels| {
            channels
                .get(row)
                .or_else(|| (row == 1).then(|| channels.first()).flatten())
        });
        let Some(channel) = channel else {
            continue;
        };
        let rms = level_fraction(channel.rms_millionths);
        // Green, amber, and red zones, each up to the RMS level.
        let mut from = 0.0;
        for to in [42.0 / 60.0, 54.0 / 60.0, 1.0_f32] {
            let end = rms.min(to);
            if end > from {
                painter.rect_filled(
                    Rect::from_min_max(
                        pos2(bar.min.x + bar.width() * from, bar.min.y),
                        pos2(bar.min.x + bar.width() * end, bar.max.y),
                    ),
                    CornerRadius::ZERO,
                    level_color(end),
                );
            }
            from = to;
        }
        let peak = level_fraction(channel.peak_millionths);
        if peak > 0.0 {
            let x = bar.min.x + bar.width() * peak;
            painter.line_segment(
                [pos2(x, bar.min.y), pos2(x, bar.max.y)],
                Stroke::new(2.0, level_color(peak)),
            );
        }
    }
    for mark in METER_MARKS {
        #[allow(clippy::cast_precision_loss)] // small dB marks
        let x = scale.min.x + scale.width() * (mark as f32 + 60.0) / 60.0;
        painter.line_segment(
            [pos2(x, scale.max.y - 1.0), pos2(x, scale.max.y + 2.0)],
            Stroke::new(1.0, border_color()),
        );
        painter.text(
            pos2(x, scale.max.y + 3.0),
            Align2::CENTER_TOP,
            mark.to_string(),
            font.clone(),
            text_dim_color(),
        );
    }
}

/// A dark ring behind a badge drawn over the picture, so a badge keeps its
/// edge on any picture: an amber `SIMULATED` badge on an amber source (or a
/// red `FTB` badge on red) still reads as a badge, while on the usual dark
/// or mid-tone picture the ring disappears into it.
fn badge_backing(painter: &egui::Painter, badge: Rect) {
    painter.rect_filled(
        badge.expand(2.0),
        CornerRadius::same(5),
        Color32::from_black_alpha(215),
    );
}

/// One line of text centered on `center`, ending in `…` when it is wider
/// than `max_width` (long translated captions in narrow wells).
fn centered_line(
    painter: &egui::Painter,
    center: egui::Pos2,
    text: &str,
    font: FontId,
    color: Color32,
    max_width: f32,
) {
    let galley = crate::theme::elided(painter, text, font, color, max_width);
    painter.galley(center - galley.size() / 2.0, galley, color);
}

/// Faint title-safe corner marks so the empty well reads as a monitor.
fn draw_safe_area(painter: &egui::Painter, video: Rect) {
    let guide = Stroke::new(crate::theme::line_width(), border_color());
    let safe = video.shrink2(video.size() * 0.1);
    let arm = (safe.width().min(safe.height()) * 0.08).max(8.0);
    for (corner, dx, dy) in [
        (safe.left_top(), arm, arm),
        (safe.right_top(), -arm, arm),
        (safe.left_bottom(), arm, -arm),
        (safe.right_bottom(), -arm, -arm),
    ] {
        painter.line_segment([corner, corner + Vec2::new(dx, 0.0)], guide);
        painter.line_segment([corner, corner + Vec2::new(0.0, dy)], guide);
    }
}
