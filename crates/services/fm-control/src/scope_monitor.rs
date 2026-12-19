//! Scope monitor session settings between the engine and the wire (SW-010).

use fm_engine::{EngineCommand, EngineEvent};
use fm_protocol::{CommandPayload, EventPayload, WireScopeMonitorSettings};
use fm_types::ScopeMonitorSettings;

/// The wire form of persisted scope settings (the type is shared).
pub(super) const fn wire(settings: ScopeMonitorSettings) -> WireScopeMonitorSettings {
    settings
}

/// The model form of wire scope settings (the type is shared).
pub(super) const fn model(settings: WireScopeMonitorSettings) -> ScopeMonitorSettings {
    settings
}

/// The engine command of a scope monitor payload.
pub(super) fn engine_command(payload: &CommandPayload) -> Option<EngineCommand> {
    let CommandPayload::SetScopeMonitor { settings } = payload else {
        return None;
    };
    Some(EngineCommand::SetScopeMonitor {
        settings: model(*settings),
    })
}

/// The durable event an accepted scope monitor edit publishes, including
/// through undo and redo.
pub(super) fn changed(event: &EngineEvent) -> Option<EventPayload> {
    let EngineEvent::ScopeMonitorChanged { settings } = event else {
        return None;
    };
    Some(EventPayload::ScopeMonitorChanged {
        settings: wire(*settings),
    })
}

/// The wire payload that reproduces `command`, for an undo or redo event.
pub(super) fn wire_edit_payload(command: &EngineCommand) -> Option<CommandPayload> {
    let EngineCommand::SetScopeMonitor { settings } = command else {
        return None;
    };
    Some(CommandPayload::SetScopeMonitor {
        settings: wire(*settings),
    })
}
