//! Operator safe-area guides between the engine and the wire (SW-014).

use fm_engine::{EngineCommand, EngineEvent};
use fm_model::SafeAreaGuideSelection;
use fm_protocol::{CommandPayload, EventPayload, WireSafeAreaGuides};

/// The wire form of a model selection (the type is shared).
pub(super) const fn wire(guides: SafeAreaGuideSelection) -> WireSafeAreaGuides {
    guides
}

/// The model form of a wire selection (the type is shared).
pub(super) const fn model(guides: WireSafeAreaGuides) -> SafeAreaGuideSelection {
    guides
}

/// The engine command of a safe-area payload.
pub(super) fn engine_command(payload: &CommandPayload) -> Option<EngineCommand> {
    let CommandPayload::SetSafeAreaGuides { guides } = payload else {
        return None;
    };
    Some(EngineCommand::SetSafeAreaGuides {
        guides: model(*guides),
    })
}

/// The durable event an accepted safe-area edit publishes, including through
/// undo and redo.
pub(super) fn changed(event: &EngineEvent) -> Option<EventPayload> {
    let EngineEvent::SafeAreaGuidesChanged { guides } = event else {
        return None;
    };
    Some(EventPayload::SafeAreaGuidesChanged {
        guides: wire(*guides),
    })
}

/// The wire payload that reproduces `command`, for an undo or redo event.
pub(super) fn wire_edit_payload(command: &EngineCommand) -> Option<CommandPayload> {
    let EngineCommand::SetSafeAreaGuides { guides } = command else {
        return None;
    };
    Some(CommandPayload::SetSafeAreaGuides {
        guides: wire(*guides),
    })
}
