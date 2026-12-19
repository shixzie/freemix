//! Scope monitor report telemetry (SW-010, Protocol 2.193).
//!
//! `scope_report` is a lossy, non-resumable, latest-wins record like
//! `audio_meters`: server identity, an independent strictly increasing
//! `sequence`, the realized engine `frame`, the canonical `settings` token
//! of the monitoring session, the frame `origin`, and one optional
//! base64url grid per selected scope. Grids are fixed at 64 bins per axis,
//! packed as big-endian 16-bit counts in scope order:
//!
//! - `waveform`: `[level][horizontal]`, 64x64;
//! - `parade`: red, green, then blue planes, each 64x64;
//! - `vectorscope`: `[V][U]`, 64x64;
//! - `histogram`: luma, red, green, then blue channels, each 64 bins.
//!
//! Counts above 65,535 are saturated on this lossy display telemetry. A
//! selected scope carries its grid; an unselected scope is written `-`.
//! The record never advances or carries a durable revision.

use crate::{MonitorFrameOrigin, ServerIdentity, WireScopeMonitorSettings};

/// Bins per waveform/parade/vectorscope axis and per histogram channel.
pub const SCOPE_REPORT_BINS: usize = 64;
/// Cells in one waveform grid.
pub const SCOPE_REPORT_WAVEFORM_CELLS: usize = SCOPE_REPORT_BINS * SCOPE_REPORT_BINS;
/// Cells in the three-plane RGB parade grid.
pub const SCOPE_REPORT_PARADE_CELLS: usize = 3 * SCOPE_REPORT_BINS * SCOPE_REPORT_BINS;
/// Cells in one vectorscope grid.
pub const SCOPE_REPORT_VECTORSCOPE_CELLS: usize = SCOPE_REPORT_BINS * SCOPE_REPORT_BINS;
/// Cells in the four-channel histogram grid.
pub const SCOPE_REPORT_HISTOGRAM_CELLS: usize = 4 * SCOPE_REPORT_BINS;

/// Why a [`ScopeReportMessage`] cannot be encoded or decoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ScopeReportError {
    /// The embedded scope monitor settings are not valid.
    InvalidSettings,
    /// A selected scope has no grid.
    MissingScope(&'static str),
    /// An unselected scope carries a grid.
    UnexpectedScope(&'static str),
    /// A grid does not hold its fixed cell count.
    WrongCellCount {
        scope: &'static str,
        expected: usize,
        actual: usize,
    },
}

impl core::fmt::Display for ScopeReportError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidSettings => formatter.write_str("scope monitor settings are invalid"),
            Self::MissingScope(scope) => write!(formatter, "selected scope {scope} has no grid"),
            Self::UnexpectedScope(scope) => {
                write!(formatter, "unselected scope {scope} carries a grid")
            }
            Self::WrongCellCount {
                scope,
                expected,
                actual,
            } => write!(
                formatter,
                "scope {scope} grid has {actual} cells; expected {expected}"
            ),
        }
    }
}

impl std::error::Error for ScopeReportError {}

/// One lossy, non-resumable scope analysis report for a monitoring point.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScopeReportMessage {
    pub server: ServerIdentity,
    pub sequence: u64,
    pub frame: u64,
    pub settings: WireScopeMonitorSettings,
    pub origin: MonitorFrameOrigin,
    pub waveform: Option<Vec<u16>>,
    pub parade: Option<Vec<u16>>,
    pub vectorscope: Option<Vec<u16>>,
    pub histogram: Option<Vec<u16>>,
}

impl ScopeReportMessage {
    /// Checks that settings are valid and every selected scope carries a
    /// grid of its exact canonical cell count (and no unselected scope
    /// carries one).
    ///
    /// # Errors
    ///
    /// Returns the first [`ScopeReportError`] describing the mismatch.
    pub fn validate(&self) -> Result<(), ScopeReportError> {
        if !self.settings.is_valid() {
            return Err(ScopeReportError::InvalidSettings);
        }
        let expected = |selected: bool,
                        grid: &Option<Vec<u16>>,
                        scope: &'static str,
                        cells: usize|
         -> Result<(), ScopeReportError> {
            match (selected, grid) {
                (true, None) => Err(ScopeReportError::MissingScope(scope)),
                (false, Some(_)) => Err(ScopeReportError::UnexpectedScope(scope)),
                (true, Some(grid)) if grid.len() != cells => {
                    Err(ScopeReportError::WrongCellCount {
                        scope,
                        expected: cells,
                        actual: grid.len(),
                    })
                }
                _ => Ok(()),
            }
        };
        expected(
            self.settings.scopes[0],
            &self.waveform,
            "waveform",
            SCOPE_REPORT_WAVEFORM_CELLS,
        )?;
        expected(
            self.settings.scopes[1],
            &self.parade,
            "parade",
            SCOPE_REPORT_PARADE_CELLS,
        )?;
        expected(
            self.settings.scopes[2],
            &self.vectorscope,
            "vectorscope",
            SCOPE_REPORT_VECTORSCOPE_CELLS,
        )?;
        expected(
            self.settings.scopes[3],
            &self.histogram,
            "histogram",
            SCOPE_REPORT_HISTOGRAM_CELLS,
        )?;
        Ok(())
    }
}
