//! FreeMix research probe for Rune (roadmap step 3).
//!
//! Exercises the shared toolkit-free FreeMix meter/monitor models inside a
//! headless Rune runtime, plus text input/IME, focus, keyboard repeat, scale
//! changes, accessibility tree/actions and headless shared windows.

use std::num::NonZeroU128;
use std::sync::Arc;

use fm_protocol::{AudioMeterChannel, MonitorFrameOrigin, MonitorImage, MonitorTap, WireInputId};
use fm_types::InputId;
use fm_ui_model::meter_ballistics::{ChannelBallistics, MeterBallistics, MeterKey};
use fm_ui_model::monitor_frames::{
    FrameRejection, FrameState, IngestOutcome, MONITOR_STALE_AFTER_MS, MonitorFrames,
};
use rune::a11y::Action;
use rune::{
    App, AppSpec, Cx, El, Env, Ime, Key, KeyEvent, Mods, Pixels, Runtime, SharedWindowSpec,
    SurfaceFit, TextEdit, TextStyle, Tx, col, el, text, text_input,
};

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn wire(value: u128) -> WireInputId {
    WireInputId::from_domain(input(value))
}

struct Probe {
    meters: MeterBallistics,
    held_mdb: i32,
    sample_peak: Option<u32>,
    monitor: MonitorFrames,
    now_ms: u64,
    draft: TextEdit,
    presses: usize,
    repeats: usize,
}

impl Default for Probe {
    fn default() -> Self {
        let mut monitor = MonitorFrames::default();
        let epoch = monitor.connect_monitor_session(Some(7));
        assert_eq!(epoch, 7);
        monitor.set_source(MonitorTap::Program, wire(1));
        Self {
            meters: MeterBallistics::default(),
            held_mdb: -60_000,
            sample_peak: None,
            monitor,
            now_ms: 0,
            draft: TextEdit::new(""),
            presses: 0,
            repeats: 0,
        }
    }
}

impl Probe {
    fn feed_meter(
        &mut self,
        sequence: u64,
        dt_ms: u32,
        peak_millionths: Option<u32>,
    ) -> &[ChannelBallistics] {
        self.meters.begin_frame(Some(sequence), dt_ms);
        if let Some(peak) = peak_millionths {
            self.sample_peak = Some(peak);
        }
        let channels: Option<Vec<AudioMeterChannel>> = self.sample_peak.map(|peak| {
            vec![AudioMeterChannel {
                peak_millionths: peak,
                rms_millionths: peak / 2,
            }]
        });
        let states = self
            .meters
            .update(MeterKey::Master, channels.as_deref(), dt_ms);
        if let Some(state) = states.first() {
            self.held_mdb = state.held_mdb;
        }
        states
    }
}

fn on_probe_key(state: &mut Probe, event: &KeyEvent, tx: &mut Tx) -> bool {
    if matches!(&event.key, Key::Text(text) if text == "q") {
        if tx.key_repeat() {
            state.repeats += 1;
        } else {
            state.presses += 1;
        }
        true
    } else {
        false
    }
}

fn view(state: &Probe, _: &mut Cx<Probe>) -> El {
    let frame = state.monitor.latest(MonitorTap::Program);
    let sequence = frame.map_or(0, |frame| frame.identity.sequence);
    let frame_state = state.monitor.classify(MonitorTap::Program, state.now_ms);
    let pixels = match frame {
        Some(frame) => Pixels::from_shared(
            u32::from(frame.width),
            u32::from(frame.height),
            Arc::clone(&frame.rgba),
        ),
        None => Pixels::new(),
    };
    let monitor_text = format!("Program {frame_state:?} seq {sequence}");
    let meter_text = format!(
        "Master clipped {} held {} mdb",
        state.meters.clipped_meters(),
        state.held_mdb
    );
    let key_text = format!("Presses {} Repeats {}", state.presses, state.repeats);
    col()
        .w_full()
        .h_full()
        .gap(8.0)
        .padding(8.0)
        .child(
            text(monitor_text)
                .key("program-status")
                .role("status")
                .label(format!(
                    "Program status {frame_state:?} sequence {sequence}"
                )),
        )
        .child(
            el().key("program-monitor")
                .role("img")
                .label("Program monitor")
                .size(160.0, 90.0)
                .pixels_fit(&pixels, SurfaceFit::Fit),
        )
        .child(text(meter_text).key("meter-status").role("status"))
        .child(
            el().key("reset-clips")
                .role("button")
                .label("Reset clips")
                .focusable(true)
                .size(120.0, 24.0)
                .on_press(|state: &mut Probe| state.meters.clear_all_clips()),
        )
        .child(
            text_input(&state.draft, TextStyle::new(14.0, 400.0))
                .key("search")
                .role("searchbox")
                .label("Search")
                .w(200.0)
                .on_edit(|state: &mut Probe| &mut state.draft),
        )
        .child(text(key_text).key("key-status").role("status"))
        .child(el().key("scale-target").size(50.0, 20.0))
}

fn frame_image(sequence: u64, rgba: Vec<u8>) -> MonitorImage {
    MonitorImage {
        tap: MonitorTap::Program,
        sequence,
        frame: sequence,
        input: wire(1),
        origin: MonitorFrameOrigin::Simulated,
        width: 2,
        height: 1,
        rgba: Arc::from(rgba),
    }
}

fn main() {
    rune::run(AppSpec::<Probe> {
        scenes: &[],
        ..AppSpec::new("FreeMix Probe", (320.0, 240.0), Probe::default, view)
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_meter_ballistics_latch_decay_and_pointer_reset() {
        let mut rt = Runtime::new(Probe::default(), view, (320.0, 240.0), Env::new(true, 1.0));
        rt.frame(0.0);
        rt.update(|state, _| {
            state.feed_meter(1, 0, Some(1_000_000));
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.meters.clipped_meters(), 1);
        assert_eq!(rt.state.held_mdb, 0);

        let (x, y) = rt.find("reset-clips").expect("reset clips button");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.meters.clipped_meters(),
            0,
            "pointer reset clears the latch"
        );

        // A quieter fresh sample (sequence 2) leaves the old peak held, then decays it.
        rt.update(|state, _| {
            state.feed_meter(2, 0, Some(100_000));
        });
        assert_eq!(rt.state.held_mdb, 0, "the old peak is still held");
        for _ in 0..12 {
            rt.update(|state, _| {
                state.feed_meter(2, 250, None);
            });
        }
        assert!(
            rt.state.held_mdb < -1_000,
            "held peak decays after the hold window: {}",
            rt.state.held_mdb
        );
        rt.frame(1.0 / 60.0);
        assert!(rt.find("meter-status").is_some());
    }

    #[test]
    fn monitor_messages_replace_pictures_and_reject_stale_frames() {
        let mut rt = Runtime::new(Probe::default(), view, (320.0, 240.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert_eq!(
            rt.state.monitor.classify(MonitorTap::Program, 0),
            FrameState::Unavailable
        );
        assert!(rt.find("program-monitor").is_some());

        // Actual protocol monitor frame message: red 2x1 pixels.
        rt.update(|state, _| {
            let outcome = state.monitor.ingest_monitor_image(
                7,
                frame_image(1, vec![255, 0, 0, 255, 0, 0, 0, 255]),
                0,
            );
            assert_eq!(outcome, Ok(IngestOutcome::Queued));
            state.now_ms = 0;
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.monitor.classify(MonitorTap::Program, 0),
            FrameState::Simulated
        );
        let first = rt
            .state
            .monitor
            .take_upload(MonitorTap::Program)
            .expect("upload");
        assert_eq!(first.identity.sequence, 1);
        assert_eq!(&first.rgba[..4], &[255, 0, 0, 255]);

        // A newer monitor message dynamically replaces the picture.
        rt.update(|state, _| {
            let outcome = state.monitor.ingest_monitor_image(
                7,
                frame_image(2, vec![0, 0, 255, 255, 255, 255, 0, 255]),
                100,
            );
            assert_eq!(outcome, Ok(IngestOutcome::Queued));
            state.now_ms = 100;
        });
        rt.frame(1.0 / 60.0);
        let latest = rt
            .state
            .monitor
            .latest(MonitorTap::Program)
            .expect("latest frame");
        assert_eq!(latest.identity.sequence, 2);
        assert_eq!(&latest.rgba[..4], &[0, 0, 255, 255]);
        let upload = rt
            .state
            .monitor
            .pending_upload(MonitorTap::Program)
            .expect("pending upload");
        assert_eq!(upload.identity.sequence, 2);
        let pixels = Pixels::from_shared(
            u32::from(upload.width),
            u32::from(upload.height),
            Arc::clone(&upload.rgba),
        );
        assert_eq!(pixels.size(), (2, 1));
        assert!(rt.find("program-monitor").is_some());

        // Duplicate and stale sequences are rejected without replacing the picture.
        let duplicate = rt.state.monitor.ingest_monitor_image(
            7,
            frame_image(2, vec![1, 2, 3, 4, 5, 6, 7, 8]),
            120,
        );
        assert_eq!(
            duplicate,
            Err(FrameRejection::DuplicateSequence { sequence: 2 })
        );
        let stale_sequence = rt.state.monitor.ingest_monitor_image(
            7,
            frame_image(1, vec![1, 2, 3, 4, 5, 6, 7, 8]),
            120,
        );
        assert_eq!(
            stale_sequence,
            Err(FrameRejection::StaleSequence {
                sequence: 1,
                latest: 2
            })
        );
        assert_eq!(
            rt.state
                .monitor
                .latest(MonitorTap::Program)
                .unwrap()
                .identity
                .sequence,
            2
        );

        // Staleness is classified against the shared model threshold.
        assert_eq!(
            rt.state
                .monitor
                .classify(MonitorTap::Program, 100 + MONITOR_STALE_AFTER_MS - 1),
            FrameState::Simulated
        );
        assert_eq!(
            rt.state
                .monitor
                .classify(MonitorTap::Program, 100 + MONITOR_STALE_AFTER_MS),
            FrameState::Stale
        );
    }

    #[test]
    fn text_input_ime_focus_repeat_a11y_and_scale() {
        let mut rt = Runtime::new(Probe::default(), view, (320.0, 240.0), Env::new(true, 1.0));
        rt.a11y_activate("FreeMix Probe");
        rt.frame(0.0);

        // Pointer focus on the search field, then IME preedit + commit.
        let (x, y) = rt.find("search").expect("search field");
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.draft.focused, "click focuses the text field");
        assert_eq!(rt.presented_focus_key(), Some("search"));
        rt.ime(Ime::Preedit("にほ".into(), Some((6, 6)), Vec::new()));
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.draft.text.is_empty(),
            "preedit does not commit text"
        );
        rt.ime(Ime::Commit("日本".into()));
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.draft.text, "日本");

        // Keyboard focus via Tab and key/repeat routing.
        rt.key(KeyEvent {
            key: Key::Tab,
            mods: Mods::default(),
        });
        rt.frame(1.0 / 60.0);
        assert!(rt.presented_focus_key().is_some(), "Tab moves focus");
        rt.on_key = Some(on_probe_key);
        let press = KeyEvent {
            key: Key::Text("q".into()),
            mods: Mods::default(),
        };
        rt.key(press.clone());
        rt.repeat_key(press);
        rt.frame(1.0 / 60.0);
        assert_eq!((rt.state.presses, rt.state.repeats), (1, 1));

        // Accessibility tree and semantic actions.
        let _ = rt.a11y_update();
        let tree = rt.accessibility_tree();
        assert!(!tree.nodes.is_empty(), "semantic tree is populated");
        assert!(rt.find_by_role("button", "Reset clips").is_ok());
        assert!(rt.find_by_role("img", "Program monitor").is_ok());
        assert!(rt.find_by_role("searchbox", "Search").is_ok());
        rt.update(|state, _| {
            state.feed_meter(1, 0, Some(1_000_000));
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.meters.clipped_meters(), 1);
        assert_eq!(
            rt.accessibility_action_by_role("button", "Reset clips", Action::Click, None),
            Ok(true)
        );
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.meters.clipped_meters(),
            0,
            "semantic click clears the latch"
        );

        // Scale changes: layout and hit-testing remain consistent across scales.
        rt.set_viewport((320.0, 240.0), 1.0);
        rt.frame(1.0 / 60.0);
        let before = rt.presented("scale-target").expect("scale target").0;
        rt.set_viewport((320.0, 240.0), 2.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.window_scale(), 2.0);
        let after = rt.presented("scale-target").expect("scale target").0;
        assert!(
            after[2] >= before[2] && after[3] >= before[3],
            "{before:?} -> {after:?}"
        );
        assert!(rt.find_by_role("button", "Reset clips").is_ok());
    }

    #[test]
    fn shared_windows_run_headless_with_shared_state() {
        fn main_view(_state: &Probe, _: &mut Cx<Probe>) -> El {
            col().w_full().h_full().child(
                el().key("primary")
                    .size(80.0, 24.0)
                    .on_press(|state: &mut Probe| state.presses += 1),
            )
        }
        fn panel_view(state: &Probe, cx: &mut Cx<Probe>) -> El {
            let key = cx.window_key().unwrap_or("none");
            col()
                .w_full()
                .h_full()
                .child(text(format!("panel {key} presses {}", state.presses)).key("panel-status"))
        }
        let spec = AppSpec::new("Probe", (320.0, 200.0), Probe::default, main_view);
        let mut app = App::new(spec);
        let _inspector = app.shared_window(SharedWindowSpec::new(
            "inspector",
            "Inspector",
            (200.0, 120.0),
            panel_view,
        ));
        let mut rt = app.headless_runtime((320.0, 200.0), Env::new(true, 1.0));
        rt.frame(0.0);
        assert_eq!(rt.shared_window_keys(), ["inspector"]);
        rt.click("primary");
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.presses, 1);
        let found = rt.with_window("inspector", |window| {
            window.frame(0.0);
            window.find("panel-status").is_some()
        });
        assert_eq!(found, Some(true));
    }
}
