//! Operator safe-area guide selection on the wire (SW-014, Protocol 2.173).
//!
//! The snapshot carries `safe_area_guides`; `set_safe_area_guides` replaces
//! it as one padlocked, undoable project edit, and `safe_area_guides_changed`
//! announces the new selection. The canonical token list is `-` for none or
//! comma-separated `action`, `title`, `4:3`, `16:9`, `9:16`, up to eight
//! `rect:X:Y:W:H` custom rectangles in basis points, and `outputs` (explicit
//! routing to non-operator outputs). The selection type is the shared
//! [`fm_types::SafeAreaGuideSelection`].

/// One operator safe-area guide selection.
pub type WireSafeAreaGuides = fm_types::SafeAreaGuideSelection;
