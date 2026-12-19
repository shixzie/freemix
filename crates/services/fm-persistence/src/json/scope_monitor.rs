//! Scope monitor session configuration in `project.json` (SW-010, schema 116).
//!
//! ```text
//! "scope_monitor": "program;waveform,parade,vectorscope,histogram;-;1"
//! ```
//!
//! An absent key selects the default Program session with every scope and a
//! one-frame cadence.

use fm_types::ScopeMonitorSettings;

use super::{DecodeError, Object, Value, syntax};

/// Writes `"scope_monitor"` after the preceding project field.
pub(crate) fn write_scope_monitor(output: &mut String, project: &fm_model::Project) {
    use std::fmt::Write as _;
    let _ = write!(
        output,
        ",\n    \"scope_monitor\": \"{}\"",
        project.scope_monitor().tokens()
    );
}

/// Parses `scope_monitor`, defaulting when the key is absent.
pub(crate) fn parse_scope_monitor(
    object: &mut Object,
) -> Result<ScopeMonitorSettings, DecodeError> {
    let Some(value) = object.take_optional("scope_monitor") else {
        return Ok(ScopeMonitorSettings::default());
    };
    let Value::String(text) = value else {
        return Err(syntax("scope_monitor must be a string"));
    };
    ScopeMonitorSettings::from_tokens(&text).ok_or_else(|| {
        syntax(
            "scope_monitor must be <program|preview|input:id>;<-,waveform,parade,vectorscope,histogram>;<-,horizontal:video:scope|vertical:video:scope>;<cadence 1..=3600>",
        )
    })
}
