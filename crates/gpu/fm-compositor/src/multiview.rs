//! Bounded reference model for independent multiview outputs.
//!
//! A multiview definition selects a rectangular grid, one source per populated
//! cell, an optional confidence view, and overlay flags. Planning turns that
//! definition into exact integer cell rectangles; compilation turns a plan
//! into a [`Scene`] whose layers reproduce each cell with an optional inset
//! border. [`render_multiview_frame_with_overlays`] rasterizes labels, tally
//! borders, clocks, and stereo audio meters over the composited cells with a
//! bounded 5x7 bitmap font and deterministic clipping.
//!
//! Every definition is independent: callers may plan and compile two or more
//! multiviews with different layouts and sources without shared state.

use core::fmt;

use fm_types::InputId;
use fm_video::{CropRect, ImageFrame, Rgba8, Rotation, Transform};

use crate::cpu::{CpuSourceFrame, execute_cpu};
use crate::fit::{CanvasRect, FitError, FitPolicy, place_source};
use crate::plan::compile_scene;
use crate::scene::{OutputTarget, Scene, SceneError, SourceId, SourceLayer};

/// Maximum number of cells in one multiview grid.
pub const MAX_MULTIVIEW_CELLS: usize = 16;
/// Maximum number of columns in one multiview grid.
pub const MAX_MULTIVIEW_COLUMNS: u8 = 4;
/// Maximum number of rows in one multiview grid.
pub const MAX_MULTIVIEW_ROWS: u8 = 4;
/// Maximum multiview name length in bytes.
pub const MAX_MULTIVIEW_NAME_BYTES: usize = 128;
/// Highest valid mix number (Main is 1).
pub const MAX_MULTIVIEW_MIX_NUMBER: u8 = 16;

/// One selectable multiview cell source.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum MultiviewSource {
    /// The current Program output.
    Program,
    /// The current Preview output.
    Preview,
    /// One exact input identifier.
    Input(InputId),
    /// One mix bus by number: 1 is Main, 2 through 16 are secondary mixes.
    Mix(u8),
}

impl MultiviewSource {
    /// The default overlay label when a caller supplies none.
    #[must_use]
    pub fn default_label(self) -> String {
        match self {
            Self::Program => "PROGRAM".to_owned(),
            Self::Preview => "PREVIEW".to_owned(),
            Self::Input(input) => format!("INPUT {input}"),
            Self::Mix(mix) => format!("MIX {mix}"),
        }
    }
}

/// A validated multiview grid shape.
///
/// Valid shapes have 1 to [`MAX_MULTIVIEW_COLUMNS`] columns and 1 to
/// [`MAX_MULTIVIEW_ROWS`] rows, with at most [`MAX_MULTIVIEW_CELLS`] cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GridLayout {
    columns: u8,
    rows: u8,
}

impl GridLayout {
    /// Validates a bounded grid shape.
    ///
    /// # Errors
    ///
    /// Returns a typed error for zero or oversized dimensions, or a shape that
    /// requests more than [`MAX_MULTIVIEW_CELLS`] cells.
    pub fn new(columns: u8, rows: u8) -> Result<Self, MultiviewError> {
        if columns == 0 {
            return Err(MultiviewError::ZeroGridColumns);
        }
        if rows == 0 {
            return Err(MultiviewError::ZeroGridRows);
        }
        if columns > MAX_MULTIVIEW_COLUMNS {
            return Err(MultiviewError::GridColumnsExceeded {
                columns,
                maximum: MAX_MULTIVIEW_COLUMNS,
            });
        }
        if rows > MAX_MULTIVIEW_ROWS {
            return Err(MultiviewError::GridRowsExceeded {
                rows,
                maximum: MAX_MULTIVIEW_ROWS,
            });
        }
        let cells = usize::from(columns) * usize::from(rows);
        if cells > MAX_MULTIVIEW_CELLS {
            return Err(MultiviewError::GridCapacityExceeded {
                cells,
                maximum: MAX_MULTIVIEW_CELLS,
            });
        }
        Ok(Self { columns, rows })
    }

    /// The standard single-cell grid.
    #[must_use]
    pub const fn one_by_one() -> Self {
        Self {
            columns: 1,
            rows: 1,
        }
    }

    /// The standard 2x2 grid.
    #[must_use]
    pub const fn two_by_two() -> Self {
        Self {
            columns: 2,
            rows: 2,
        }
    }

    /// The standard 3x3 grid.
    #[must_use]
    pub const fn three_by_three() -> Self {
        Self {
            columns: 3,
            rows: 3,
        }
    }

    /// The standard 4x4 grid.
    #[must_use]
    pub const fn four_by_four() -> Self {
        Self {
            columns: 4,
            rows: 4,
        }
    }

    /// The smallest square-ish grid that holds `cells` positions, with at
    /// most [`MAX_MULTIVIEW_COLUMNS`] columns and [`MAX_MULTIVIEW_ROWS`] rows.
    ///
    /// One cell is 1x1, two are 2x1, three or four are 2x2, five or six are
    /// 3x2, seven through nine are 3x3, ten through twelve are 4x3, and
    /// thirteen through sixteen are 4x4.
    ///
    /// # Errors
    ///
    /// Returns [`MultiviewError::EmptyPlan`] for zero cells or
    /// [`MultiviewError::TooManyCells`] above [`MAX_MULTIVIEW_CELLS`].
    pub fn for_cells(cells: usize) -> Result<Self, MultiviewError> {
        if cells == 0 {
            return Err(MultiviewError::EmptyPlan);
        }
        if cells > MAX_MULTIVIEW_CELLS {
            return Err(MultiviewError::TooManyCells {
                actual: cells,
                maximum: MAX_MULTIVIEW_CELLS,
            });
        }
        let mut columns = 1_u8;
        while columns < MAX_MULTIVIEW_COLUMNS && usize::from(columns) * usize::from(columns) < cells
        {
            columns += 1;
        }
        let rows = cells.div_ceil(usize::from(columns));
        let rows = u8::try_from(rows).map_err(|_| MultiviewError::TooManyCells {
            actual: cells,
            maximum: MAX_MULTIVIEW_CELLS,
        })?;
        Self::new(columns, rows)
    }

    #[must_use]
    pub const fn columns(self) -> u8 {
        self.columns
    }

    #[must_use]
    pub const fn rows(self) -> u8 {
        self.rows
    }

    /// Number of cells in the grid.
    #[must_use]
    pub fn capacity(self) -> usize {
        usize::from(self.columns) * usize::from(self.rows)
    }
}

/// Reference model for the confidence monitor choice of one multiview.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfidenceMode {
    /// No confidence view is selected.
    None,
    /// A confidence view of all inputs only.
    InputsOnly,
    /// A confidence view locked to one input that must also be a cell source.
    SingleInput(InputId),
}

/// Where a multiview's confidence view is routed (SW-011).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfidenceDisplay {
    /// The confidence mode applies to the slot's multiview output frame.
    Inline,
    /// The slot's multiview output stays the full grid; the confidence view
    /// is rendered as a separate routed view.
    Separate,
}

/// Which routable view of a multiview is requested (SW-011).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MultiviewView {
    /// The configured multiview output frame.
    Multiview,
    /// The dedicated confidence view selected by the definition's confidence
    /// mode.
    Confidence,
}

/// Overlay flags for one multiview.
///
/// [`render_multiview_frame_with_overlays`] draws each enabled overlay:
/// labels from the overlay state (or the source's default label), colored
/// tally borders, a top-right clock, and per-cell stereo audio meters. A
/// plain [`compile_multiview_scene`] contains only cell layers.
// Each flag is an independent operator choice for the same multiview.
#[allow(clippy::struct_excessive_bools)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MultiviewOverlays {
    /// Label overlay flag.
    pub labels: bool,
    /// Tally overlay flag.
    pub tally: bool,
    /// Clock overlay flag.
    pub clocks: bool,
    /// Stereo audio meter overlay flag.
    pub meters: bool,
}

impl MultiviewOverlays {
    /// No overlays selected.
    pub const NONE: Self = Self {
        labels: false,
        tally: false,
        clocks: false,
        meters: false,
    };

    /// Every modeled overlay selected.
    pub const ALL: Self = Self {
        labels: true,
        tally: true,
        clocks: true,
        meters: true,
    };

    /// No overlays selected.
    #[must_use]
    pub const fn none() -> Self {
        Self::NONE
    }

    #[must_use]
    pub const fn with_labels(mut self, labels: bool) -> Self {
        self.labels = labels;
        self
    }

    #[must_use]
    pub const fn with_tally(mut self, tally: bool) -> Self {
        self.tally = tally;
        self
    }

    #[must_use]
    pub const fn with_clocks(mut self, clocks: bool) -> Self {
        self.clocks = clocks;
        self
    }

    #[must_use]
    pub const fn with_meters(mut self, meters: bool) -> Self {
        self.meters = meters;
        self
    }
}

/// One independent multiview selection.
///
/// Fields are public so a definition can be assembled directly; callers should
/// prefer [`MultiviewDefinition::new`] and [`MultiviewDefinition::validate`] to
/// reject malformed definitions. Plan and compile entry points re-validate the
/// definition before using it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiviewDefinition {
    pub name: String,
    pub layout: GridLayout,
    pub sources: Vec<MultiviewSource>,
    pub confidence: ConfidenceMode,
    pub confidence_display: ConfidenceDisplay,
    pub overlays: MultiviewOverlays,
    /// Chosen audio-meter cell sources when `overlays.meters` is enabled.
    pub audio_meters: Vec<MultiviewSource>,
}

impl MultiviewDefinition {
    /// Creates and validates one multiview definition.
    ///
    /// # Errors
    ///
    /// Returns a typed error for a malformed name, source count, duplicate cell
    /// source, or confidence selection.
    pub fn new(
        name: impl Into<String>,
        layout: GridLayout,
        sources: Vec<MultiviewSource>,
        confidence: ConfidenceMode,
        overlays: MultiviewOverlays,
    ) -> Result<Self, MultiviewError> {
        let audio_meters = if overlays.meters {
            sources.clone()
        } else {
            Vec::new()
        };
        let definition = Self {
            name: name.into(),
            layout,
            sources,
            confidence,
            confidence_display: ConfidenceDisplay::Inline,
            overlays,
            audio_meters,
        };
        definition.validate()?;
        Ok(definition)
    }

    /// Routes the confidence view inline in the slot frame or separately.
    #[must_use]
    pub const fn with_confidence_display(mut self, display: ConfidenceDisplay) -> Self {
        self.confidence_display = display;
        self
    }

    /// Chooses which cell sources show audio meters when the meter overlay is
    /// enabled.
    #[must_use]
    pub fn with_audio_meters(mut self, audio_meters: Vec<MultiviewSource>) -> Self {
        self.audio_meters = audio_meters;
        self
    }

    /// Re-validates this definition.
    ///
    /// The name must be nonempty, at most [`MAX_MULTIVIEW_NAME_BYTES`] bytes,
    /// and free of control characters. The source list must hold between 1 and
    /// [`GridLayout::capacity`] distinct cell sources. A
    /// [`ConfidenceMode::SingleInput`] must name one of the cell inputs.
    ///
    /// # Errors
    ///
    /// Returns a typed error for the first violated rule.
    pub fn validate(&self) -> Result<(), MultiviewError> {
        validate_name(&self.name)?;
        if self.sources.is_empty() {
            return Err(MultiviewError::NoSources);
        }
        if self.sources.len() > MAX_MULTIVIEW_CELLS {
            return Err(MultiviewError::SourceLimitExceeded {
                actual: self.sources.len(),
                maximum: MAX_MULTIVIEW_CELLS,
            });
        }
        let capacity = self.layout.capacity();
        if self.sources.len() > capacity {
            return Err(MultiviewError::SourceCapacityExceeded {
                actual: self.sources.len(),
                capacity,
            });
        }
        for (index, source) in self.sources.iter().enumerate() {
            if self.sources[..index].contains(source) {
                return Err(MultiviewError::DuplicateSource { source: *source });
            }
            if let MultiviewSource::Mix(mix) = source
                && !(1..=MAX_MULTIVIEW_MIX_NUMBER).contains(mix)
            {
                return Err(MultiviewError::InvalidMixNumber { mix: *mix });
            }
        }
        if let ConfidenceMode::SingleInput(input) = self.confidence
            && !self.sources.contains(&MultiviewSource::Input(input))
        {
            return Err(MultiviewError::SingleInputNotPresent { input });
        }
        if self.overlays.meters {
            if self.audio_meters.is_empty() {
                return Err(MultiviewError::NoAudioMeters);
            }
            for (index, meter) in self.audio_meters.iter().enumerate() {
                if !self.sources.contains(meter) {
                    return Err(MultiviewError::AudioMeterNotASource { source: *meter });
                }
                if self.audio_meters[..index].contains(meter) {
                    return Err(MultiviewError::DuplicateAudioMeter { source: *meter });
                }
            }
        } else if !self.audio_meters.is_empty() {
            return Err(MultiviewError::AudioMetersWithoutOverlay);
        }
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<(), MultiviewError> {
    if name.is_empty() {
        return Err(MultiviewError::EmptyName);
    }
    if name.len() > MAX_MULTIVIEW_NAME_BYTES {
        return Err(MultiviewError::NameTooLong {
            actual: name.len(),
            maximum: MAX_MULTIVIEW_NAME_BYTES,
        });
    }
    if let Some((index, _)) = name
        .char_indices()
        .find(|(_, character)| character.is_control())
    {
        return Err(MultiviewError::ControlCharacterInName { index });
    }
    Ok(())
}

/// One populated multiview cell with exact integer canvas geometry.
///
/// Cell bounds are half-open: the cell covers `x..x + width` and
/// `y..y + height`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MultiviewCell {
    pub source: MultiviewSource,
    pub row: u8,
    pub column: u8,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl MultiviewCell {
    /// Reports whether the half-open cell rectangle contains `(x, y)`.
    #[must_use]
    pub const fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x.saturating_add(self.width)
            && y < self.y.saturating_add(self.height)
    }
}

/// One deterministic multiview plan with cells in row-major order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MultiviewPlan {
    cells: Vec<MultiviewCell>,
}

impl MultiviewPlan {
    #[must_use]
    pub fn cells(&self) -> &[MultiviewCell] {
        &self.cells
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    #[must_use]
    pub fn cell(&self, index: usize) -> Option<&MultiviewCell> {
        self.cells.get(index)
    }

    /// Returns the source of the cell containing the exact pixel `(x, y)`.
    ///
    /// Cell bounds are half-open, so a pixel on an internal cell border belongs
    /// to exactly one cell. Cells are searched in their stored row-major order
    /// and the first match wins; canvas pixels outside every populated cell
    /// return `None`.
    #[must_use]
    pub fn hit_test(&self, x: u32, y: u32) -> Option<MultiviewSource> {
        self.cells
            .iter()
            .find(|cell| cell.contains(x, y))
            .map(|cell| cell.source)
    }
}

/// One grid cell with exact integer canvas geometry, before a source is
/// chosen. Cell bounds are half-open: the cell covers `x..x + width` and
/// `y..y + height`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GridCell {
    pub row: u8,
    pub column: u8,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl GridCell {
    /// Reports whether the half-open cell rectangle contains `(x, y)`.
    #[must_use]
    pub const fn contains(&self, x: u32, y: u32) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x.saturating_add(self.width)
            && y < self.y.saturating_add(self.height)
    }
}

/// A source-agnostic grid plan with cells in row-major order.
///
/// This is the geometry shared by project multiviews and logical-output
/// multiviews; callers pair each cell with their own feed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GridPlan {
    cells: Vec<GridCell>,
}

impl GridPlan {
    #[must_use]
    pub fn cells(&self) -> &[GridCell] {
        &self.cells
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    #[must_use]
    pub fn cell(&self, index: usize) -> Option<&GridCell> {
        self.cells.get(index)
    }

    /// Returns the index of the cell containing the exact pixel `(x, y)`.
    #[must_use]
    pub fn hit_test(&self, x: u32, y: u32) -> Option<usize> {
        self.cells.iter().position(|cell| cell.contains(x, y))
    }
}

/// Plans `cells` positions into a `layout` grid over the canvas.
///
/// Each column receives `canvas_width / columns` pixels, and each of the first
/// `canvas_width % columns` columns receives one extra pixel; rows follow the
/// same rule topmost-first. Cells are emitted in row-major order for the first
/// `cells` grid positions. A fully populated grid tiles the canvas exactly with
/// no gaps or overlaps.
///
/// # Errors
///
/// Returns a typed error for a zero canvas dimension, a canvas smaller than
/// the grid, or a cell count outside `1..=`[`GridLayout::capacity`].
pub fn plan_grid(
    canvas_width: u32,
    canvas_height: u32,
    layout: GridLayout,
    cells: usize,
) -> Result<GridPlan, MultiviewError> {
    if canvas_width == 0 {
        return Err(MultiviewError::ZeroCanvasWidth);
    }
    if canvas_height == 0 {
        return Err(MultiviewError::ZeroCanvasHeight);
    }
    if cells == 0 {
        return Err(MultiviewError::EmptyPlan);
    }
    let capacity = layout.capacity();
    if cells > capacity {
        return Err(MultiviewError::GridCapacityExceeded {
            cells,
            maximum: capacity,
        });
    }
    let columns = layout.columns();
    let rows = layout.rows();
    if canvas_width < u32::from(columns) || canvas_height < u32::from(rows) {
        return Err(MultiviewError::CanvasSmallerThanGrid {
            width: canvas_width,
            height: canvas_height,
            columns,
            rows,
        });
    }

    let column_base = canvas_width / u32::from(columns);
    let column_remainder = canvas_width % u32::from(columns);
    let row_base = canvas_height / u32::from(rows);
    let row_remainder = canvas_height % u32::from(rows);

    let mut planned = Vec::with_capacity(cells);
    let mut y = 0_u32;
    'cells: for row in 0..rows {
        let height = row_base + u32::from(u32::from(row) < row_remainder);
        let mut x = 0_u32;
        for column in 0..columns {
            let index = usize::from(row) * usize::from(columns) + usize::from(column);
            if index >= cells {
                break 'cells;
            }
            let width = column_base + u32::from(u32::from(column) < column_remainder);
            planned.push(GridCell {
                row,
                column,
                x,
                y,
                width,
                height,
            });
            x += width;
        }
        y += height;
    }
    Ok(GridPlan { cells: planned })
}

/// Plans one multiview definition into exact integer cell rectangles.
///
/// Each column receives `canvas_width / columns` pixels, and each of the first
/// `canvas_width % columns` columns receives one extra pixel; rows follow the
/// same rule topmost-first. Cells are emitted in row-major order for the first
/// `sources.len()` grid positions. A fully populated grid tiles the canvas
/// exactly with no gaps or overlaps; remaining positions stay empty and show
/// the scene background when the compiled scene executes.
///
/// # Errors
///
/// Returns a typed error for an invalid definition, a zero canvas dimension, or
/// a canvas smaller than the grid.
pub fn plan_multiview(
    canvas_width: u32,
    canvas_height: u32,
    definition: &MultiviewDefinition,
) -> Result<MultiviewPlan, MultiviewError> {
    definition.validate()?;
    let grid = plan_grid(
        canvas_width,
        canvas_height,
        definition.layout,
        definition.sources.len(),
    )?;
    let cells = grid
        .cells()
        .iter()
        .zip(&definition.sources)
        .map(|(cell, source)| MultiviewCell {
            source: *source,
            row: cell.row,
            column: cell.column,
            x: cell.x,
            y: cell.y,
            width: cell.width,
            height: cell.height,
        })
        .collect();
    Ok(MultiviewPlan { cells })
}

/// Plans the cells of one explicitly routed view of `definition`.
///
/// [`MultiviewView::Multiview`] uses the definition's grid unless the
/// definition routes confidence inline, in which case the confidence mode
/// applies. [`MultiviewView::Confidence`] always applies the confidence mode.
/// The returned plan uses the exact [`plan_multiview`] geometry, or the
/// single full-canvas cell for [`ConfidenceMode::SingleInput`].
///
/// # Errors
///
/// Returns [`MultiviewRenderError::NoConfidenceInputs`] for an inputs-only
/// confidence view with no input cell sources, and the definition, canvas, or
/// confidence-mode errors of [`plan_multiview`] otherwise.
pub fn plan_multiview_view(
    definition: &MultiviewDefinition,
    view: MultiviewView,
    canvas_width: u32,
    canvas_height: u32,
) -> Result<MultiviewPlan, MultiviewRenderError> {
    let confidence = view_confidence(definition, view)?;
    match confidence {
        ConfidenceMode::SingleInput(input) => {
            let plan = plan_grid(canvas_width, canvas_height, GridLayout::one_by_one(), 1)?;
            let cell = *plan.cell(0).ok_or(MultiviewError::EmptyPlan)?;
            Ok(MultiviewPlan {
                cells: vec![MultiviewCell {
                    source: MultiviewSource::Input(input),
                    row: cell.row,
                    column: cell.column,
                    x: cell.x,
                    y: cell.y,
                    width: cell.width,
                    height: cell.height,
                }],
            })
        }
        ConfidenceMode::None | ConfidenceMode::InputsOnly => {
            let plan = plan_multiview(canvas_width, canvas_height, definition)?;
            let cells = plan
                .cells()
                .iter()
                .filter(|cell| {
                    !matches!(confidence, ConfidenceMode::InputsOnly)
                        || matches!(cell.source, MultiviewSource::Input(_))
                })
                .copied()
                .collect::<Vec<_>>();
            if cells.is_empty() {
                return Err(MultiviewRenderError::NoConfidenceInputs);
            }
            Ok(MultiviewPlan { cells })
        }
    }
}

/// Hit-tests one pixel of a rendered multiview frame back to the source shown
/// there, honoring the definition's confidence mode exactly as
/// [`render_multiview_frame_with_overlays`] renders it.
///
/// `ConfidenceMode::None` resolves the planned cell at `(x, y)`;
/// `ConfidenceMode::InputsOnly` resolves only an input-source cell (other
/// cells and empty positions return `None`); and
/// `ConfidenceMode::SingleInput(input)` resolves every pixel of the canvas to
/// that one input.
///
/// # Errors
///
/// Returns the same definition and canvas validation errors as
/// [`render_multiview_frame_with_overlays`].
pub fn hit_test_multiview(
    definition: &MultiviewDefinition,
    canvas_width: u32,
    canvas_height: u32,
    x: u32,
    y: u32,
) -> Result<Option<MultiviewSource>, MultiviewError> {
    hit_test_multiview_view(
        definition,
        MultiviewView::Multiview,
        canvas_width,
        canvas_height,
        x,
        y,
    )
}

/// [`hit_test_multiview`] for one explicitly routed view. The confidence view
/// uses the confidence-mode geometry; the multiview view uses the grid unless
/// the definition routes confidence inline.
///
/// # Errors
///
/// Returns [`MultiviewError::NoConfidenceView`] for a confidence-view request
/// when the definition's confidence mode is `None`, or the same definition and
/// canvas errors as [`hit_test_multiview`].
pub fn hit_test_multiview_view(
    definition: &MultiviewDefinition,
    view: MultiviewView,
    canvas_width: u32,
    canvas_height: u32,
    x: u32,
    y: u32,
) -> Result<Option<MultiviewSource>, MultiviewError> {
    let confidence = view_confidence(definition, view)?;
    match confidence {
        ConfidenceMode::SingleInput(input) => {
            let plan = plan_grid(canvas_width, canvas_height, GridLayout::one_by_one(), 1)?;
            Ok(plan
                .cell(0)
                .filter(|cell| cell.contains(x, y))
                .map(|_| MultiviewSource::Input(input)))
        }
        ConfidenceMode::None => {
            let plan = plan_multiview(canvas_width, canvas_height, definition)?;
            Ok(plan.hit_test(x, y))
        }
        ConfidenceMode::InputsOnly => {
            let plan = plan_multiview(canvas_width, canvas_height, definition)?;
            Ok(plan
                .cells()
                .iter()
                .find(|cell| {
                    cell.contains(x, y) && matches!(cell.source, MultiviewSource::Input(_))
                })
                .map(|cell| cell.source))
        }
    }
}

fn view_confidence(
    definition: &MultiviewDefinition,
    view: MultiviewView,
) -> Result<ConfidenceMode, MultiviewError> {
    definition.validate()?;
    match view {
        MultiviewView::Multiview => Ok(match definition.confidence_display {
            ConfidenceDisplay::Inline => definition.confidence,
            ConfidenceDisplay::Separate => ConfidenceMode::None,
        }),
        MultiviewView::Confidence => match definition.confidence {
            ConfidenceMode::None => Err(MultiviewError::NoConfidenceView),
            mode => Ok(mode),
        },
    }
}

/// Compiles one multiview plan into a [`Scene`].
///
/// Every cell becomes one enabled [`SourceLayer`] at the cell's exact position
/// and size with `z` equal to its row-major index, so later cells composite on
/// top. Each source is stretched to its cell; use
/// [`compile_multiview_scene_fitted`] to keep source aspect ratios when the
/// sources and cells differ in shape (a portrait Program in a landscape
/// multiview, for example). Each layer receives an inset white border when
/// `border_width` is nonzero. `background` must be premultiplied RGBA8. A cell
/// whose source cannot be resolved is rejected instead of skipped.
///
/// This reference scene contains only cell layers; call
/// [`render_multiview_frame_with_overlays`] to composite and rasterize
/// labels, tally borders, clocks, and audio meters.
///
/// # Errors
///
/// Returns a typed error for a zero or out-of-bounds canvas, a malformed plan,
/// an unresolved cell source, or an invalid scene background.
pub fn compile_multiview_scene(
    plan: &MultiviewPlan,
    canvas_width: u32,
    canvas_height: u32,
    background: Rgba8,
    border_width: u32,
    resolve: impl Fn(MultiviewSource) -> Option<SourceId>,
) -> Result<Scene, MultiviewError> {
    let cells = grid_cells(&plan.cells);
    compile_cells(
        &cells,
        canvas_width,
        canvas_height,
        background,
        border_width,
        |index, cell| {
            let source = plan.cells[index].source;
            let source = resolve(source).ok_or(MultiviewError::UnresolvedSource { source })?;
            let x = i32::try_from(cell.x)
                .map_err(|_| MultiviewError::CellPositionOutOfRange { cell: index })?;
            let y = i32::try_from(cell.y)
                .map_err(|_| MultiviewError::CellPositionOutOfRange { cell: index })?;
            Ok((
                source,
                None,
                Transform::new(x, y, cell.width, cell.height, Rotation::Deg0),
            ))
        },
    )
}

/// One resolved multiview cell source with its frame size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MultiviewSourceFrame {
    pub source: SourceId,
    pub width: u32,
    pub height: u32,
}

impl MultiviewSourceFrame {
    #[must_use]
    pub const fn new(source: SourceId, width: u32, height: u32) -> Self {
        Self {
            source,
            width,
            height,
        }
    }
}

/// Compiles one multiview plan into a [`Scene`], placing each source inside
/// its cell by `policy` with [`place_source`].
///
/// This is [`compile_multiview_scene`] for sources whose shape differs from
/// their cell: [`FitPolicy::Fit`] letterboxes or pillarboxes a portrait,
/// square, or landscape source inside its cell so the cell background shows
/// the bars, and [`FitPolicy::Fill`] center-crops it. `resolve` reports each
/// cell source's identifier and frame size. The inset border, when
/// `border_width` is nonzero, is drawn inside the placed picture rather than
/// the cell.
///
/// # Errors
///
/// Returns the errors of [`compile_multiview_scene`], or
/// [`MultiviewError::Placement`] when a source cannot be placed in its cell.
pub fn compile_multiview_scene_fitted(
    plan: &MultiviewPlan,
    canvas_width: u32,
    canvas_height: u32,
    background: Rgba8,
    border_width: u32,
    policy: FitPolicy,
    resolve: impl Fn(MultiviewSource) -> Option<MultiviewSourceFrame>,
) -> Result<Scene, MultiviewError> {
    let cells = grid_cells(&plan.cells);
    compile_cells(
        &cells,
        canvas_width,
        canvas_height,
        background,
        border_width,
        |index, cell| {
            let source = plan.cells[index].source;
            let frame = resolve(source).ok_or(MultiviewError::UnresolvedSource { source })?;
            let placement = place_source(
                frame.width,
                frame.height,
                None,
                CanvasRect::new(cell.x, cell.y, cell.width, cell.height),
                Rotation::Deg0,
                policy,
            )
            .map_err(|error| MultiviewError::Placement { cell: index, error })?;
            Ok((frame.source, placement.crop(), placement.transform()))
        },
    )
}

/// Compiles one source-agnostic [`GridPlan`] into a [`Scene`], placing each
/// cell's source inside it by `policy`.
///
/// This is [`compile_multiview_scene_fitted`] for callers whose cell feeds are
/// not [`MultiviewSource`]s, such as logical outputs whose cells may show other
/// logical outputs (SW-012). `resolve` reports each cell's source identifier
/// and frame size; cells that resolve to the same identifier share one source.
///
/// # Errors
///
/// Returns the errors of [`compile_multiview_scene`], or
/// [`MultiviewError::UnresolvedGridCell`] when a cell's feed cannot be
/// resolved, or [`MultiviewError::Placement`] when it cannot be placed.
pub fn compile_grid_scene_fitted(
    plan: &GridPlan,
    canvas_width: u32,
    canvas_height: u32,
    background: Rgba8,
    border_width: u32,
    policy: FitPolicy,
    resolve: impl Fn(usize, &GridCell) -> Option<MultiviewSourceFrame>,
) -> Result<Scene, MultiviewError> {
    compile_cells(
        &plan.cells,
        canvas_width,
        canvas_height,
        background,
        border_width,
        |index, cell| {
            let frame =
                resolve(index, cell).ok_or(MultiviewError::UnresolvedGridCell { cell: index })?;
            let placement = place_source(
                frame.width,
                frame.height,
                None,
                CanvasRect::new(cell.x, cell.y, cell.width, cell.height),
                Rotation::Deg0,
                policy,
            )
            .map_err(|error| MultiviewError::Placement { cell: index, error })?;
            Ok((frame.source, placement.crop(), placement.transform()))
        },
    )
}

fn grid_cells(cells: &[MultiviewCell]) -> Vec<GridCell> {
    cells
        .iter()
        .map(|cell| GridCell {
            row: cell.row,
            column: cell.column,
            x: cell.x,
            y: cell.y,
            width: cell.width,
            height: cell.height,
        })
        .collect()
}

type CellLayer = (SourceId, Option<CropRect>, Transform);

fn compile_cells(
    cells: &[GridCell],
    canvas_width: u32,
    canvas_height: u32,
    background: Rgba8,
    border_width: u32,
    cell_layer: impl Fn(usize, &GridCell) -> Result<CellLayer, MultiviewError>,
) -> Result<Scene, MultiviewError> {
    if canvas_width == 0 {
        return Err(MultiviewError::ZeroCanvasWidth);
    }
    if canvas_height == 0 {
        return Err(MultiviewError::ZeroCanvasHeight);
    }
    if cells.is_empty() {
        return Err(MultiviewError::EmptyPlan);
    }
    if cells.len() > MAX_MULTIVIEW_CELLS {
        return Err(MultiviewError::TooManyCells {
            actual: cells.len(),
            maximum: MAX_MULTIVIEW_CELLS,
        });
    }
    for (index, cell) in cells.iter().enumerate() {
        let fits = cell.width > 0
            && cell.height > 0
            && cell
                .x
                .checked_add(cell.width)
                .is_some_and(|right| right <= canvas_width)
            && cell
                .y
                .checked_add(cell.height)
                .is_some_and(|bottom| bottom <= canvas_height);
        if !fits {
            return Err(MultiviewError::PlanExceedsCanvas { cell: index });
        }
    }

    let mut scene = Scene::new(canvas_width, canvas_height, background)?;
    for (index, cell) in cells.iter().enumerate() {
        let (source, crop, transform) = cell_layer(index, cell)?;
        let z = i32::try_from(index).map_err(|_| MultiviewError::TooManyCells {
            actual: cells.len(),
            maximum: MAX_MULTIVIEW_CELLS,
        })?;
        let mut layer = SourceLayer::new(source, z, transform);
        if let Some(crop) = crop {
            layer = layer.with_crop(crop);
        }
        scene.push_layer(if border_width == 0 {
            layer
        } else {
            layer.with_inset_border(border_width)
        });
    }
    Ok(scene)
}

/// Why rendering one multiview frame failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MultiviewRenderError {
    Multiview(MultiviewError),
    /// `ConfidenceMode::InputsOnly` was selected for a definition with no
    /// input cell sources to show.
    NoConfidenceInputs,
    /// The compiled scene or CPU execution failed.
    Execution(String),
}

impl fmt::Display for MultiviewRenderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Multiview(error) => error.fmt(formatter),
            Self::NoConfidenceInputs => {
                formatter.write_str("inputs-only confidence mode needs an input source")
            }
            Self::Execution(error) => formatter.write_str(error),
        }
    }
}

impl std::error::Error for MultiviewRenderError {}

impl From<MultiviewError> for MultiviewRenderError {
    fn from(value: MultiviewError) -> Self {
        Self::Multiview(value)
    }
}

/// Renders one multiview definition to a premultiplied RGBA8 frame using the
/// planning and CPU scene path, rasterizing the definition's enabled overlay
/// flags with default overlay state (source default labels, off tally, silent
/// meters, and no clock).
///
/// `ConfidenceMode::None` fills every planned grid cell, fitting each source
/// with `policy` inside its cell and drawing an optional inset border.
/// `ConfidenceMode::InputsOnly` keeps every Program/Preview/Mix cell as the
/// background and draws only input-source cells in their original cells.
/// `ConfidenceMode::SingleInput(input)` renders that input as one full-canvas
/// confidence view, still validated to be a cell source of the definition.
///
/// # Errors
///
/// Returns [`MultiviewRenderError`] for an invalid definition or canvas, a
/// source the caller cannot resolve, an inputs-only view with no inputs, or a
/// scene or CPU execution failure.
pub fn render_multiview_frame<'a>(
    definition: &MultiviewDefinition,
    canvas_width: u32,
    canvas_height: u32,
    background: Rgba8,
    border_width: u32,
    policy: FitPolicy,
    resolve: impl Fn(MultiviewSource) -> Option<&'a ImageFrame>,
) -> Result<ImageFrame, MultiviewRenderError> {
    render_multiview_frame_with_overlays(
        definition,
        canvas_width,
        canvas_height,
        background,
        border_width,
        policy,
        &crate::MultiviewOverlayState::default(),
        resolve,
    )
}

/// [`render_multiview_frame`] with explicit overlay data for labels, tally
/// borders, clocks, and stereo audio meters.
///
/// The enabled flags of `definition.overlays` decide which overlays are drawn;
/// `overlays` supplies their per-source text, tally state, meter levels, and
/// clock text.
///
/// # Errors
///
/// Returns the same errors as [`render_multiview_frame`].
#[allow(clippy::too_many_arguments)] // definition, canvas, policy, overlay state, and resolver
pub fn render_multiview_frame_with_overlays<'a>(
    definition: &MultiviewDefinition,
    canvas_width: u32,
    canvas_height: u32,
    background: Rgba8,
    border_width: u32,
    policy: FitPolicy,
    overlays: &crate::MultiviewOverlayState,
    resolve: impl Fn(MultiviewSource) -> Option<&'a ImageFrame>,
) -> Result<ImageFrame, MultiviewRenderError> {
    render_multiview_frame_view_with_overlays(
        definition,
        canvas_width,
        canvas_height,
        background,
        border_width,
        policy,
        MultiviewView::Multiview,
        overlays,
        resolve,
    )
}

/// [`render_multiview_frame_with_overlays`] for one explicitly routed view.
///
/// # Errors
///
/// Returns the same errors as [`render_multiview_frame_with_overlays`], plus
/// [`MultiviewRenderError::Multiview`] carrying
/// [`MultiviewError::NoConfidenceView`] when `Confidence` is requested but the
/// definition has no confidence mode.
#[allow(clippy::too_many_arguments)] // definition, canvas, policy, view, overlay state, and resolver
pub fn render_multiview_frame_view_with_overlays<'a>(
    definition: &MultiviewDefinition,
    canvas_width: u32,
    canvas_height: u32,
    background: Rgba8,
    border_width: u32,
    policy: FitPolicy,
    view: MultiviewView,
    overlays: &crate::MultiviewOverlayState,
    resolve: impl Fn(MultiviewSource) -> Option<&'a ImageFrame>,
) -> Result<ImageFrame, MultiviewRenderError> {
    let plan = plan_multiview_view(definition, view, canvas_width, canvas_height)?;
    let cells = plan
        .cells()
        .iter()
        .map(|cell| GridCell {
            row: cell.row,
            column: cell.column,
            x: cell.x,
            y: cell.y,
            width: cell.width,
            height: cell.height,
        })
        .collect::<Vec<_>>();
    let sources = plan
        .cells()
        .iter()
        .map(|cell| cell.source)
        .collect::<Vec<_>>();
    let mut frames = Vec::with_capacity(sources.len());
    for source in &sources {
        let frame = resolve(*source).ok_or(MultiviewError::UnresolvedSource { source: *source })?;
        frames.push(frame);
    }
    let scene = compile_cells(
        &cells,
        canvas_width,
        canvas_height,
        background,
        border_width,
        |index, cell| {
            let frame = frames[index];
            let placement = place_source(
                frame.width(),
                frame.height(),
                None,
                CanvasRect::new(cell.x, cell.y, cell.width, cell.height),
                Rotation::Deg0,
                policy,
            )
            .map_err(|error| MultiviewError::Placement { cell: index, error })?;
            let id = u64::try_from(index).unwrap_or(u64::MAX).saturating_add(1);
            Ok((SourceId::new(id), placement.crop(), placement.transform()))
        },
    )?;
    let (plan, _) = compile_scene(&scene, OutputTarget::Program)
        .map_err(|error| MultiviewRenderError::Execution(error.to_string()))?;
    let bindings = frames
        .iter()
        .enumerate()
        .filter_map(|(index, frame)| {
            u64::try_from(index)
                .ok()
                .and_then(|value| value.checked_add(1))
                .map(|id| CpuSourceFrame::new(SourceId::new(id), frame))
        })
        .collect::<Vec<_>>();
    let frame = execute_cpu(&plan, &bindings)
        .map_err(|error| MultiviewRenderError::Execution(error.to_string()))?;
    crate::multiview_overlay::draw_multiview_overlays(
        &frame,
        &cells,
        &sources,
        definition.overlays,
        &definition.audio_meters,
        overlays,
    )
    .map_err(|error| MultiviewRenderError::Execution(error.to_string()))
}

/// Typed multiview validation, planning, and compilation errors.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MultiviewError {
    ZeroGridColumns,
    ZeroGridRows,
    GridColumnsExceeded {
        columns: u8,
        maximum: u8,
    },
    GridRowsExceeded {
        rows: u8,
        maximum: u8,
    },
    GridCapacityExceeded {
        cells: usize,
        maximum: usize,
    },
    EmptyName,
    NameTooLong {
        actual: usize,
        maximum: usize,
    },
    ControlCharacterInName {
        index: usize,
    },
    NoSources,
    SourceLimitExceeded {
        actual: usize,
        maximum: usize,
    },
    SourceCapacityExceeded {
        actual: usize,
        capacity: usize,
    },
    DuplicateSource {
        source: MultiviewSource,
    },
    InvalidMixNumber {
        mix: u8,
    },
    SingleInputNotPresent {
        input: InputId,
    },
    NoConfidenceView,
    NoAudioMeters,
    AudioMetersWithoutOverlay,
    AudioMeterNotASource {
        source: MultiviewSource,
    },
    DuplicateAudioMeter {
        source: MultiviewSource,
    },
    ZeroCanvasWidth,
    ZeroCanvasHeight,
    CanvasSmallerThanGrid {
        width: u32,
        height: u32,
        columns: u8,
        rows: u8,
    },
    TooManyCells {
        actual: usize,
        maximum: usize,
    },
    EmptyPlan,
    PlanExceedsCanvas {
        cell: usize,
    },
    CellPositionOutOfRange {
        cell: usize,
    },
    UnresolvedSource {
        source: MultiviewSource,
    },
    UnresolvedGridCell {
        cell: usize,
    },
    Placement {
        cell: usize,
        error: FitError,
    },
    Scene(SceneError),
}

impl fmt::Display for MultiviewError {
    #[allow(clippy::too_many_lines)] // one message per validated error variant
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroGridColumns => formatter.write_str("multiview grid columns must be nonzero"),
            Self::ZeroGridRows => formatter.write_str("multiview grid rows must be nonzero"),
            Self::GridColumnsExceeded { columns, maximum } => write!(
                formatter,
                "multiview grid has {columns} columns; maximum is {maximum}"
            ),
            Self::GridRowsExceeded { rows, maximum } => {
                write!(
                    formatter,
                    "multiview grid has {rows} rows; maximum is {maximum}"
                )
            }
            Self::GridCapacityExceeded { cells, maximum } => write!(
                formatter,
                "multiview grid requests {cells} cells; maximum is {maximum}"
            ),
            Self::EmptyName => formatter.write_str("multiview name must not be empty"),
            Self::NameTooLong { actual, maximum } => write!(
                formatter,
                "multiview name has {actual} bytes; maximum is {maximum}"
            ),
            Self::ControlCharacterInName { index } => write!(
                formatter,
                "multiview name contains a control character at byte {index}"
            ),
            Self::NoSources => formatter.write_str("multiview must select at least one source"),
            Self::SourceLimitExceeded { actual, maximum } => write!(
                formatter,
                "multiview selects {actual} sources; maximum is {maximum}"
            ),
            Self::SourceCapacityExceeded { actual, capacity } => write!(
                formatter,
                "multiview selects {actual} sources; the grid holds {capacity} cells"
            ),
            Self::DuplicateSource { source } => write!(
                formatter,
                "multiview cell source {source:?} appears more than once"
            ),
            Self::InvalidMixNumber { mix } => write!(
                formatter,
                "multiview mix {mix} is outside 1..={MAX_MULTIVIEW_MIX_NUMBER}"
            ),
            Self::SingleInputNotPresent { input } => write!(
                formatter,
                "confidence input {input} is not a multiview cell source"
            ),
            Self::NoConfidenceView => {
                formatter.write_str("multiview has no confidence view configured")
            }
            Self::NoAudioMeters => {
                formatter.write_str("audio-meter overlay needs at least one chosen meter source")
            }
            Self::AudioMetersWithoutOverlay => {
                formatter.write_str("audio-meter sources require the audio-meter overlay enabled")
            }
            Self::AudioMeterNotASource { source } => write!(
                formatter,
                "audio-meter source {source:?} is not a multiview cell source"
            ),
            Self::DuplicateAudioMeter { source } => write!(
                formatter,
                "audio-meter source {source:?} appears more than once"
            ),
            Self::ZeroCanvasWidth => formatter.write_str("multiview canvas width must be nonzero"),
            Self::ZeroCanvasHeight => {
                formatter.write_str("multiview canvas height must be nonzero")
            }
            Self::CanvasSmallerThanGrid {
                width,
                height,
                columns,
                rows,
            } => write!(
                formatter,
                "multiview canvas {width}x{height} is smaller than the {columns}x{rows} grid"
            ),
            Self::TooManyCells { actual, maximum } => write!(
                formatter,
                "multiview plan has {actual} cells; maximum is {maximum}"
            ),
            Self::EmptyPlan => formatter.write_str("multiview plan has no cells"),
            Self::PlanExceedsCanvas { cell } => write!(
                formatter,
                "multiview plan cell {cell} does not fit inside the canvas"
            ),
            Self::CellPositionOutOfRange { cell } => write!(
                formatter,
                "multiview plan cell {cell} cannot be positioned in a scene transform"
            ),
            Self::UnresolvedSource { source } => write!(
                formatter,
                "multiview cell source {source:?} could not be resolved"
            ),
            Self::UnresolvedGridCell { cell } => {
                write!(formatter, "grid plan cell {cell} could not be resolved")
            }
            Self::Placement { cell, error } => write!(
                formatter,
                "multiview cell {cell} source cannot be placed: {error}"
            ),
            Self::Scene(error) => error.fmt(formatter),
        }
    }
}

impl std::error::Error for MultiviewError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Scene(error) => Some(error),
            Self::Placement { error, .. } => Some(error),
            _ => None,
        }
    }
}

impl From<SceneError> for MultiviewError {
    fn from(value: SceneError) -> Self {
        Self::Scene(value)
    }
}
