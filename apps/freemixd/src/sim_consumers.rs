//! In-memory recorder and stream consumers for the simulated daemon
//! (SW-012/IN-023, OR-006, OR-012).
//!
//! The native daemon feeds its stream and recorder consumers from the
//! per-output audio capture blocks it renders. The simulated daemon has no
//! files or sockets, but it runs the same consumer shape synthetically: each
//! rendered frame feeds every active destination from
//! [`fm_sim::SimulatedAudioPlane::capture_planes`] — a stream destination
//! takes its authored project output, and a recorder takes the default
//! capture (the first project output or Master) — and their realized state is
//! published as the ordinary lossy `stream_status` and `recorder_status`
//! records. No file is written and no network connection is opened; the
//! counters are derived from the captured output audio frames.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use fm_daemon_status::recorder_status::{self, RECORDER_STATUS_INTERVAL, RecorderStatusTracker};
use fm_engine::ShowState;
use fm_model::Project;
use fm_protocol::{
    RecorderStatusMessage, ServerIdentity, StreamRealizedState, StreamStatusMessage,
    StreamStatusSample, WireStreamTargetId,
};
use fm_sim::SimulatedAudioPlane;
use fm_switcher::{RecorderSlot, StreamTargetId, SwitcherState};
use fm_types::OutputId;

use crate::{AppFailure, AppResult};

/// The two configured synthetic recorder slots, in one-based slot order.
const RECORDER_SLOTS: usize = 2;
/// Synthesized PCM bytes per captured sample and channel.
const BYTES_PER_SAMPLE: u64 = 4;

#[derive(Clone, Copy, Debug, Default)]
struct SimulatedRecorder {
    active: bool,
    ready: bool,
}

#[derive(Clone, Debug)]
struct SimulatedStream {
    target: WireStreamTargetId,
    output: OutputId,
    /// Whether this destination was ever started; never-started targets stay
    /// off the wire, matching the native status rule.
    started: bool,
    active: bool,
    ready: bool,
    session_samples: u64,
    muxed_bytes: u64,
    enqueued_pairs: u64,
    dropped_pairs: u64,
}

impl SimulatedStream {
    fn start(&mut self, output: OutputId) {
        self.output = output;
        self.started = true;
        self.active = true;
        self.ready = false;
        self.session_samples = 0;
        self.muxed_bytes = 0;
        self.enqueued_pairs = 0;
        self.dropped_pairs = 0;
    }

    fn stop(&mut self) {
        self.active = false;
        self.ready = false;
        self.session_samples = 0;
        self.muxed_bytes = 0;
    }
}

/// The simulated daemon's synthetic recorder and stream consumers.
#[derive(Debug, Default)]
pub(crate) struct SimulatedOutputConsumers {
    recorders: [SimulatedRecorder; RECORDER_SLOTS],
    recorder_status: RecorderStatusTracker,
    streams: BTreeMap<u128, SimulatedStream>,
    stream_status_sequence: u64,
    stream_status_built_at: Option<Instant>,
    sample_rate: u32,
    project_outputs: Vec<OutputId>,
}

impl SimulatedOutputConsumers {
    /// Synchronizes the consumers with the realized show: recorders follow
    /// the realized recording flags, and stream destinations follow the
    /// configured targets and their realized running flags.
    pub(crate) fn sync(&mut self, show: &ShowState, switcher: &SwitcherState, project: &Project) {
        self.sample_rate = project.settings().audio.sample_rate.hertz();
        self.project_outputs = project.outputs().iter().map(|output| output.id).collect();

        for slot in RecorderSlot::ALL {
            let index = usize::from(slot.get() - 1);
            let active = switcher.recording_desired(slot);
            let state = &mut self.recorders[index];
            if state.active == active {
                continue;
            }
            *state = SimulatedRecorder {
                active,
                ready: false,
            };
            if active {
                self.recorder_status.started(index);
            } else {
                self.recorder_status.stopped(index);
            }
        }

        let configured: BTreeSet<u128> = show
            .stream_targets()
            .iter()
            .map(|target| target.id().get().get())
            .collect();
        self.streams.retain(|key, _| configured.contains(key));

        for target in show.stream_targets() {
            let key = target.id().get().get();
            if self
                .streams
                .get(&key)
                .is_some_and(|stream| stream.output != target.output())
            {
                self.streams.remove(&key);
            }
            let desired = switcher
                .stream_running(StreamTargetId::from_non_zero(target.id().get()))
                .unwrap_or(false);
            if desired {
                let stream = self.streams.entry(key).or_insert_with(|| SimulatedStream {
                    target: WireStreamTargetId::new(target.id().get()),
                    output: target.output(),
                    started: false,
                    active: false,
                    ready: false,
                    session_samples: 0,
                    muxed_bytes: 0,
                    enqueued_pairs: 0,
                    dropped_pairs: 0,
                });
                if !stream.active {
                    stream.start(target.output());
                }
            } else if let Some(stream) = self.streams.get_mut(&key) {
                stream.stop();
            }
        }
    }

    /// Whether any synthetic consumer is currently active, so the simulated
    /// audio plane must keep rendering even when no peer demands meters.
    pub(crate) fn is_active(&self) -> bool {
        self.recorders.iter().any(|recorder| recorder.active)
            || self.streams.values().any(|stream| stream.active)
    }

    /// Feeds one rendered frame's captured output audio to every active
    /// recorder slot and stream destination.
    pub(crate) fn consume_frame(&mut self, _frame: u64, plane: &SimulatedAudioPlane) {
        let samples = plane.program_samples();
        if samples == 0 {
            return;
        }
        let samples = u64::try_from(samples).unwrap_or(u64::MAX);
        for recorder in &mut self.recorders {
            if !recorder.active {
                continue;
            }
            let captured = plane.capture_planes(None, &self.project_outputs);
            if captured.is_empty() {
                continue;
            }
            recorder.ready = true;
        }
        for stream in self.streams.values_mut().filter(|stream| stream.active) {
            let captured = plane.capture_planes(Some(stream.output), &self.project_outputs);
            let channels = u64::try_from(captured.len()).unwrap_or(u64::MAX);
            let bytes = samples
                .saturating_mul(channels)
                .saturating_mul(BYTES_PER_SAMPLE);
            stream.ready = true;
            stream.session_samples = stream.session_samples.saturating_add(samples);
            stream.enqueued_pairs = stream.enqueued_pairs.saturating_add(1);
            stream.muxed_bytes = stream.muxed_bytes.saturating_add(bytes);
        }
    }

    /// The latest synthetic recorder status, at most every
    /// [`RECORDER_STATUS_INTERVAL`].
    pub(crate) fn take_recorder_status(
        &mut self,
        server: &ServerIdentity,
        now: Instant,
    ) -> Option<RecorderStatusMessage> {
        let views: [recorder_status::SlotView; RECORDER_SLOTS] = std::array::from_fn(|slot| {
            let state = self.recorders[slot];
            if !state.active {
                // Simulated daemon slots are always synthetically
                // available; a stopped slot reports off, not unavailable.
                recorder_status::SlotView::Off
            } else if state.ready {
                recorder_status::SlotView::Running
            } else {
                recorder_status::SlotView::Settling
            }
        });
        self.recorder_status
            .poll(server, views, [None, None], [None, None], now)
    }

    /// The latest synthetic stream status, at most every
    /// [`RECORDER_STATUS_INTERVAL`].
    ///
    /// # Errors
    ///
    /// Returns a typed failure when the monotonic stream status sequence is
    /// exhausted.
    pub(crate) fn take_stream_status(
        &mut self,
        server: &ServerIdentity,
        now: Instant,
    ) -> AppResult<Option<StreamStatusMessage>> {
        if self.streams.values().all(|stream| !stream.started) {
            return Ok(None);
        }
        if self
            .stream_status_built_at
            .is_some_and(|built| now.saturating_duration_since(built) < RECORDER_STATUS_INTERVAL)
        {
            return Ok(None);
        }
        let samples: Vec<StreamStatusSample> = self
            .streams
            .values()
            .filter(|stream| stream.started)
            .map(|stream| self.stream_sample(stream))
            .collect();
        if samples.is_empty() {
            return Ok(None);
        }
        self.stream_status_built_at = Some(now);
        let sequence = self
            .stream_status_sequence
            .checked_add(1)
            .ok_or_else(|| AppFailure("simulated stream status sequence exhausted".into()))?;
        self.stream_status_sequence = sequence;
        Ok(Some(StreamStatusMessage {
            server: server.clone(),
            sequence,
            samples,
        }))
    }

    fn stream_sample(&self, stream: &SimulatedStream) -> StreamStatusSample {
        let (realized, connected, muxed_bytes, uptime_ms, bitrate_kbps) = if stream.active {
            let uptime_ms = if self.sample_rate == 0 {
                0
            } else {
                stream.session_samples.saturating_mul(1_000) / u64::from(self.sample_rate)
            };
            let bitrate = stream
                .muxed_bytes
                .saturating_mul(8)
                .checked_div(uptime_ms)
                .unwrap_or(0);
            let bitrate_kbps = u32::try_from(bitrate).unwrap_or(u32::MAX);
            (
                if stream.ready {
                    StreamRealizedState::Live
                } else {
                    StreamRealizedState::Starting
                },
                stream.ready,
                stream.muxed_bytes,
                uptime_ms,
                bitrate_kbps,
            )
        } else {
            (StreamRealizedState::Stopped, false, 0, 0, 0)
        };
        StreamStatusSample {
            target: stream.target,
            realized,
            connected,
            muxed_bytes,
            enqueued_pairs: stream.enqueued_pairs,
            dropped_pairs: stream.dropped_pairs,
            reconnects: 0,
            uptime_ms,
            bitrate_kbps,
            failure: None,
            local: None,
        }
    }
}
