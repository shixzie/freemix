//! Replay panel operations and presentation (OR-012/OR-013).
//!
//! The Replay panel builds Reel edit/export commands, edits the recorded
//! source list, and labels export jobs. Those pure helpers live here so any
//! shell can produce the same operations and wording without duplicating
//! bounds checks.

use fm_protocol::{
    MAX_REEL_CLIPS, MAX_REEL_EXPORTS, MAX_REELS, MAX_REPLAY_LISTS, ReelClip, ReelExportState,
    ReelExportStatus, ReelMusic, ReelOperation, ReelSpec, ReelStatus, ReplayEventStatus,
    ReplayListEntry, ReplaySettings, ReplayStatusMessage, reel_export_path_is_valid,
    reel_name_is_valid,
};
use fm_types::InputId;
use std::time::{Duration, Instant};

use crate::device_workflow::ConsoleAction;
use crate::health_presentation::HealthTone;
use crate::i18n::Msg;

/// The level a new music bed starts at, in percent.
pub const DEFAULT_MUSIC_LEVEL: u8 = 80;
/// The ducked level a new music bed starts at, in percent of its level.
pub const DEFAULT_MUSIC_DUCK: u8 = 25;

/// Whether export `state` is still running (and can be cancelled).
#[must_use]
pub const fn export_is_active(state: ReelExportState) -> bool {
    matches!(
        state,
        ReelExportState::Deferred
            | ReelExportState::Queued
            | ReelExportState::Running
            | ReelExportState::Finalizing
    )
}

/// The catalog label of one export state.
#[must_use]
pub const fn export_state_msg(state: ReelExportState) -> Msg {
    match state {
        ReelExportState::Deferred => Msg::ReelStateDeferred,
        ReelExportState::Queued => Msg::ReelStateQueued,
        ReelExportState::Running => Msg::ReelStateRunning,
        ReelExportState::Finalizing => Msg::ReelStateFinalizing,
        ReelExportState::Completed => Msg::ReelStateCompleted,
        ReelExportState::Failed => Msg::ReelStateFailed,
        ReelExportState::Cancelled => Msg::ReelStateCancelled,
    }
}

/// The lamp of one export state.
#[must_use]
pub const fn export_tone(state: ReelExportState) -> HealthTone {
    match state {
        ReelExportState::Deferred
        | ReelExportState::Queued
        | ReelExportState::Running
        | ReelExportState::Finalizing => HealthTone::Pending,
        ReelExportState::Completed => HealthTone::Ready,
        ReelExportState::Failed => HealthTone::Fault,
        ReelExportState::Cancelled => HealthTone::Idle,
    }
}

/// A reel with the lowest free id (1 through [`MAX_REELS`]) and `event` as
/// its first clip, or `None` when every id is taken or the event has no
/// recorded angle. The server refuses an empty reel, so New reel starts
/// from the selected event.
#[must_use]
pub fn new_reel(reels: &[ReelStatus], event: &ReplayEventStatus) -> Option<ReelSpec> {
    if reels.len() >= MAX_REELS {
        return None;
    }
    let max = u64::try_from(MAX_REELS).unwrap_or(u64::MAX);
    let id = (1..=max).find(|id| reels.iter().all(|reel| reel.id != *id))?;
    let angle = event.angles.first()?.to_domain();
    Some(ReelSpec {
        id,
        name: format!("Reel {id}"),
        clips: vec![clip_from(event, angle)],
        music: None,
    })
}

/// The default clip of `event` at `angle`: untrimmed at 100% speed.
const fn clip_from(event: &ReplayEventStatus, angle: InputId) -> ReelClip {
    ReelClip {
        event: event.id,
        angle,
        trim_in_frames: 0,
        trim_out_frames: 0,
        speed_percent: 100,
        reverse: false,
        dissolve_frames: 0,
    }
}

/// Appends `event` to `reel` at its first angle, or `None` at the clip
/// limit or when the event has no recorded angle.
#[must_use]
pub fn add_event_clip(reel: &ReelStatus, event: &ReplayEventStatus) -> Option<ReelOperation> {
    if reel.spec.clips.len() >= MAX_REEL_CLIPS {
        return None;
    }
    let angle = event.angles.first()?.to_domain();
    let mut spec = reel.spec.clone();
    spec.clips.push(clip_from(event, angle));
    Some(ReelOperation::Set(Box::new(spec)))
}

/// Renames `reel`, or `None` for an unchanged or unusable name.
#[must_use]
pub fn rename_reel(reel: &ReelStatus, name: &str) -> Option<ReelOperation> {
    if name == reel.spec.name || !reel_name_is_valid(name) {
        return None;
    }
    let mut spec = reel.spec.clone();
    name.clone_into(&mut spec.name);
    Some(ReelOperation::Set(Box::new(spec)))
}

/// Replaces clip `index` of `reel`, or `None` when unchanged or absent.
#[must_use]
pub fn set_clip(reel: &ReelStatus, index: usize, clip: ReelClip) -> Option<ReelOperation> {
    let mut spec = reel.spec.clone();
    let current = spec.clips.get_mut(index)?;
    if *current == clip {
        return None;
    }
    *current = clip;
    Some(ReelOperation::Set(Box::new(spec)))
}

/// Removes clip `index` from `reel`; the last clip stays because a reel
/// must hold at least one. A clip that becomes first cuts in.
#[must_use]
pub fn remove_clip(reel: &ReelStatus, index: usize) -> Option<ReelOperation> {
    if reel.spec.clips.len() <= 1 || index >= reel.spec.clips.len() {
        return None;
    }
    let mut spec = reel.spec.clone();
    spec.clips.remove(index);
    spec.clips[0].dissolve_frames = 0;
    Some(ReelOperation::Set(Box::new(spec)))
}

/// Moves clip `index` one place earlier (`up`) or later in `reel`.
#[must_use]
pub fn move_clip(reel: &ReelStatus, index: usize, up: bool) -> Option<ReelOperation> {
    let target = if up {
        index.checked_sub(1)?
    } else {
        index.checked_add(1)?
    };
    if target >= reel.spec.clips.len() {
        return None;
    }
    let mut spec = reel.spec.clone();
    spec.clips.swap(index, target);
    // The first clip always cuts in.
    spec.clips[0].dissolve_frames = 0;
    Some(ReelOperation::Set(Box::new(spec)))
}

/// Gives `reel` the music bed `music` (or none), or `None` when unchanged
/// or unusable.
#[must_use]
pub fn set_music(reel: &ReelStatus, music: Option<ReelMusic>) -> Option<ReelOperation> {
    if music == reel.spec.music || music.as_ref().is_some_and(|music| !music.is_valid()) {
        return None;
    }
    let mut spec = reel.spec.clone();
    spec.music = music;
    Some(ReelOperation::Set(Box::new(spec)))
}

/// `reel`'s bed playing the file at `path`, keeping its levels (a new bed
/// takes the default ones).
#[must_use]
pub fn music_with_path(reel: &ReelStatus, path: &str) -> ReelMusic {
    ReelMusic {
        path: path.trim().to_owned(),
        ..reel.spec.music.clone().unwrap_or(ReelMusic {
            path: String::new(),
            level_percent: DEFAULT_MUSIC_LEVEL,
            duck_percent: DEFAULT_MUSIC_DUCK,
        })
    }
}

/// The export command of `reel` to `destination` as job `job`.
#[must_use]
pub fn export_reel(reel: &ReelStatus, job: u64, destination: &str) -> Option<ReelOperation> {
    if job == 0
        || reel.error.is_some()
        || reel.spec.clips.is_empty()
        || !reel_export_path_is_valid(destination)
    {
        return None;
    }
    Some(ReelOperation::Export {
        job,
        reel: reel.id,
        destination: destination.to_owned(),
    })
}

/// The lowest unused export job id (1 through [`MAX_REEL_EXPORTS`]).
#[must_use]
pub fn next_export_job(exports: &[ReelExportStatus]) -> Option<u64> {
    (1..=u64::try_from(MAX_REEL_EXPORTS).unwrap_or(u64::MAX))
        .find(|job| exports.iter().all(|export| export.job != *job))
}

/// The inputs the operator may tick for recording: every input except the
/// Replay inputs. The server's `replay_status` lists one player per Replay
/// input, and the server refuses to record a Replay input.
#[must_use]
pub fn recordable_sources(inputs: &[InputId], status: &ReplayStatusMessage) -> Vec<InputId> {
    inputs
        .iter()
        .copied()
        .filter(|input| {
            !status
                .players
                .iter()
                .any(|player| player.input.to_domain() == *input)
        })
        .collect()
}

/// `settings` with `input` recorded (appended as the last angle) or not.
#[must_use]
pub fn with_source(settings: &ReplaySettings, input: InputId, recorded: bool) -> ReplaySettings {
    let mut sources: Vec<InputId> = settings
        .sources
        .iter()
        .copied()
        .filter(|source| *source != input)
        .collect();
    if recorded {
        sources.push(input);
    }
    ReplaySettings {
        sources,
        ..settings.clone()
    }
}

/// The next event-list id no server list uses, when one is free.
#[must_use]
pub fn next_list_id(status: &ReplayStatusMessage) -> Option<u32> {
    (1..=u32::try_from(MAX_REPLAY_LISTS).ok()?)
        .find(|id| !status.lists.iter().any(|list| list.id == *id))
}

/// One new list entry for `event`, with every override reset to the event's
/// own angle, marks, and speed.
#[must_use]
pub const fn new_list_entry(event: &ReplayEventStatus) -> ReplayListEntry {
    ReplayListEntry {
        event: event.id,
        angle: None,
        marks: None,
        speed: None,
    }
}

/// How long repeated jog steps accelerate, and the largest step.
pub const JOG_ACCELERATION_WINDOW: Duration = Duration::from_millis(400);
/// The largest jog step in frames.
pub const JOG_MAX_FRAMES: i32 = 30;

/// The acceleration of repeated replay step keys: a repeat within
/// [`JOG_ACCELERATION_WINDOW`] doubles the step up to [`JOG_MAX_FRAMES`],
/// and another action or a pause starts over at one frame (OR-012).
#[derive(Default)]
pub struct JogAcceleration {
    action: Option<ConsoleAction>,
    at: Option<Instant>,
    frames: i32,
}

impl JogAcceleration {
    /// The frame step for `action` at `now`, accelerating repeated presses.
    pub fn step(&mut self, action: ConsoleAction, now: Instant) -> i32 {
        let repeated = self.action == Some(action)
            && self
                .at
                .is_some_and(|at| now.duration_since(at) <= JOG_ACCELERATION_WINDOW);
        self.frames = if repeated {
            self.frames.saturating_mul(2).min(JOG_MAX_FRAMES)
        } else {
            1
        };
        self.action = Some(action);
        self.at = Some(now);
        self.frames
    }
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::{
        ReplayFeed, ReplayListStatus, ReplayPlayerStatus, ReplaySpeed, ServerIdentity, WireInputId,
    };
    use fm_types::replay::ReplayTransition;

    use super::*;

    fn wire(value: u128) -> WireInputId {
        WireInputId::from_domain(input(value))
    }

    fn input(value: u128) -> InputId {
        InputId::new(NonZeroU128::new(value).unwrap())
    }

    fn event_status(id: u32, angles: &[u128]) -> ReplayEventStatus {
        ReplayEventStatus {
            id,
            name: format!("Event {id}"),
            in_frame: 100,
            out_frame: 200,
            angles: angles.iter().copied().map(wire).collect(),
            complete: true,
        }
    }

    fn clip(event: u32, angle: u128, trim_in: u32, trim_out: u32, speed: u8) -> ReelClip {
        ReelClip {
            event,
            angle: input(angle),
            trim_in_frames: trim_in,
            trim_out_frames: trim_out,
            speed_percent: speed,
            reverse: false,
            dissolve_frames: 0,
        }
    }

    fn reel(id: u64, name: &str, clips: Vec<ReelClip>) -> ReelStatus {
        ReelStatus {
            id,
            spec: ReelSpec {
                id,
                name: name.into(),
                clips,
                music: None,
            },
            total_frames: None,
            error: None,
        }
    }

    fn export(job: u64, state: ReelExportState) -> ReelExportStatus {
        ReelExportStatus {
            job,
            reel: 1,
            destination: "/srv/exports/reel.mp4".into(),
            state,
            completed_frames: 0,
            total_frames: None,
            bytes: None,
            failure: None,
        }
    }

    fn player(input_value: u128) -> ReplayPlayerStatus {
        ReplayPlayerStatus {
            input: wire(input_value),
            event: None,
            angle: None,
            speed: ReplaySpeed::Full,
            rate_milli: 0,
            shuttling: false,
            playing: false,
            frame: None,
            playlist: Vec::new(),
            playlist_index: None,
            linked: None,
            live: false,
        }
    }

    fn replay_status(
        players: Vec<ReplayPlayerStatus>,
        lists: Vec<ReplayListStatus>,
    ) -> ReplayStatusMessage {
        ReplayStatusMessage {
            server: ServerIdentity {
                engine_id: "test".into(),
                project_id: "test".into(),
                state_epoch: 1,
                log_id: "test".into(),
            },
            sequence: 1,
            request_id: None,
            feed: ReplayFeed::Synthetic,
            settings: ReplaySettings::default(),
            root: "/replay".into(),
            live_frame: None,
            mark_in: None,
            mark_out: None,
            recorded: Vec::new(),
            events: Vec::new(),
            lists,
            players,
            storage: None,
        }
    }

    #[test]
    fn music_keys_set_change_and_remove_the_bed() {
        let mut scored = reel(
            1,
            "Goal reel",
            vec![clip(1, 1, 0, 0, 100), clip(1, 2, 12, 0, 50)],
        );
        scored.spec.music = Some(ReelMusic {
            path: "/srv/music/anthem.wav".into(),
            level_percent: 75,
            duck_percent: 30,
        });
        let bed = scored.spec.music.clone().unwrap();
        let moved = music_with_path(&scored, " /srv/music/other.wav ");
        assert_eq!(moved.path, "/srv/music/other.wav");
        assert_eq!(
            (moved.level_percent, moved.duck_percent),
            (bed.level_percent, bed.duck_percent)
        );
        assert_eq!(
            set_music(&scored, Some(moved.clone())),
            Some(ReelOperation::Set(Box::new(ReelSpec {
                music: Some(moved),
                ..scored.spec.clone()
            })))
        );
        assert_eq!(set_music(&scored, Some(bed)), None);
        assert_eq!(
            set_music(&scored, None),
            Some(ReelOperation::Set(Box::new(ReelSpec {
                music: None,
                ..scored.spec.clone()
            })))
        );
        let silent = reel(2, "Silent", vec![clip(1, 1, 0, 0, 100)]);
        let fresh = music_with_path(&silent, "/srv/music/bed.wav");
        assert_eq!(
            (fresh.level_percent, fresh.duck_percent),
            (DEFAULT_MUSIC_LEVEL, DEFAULT_MUSIC_DUCK)
        );
        assert_eq!(set_music(&silent, None), None);
        assert_eq!(
            set_music(&silent, Some(music_with_path(&silent, "music/bed.wav"))),
            None
        );
    }

    #[test]
    fn reel_keys_build_the_expected_reel_operations() {
        let event = event_status(1, &[1, 2]);
        let scored = reel(
            1,
            "Goal reel",
            vec![
                clip(1, 1, 0, 0, 100),
                ReelClip {
                    dissolve_frames: 8,
                    ..clip(1, 2, 12, 0, 50)
                },
            ],
        );
        let spec = new_reel(std::slice::from_ref(&scored), &event).expect("the second id is free");
        assert_eq!(spec.id, 2);
        assert_eq!(spec.name, "Reel 2");
        assert_eq!(
            spec.clips,
            vec![ReelClip {
                event: 1,
                angle: input(1),
                trim_in_frames: 0,
                trim_out_frames: 0,
                speed_percent: 100,
                reverse: false,
                dissolve_frames: 0,
            }]
        );

        let Some(ReelOperation::Set(spec)) = add_event_clip(&scored, &event) else {
            panic!("Add event must set the reel");
        };
        assert_eq!(spec.clips.len(), scored.spec.clips.len() + 1);
        assert_eq!(spec.clips.last().map(|clip| clip.event), Some(event.id));
        assert_eq!(spec.clips.last().map(|clip| clip.speed_percent), Some(100));

        // The second clip dissolves in; whichever clip becomes first cuts.
        assert_eq!(scored.spec.clips[1].dissolve_frames, 8);
        let cut = ReelClip {
            dissolve_frames: 0,
            ..scored.spec.clips[1]
        };
        let Some(ReelOperation::Set(spec)) = move_clip(&scored, 0, false) else {
            panic!("Move down must set the reel");
        };
        assert_eq!(spec.clips[0], cut);
        assert_eq!(spec.clips[1], scored.spec.clips[0]);
        assert_eq!(move_clip(&scored, 0, true), None);
        assert_eq!(move_clip(&scored, 1, false), None);

        let Some(ReelOperation::Set(spec)) = remove_clip(&scored, 0) else {
            panic!("Remove clip must set the reel");
        };
        assert_eq!(spec.clips, vec![cut]);

        assert_eq!(
            rename_reel(&scored, "Goals"),
            Some(ReelOperation::Set(Box::new(ReelSpec {
                name: "Goals".into(),
                ..scored.spec.clone()
            })))
        );
        assert_eq!(rename_reel(&scored, &scored.spec.name), None);
        assert_eq!(rename_reel(&scored, ""), None);
        assert_eq!(set_clip(&scored, 0, scored.spec.clips[0]), None);
        assert_eq!(
            set_clip(&scored, 0, clip(1, 2, 0, 0, 100)),
            Some(ReelOperation::Set(Box::new(ReelSpec {
                clips: vec![clip(1, 2, 0, 0, 100), scored.spec.clips[1]],
                ..scored.spec.clone()
            })))
        );
        assert_eq!(set_clip(&scored, 9, cut), None);

        let single = reel(3, "Single", vec![clip(1, 1, 0, 0, 100)]);
        assert_eq!(remove_clip(&single, 0), None);
        assert_eq!(new_reel(&[], &event_status(2, &[])), None);

        assert_eq!(
            export_reel(&scored, 1, "/srv/exports/reel-1.mp4"),
            Some(ReelOperation::Export {
                job: 1,
                reel: 1,
                destination: "/srv/exports/reel-1.mp4".into(),
            })
        );
        assert_eq!(export_reel(&scored, 1, "relative.mp4"), None);
        assert_eq!(export_reel(&scored, 0, "/srv/exports/reel-1.mp4"), None);
        let mut failed = scored.clone();
        failed.error = Some("broken".into());
        assert_eq!(export_reel(&failed, 1, "/srv/exports/reel-1.mp4"), None);
        assert_eq!(
            next_export_job(&[export(1, ReelExportState::Queued)]),
            Some(2)
        );
    }

    #[test]
    fn export_states_label_and_cancel_gating() {
        for state in [
            ReelExportState::Deferred,
            ReelExportState::Queued,
            ReelExportState::Running,
            ReelExportState::Finalizing,
        ] {
            assert!(export_is_active(state));
            assert_eq!(export_tone(state), HealthTone::Pending);
        }
        assert_eq!(
            export_state_msg(ReelExportState::Deferred),
            Msg::ReelStateDeferred
        );
        assert_eq!(
            export_state_msg(ReelExportState::Queued),
            Msg::ReelStateQueued
        );
        assert_eq!(
            export_state_msg(ReelExportState::Running),
            Msg::ReelStateRunning
        );
        assert_eq!(
            export_state_msg(ReelExportState::Finalizing),
            Msg::ReelStateFinalizing
        );
        assert_eq!(
            export_state_msg(ReelExportState::Completed),
            Msg::ReelStateCompleted
        );
        assert_eq!(
            export_state_msg(ReelExportState::Failed),
            Msg::ReelStateFailed
        );
        assert_eq!(
            export_state_msg(ReelExportState::Cancelled),
            Msg::ReelStateCancelled
        );
        assert!(!export_is_active(ReelExportState::Completed));
        assert!(!export_is_active(ReelExportState::Failed));
        assert!(!export_is_active(ReelExportState::Cancelled));
        assert_eq!(export_tone(ReelExportState::Completed), HealthTone::Ready);
        assert_eq!(export_tone(ReelExportState::Failed), HealthTone::Fault);
        assert_eq!(export_tone(ReelExportState::Cancelled), HealthTone::Idle);
        let full: Vec<ReelExportStatus> = (1..=u64::try_from(MAX_REEL_EXPORTS).unwrap())
            .map(|job| export(job, ReelExportState::Running))
            .collect();
        assert_eq!(next_export_job(&full), None);
    }

    #[test]
    fn recording_sources_and_event_list_ids_are_selected() {
        let settings = ReplaySettings {
            sources: vec![input(3), input(1)],
            retention_seconds: 120,
            storage_root: Some("/srv/replay".to_owned()),
            auto_return: None,
            transition: ReplayTransition::CUT,
        };
        let added = with_source(&settings, input(2), true);
        assert_eq!(added.sources, vec![input(3), input(1), input(2)]);
        assert_eq!(added.retention_seconds, 120);
        assert_eq!(added.storage_root, settings.storage_root);
        assert_eq!(
            with_source(&settings, input(3), false).sources,
            vec![input(1)]
        );
        // Recording an input already recorded keeps one angle for it.
        assert_eq!(
            with_source(&settings, input(3), true).sources,
            vec![input(1), input(3)]
        );
        let players = [player(4), player(5)];
        let inputs = [input(1), input(4), input(5), input(6)];
        let status = replay_status(
            players.to_vec(),
            vec![
                ReplayListStatus {
                    id: 1,
                    name: "Highlights".into(),
                    entries: vec![new_list_entry(&event_status(1, &[1]))],
                },
                ReplayListStatus {
                    id: 3,
                    name: "Other".into(),
                    entries: Vec::new(),
                },
            ],
        );
        assert_eq!(
            recordable_sources(&inputs, &status),
            vec![input(1), input(6)]
        );
        assert_eq!(next_list_id(&status), Some(2));
        let entry = new_list_entry(&event_status(9, &[1]));
        assert_eq!(
            entry,
            ReplayListEntry {
                event: 9,
                angle: None,
                marks: None,
                speed: None,
            }
        );
        let full: Vec<ReplayListStatus> = (1..=u32::try_from(MAX_REPLAY_LISTS).unwrap())
            .map(|id| ReplayListStatus {
                id,
                name: format!("List {id}"),
                entries: Vec::new(),
            })
            .collect();
        assert_eq!(next_list_id(&replay_status(Vec::new(), full)), None);
    }

    #[test]
    fn repeated_jog_steps_accelerate_and_reset_after_a_pause() {
        let mut jog = JogAcceleration::default();
        let start = Instant::now();
        let after = |ms| start + Duration::from_millis(ms);
        assert_eq!(jog.step(ConsoleAction::ReplayStepForward, start), 1);
        assert_eq!(jog.step(ConsoleAction::ReplayStepForward, after(100)), 2);
        assert_eq!(jog.step(ConsoleAction::ReplayStepForward, after(200)), 4);
        // Another action starts over.
        assert_eq!(jog.step(ConsoleAction::ReplayStepBack, after(250)), 1);
        // A pause starts over too.
        assert_eq!(jog.step(ConsoleAction::ReplayStepForward, after(2_000)), 1);
        // The step caps at 30 frames.
        let mut jog = JogAcceleration::default();
        let mut frames = 0;
        for _ in 0..10 {
            frames = jog.step(ConsoleAction::ReplayStepForward, start);
        }
        assert_eq!(frames, JOG_MAX_FRAMES);
    }
}
