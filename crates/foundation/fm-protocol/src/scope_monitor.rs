//! Scope monitor session settings on the wire (SW-010, Protocol 2.192).
//!
//! The snapshot carries `scope_monitor`; `set_scope_monitor` replaces it as
//! one padlocked, undoable project edit, and `scope_monitor_changed`
//! announces the new session. The canonical token form is
//! `<point>;<scopes>;<split>;<cadence>` where `point` is `program`, `preview`,
//! or `input:<id>`, `scopes` is `-` or comma-separated canonical kinds
//! (`waveform`, `parade`, `vectorscope`, `histogram`), `split` is `-` or
//! `horizontal|vertical:<video>:<scope>` in nonzero basis points summing to
//! 10,000, and cadence is 1 through 3,600 frames. The settings type is the
//! shared [`fm_types::ScopeMonitorSettings`].

/// The persisted monitoring point, scope selection, split, and cadence.
pub type WireScopeMonitorSettings = fm_types::ScopeMonitorSettings;
