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
    MultiviewTally, render_multiview_frame_with_overlays,
};
use fm_control::ControlService;
use fm_daemon_journal::documents::DocumentPages;
use fm_daemon_render::monitor_tap::{RealizedMonitorState, SimulatedMonitorTap};
use fm_daemon_render::scene_render::{self, SceneSources};
use fm_engine::CompiledProjectGrades;
use fm_model::{MixFeed, Project};
use fm_protocol::{
    MultiviewFrameMessage, MultiviewFrameRequest, ServerIdentity, StructuredError, encode_qoi_rgb,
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
            self.frame,
            self.width,
            self.height,
            &qoi,
        ))
    }

    fn render_native(&self) -> Result<ImageFrame, StructuredError> {
        let width = u32::from(self.width);
        let height = u32::from(self.height);
        let mut frames = BTreeMap::new();
        for &source in &self.definition.sources {
            let image = match source {
                MultiviewSource::Program => self
                    .feed_frames
                    .get(&MixFeed::Program)
                    .map(|frame| frame.as_ref().clone())
                    .or_else(|| self.native_input_picture(self.state.program)),
                MultiviewSource::Preview => self
                    .feed_frames
                    .get(&MixFeed::Preview)
                    .map(|frame| frame.as_ref().clone())
                    .or_else(|| self.native_input_picture(self.state.preview)),
                MultiviewSource::Input(input) => self.native_input_picture(input),
                MultiviewSource::Mix(mix) => self.native_mix_picture(mix, 0),
            };
            let image = image.ok_or_else(|| {
                refusal(
                    "render_failed",
                    format!("multiview cell source {source:?} has no live picture on this daemon"),
                )
            })?;
            frames.insert(source, image);
        }
        render_multiview_frame_with_overlays(
            &self.definition,
            width,
            height,
            Rgba8::new(0, 0, 0, 255),
            0,
            FitPolicy::Fit,
            &self.overlays,
            |source| frames.get(&source),
        )
        .map_err(|error| refusal("render_failed", error.to_string()))
    }

    fn native_input_picture(&self, input: InputId) -> Option<ImageFrame> {
        let width = u32::from(self.width);
        let height = u32::from(self.height);
        if let Some(frame) = self.live.sampled(input, width, height) {
            return Some(frame);
        }
        let pipeline = scene_render::simulated_pipeline(&self.project, width, height)?;
        let entry = self
            .project
            .inputs()
            .iter()
            .find(|candidate| candidate.id == input)?;
        pipeline.leaf(entry, self.frame, width, height)
    }

    fn native_mix_picture(&self, mix: u8, depth: u8) -> Option<ImageFrame> {
        if usize::from(depth) > fm_model::MAX_SECONDARY_MIXES {
            return None;
        }
        if mix == fm_model::MAIN_MIX_NUMBER {
            return self
                .feed_frames
                .get(&MixFeed::Program)
                .map(|frame| frame.as_ref().clone())
                .or_else(|| self.native_input_picture(self.state.program));
        }
        let id = fm_switcher::MixId::new(mix)?;
        let frame = self.mix_frame.mix(id)?;
        self.native_mix_layer(frame.primary, depth + 1)
    }

    fn native_mix_layer(&self, layer: fm_switcher::MixLayer, depth: u8) -> Option<ImageFrame> {
        if usize::from(depth) > fm_model::MAX_SECONDARY_MIXES {
            return None;
        }
        match layer {
            fm_switcher::MixLayer::Input(input) => self.native_input_picture(input),
            fm_switcher::MixLayer::Mix { mix, .. } => {
                let frame = self.mix_frame.mix(mix)?;
                self.native_mix_layer(frame.primary, depth + 1)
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

/// Overlay data for one live multiview slot: project input names for labels,
/// realized Program/Preview tally, static stereo meter levels from persisted
/// strip controls, and the wall clock in UTC.
pub(crate) fn overlay_state(
    project: &Project,
    state: &RealizedMonitorState,
    definition: &MultiviewDefinition,
    clock_time_nanos: u64,
) -> MultiviewOverlayState {
    let mut overlays = MultiviewOverlayState::new().with_clock(clock_text(clock_time_nanos));
    for &source in &definition.sources {
        overlays = overlays
            .with_label(
                source,
                source_label(project, source, state.program, state.preview),
            )
            .with_tally(source, source_tally(source, state.program, state.preview))
            .with_meter(
                source,
                source_meter(project, source, state.program, state.preview),
            );
    }
    overlays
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
) -> MultiviewAudioMeter {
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
) -> MultiviewFrameJob {
    let clock = crate::transport::wall_now()
        .unix_seconds()
        .rem_euclid(86_400);
    let clock_time_nanos = u64::try_from(clock).unwrap_or(0) * 1_000_000_000;
    let overlays = overlay_state(project, state, &definition, clock_time_nanos);
    MultiviewFrameJob {
        server: server.clone(),
        request_id: request.request_id.clone(),
        slot: request.slot,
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
