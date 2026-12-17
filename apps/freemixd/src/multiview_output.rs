//! Live daemon multiview output frames (SW-011, Protocol 2.184).
//!
//! A `multiview_frame_request` renders one persisted multiview slot from the
//! live show rather than the offline project bundle. A simulated daemon
//! resolves realized Program, Preview, Input, and Mix cells through the same
//! CPU monitor-tap source renderer as its monitor frames; a native daemon
//! uses its newest CPU source frames and composed Program/Preview monitor
//! pictures. Both then rasterize the slot's enabled labels, tally borders,
//! clock, and audio meters through `fm-compositor`'s overlay path.
//!
//! Jobs render off the session loop on the latest-wins worker and answer as
//! bounded QOI `multiview_frame` parts.

use std::collections::BTreeMap;
use std::sync::Arc;

use fm_auth::Policy;
use fm_compositor::{
    FitPolicy, MultiviewAudioMeter, MultiviewDefinition, MultiviewOverlayState, MultiviewSource,
    MultiviewTally, MultiviewView, render_multiview_frame_view_with_overlays,
};
use fm_control::ControlService;
use fm_daemon_journal::documents::DocumentPages;
use fm_daemon_render::monitor_tap::{RealizedMonitorState, SimulatedMonitorTap};
use fm_daemon_render::scene_render::{self, SceneSources};
use fm_engine::CompiledProjectGrades;
use fm_model::{MixFeed, Project};
use fm_protocol::{
    AUDIO_METER_LEVEL_SCALE, AudioMeterChannel, AudioMetersMessage, MultiviewFrameMessage,
    MultiviewFrameRequest, ServerIdentity, StructuredError, WireMultiviewView, encode_qoi_rgb,
    multiview_frame_parts,
};
use fm_title_render::TitleAssets;
use fm_types::InputId;
use fm_video::{ImageFrame, Rgba8};

use crate::scene_preview::LiveSourceFrames;
use crate::title_preview::{LatestWorker, refusal};

/// One live multiview frame to render.
pub(crate) struct MultiviewFrameJob {
    server: ServerIdentity,
    pub(crate) request_id: String,
    slot: u8,
    view: WireMultiviewView,
    frame: u64,
    width: u16,
    height: u16,
    definition: MultiviewDefinition,
    project: Project,
    /// The live realized state, for overlays and simulated cell pictures.
    state: RealizedMonitorState,
    grades: Arc<CompiledProjectGrades>,
    /// The realized `MixBank` frame for live Mix cells.
    mix_frame: fm_switcher::MixBankFrame,
    overlays: MultiviewOverlayState,
    /// The native daemon's newest CPU source frames (empty on simulated).
    live: LiveSourceFrames,
    /// The native daemon's latest composed Program/Preview monitor pictures.
    feed_frames: BTreeMap<MixFeed, Arc<ImageFrame>>,
    /// Whether this job belongs to a native daemon.
    native: bool,
}

impl MultiviewFrameJob {
    /// Renders the frame and splits its QOI stream into `multiview_frame`
    /// parts.
    ///
    /// # Errors
    ///
    /// A `render_failed` refusal when a cell has no live picture or the frame
    /// cannot be encoded.
    pub(crate) fn render(
        &self,
        titles: &Arc<TitleAssets>,
        documents: &Arc<DocumentPages>,
    ) -> Result<Vec<MultiviewFrameMessage>, StructuredError> {
        let image = if self.native {
            self.render_native()?
        } else {
            let mut tap = SimulatedMonitorTap::with_titles(Arc::clone(titles))
                .with_documents(Arc::clone(documents));
            tap.render_multiview_frame(
                &self.state,
                &self.project,
                Arc::clone(&self.grades),
                &self.mix_frame,
                &self.definition,
                compositor_view(self.view),
                &self.overlays,
                self.width,
                self.height,
            )
            .map_err(|error| refusal("render_failed", error))?
        };
        let qoi = encode_qoi_rgb(self.width, self.height, image.pixels(), image.stride(), 4)
            .map_err(|error| refusal("render_failed", error.to_string()))?;
        Ok(multiview_frame_parts(
            &self.server,
            &self.request_id,
            self.slot,
            self.view,
            self.frame,
            self.width,
            self.height,
            &qoi,
        ))
    }

    fn render_native(&self) -> Result<ImageFrame, StructuredError> {
        NativeMultiviewFrame {
            project: &self.project,
            state: &self.state,
            live: &self.live,
            feed_frames: &self.feed_frames,
            mix_frame: &self.mix_frame,
            frame: self.frame,
            width: self.width,
            height: self.height,
        }
        .render(&self.definition, compositor_view(self.view), &self.overlays)
    }
}

/// Native live sources and sizing for one multiview frame render.
struct NativeMultiviewFrame<'a> {
    project: &'a Project,
    state: &'a RealizedMonitorState,
    live: &'a LiveSourceFrames,
    feed_frames: &'a BTreeMap<MixFeed, Arc<ImageFrame>>,
    mix_frame: &'a fm_switcher::MixBankFrame,
    frame: u64,
    width: u16,
    height: u16,
}

impl NativeMultiviewFrame<'_> {
    fn render(
        &self,
        definition: &MultiviewDefinition,
        view: MultiviewView,
        overlays: &MultiviewOverlayState,
    ) -> Result<ImageFrame, StructuredError> {
        let width = u32::from(self.width);
        let height = u32::from(self.height);
        let mut frames = BTreeMap::new();
        for &source in &definition.sources {
            let image = match source {
                MultiviewSource::Program => self
                    .feed_frames
                    .get(&MixFeed::Program)
                    .map(|frame| frame.as_ref().clone())
                    .or_else(|| self.input_picture(self.state.program)),
                MultiviewSource::Preview => self
                    .feed_frames
                    .get(&MixFeed::Preview)
                    .map(|frame| frame.as_ref().clone())
                    .or_else(|| self.input_picture(self.state.preview)),
                MultiviewSource::Input(input) => self.input_picture(input),
                MultiviewSource::Mix(mix) => self.mix_picture(mix, 0),
            };
            let image = image.ok_or_else(|| {
                refusal(
                    "render_failed",
                    format!("multiview cell source {source:?} has no live picture on this daemon"),
                )
            })?;
            frames.insert(source, image);
        }
        render_multiview_frame_view_with_overlays(
            definition,
            width,
            height,
            Rgba8::new(0, 0, 0, 255),
            0,
            FitPolicy::Fit,
            view,
            overlays,
            |source| frames.get(&source),
        )
        .map_err(|error| refusal("render_failed", error.to_string()))
    }

    fn input_picture(&self, input: InputId) -> Option<ImageFrame> {
        let width = u32::from(self.width);
        let height = u32::from(self.height);
        if let Some(frame) = self.live.sampled(input, width, height) {
            return Some(frame);
        }
        let pipeline = scene_render::simulated_pipeline(self.project, width, height)?;
        let entry = self
            .project
            .inputs()
            .iter()
            .find(|candidate| candidate.id == input)?;
        pipeline.leaf(entry, self.frame, width, height)
    }

    fn mix_picture(&self, mix: u8, depth: u8) -> Option<ImageFrame> {
        if usize::from(depth) > fm_model::MAX_SECONDARY_MIXES {
            return None;
        }
        if mix == fm_model::MAIN_MIX_NUMBER {
            return self
                .feed_frames
                .get(&MixFeed::Program)
                .map(|frame| frame.as_ref().clone())
                .or_else(|| self.input_picture(self.state.program));
        }
        let id = fm_switcher::MixId::new(mix)?;
        let frame = self.mix_frame.mix(id)?;
        self.mix_layer(frame.primary, depth + 1)
    }

    fn mix_layer(&self, layer: fm_switcher::MixLayer, depth: u8) -> Option<ImageFrame> {
        if usize::from(depth) > fm_model::MAX_SECONDARY_MIXES {
            return None;
        }
        match layer {
            fm_switcher::MixLayer::Input(input) => self.input_picture(input),
            fm_switcher::MixLayer::Mix { mix, .. } => {
                let frame = self.mix_frame.mix(mix)?;
                self.mix_layer(frame.primary, depth + 1)
            }
            fm_switcher::MixLayer::Black => fm_video::solid_color(
                u32::from(self.width),
                u32::from(self.height),
                Rgba8::new(0, 0, 0, 255),
            )
            .ok(),
        }
    }
}

/// The finished answer to one peer's newest multiview frame request.
pub(crate) struct MultiviewFrameAnswer {
    pub(crate) request_id: String,
    pub(crate) parts: Result<Vec<MultiviewFrameMessage>, StructuredError>,
}

pub(crate) type MultiviewFrameWorker = LatestWorker<MultiviewFrameJob, MultiviewFrameAnswer>;

/// Starts the worker rendering live multiview frames with the daemon's loaded
/// title templates and document pages.
///
/// # Errors
///
/// Returns the operating system error when the worker thread cannot start.
pub(crate) fn spawn_worker(
    titles: Arc<TitleAssets>,
    documents: Arc<DocumentPages>,
) -> std::io::Result<MultiviewFrameWorker> {
    LatestWorker::spawn("freemixd-multiview-frame", move |job: MultiviewFrameJob| {
        let request_id = job.request_id.clone();
        let parts = job.render(&titles, &documents);
        MultiviewFrameAnswer { request_id, parts }
    })
}

/// Builds the requested SW-011 display multiview views for the native
/// daemon's shared per-frame project output pass. Every configured display
/// output selects at most one of the four slot views; a slot/view whose
/// definition or confidence mode is absent yields no request.
#[cfg(feature = "native-media")]
pub(crate) fn display_multiview_requests(
    control: &ControlService<Policy>,
    project: Option<&Project>,
    definitions: &[Option<MultiviewDefinition>; 2],
    live_meters: Option<&AudioMetersMessage>,
) -> [Option<freemixd::native_media::NativeDisplayMultiviewRequest>; 4] {
    let mut requests = std::array::from_fn(|_| None);
    let mut wanted = [false; 4];
    for config in control.show().display_outputs().values() {
        if let Some(index) =
            crate::native_stream_targets::multiview_display_texture_index(config.source)
        {
            wanted[index] = true;
        }
    }
    if !wanted.iter().any(|wanted| *wanted) {
        return requests;
    }
    let Some(project) = project else {
        return requests;
    };
    let state = RealizedMonitorState::from_control(control);
    let clock = crate::transport::wall_now()
        .unix_seconds()
        .rem_euclid(86_400);
    let clock_time_nanos = u64::try_from(clock).unwrap_or(0) * 1_000_000_000;
    for (index, wanted) in wanted.into_iter().enumerate() {
        if !wanted {
            continue;
        }
        let (slot, view) = match index {
            0 => (1_u8, MultiviewView::Multiview),
            1 => (1_u8, MultiviewView::Confidence),
            2 => (2_u8, MultiviewView::Multiview),
            _ => (2_u8, MultiviewView::Confidence),
        };
        let Some(definition) = definitions[usize::from(slot - 1)].as_ref() else {
            continue;
        };
        if view == MultiviewView::Confidence
            && matches!(definition.confidence, fm_compositor::ConfidenceMode::None)
        {
            continue;
        }
        let overlays = overlay_state(project, &state, definition, clock_time_nanos, live_meters);
        requests[index] = Some(freemixd::native_media::NativeDisplayMultiviewRequest {
            definition: definition.clone(),
            view,
            overlays,
            preview: state.preview,
        });
    }
    requests
}

/// Overlay data for one live multiview slot: project input names for labels,
/// realized Program/Preview tally, static stereo meter levels from persisted
/// strip controls, and the wall clock in UTC.
pub(crate) fn overlay_state(
    project: &Project,
    state: &RealizedMonitorState,
    definition: &MultiviewDefinition,
    clock_time_nanos: u64,
    live_meters: Option<&AudioMetersMessage>,
) -> MultiviewOverlayState {
    let mut overlays = MultiviewOverlayState::new().with_clock(clock_text(clock_time_nanos));
    for &source in &definition.sources {
        overlays = overlays
            .with_label(
                source,
                source_label(project, source, state.program, state.preview),
            )
            .with_tally(source, source_tally(source, state.program, state.preview));
    }
    for &source in &definition.audio_meters {
        overlays = overlays.with_meter(
            source,
            source_meter(project, source, state.program, state.preview, live_meters),
        );
    }
    overlays
}

fn compositor_view(view: WireMultiviewView) -> MultiviewView {
    match view {
        WireMultiviewView::Multiview => MultiviewView::Multiview,
        WireMultiviewView::Confidence => MultiviewView::Confidence,
    }
}

fn project_input_name(project: &Project, input: InputId) -> Option<&str> {
    project
        .inputs()
        .iter()
        .find(|entry| entry.id == input)
        .map(|entry| entry.name.as_str())
}

fn source_label(
    project: &Project,
    source: MultiviewSource,
    program: InputId,
    preview: InputId,
) -> String {
    match source {
        MultiviewSource::Program => project_input_name(project, program)
            .map_or_else(|| source.default_label(), |name| format!("PGM {name}")),
        MultiviewSource::Preview => project_input_name(project, preview)
            .map_or_else(|| source.default_label(), |name| format!("PVW {name}")),
        MultiviewSource::Input(input) => {
            project_input_name(project, input).map_or_else(|| source.default_label(), str::to_owned)
        }
        MultiviewSource::Mix(_) => source.default_label(),
    }
}

fn source_tally(source: MultiviewSource, program: InputId, preview: InputId) -> MultiviewTally {
    match source {
        MultiviewSource::Program => MultiviewTally::Program,
        MultiviewSource::Preview => MultiviewTally::Preview,
        MultiviewSource::Input(input) if input.get() == program.get() => MultiviewTally::Program,
        MultiviewSource::Input(input) if input.get() == preview.get() => MultiviewTally::Preview,
        MultiviewSource::Input(_) | MultiviewSource::Mix(_) => MultiviewTally::Off,
    }
}

fn source_meter(
    project: &Project,
    source: MultiviewSource,
    program: InputId,
    preview: InputId,
    live_meters: Option<&AudioMetersMessage>,
) -> MultiviewAudioMeter {
    if let Some(meters) = live_meters {
        return live_source_meter(meters, source, preview);
    }
    let input = match source {
        MultiviewSource::Program => program,
        MultiviewSource::Preview => preview,
        MultiviewSource::Input(input) => input,
        MultiviewSource::Mix(_) => return MultiviewAudioMeter::SILENT,
    };
    let strip = project.input_audio_strip(input).unwrap_or_default();
    if strip.muted {
        return MultiviewAudioMeter::SILENT;
    }
    let db = strip.gain.get().clamp(-60_000, 12_000);
    let base = u32::try_from(db + 60_000).unwrap_or(0) * 255 / 72_000;
    let balance = strip.balance.get();
    let left_scale = if balance >= 0 {
        10_000 - balance
    } else {
        10_000
    };
    let right_scale = if balance < 0 {
        10_000 + balance
    } else {
        10_000
    };
    let level = |scale: i32| -> u8 {
        let scale = u32::try_from(scale.clamp(0, 10_000)).unwrap_or(0);
        u8::try_from(base.saturating_mul(scale) / 10_000).unwrap_or(0)
    };
    MultiviewAudioMeter::new(level(left_scale), level(right_scale))
}

fn meter_level(millionths: u32) -> u8 {
    let scale = u64::from(AUDIO_METER_LEVEL_SCALE);
    let scaled = u64::from(millionths.min(AUDIO_METER_LEVEL_SCALE)).saturating_mul(255);
    u8::try_from((scaled + scale / 2) / scale).unwrap_or(u8::MAX)
}

fn channel_pair(channels: &[AudioMeterChannel]) -> MultiviewAudioMeter {
    let Some(left) = channels.first() else {
        return MultiviewAudioMeter::SILENT;
    };
    let right = channels.get(1).unwrap_or(left);
    MultiviewAudioMeter::new(
        meter_level(left.peak_millionths),
        meter_level(right.peak_millionths),
    )
}

fn live_source_meter(
    meters: &AudioMetersMessage,
    source: MultiviewSource,
    preview: InputId,
) -> MultiviewAudioMeter {
    match source {
        MultiviewSource::Program | MultiviewSource::Mix(1) => channel_pair(&meters.master),
        MultiviewSource::Preview => meters
            .inputs
            .iter()
            .find(|entry| entry.input.to_domain() == preview)
            .map_or(MultiviewAudioMeter::SILENT, |entry| {
                channel_pair(&entry.channels)
            }),
        MultiviewSource::Input(input) => meters
            .inputs
            .iter()
            .find(|entry| entry.input.to_domain() == input)
            .map_or(MultiviewAudioMeter::SILENT, |entry| {
                channel_pair(&entry.channels)
            }),
        MultiviewSource::Mix(_) => MultiviewAudioMeter::SILENT,
    }
}

fn clock_text(clock_time_nanos: u64) -> String {
    let seconds = clock_time_nanos / 1_000_000_000;
    let hours = (seconds / 3600) % 24;
    let minutes = (seconds / 60) % 60;
    let seconds = seconds % 60;
    format!("{hours:02}:{minutes:02}:{seconds:02}")
}

/// Prepares one live multiview job from the session loop's current state.
#[allow(clippy::too_many_arguments)] // the request, live state, and native snapshot
pub(crate) fn prepare_job(
    control: &ControlService<Policy>,
    project: &Project,
    server: &ServerIdentity,
    request: &MultiviewFrameRequest,
    definition: MultiviewDefinition,
    grades: Arc<CompiledProjectGrades>,
    state: &RealizedMonitorState,
    live: LiveSourceFrames,
    feed_frames: BTreeMap<MixFeed, Arc<ImageFrame>>,
    native: bool,
    live_meters: Option<&AudioMetersMessage>,
) -> MultiviewFrameJob {
    let clock = crate::transport::wall_now()
        .unix_seconds()
        .rem_euclid(86_400);
    let clock_time_nanos = u64::try_from(clock).unwrap_or(0) * 1_000_000_000;
    let overlays = overlay_state(project, state, &definition, clock_time_nanos, live_meters);
    MultiviewFrameJob {
        server: server.clone(),
        request_id: request.request_id.clone(),
        slot: request.slot,
        view: request.view,
        frame: control.frame_cursor(),
        width: request.width,
        height: request.height,
        definition,
        project: project.clone(),
        state: state.clone(),
        grades,
        mix_frame: control.realized_mix_frame().clone(),
        overlays,
        live,
        feed_frames,
        native,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fm_types::ProjectId;

    fn meters(sequence: u64) -> AudioMetersMessage {
        AudioMetersMessage {
            server: ServerIdentity {
                engine_id: "engine".into(),
                project_id: ProjectId::new(core::num::NonZeroU128::MIN).to_string(),
                state_epoch: 1,
                log_id: "log".into(),
            },
            sequence,
            frame: 4,
            start_sample: 0,
            end_sample: 480,
            master: vec![
                AudioMeterChannel {
                    peak_millionths: 1_000_000,
                    rms_millionths: 500_000,
                },
                AudioMeterChannel {
                    peak_millionths: 500_000,
                    rms_millionths: 250_000,
                },
            ],
            inputs: vec![fm_protocol::InputAudioMeters {
                input: fm_protocol::WireInputId::from_domain(InputId::new(
                    core::num::NonZeroU128::new(3).unwrap(),
                )),
                channels: vec![AudioMeterChannel {
                    peak_millionths: 250_000,
                    rms_millionths: 100_000,
                }],
            }],
            monitor: None,
            dynamics: Vec::new(),
            loudness: Vec::new(),
            aux: Vec::new(),
        }
    }

    #[test]
    fn chosen_live_meters_read_master_and_input_peaks() {
        let message = meters(1);
        assert_eq!(
            live_source_meter(
                &message,
                MultiviewSource::Program,
                InputId::new(core::num::NonZeroU128::new(2).unwrap())
            ),
            MultiviewAudioMeter::new(255, 128)
        );
        assert_eq!(
            live_source_meter(
                &message,
                MultiviewSource::Mix(1),
                InputId::new(core::num::NonZeroU128::new(2).unwrap())
            ),
            MultiviewAudioMeter::new(255, 128)
        );
        // A mono input duplicates its channel to both stereo bars.
        assert_eq!(
            live_source_meter(
                &message,
                MultiviewSource::Input(InputId::new(core::num::NonZeroU128::new(3).unwrap())),
                InputId::new(core::num::NonZeroU128::new(2).unwrap())
            ),
            MultiviewAudioMeter::new(64, 64)
        );
        // Missing inputs and secondary mixes stay silent.
        assert_eq!(
            live_source_meter(
                &message,
                MultiviewSource::Input(InputId::new(core::num::NonZeroU128::new(9).unwrap())),
                InputId::new(core::num::NonZeroU128::new(2).unwrap())
            ),
            MultiviewAudioMeter::SILENT
        );
        assert_eq!(
            live_source_meter(
                &message,
                MultiviewSource::Mix(2),
                InputId::new(core::num::NonZeroU128::new(2).unwrap())
            ),
            MultiviewAudioMeter::SILENT
        );
        assert_eq!(meter_level(0), 0);
        assert_eq!(meter_level(1_000_000), 255);
        assert_eq!(meter_level(2_000_000), 255);
    }
}
