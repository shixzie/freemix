//! Console-local shortcut key override preferences (RC-004).
//!
//! The shared model owns override storage, preference formatting/parsing and
//! key text (`fm_ui_model::shortcut_keys`); this facade keeps the existing
//! `fm_ui_egui` paths stable while the shells share the same rules.

pub use fm_ui_model::shortcut_keys::{MAX_KEY_OVERRIDES, ShortcutKeyOverrides, key_text};
