//! Independent multiview definitions on the wire (SW-011, Protocol 2.182).
//!
//! Two slots hold independent multiview definitions. Each definition carries
//! a name, a 1x1 through 4x4 grid, one Program/Preview/Input/Mix source per
//! populated cell in row-major order, an optional confidence mode, and label,
//! tally, clock, and audio-meter overlay intent flags.

use std::sync::Arc;

use crate::{ServerIdentity, WireInputId};

/// Number of independent multiview slots.
pub const MAX_WIRE_MULTIVIEWS: usize = 2;
/// Maximum cells in one multiview definition.
pub const MAX_WIRE_MULTIVIEW_CELLS: usize = 16;
/// Maximum columns in one multiview grid.
pub const MAX_WIRE_MULTIVIEW_COLUMNS: u8 = 4;
/// Maximum rows in one multiview grid.
pub const MAX_WIRE_MULTIVIEW_ROWS: u8 = 4;
/// Longest multiview name in bytes.
pub const MAX_WIRE_MULTIVIEW_NAME_BYTES: usize = 128;
/// Highest valid mix number (Main is 1).
pub const MAX_WIRE_MULTIVIEW_MIX: u8 = 16;

/// One selectable multiview cell source.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum WireMultiviewSource {
    Program,
    Preview,
    Input(WireInputId),
    Mix(u8),
}

/// Optional confidence view mode of one multiview.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireMultiviewConfidence {
    None,
    InputsOnly,
    SingleInput(WireInputId),
}

/// Where a multiview's confidence view is routed (SW-011, Protocol 2.186).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireMultiviewConfidenceDisplay {
    /// Apply the confidence mode to the slot's multiview output frame.
    Inline,
    /// Keep the slot output as the full grid and route the confidence view
    /// separately.
    Separate,
}

/// Which routable multiview view a client requests (SW-011, Protocol 2.186).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WireMultiviewView {
    Multiview,
    Confidence,
}

/// Overlay intent flags of one multiview.
#[allow(clippy::struct_excessive_bools)] // one independent operator flag per overlay
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WireMultiviewOverlays {
    pub labels: bool,
    pub tally: bool,
    pub clocks: bool,
    pub meters: bool,
}

impl WireMultiviewOverlays {
    pub const NONE: Self = Self {
        labels: false,
        tally: false,
        clocks: false,
        meters: false,
    };

    #[must_use]
    pub const fn bits(self) -> u8 {
        (self.labels as u8)
            | ((self.tally as u8) << 1)
            | ((self.clocks as u8) << 2)
            | ((self.meters as u8) << 3)
    }

    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits > 15 {
            return None;
        }
        Some(Self {
            labels: bits & 1 != 0,
            tally: bits & 2 != 0,
            clocks: bits & 4 != 0,
            meters: bits & 8 != 0,
        })
    }
}

/// One independent multiview definition.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WireMultiviewDefinition {
    pub name: String,
    pub columns: u8,
    pub rows: u8,
    pub sources: Vec<WireMultiviewSource>,
    pub confidence: WireMultiviewConfidence,
    pub confidence_display: WireMultiviewConfidenceDisplay,
    pub overlays: WireMultiviewOverlays,
    /// Chosen audio-meter cell sources when the meter overlay is enabled.
    pub audio_meters: Vec<WireMultiviewSource>,
}

/// One configured multiview slot (1 or 2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WireMultiviewSlot {
    pub slot: u8,
    pub definition: WireMultiviewDefinition,
}

/// A client's request to render one configured multiview slot from the live
/// show (SW-011, Protocol 2.184). The frame is a bounded QOI image carried
/// as `multiview_frame` parts; it is not a command and changes no state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiviewFrameRequest {
    pub protocol: crate::ProtocolVersion,
    pub request_id: String,
    pub slot: u8,
    pub view: WireMultiviewView,
    pub width: u16,
    pub height: u16,
}

/// One part of the answer to a [`MultiviewFrameRequest`].
///
/// The image is one standard three-channel QOI stream (opaque RGB, sRGB)
/// split into at most [`crate::MAX_TITLE_PREVIEW_PARTS`] contiguous chunks
/// of at most [`crate::MAX_TITLE_PREVIEW_PART_BYTES`] raw bytes. Every part
/// repeats the header fields. Lossy and latest-wins like a monitor frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiviewFrameMessage {
    pub server: ServerIdentity,
    pub request_id: String,
    pub slot: u8,
    /// Which routable view of the slot the picture depicts.
    pub view: WireMultiviewView,
    /// The engine frame the live picture depicts.
    pub frame: u64,
    pub width: u16,
    pub height: u16,
    pub part: u16,
    pub parts: u16,
    /// Raw QOI bytes for this part; base64url (no padding) on the wire.
    pub data: Vec<u8>,
}

/// One fully assembled and decoded multiview frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiviewFrameImage {
    pub request_id: String,
    pub slot: u8,
    pub view: WireMultiviewView,
    pub frame: u64,
    pub width: u16,
    pub height: u16,
    /// Opaque straight RGBA8, row-major and tightly packed.
    pub rgba: Arc<[u8]>,
}

/// One multiview state operation (SW-011, Protocols 2.182 and 2.185).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MultiviewOperation {
    Status,
    Set {
        slot: u8,
        definition: WireMultiviewDefinition,
    },
    Clear {
        slot: u8,
    },
    /// Hit-tests the pixel `(x, y)` of a configured slot rendered at
    /// `width`x`height` and selects the cell's input on Preview (Protocol
    /// 2.185). Only an input cell is selectable; Program, Preview, and Mix
    /// cells return a refusal without changing Preview.
    Preview {
        slot: u8,
        view: WireMultiviewView,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
    },
}

/// A request to read or edit the daemon's two multiview definitions.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiviewRequest {
    pub protocol: crate::ProtocolVersion,
    pub request_id: String,
    pub operation: MultiviewOperation,
}

/// The daemon's answer to a [`MultiviewRequest`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiviewResponse {
    pub protocol: crate::ProtocolVersion,
    pub request_id: String,
    /// Configured slots, strictly ascending by slot.
    pub slots: Vec<WireMultiviewSlot>,
    /// The input a `preview` operation selected on Preview, when accepted
    /// (Protocol 2.185).
    pub selected: Option<WireInputId>,
    /// Why the operation was refused, without changing the stored slots.
    pub error: Option<String>,
}
