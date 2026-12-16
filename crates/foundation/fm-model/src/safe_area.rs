//! Operator safe-area guide selection (SW-014).
//!
//! The project stores which operator guides the console draws over Program
//! and Preview, any custom rectangles, and whether they are explicitly routed
//! to non-operator outputs. The selection type is shared with the wire
//! protocol, the compositor, and Studio, so every console and renderer sees
//! the same validated definition.

pub use fm_types::{
    CustomGuide, CustomGuideError, CustomGuides, MAX_CUSTOM_GUIDES, SafeAreaGuideSelection,
};
