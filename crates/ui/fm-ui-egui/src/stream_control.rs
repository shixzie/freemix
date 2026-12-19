//! Per-target and group stream start/stop/retry gating (OR-006).
//!
//! Stream targets are started and stopped with the `stream_start` /
//! `stream_stop` protocol commands, reconnected at once with
//! `stream_retry`, and started or stopped together with `stream_start_all` /
//! `stream_stop_all`; the daemon admits all of them under the `transition`
//! permission, and none of them affects recording. Studio offers exactly one
//! Start/Stop action per target, chosen from the replicated desired-running
//! flag, offers Retry only while the target is desired running, and blocks a
//! second action on the same target while an earlier stream command for it
//! is still unresolved.

use fm_protocol::WireStreamTargetId;
use fm_ui_model::StreamStatus;
pub(crate) use fm_ui_model::output_presentation::stream_action_text;
pub use fm_ui_model::output_workflow::{
    OutputGate, StreamAction, StreamGroupAction, StreamWorkflowState,
};
use fm_ui_model::output_workflow::{
    retry_unavailable_reason as model_retry_unavailable_reason,
    stream_action as model_stream_action, stream_cue_targets as model_stream_cue_targets,
    stream_group_action as model_stream_group_action, stream_group_unavailable_reason,
    stream_unavailable_reason as model_stream_unavailable_reason,
};

use crate::StudioUiState;
use crate::gating::{Capability, unavailable_reason};

/// Projects the UI state's session fields and project padlock into the
/// toolkit-free output gate.
#[must_use]
pub(crate) fn output_gate(state: &StudioUiState) -> OutputGate {
    OutputGate::from_control(state.control_gate()).with_project_locked(
        state
            .view
            .as_ref()
            .is_some_and(|view| view.edit_locks.project),
    )
}

/// Projects the UI state's pending stream commands and cue-list usage into
/// the toolkit-free stream workflow state.
#[must_use]
pub(crate) fn stream_workflow(state: &StudioUiState) -> StreamWorkflowState {
    StreamWorkflowState::new(
        state.stream_pending.clone(),
        state.stream_group_pending,
        stream_cue_targets(state),
    )
}

/// Every destination a cue list starts or stops.
fn stream_cue_targets(state: &StudioUiState) -> Vec<WireStreamTargetId> {
    model_stream_cue_targets(
        state
            .project_state
            .as_ref()
            .map_or(&[][..], fm_ui_model::ProjectState::cue_lists),
    )
}

/// Whether an unresolved stream command addresses `target`.
#[must_use]
pub fn stream_command_pending(state: &StudioUiState, target: WireStreamTargetId) -> bool {
    stream_workflow(state).is_pending(target)
}

/// Validates one requested stream action against the session gates, the
/// replicated roster, and the addressed target's authoritative desired flag,
/// returning it only when the current state permits exactly that action.
#[must_use]
pub fn stream_action(state: &StudioUiState, requested: StreamAction) -> Option<StreamAction> {
    model_stream_action(
        output_gate(state),
        &state.streams,
        &stream_workflow(state),
        requested,
    )
}

/// Validates one group action: the session gates, no group command still
/// unresolved, and at least one destination it would change.
#[must_use]
pub fn stream_group_action(
    state: &StudioUiState,
    requested: StreamGroupAction,
) -> Option<StreamGroupAction> {
    model_stream_group_action(
        output_gate(state),
        &state.streams,
        &stream_workflow(state),
        requested,
    )
}

/// Why `requested` is unavailable, or `None` when it is available.
pub(crate) fn group_unavailable_reason(
    state: &StudioUiState,
    requested: StreamGroupAction,
) -> Option<&'static str> {
    stream_group_unavailable_reason(
        output_gate(state),
        &state.streams,
        &stream_workflow(state),
        requested,
    )
}

/// The first reason the offered Start/Stop action for `stream` is
/// unavailable.
pub(crate) fn stream_unavailable_reason(
    state: &StudioUiState,
    stream: &StreamStatus,
) -> &'static str {
    model_stream_unavailable_reason(
        output_gate(state),
        &stream_workflow(state),
        stream,
        unavailable_reason(state, Capability::Transition),
    )
}

/// The first reason Retry for `stream` is unavailable.
pub(crate) fn retry_unavailable_reason(
    state: &StudioUiState,
    stream: &StreamStatus,
) -> &'static str {
    model_retry_unavailable_reason(
        output_gate(state),
        &stream_workflow(state),
        stream,
        unavailable_reason(state, Capability::Transition),
    )
}

#[cfg(test)]
mod tests {
    use core::num::NonZeroU128;

    use fm_protocol::StreamRealizedState;

    use super::*;
    use crate::l10n::{Locale, Msg};

    fn target(value: u128) -> WireStreamTargetId {
        WireStreamTargetId::new(NonZeroU128::new(value).unwrap())
    }

    fn stream(value: u128, desired_running: bool) -> StreamStatus {
        StreamStatus {
            target: NonZeroU128::new(value).unwrap(),
            name: format!("Target {value}"),
            desired_running,
            realized: StreamRealizedState::Stopped,
            detail: None,
        }
    }

    fn state(roster: Vec<StreamStatus>) -> StudioUiState {
        let mut state = crate::stream_targets::tests::fixture(&[]);
        state.view.as_mut().unwrap().streams.clone_from(&roster);
        state.streams = roster;
        state
    }

    #[test]
    fn retry_is_offered_only_while_desired_running_and_not_pending() {
        let mut state = state(vec![stream(1, true), stream(2, false)]);
        assert_eq!(
            stream_action(&state, StreamAction::Retry(target(1))),
            Some(StreamAction::Retry(target(1)))
        );
        assert_eq!(stream_action(&state, StreamAction::Retry(target(2))), None);
        assert_eq!(
            retry_unavailable_reason(&state, &state.streams[1]),
            Msg::ReasonStreamNotStarted.en()
        );
        // Unknown targets are never offered.
        assert_eq!(stream_action(&state, StreamAction::Retry(target(3))), None);
        state.stream_pending = vec![target(1)];
        assert_eq!(stream_action(&state, StreamAction::Retry(target(1))), None);
        assert_eq!(
            retry_unavailable_reason(&state, &state.streams[0]),
            Msg::ReasonStreamPending.en()
        );
        state.stream_pending.clear();
        state.can_transition = false;
        assert_eq!(stream_action(&state, StreamAction::Retry(target(1))), None);
        assert_eq!(
            retry_unavailable_reason(&state, &state.streams[0]),
            Msg::ReasonNoTransition.en()
        );
        assert_eq!(StreamAction::Retry(target(4)).target(), target(4));
        assert!(!StreamAction::Retry(target(4)).starts());
        assert_eq!(
            stream_action_text(Locale::ENGLISH, StreamAction::Retry(target(1)), "Twitch"),
            "Reconnect \"Twitch\" now instead of waiting for its next retry"
        );
    }

    #[test]
    fn group_actions_need_something_to_change_and_no_group_pending() {
        let mixed = state(vec![stream(1, true), stream(2, false)]);
        for action in [StreamGroupAction::StartAll, StreamGroupAction::StopAll] {
            assert_eq!(stream_group_action(&mixed, action), Some(action));
        }
        let all_running = state(vec![stream(1, true), stream(2, true)]);
        assert_eq!(
            group_unavailable_reason(&all_running, StreamGroupAction::StartAll),
            Some(Msg::ReasonAllStreamsStarted.en())
        );
        assert!(stream_group_action(&all_running, StreamGroupAction::StopAll).is_some());
        let all_stopped = state(vec![stream(1, false)]);
        assert_eq!(
            group_unavailable_reason(&all_stopped, StreamGroupAction::StopAll),
            Some(Msg::ReasonNoStreamsStarted.en())
        );
        assert_eq!(
            group_unavailable_reason(&state(Vec::new()), StreamGroupAction::StartAll),
            Some(Msg::ReasonNoStreamTargets.en())
        );
        let mut pending = mixed.clone();
        pending.stream_group_pending = true;
        assert_eq!(
            group_unavailable_reason(&pending, StreamGroupAction::StartAll),
            Some(Msg::ReasonStreamGroupPending.en())
        );
        // A per-target pending command does not block the group.
        let mut target_pending = mixed.clone();
        target_pending.stream_pending = vec![target(1)];
        assert!(stream_group_action(&target_pending, StreamGroupAction::StopAll).is_some());
        let mut viewer = mixed;
        viewer.can_transition = false;
        assert_eq!(
            group_unavailable_reason(&viewer, StreamGroupAction::StopAll),
            Some(Msg::ReasonNoTransition.en())
        );
    }
}
