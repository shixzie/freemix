//! Wire mapping of the live scene flatten-mode edit (`scene_flatten_set`)
//! and the `scene_flatten_changed` event (Protocol 2.197, SW-018).

use fm_engine::{EngineCommand, EngineEvent};
use fm_protocol::{CommandPayload, EventPayload, WireSceneId};

/// The engine command of a scene flatten-mode payload.
pub(super) fn engine_command(payload: &CommandPayload) -> Option<EngineCommand> {
    let CommandPayload::SetSceneFlatten { scene, flatten } = payload else {
        return None;
    };
    Some(EngineCommand::SetSceneFlatten {
        scene: scene.to_domain(),
        mode: *flatten,
    })
}

/// The durable event an accepted flatten-mode edit publishes, including
/// through undo and redo.
pub(super) fn changed(event: &EngineEvent) -> Option<EventPayload> {
    let EngineEvent::SceneFlattenChanged { scene, mode } = event else {
        return None;
    };
    Some(EventPayload::SceneFlattenChanged {
        scene: WireSceneId::from_domain(*scene),
        flatten: *mode,
    })
}

/// The wire payload that reproduces `command`, for an undo or redo event.
pub(super) fn wire_edit_payload(command: &EngineCommand) -> Option<CommandPayload> {
    let EngineCommand::SetSceneFlatten { scene, mode } = command else {
        return None;
    };
    Some(CommandPayload::SetSceneFlatten {
        scene: WireSceneId::from_domain(*scene),
        flatten: *mode,
    })
}
