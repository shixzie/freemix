use core::num::NonZeroU128;

use fm_compositor::{
    ConfidenceDisplay, ConfidenceMode, CpuSourceFrame, FitPolicy, GridLayout, MAX_MULTIVIEW_CELLS,
    MAX_MULTIVIEW_COLUMNS, MAX_MULTIVIEW_NAME_BYTES, MAX_MULTIVIEW_ROWS, MultiviewAudioMeter,
    MultiviewCell, MultiviewDefinition, MultiviewError, MultiviewOverlayState, MultiviewOverlays,
    MultiviewPlan, MultiviewRenderError, MultiviewSource, MultiviewSourceFrame, MultiviewTally,
    MultiviewView, OutputTarget, Rgba8, Scene, SceneError, SourceId, SourceLayer,
    compile_grid_scene_fitted, compile_multiview_scene, compile_scene, execute_cpu,
    hit_test_multiview, hit_test_multiview_view, plan_grid, plan_multiview, plan_multiview_view,
    render_multiview_frame, render_multiview_frame_view_with_overlays,
    render_multiview_frame_with_overlays,
};
use fm_types::InputId;
use fm_video::ImageFrame;

const BACKGROUND: Rgba8 = Rgba8::new(0, 0, 0, 255);
const WHITE: Rgba8 = Rgba8::new(255, 255, 255, 255);

fn input(value: u128) -> InputId {
    InputId::new(NonZeroU128::new(value).unwrap())
}

fn source(value: u64) -> SourceId {
    SourceId::new(value)
}

fn frame(width: u32, height: u32, pixels: &[Rgba8]) -> ImageFrame {
    ImageFrame::new(
        width,
        height,
        usize::try_from(width).unwrap() * 4,
        pixels.iter().flat_map(|pixel| pixel.to_bytes()).collect(),
    )
    .unwrap()
}

fn pixels(frame: &ImageFrame) -> Vec<Rgba8> {
    (0..frame.height())
        .flat_map(|y| (0..frame.width()).map(move |x| frame.pixel(x, y).unwrap()))
        .collect()
}

fn definition(
    name: &str,
    layout: GridLayout,
    sources: Vec<MultiviewSource>,
) -> MultiviewDefinition {
    MultiviewDefinition::new(
        name,
        layout,
        sources,
        ConfidenceMode::None,
        MultiviewOverlays::none(),
    )
    .unwrap()
}

fn quad_definition() -> MultiviewDefinition {
    definition(
        "quad",
        GridLayout::two_by_two(),
        vec![
            MultiviewSource::Program,
            MultiviewSource::Preview,
            MultiviewSource::Input(input(7)),
            MultiviewSource::Input(input(9)),
        ],
    )
}

fn resolve_quad(cell: MultiviewSource) -> Option<SourceId> {
    match cell {
        MultiviewSource::Program => Some(source(1)),
        MultiviewSource::Preview => Some(source(2)),
        MultiviewSource::Input(id) if id == input(7) => Some(source(3)),
        MultiviewSource::Input(id) if id == input(9) => Some(source(4)),
        MultiviewSource::Input(_) | MultiviewSource::Mix(_) => None,
    }
}

fn render(scene: &Scene, sources: &[CpuSourceFrame<'_>]) -> ImageFrame {
    let (plan, _) = compile_scene(scene, OutputTarget::Program).unwrap();
    execute_cpu(&plan, sources).unwrap()
}

fn assert_exact_tiling(plan: &MultiviewPlan, width: u32, height: u32) {
    let area = plan
        .cells()
        .iter()
        .map(|cell| cell.width * cell.height)
        .sum::<u32>();
    assert_eq!(area, width * height);
    for y in 0..height {
        for x in 0..width {
            let containing = plan
                .cells()
                .iter()
                .filter(|cell| cell.contains(x, y))
                .count();
            assert_eq!(containing, 1, "pixel ({x}, {y}) must belong to one cell");
            assert!(plan.hit_test(x, y).is_some(), "pixel ({x}, {y}) is empty");
        }
    }
}

#[test]
fn grid_layout_validates_dimensions_and_reports_capacity() {
    assert_eq!(GridLayout::new(0, 1), Err(MultiviewError::ZeroGridColumns));
    assert_eq!(GridLayout::new(1, 0), Err(MultiviewError::ZeroGridRows));
    assert_eq!(GridLayout::new(0, 0), Err(MultiviewError::ZeroGridColumns));
    assert_eq!(
        GridLayout::new(MAX_MULTIVIEW_COLUMNS + 1, 1),
        Err(MultiviewError::GridColumnsExceeded {
            columns: 5,
            maximum: 4,
        })
    );
    assert_eq!(
        GridLayout::new(1, MAX_MULTIVIEW_ROWS + 1),
        Err(MultiviewError::GridRowsExceeded {
            rows: 5,
            maximum: 4,
        })
    );
    assert_eq!(
        GridLayout::new(5, 5),
        Err(MultiviewError::GridColumnsExceeded {
            columns: 5,
            maximum: 4,
        })
    );

    for (layout, columns, rows) in [
        (GridLayout::one_by_one(), 1_u8, 1_u8),
        (GridLayout::two_by_two(), 2, 2),
        (GridLayout::three_by_three(), 3, 3),
        (GridLayout::four_by_four(), 4, 4),
    ] {
        assert_eq!(layout.columns(), columns);
        assert_eq!(layout.rows(), rows);
        assert_eq!(layout.capacity(), usize::from(columns) * usize::from(rows));
        assert_eq!(GridLayout::new(columns, rows), Ok(layout));
    }
    assert_eq!(GridLayout::four_by_four().capacity(), MAX_MULTIVIEW_CELLS);
}

#[test]
fn planning_geometry_is_exact_for_divisible_and_remainder_canvases() {
    let single = definition(
        "single",
        GridLayout::one_by_one(),
        vec![MultiviewSource::Program],
    );
    let plan = plan_multiview(3, 2, &single).unwrap();
    assert_eq!(plan.len(), 1);
    assert!(!plan.is_empty());
    assert_eq!(plan.cell(1), None);
    let cell = plan.cell(0).unwrap();
    assert_eq!((cell.row, cell.column), (0, 0));
    assert_eq!((cell.x, cell.y, cell.width, cell.height), (0, 0, 3, 2));
    assert_eq!(plan.hit_test(2, 1), Some(MultiviewSource::Program));
    assert_exact_tiling(&plan, 3, 2);

    let quad = quad_definition();
    let plan = plan_multiview(4, 4, &quad).unwrap();
    let expected = [
        MultiviewCell {
            source: MultiviewSource::Program,
            row: 0,
            column: 0,
            x: 0,
            y: 0,
            width: 2,
            height: 2,
        },
        MultiviewCell {
            source: MultiviewSource::Preview,
            row: 0,
            column: 1,
            x: 2,
            y: 0,
            width: 2,
            height: 2,
        },
        MultiviewCell {
            source: MultiviewSource::Input(input(7)),
            row: 1,
            column: 0,
            x: 0,
            y: 2,
            width: 2,
            height: 2,
        },
        MultiviewCell {
            source: MultiviewSource::Input(input(9)),
            row: 1,
            column: 1,
            x: 2,
            y: 2,
            width: 2,
            height: 2,
        },
    ];
    assert_eq!(plan.cells(), &expected[..]);
    assert_exact_tiling(&plan, 4, 4);

    // 5x3 at 2x2: the base sizes are 2x1 and the leftover column/row pixels go
    // to the leftmost column and topmost row.
    let plan = plan_multiview(5, 3, &quad).unwrap();
    let expected = [
        MultiviewCell {
            source: MultiviewSource::Program,
            row: 0,
            column: 0,
            x: 0,
            y: 0,
            width: 3,
            height: 2,
        },
        MultiviewCell {
            source: MultiviewSource::Preview,
            row: 0,
            column: 1,
            x: 3,
            y: 0,
            width: 2,
            height: 2,
        },
        MultiviewCell {
            source: MultiviewSource::Input(input(7)),
            row: 1,
            column: 0,
            x: 0,
            y: 2,
            width: 3,
            height: 1,
        },
        MultiviewCell {
            source: MultiviewSource::Input(input(9)),
            row: 1,
            column: 1,
            x: 3,
            y: 2,
            width: 2,
            height: 1,
        },
    ];
    assert_eq!(plan.cells(), &expected[..]);
    assert_exact_tiling(&plan, 5, 3);
}

#[test]
fn planning_spreads_remainders_across_a_three_by_three_grid() {
    let nine = definition(
        "nine",
        GridLayout::three_by_three(),
        (1..=9)
            .map(|value| MultiviewSource::Input(input(value)))
            .collect(),
    );
    let plan = plan_multiview(5, 5, &nine).unwrap();
    let geometry = plan
        .cells()
        .iter()
        .map(|cell| (cell.x, cell.y, cell.width, cell.height))
        .collect::<Vec<_>>();
    assert_eq!(
        geometry,
        vec![
            (0, 0, 2, 2),
            (2, 0, 2, 2),
            (4, 0, 1, 2),
            (0, 2, 2, 2),
            (2, 2, 2, 2),
            (4, 2, 1, 2),
            (0, 4, 2, 1),
            (2, 4, 2, 1),
            (4, 4, 1, 1),
        ]
    );
    assert_exact_tiling(&plan, 5, 5);
}

#[test]
fn hit_test_boundaries_resolve_to_exactly_one_cell() {
    let plan = plan_multiview(5, 3, &quad_definition()).unwrap();
    for cell in plan.cells() {
        let corners = [
            (cell.x, cell.y),
            (cell.x + cell.width - 1, cell.y),
            (cell.x, cell.y + cell.height - 1),
            (cell.x + cell.width - 1, cell.y + cell.height - 1),
        ];
        for (x, y) in corners {
            assert_eq!(plan.hit_test(x, y), Some(cell.source), "corner ({x}, {y})");
            assert_eq!(
                plan.cells()
                    .iter()
                    .filter(|candidate| candidate.contains(x, y))
                    .count(),
                1,
                "corner ({x}, {y})"
            );
        }
    }

    // Internal borders: the first column is 3 wide and the first row 2 tall.
    assert_eq!(plan.hit_test(2, 0), Some(MultiviewSource::Program));
    assert_eq!(plan.hit_test(3, 0), Some(MultiviewSource::Preview));
    assert_eq!(plan.hit_test(0, 1), Some(MultiviewSource::Program));
    assert_eq!(plan.hit_test(0, 2), Some(MultiviewSource::Input(input(7))));
    assert_eq!(plan.hit_test(3, 2), Some(MultiviewSource::Input(input(9))));

    assert_eq!(plan.hit_test(5, 0), None);
    assert_eq!(plan.hit_test(0, 3), None);
    assert_eq!(plan.hit_test(u32::MAX, u32::MAX), None);
}

#[test]
fn definitions_reject_empty_oversized_and_duplicate_sources() {
    let layout = GridLayout::two_by_two();
    let overlays = MultiviewOverlays::none();
    let build = |sources: Vec<MultiviewSource>| {
        MultiviewDefinition::new("view", layout, sources, ConfidenceMode::None, overlays)
    };

    assert_eq!(build(Vec::new()), Err(MultiviewError::NoSources));
    assert_eq!(
        build(vec![
            MultiviewSource::Program,
            MultiviewSource::Preview,
            MultiviewSource::Input(input(1)),
            MultiviewSource::Input(input(2)),
            MultiviewSource::Input(input(3)),
        ]),
        Err(MultiviewError::SourceCapacityExceeded {
            actual: 5,
            capacity: 4,
        })
    );
    assert_eq!(
        build(vec![MultiviewSource::Program, MultiviewSource::Program]),
        Err(MultiviewError::DuplicateSource {
            source: MultiviewSource::Program,
        })
    );
    assert_eq!(
        build(vec![
            MultiviewSource::Input(input(1)),
            MultiviewSource::Input(input(1)),
        ]),
        Err(MultiviewError::DuplicateSource {
            source: MultiviewSource::Input(input(1)),
        })
    );

    let sixteen = (1..=16)
        .map(|value| MultiviewSource::Input(input(value)))
        .collect::<Vec<_>>();
    let full = MultiviewDefinition::new(
        "full",
        GridLayout::four_by_four(),
        sixteen,
        ConfidenceMode::None,
        overlays,
    )
    .unwrap();
    assert_eq!(full.sources.len(), MAX_MULTIVIEW_CELLS);

    let seventeen = (1..=17)
        .map(|value| MultiviewSource::Input(input(value)))
        .collect::<Vec<_>>();
    let oversized = MultiviewDefinition {
        name: "oversized".to_owned(),
        layout: GridLayout::four_by_four(),
        sources: seventeen,
        confidence: ConfidenceMode::None,
        confidence_display: ConfidenceDisplay::Inline,
        overlays: MultiviewOverlays::none(),
        audio_meters: Vec::new(),
    };
    assert_eq!(
        oversized.validate(),
        Err(MultiviewError::SourceLimitExceeded {
            actual: 17,
            maximum: MAX_MULTIVIEW_CELLS,
        })
    );
    assert_eq!(
        plan_multiview(4, 4, &oversized),
        Err(MultiviewError::SourceLimitExceeded {
            actual: 17,
            maximum: MAX_MULTIVIEW_CELLS,
        })
    );
}

#[test]
fn definitions_enforce_bounded_control_free_names() {
    let layout = GridLayout::one_by_one();
    let overlays = MultiviewOverlays::none();
    let build = |name: &str| {
        MultiviewDefinition::new(
            name,
            layout,
            vec![MultiviewSource::Program],
            ConfidenceMode::None,
            overlays,
        )
    };

    assert_eq!(build(""), Err(MultiviewError::EmptyName));
    assert_eq!(
        build(&"x".repeat(MAX_MULTIVIEW_NAME_BYTES + 1)),
        Err(MultiviewError::NameTooLong {
            actual: MAX_MULTIVIEW_NAME_BYTES + 1,
            maximum: MAX_MULTIVIEW_NAME_BYTES,
        })
    );
    assert_eq!(
        build("multi\nview"),
        Err(MultiviewError::ControlCharacterInName { index: 5 })
    );
    assert_eq!(
        build("multi\u{7f}view"),
        Err(MultiviewError::ControlCharacterInName { index: 5 })
    );
    assert!(build(&"x".repeat(MAX_MULTIVIEW_NAME_BYTES)).is_ok());
    assert!(build("multiview-\u{fc}").is_ok());
}

#[test]
fn single_input_confidence_must_be_a_cell_source() {
    let layout = GridLayout::two_by_two();
    let overlays = MultiviewOverlays::NONE;
    assert_eq!(
        MultiviewDefinition::new(
            "confidence",
            layout,
            vec![MultiviewSource::Program, MultiviewSource::Input(input(1))],
            ConfidenceMode::SingleInput(input(2)),
            overlays,
        ),
        Err(MultiviewError::SingleInputNotPresent { input: input(2) })
    );

    let definition = MultiviewDefinition::new(
        "confidence",
        layout,
        vec![MultiviewSource::Program, MultiviewSource::Input(input(1))],
        ConfidenceMode::SingleInput(input(1)),
        overlays,
    )
    .unwrap();
    assert_eq!(definition.confidence, ConfidenceMode::SingleInput(input(1)));
    assert!(
        MultiviewDefinition::new(
            "confidence",
            layout,
            vec![MultiviewSource::Program],
            ConfidenceMode::InputsOnly,
            overlays,
        )
        .is_ok()
    );
}

#[test]
fn planning_revalidates_hand_built_definitions() {
    let duplicate = MultiviewDefinition {
        name: "duplicate".to_owned(),
        layout: GridLayout::two_by_two(),
        sources: vec![MultiviewSource::Program, MultiviewSource::Program],
        confidence: ConfidenceMode::None,
        confidence_display: ConfidenceDisplay::Inline,
        overlays: MultiviewOverlays::none(),
        audio_meters: Vec::new(),
    };
    assert_eq!(
        duplicate.validate(),
        Err(MultiviewError::DuplicateSource {
            source: MultiviewSource::Program,
        })
    );
    assert_eq!(
        plan_multiview(4, 4, &duplicate),
        Err(MultiviewError::DuplicateSource {
            source: MultiviewSource::Program,
        })
    );

    let oversized = MultiviewDefinition {
        name: "oversized".to_owned(),
        layout: GridLayout::one_by_one(),
        sources: vec![MultiviewSource::Program, MultiviewSource::Preview],
        confidence: ConfidenceMode::None,
        confidence_display: ConfidenceDisplay::Inline,
        overlays: MultiviewOverlays::none(),
        audio_meters: Vec::new(),
    };
    assert_eq!(
        plan_multiview(4, 4, &oversized),
        Err(MultiviewError::SourceCapacityExceeded {
            actual: 2,
            capacity: 1,
        })
    );

    let unnamed = MultiviewDefinition {
        name: String::new(),
        layout: GridLayout::one_by_one(),
        sources: vec![MultiviewSource::Program],
        confidence: ConfidenceMode::None,
        confidence_display: ConfidenceDisplay::Inline,
        overlays: MultiviewOverlays::none(),
        audio_meters: Vec::new(),
    };
    assert_eq!(
        plan_multiview(4, 4, &unnamed),
        Err(MultiviewError::EmptyName)
    );
}

#[test]
fn planning_rejects_zero_and_undersized_canvases() {
    let quad = quad_definition();
    assert_eq!(
        plan_multiview(0, 3, &quad),
        Err(MultiviewError::ZeroCanvasWidth)
    );
    assert_eq!(
        plan_multiview(3, 0, &quad),
        Err(MultiviewError::ZeroCanvasHeight)
    );
    assert_eq!(
        plan_multiview(0, 0, &quad),
        Err(MultiviewError::ZeroCanvasWidth)
    );
    assert_eq!(
        plan_multiview(4, 1, &quad),
        Err(MultiviewError::CanvasSmallerThanGrid {
            width: 4,
            height: 1,
            columns: 2,
            rows: 2,
        })
    );
    assert_eq!(
        plan_multiview(1, 3, &quad),
        Err(MultiviewError::CanvasSmallerThanGrid {
            width: 1,
            height: 3,
            columns: 2,
            rows: 2,
        })
    );
    // 3x3 is larger than the 2x2 grid in both dimensions, so cells may still be
    // only two or one pixels on a side.
    let plan = plan_multiview(3, 3, &quad).unwrap();
    assert_eq!(
        plan.cells()
            .iter()
            .map(|cell| (cell.x, cell.y, cell.width, cell.height))
            .collect::<Vec<_>>(),
        vec![(0, 0, 2, 2), (2, 0, 1, 2), (0, 2, 2, 1), (2, 2, 1, 1)]
    );
    assert!(plan_multiview(2, 2, &quad).is_ok());

    let grid = definition(
        "grid",
        GridLayout::four_by_four(),
        (1..=16)
            .map(|value| MultiviewSource::Input(input(value)))
            .collect(),
    );
    assert_eq!(
        plan_multiview(3, 4, &grid),
        Err(MultiviewError::CanvasSmallerThanGrid {
            width: 3,
            height: 4,
            columns: 4,
            rows: 4,
        })
    );
    assert!(plan_multiview(4, 4, &grid).is_ok());
}

#[test]
fn compile_and_execute_render_exact_pixels_and_scaled_blocks() {
    let definition = quad_definition();
    let colors = [
        Rgba8::new(10, 0, 0, 255),
        Rgba8::new(0, 20, 0, 255),
        Rgba8::new(0, 0, 30, 255),
        Rgba8::new(40, 40, 40, 255),
    ];
    let frames = colors.map(|color| frame(1, 1, &[color]));
    let cpu_sources = [
        CpuSourceFrame::new(source(1), &frames[0]),
        CpuSourceFrame::new(source(2), &frames[1]),
        CpuSourceFrame::new(source(3), &frames[2]),
        CpuSourceFrame::new(source(4), &frames[3]),
    ];

    let plan = plan_multiview(2, 2, &definition).unwrap();
    let scene = compile_multiview_scene(&plan, 2, 2, BACKGROUND, 0, resolve_quad).unwrap();
    assert_eq!(scene.width(), 2);
    assert_eq!(scene.height(), 2);
    assert_eq!(scene.layers().len(), 4);
    assert_eq!(
        scene
            .layers()
            .iter()
            .map(SourceLayer::z)
            .collect::<Vec<_>>(),
        vec![0, 1, 2, 3]
    );
    assert_eq!(pixels(&render(&scene, &cpu_sources)), colors.to_vec());

    let plan = plan_multiview(4, 4, &definition).unwrap();
    let scene = compile_multiview_scene(&plan, 4, 4, BACKGROUND, 0, resolve_quad).unwrap();
    let expected = vec![
        colors[0], colors[0], colors[1], colors[1], colors[0], colors[0], colors[1], colors[1],
        colors[2], colors[2], colors[3], colors[3], colors[2], colors[2], colors[3], colors[3],
    ];
    assert_eq!(pixels(&render(&scene, &cpu_sources)), expected);
}

#[test]
fn inset_border_paints_inside_each_tile() {
    let definition = quad_definition();
    let colors = [
        Rgba8::new(10, 0, 0, 255),
        Rgba8::new(0, 20, 0, 255),
        Rgba8::new(0, 0, 30, 255),
        Rgba8::new(40, 40, 40, 255),
    ];
    let frames = colors.map(|color| frame(1, 1, &[color]));
    let cpu_sources = [
        CpuSourceFrame::new(source(1), &frames[0]),
        CpuSourceFrame::new(source(2), &frames[1]),
        CpuSourceFrame::new(source(3), &frames[2]),
        CpuSourceFrame::new(source(4), &frames[3]),
    ];

    // 6x6 canvas with a 2x2 grid produces 3x3 tiles, leaving a visible center.
    let plan = plan_multiview(6, 6, &definition).unwrap();
    let unbordered = compile_multiview_scene(&plan, 6, 6, BACKGROUND, 0, resolve_quad).unwrap();
    let unbordered_output = render(&unbordered, &cpu_sources);
    assert_eq!(unbordered_output.pixel(0, 0), Some(colors[0]));
    assert_eq!(unbordered_output.pixel(1, 1), Some(colors[0]));

    let bordered = compile_multiview_scene(&plan, 6, 6, BACKGROUND, 1, resolve_quad).unwrap();
    for (index, layer) in bordered.layers().iter().enumerate() {
        assert_eq!(layer.inset_border_width(), 1);
        assert_eq!(layer.z(), i32::try_from(index).unwrap());
    }
    let output = render(&bordered, &cpu_sources);
    for (index, (row, column)) in [(0_u32, 0_u32), (0, 1), (1, 0), (1, 1)]
        .into_iter()
        .enumerate()
    {
        let left = column * 3;
        let top = row * 3;
        for y in 0..3 {
            for x in 0..3 {
                let expected = if x == 1 && y == 1 {
                    colors[index]
                } else {
                    WHITE
                };
                assert_eq!(
                    output.pixel(left + x, top + y),
                    Some(expected),
                    "tile ({row}, {column}) pixel ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn empty_cells_show_background_and_are_not_hit_testable() {
    let definition = definition(
        "partial",
        GridLayout::two_by_two(),
        vec![
            MultiviewSource::Program,
            MultiviewSource::Preview,
            MultiviewSource::Input(input(5)),
        ],
    );
    let plan = plan_multiview(6, 6, &definition).unwrap();
    assert_eq!(plan.len(), 3);
    assert_eq!(plan.hit_test(1, 1), Some(MultiviewSource::Program));
    assert_eq!(plan.hit_test(4, 1), Some(MultiviewSource::Preview));
    assert_eq!(plan.hit_test(1, 4), Some(MultiviewSource::Input(input(5))));
    assert_eq!(plan.hit_test(4, 4), None);

    let source_color = Rgba8::new(1, 2, 3, 255);
    let frames = [frame(1, 1, &[source_color])];
    let scene = compile_multiview_scene(&plan, 6, 6, BACKGROUND, 0, |_| Some(source(1))).unwrap();
    assert_eq!(scene.layers().len(), 3);
    let output = render(&scene, &[CpuSourceFrame::new(source(1), &frames[0])]);
    assert_eq!(output.pixel(1, 1), Some(source_color));
    assert_eq!(output.pixel(4, 4), Some(BACKGROUND));
    assert_eq!(output.pixel(5, 5), Some(BACKGROUND));
}

#[test]
fn unresolved_cell_sources_and_invalid_scenes_are_rejected() {
    let plan = plan_multiview(2, 2, &quad_definition()).unwrap();
    assert_eq!(
        compile_multiview_scene(&plan, 2, 2, BACKGROUND, 0, |cell| match cell {
            MultiviewSource::Program => Some(source(1)),
            _ => None,
        }),
        Err(MultiviewError::UnresolvedSource {
            source: MultiviewSource::Preview,
        })
    );

    let not_premultiplied = Rgba8::new(255, 0, 0, 0);
    assert_eq!(
        compile_multiview_scene(&plan, 2, 2, not_premultiplied, 0, resolve_quad),
        Err(MultiviewError::Scene(
            SceneError::BackgroundNotPremultiplied(not_premultiplied,)
        ))
    );

    assert_eq!(
        compile_multiview_scene(&plan, 0, 2, BACKGROUND, 0, resolve_quad),
        Err(MultiviewError::ZeroCanvasWidth)
    );
    assert_eq!(
        compile_multiview_scene(&plan, 2, 0, BACKGROUND, 0, resolve_quad),
        Err(MultiviewError::ZeroCanvasHeight)
    );
}

#[test]
fn independent_definitions_plan_and_compile_separately() {
    let program = definition(
        "program",
        GridLayout::one_by_one(),
        vec![MultiviewSource::Program],
    );
    let quad = MultiviewDefinition::new(
        "quad",
        GridLayout::two_by_two(),
        vec![
            MultiviewSource::Input(input(1)),
            MultiviewSource::Input(input(2)),
            MultiviewSource::Input(input(3)),
            MultiviewSource::Input(input(4)),
        ],
        ConfidenceMode::InputsOnly,
        MultiviewOverlays::none()
            .with_labels(true)
            .with_tally(true)
            .with_clocks(false)
            .with_meters(true),
    )
    .unwrap();

    let program_plan = plan_multiview(2, 2, &program).unwrap();
    let quad_plan = plan_multiview(4, 4, &quad).unwrap();
    assert_eq!(program_plan.len(), 1);
    assert_eq!(quad_plan.len(), 4);
    assert_ne!(program_plan, quad_plan);
    assert_eq!(program_plan.cell(0).unwrap().width, 2);
    assert_eq!(quad_plan.cell(0).unwrap().width, 2);

    let colors = [
        Rgba8::new(1, 1, 1, 255),
        Rgba8::new(2, 2, 2, 255),
        Rgba8::new(3, 3, 3, 255),
        Rgba8::new(4, 4, 4, 255),
        Rgba8::new(5, 5, 5, 255),
    ];
    let frames = colors.map(|color| frame(1, 1, &[color]));
    let cpu_sources = [
        CpuSourceFrame::new(source(1), &frames[0]),
        CpuSourceFrame::new(source(2), &frames[1]),
        CpuSourceFrame::new(source(3), &frames[2]),
        CpuSourceFrame::new(source(4), &frames[3]),
        CpuSourceFrame::new(source(5), &frames[4]),
    ];
    let mut bindings = std::collections::HashMap::new();
    bindings.insert(MultiviewSource::Program, source(1));
    for (offset, value) in (1_u128..=4).enumerate() {
        bindings.insert(
            MultiviewSource::Input(input(value)),
            source(u64::try_from(offset).unwrap() + 2),
        );
    }
    let resolve = |cell: MultiviewSource| bindings.get(&cell).copied();

    let program_scene =
        compile_multiview_scene(&program_plan, 2, 2, BACKGROUND, 0, resolve).unwrap();
    let quad_scene = compile_multiview_scene(&quad_plan, 4, 4, BACKGROUND, 0, resolve).unwrap();
    assert_eq!(program_scene.width(), 2);
    assert_eq!(program_scene.height(), 2);
    assert_eq!(program_scene.layers().len(), 1);
    assert_eq!(quad_scene.width(), 4);
    assert_eq!(quad_scene.height(), 4);
    assert_eq!(quad_scene.layers().len(), 4);
    assert_ne!(program_scene, quad_scene);

    assert_eq!(
        pixels(&render(&program_scene, &cpu_sources)),
        vec![colors[0]; 4]
    );
    let expected = vec![
        colors[1], colors[1], colors[2], colors[2], colors[1], colors[1], colors[2], colors[2],
        colors[3], colors[3], colors[4], colors[4], colors[3], colors[3], colors[4], colors[4],
    ];
    assert_eq!(pixels(&render(&quad_scene, &cpu_sources)), expected);
}

#[test]
fn planning_and_compilation_are_deterministic() {
    let definition = quad_definition();
    let first = plan_multiview(5, 3, &definition).unwrap();
    let second = plan_multiview(5, 3, &definition).unwrap();
    assert_eq!(first, second);
    assert_eq!(first.cells(), second.cells());

    let first_scene = compile_multiview_scene(&first, 5, 3, BACKGROUND, 1, resolve_quad).unwrap();
    let second_scene = compile_multiview_scene(&second, 5, 3, BACKGROUND, 1, resolve_quad).unwrap();
    assert_eq!(first_scene, second_scene);

    let colors = [
        Rgba8::new(9, 9, 9, 255),
        Rgba8::new(8, 8, 8, 255),
        Rgba8::new(7, 7, 7, 255),
        Rgba8::new(6, 6, 6, 255),
    ];
    let frames = colors.map(|color| frame(1, 1, &[color]));
    let cpu_sources = [
        CpuSourceFrame::new(source(1), &frames[0]),
        CpuSourceFrame::new(source(2), &frames[1]),
        CpuSourceFrame::new(source(3), &frames[2]),
        CpuSourceFrame::new(source(4), &frames[3]),
    ];
    let first_output = render(&first_scene, &cpu_sources);
    let second_output = render(&second_scene, &cpu_sources);
    assert_eq!(first_output.pixels(), second_output.pixels());
    assert_eq!(first_output.pixels().len(), 5 * 3 * 4);
}

#[test]
fn input_ids_preserve_the_full_128_bit_value() {
    let wide = input(u128::MAX);
    assert_eq!(wide.get().get(), u128::MAX);

    let definition = definition(
        "wide",
        GridLayout::one_by_one(),
        vec![MultiviewSource::Input(wide)],
    );
    let plan = plan_multiview(4, 4, &definition).unwrap();
    assert_eq!(plan.hit_test(1, 1), Some(MultiviewSource::Input(wide)));

    let scene = compile_multiview_scene(&plan, 4, 4, BACKGROUND, 0, |cell| {
        assert_eq!(cell, MultiviewSource::Input(wide));
        Some(source(1))
    })
    .unwrap();
    assert_eq!(scene.layers()[0].source(), source(1));
}

#[test]
fn cell_count_layouts_are_deterministic_and_bounded() {
    assert_eq!(GridLayout::for_cells(0), Err(MultiviewError::EmptyPlan));
    assert_eq!(
        GridLayout::for_cells(MAX_MULTIVIEW_CELLS + 1),
        Err(MultiviewError::TooManyCells {
            actual: MAX_MULTIVIEW_CELLS + 1,
            maximum: MAX_MULTIVIEW_CELLS,
        })
    );
    for (cells, columns, rows) in [
        (1, 1, 1),
        (2, 2, 1),
        (3, 2, 2),
        (4, 2, 2),
        (5, 3, 2),
        (6, 3, 2),
        (7, 3, 3),
        (9, 3, 3),
        (10, 4, 3),
        (12, 4, 3),
        (13, 4, 4),
        (16, 4, 4),
    ] {
        let layout = GridLayout::for_cells(cells).unwrap();
        assert_eq!(
            (layout.columns(), layout.rows()),
            (columns, rows),
            "{cells} cells"
        );
        assert!(layout.capacity() >= cells);
        assert!(
            layout.capacity() < cells + usize::from(columns),
            "{cells} cells"
        );
    }
}

#[test]
fn grid_plans_tile_a_partial_grid_and_compile_cell_feeds() {
    let layout = GridLayout::for_cells(3).unwrap();
    let plan = plan_grid(4, 4, layout, 3).unwrap();
    assert_eq!(plan.len(), 3);
    for index in 0..3 {
        let cell = plan.cell(index).unwrap();
        assert_eq!((cell.width, cell.height), (2, 2));
    }
    assert_eq!(
        plan.cells()
            .iter()
            .map(|cell| (cell.row, cell.column))
            .collect::<Vec<_>>(),
        vec![(0, 0), (0, 1), (1, 0)]
    );
    assert_eq!(plan.hit_test(0, 0), Some(0));
    assert_eq!(plan.hit_test(3, 0), Some(1));
    assert_eq!(plan.hit_test(0, 3), Some(2));
    assert_eq!(plan.hit_test(3, 3), None);

    let colors = [
        Rgba8::new(10, 0, 0, 255),
        Rgba8::new(0, 20, 0, 255),
        Rgba8::new(0, 0, 30, 255),
    ];
    let frames = colors.map(|color| frame(2, 2, &[color; 4]));
    let scene = compile_grid_scene_fitted(
        &plan,
        4,
        4,
        BACKGROUND,
        0,
        FitPolicy::Fill,
        |index, _cell| {
            Some(MultiviewSourceFrame::new(
                source(u64::try_from(index).unwrap() + 1),
                2,
                2,
            ))
        },
    )
    .unwrap();
    assert_eq!(scene.layers().len(), 3);
    let sources = [
        CpuSourceFrame::new(source(1), &frames[0]),
        CpuSourceFrame::new(source(2), &frames[1]),
        CpuSourceFrame::new(source(3), &frames[2]),
    ];
    let output = render(&scene, &sources);
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        assert_eq!(output.pixel(x, y), Some(colors[0]));
    }
    for (x, y) in [(2, 0), (3, 0), (2, 1), (3, 1)] {
        assert_eq!(output.pixel(x, y), Some(colors[1]));
    }
    for (x, y) in [(0, 2), (1, 2), (0, 3), (1, 3)] {
        assert_eq!(output.pixel(x, y), Some(colors[2]));
    }
    for (x, y) in [(2, 2), (3, 2), (2, 3), (3, 3)] {
        assert_eq!(output.pixel(x, y), Some(BACKGROUND));
    }
}

#[test]
fn grid_plans_reject_zero_canvas_and_overflowing_cell_counts() {
    let layout = GridLayout::two_by_two();
    assert_eq!(
        plan_grid(0, 4, layout, 1),
        Err(MultiviewError::ZeroCanvasWidth)
    );
    assert_eq!(
        plan_grid(4, 0, layout, 1),
        Err(MultiviewError::ZeroCanvasHeight)
    );
    assert_eq!(plan_grid(4, 4, layout, 0), Err(MultiviewError::EmptyPlan));
    assert_eq!(
        plan_grid(4, 4, layout, 5),
        Err(MultiviewError::GridCapacityExceeded {
            cells: 5,
            maximum: 4,
        })
    );
    assert_eq!(
        plan_grid(1, 1, layout, 1),
        Err(MultiviewError::CanvasSmallerThanGrid {
            width: 1,
            height: 1,
            columns: 2,
            rows: 2,
        })
    );
}

#[test]
fn overlay_flags_are_independent_placement_intent() {
    let overlays = MultiviewOverlays::none()
        .with_labels(true)
        .with_tally(true)
        .with_clocks(false)
        .with_meters(true);
    assert_eq!(
        overlays,
        MultiviewOverlays {
            labels: true,
            tally: true,
            clocks: false,
            meters: true,
        }
    );
    assert_eq!(
        MultiviewOverlays::ALL,
        MultiviewOverlays {
            labels: true,
            tally: true,
            clocks: true,
            meters: true,
        }
    );
    assert_eq!(MultiviewOverlays::NONE, MultiviewOverlays::none());
}

#[test]
fn mix_cell_sources_validate_and_plan() {
    let definition = MultiviewDefinition::new(
        "mix",
        GridLayout::two_by_two(),
        vec![MultiviewSource::Mix(1), MultiviewSource::Mix(16)],
        ConfidenceMode::None,
        MultiviewOverlays::none(),
    )
    .unwrap();
    let plan = plan_multiview(10, 10, &definition).unwrap();
    assert_eq!(plan.hit_test(1, 1), Some(MultiviewSource::Mix(1)));
    assert_eq!(
        MultiviewDefinition::new(
            "bad",
            GridLayout::one_by_one(),
            vec![MultiviewSource::Mix(0)],
            ConfidenceMode::None,
            MultiviewOverlays::none(),
        ),
        Err(MultiviewError::InvalidMixNumber { mix: 0 })
    );
}

fn solid_image(width: u32, height: u32, color: Rgba8) -> ImageFrame {
    frame(
        width,
        height,
        &vec![color; usize::try_from(width * height).unwrap()],
    )
}

#[test]
#[allow(clippy::too_many_lines)] // independent overlay flags and cell geometry in one contract
fn multiview_overlays_rasterize_labels_tally_clock_and_meters() {
    let program = solid_image(64, 72, Rgba8::new(20, 30, 40, 255));
    let input7 = solid_image(64, 72, Rgba8::new(50, 60, 70, 255));
    let background = Rgba8::new(0, 0, 0, 255);
    let resolve = |source: MultiviewSource| match source {
        MultiviewSource::Program => Some(&program),
        MultiviewSource::Input(id) if id == input(7) => Some(&input7),
        _ => None,
    };
    let definition = |overlays| {
        MultiviewDefinition::new(
            "overlays",
            GridLayout::new(2, 1).unwrap(),
            vec![MultiviewSource::Program, MultiviewSource::Input(input(7))],
            ConfidenceMode::None,
            overlays,
        )
        .unwrap()
    };
    let state = MultiviewOverlayState::new()
        .with_label(MultiviewSource::Program, "CAM 1")
        .with_label(MultiviewSource::Input(input(7)), "HOST")
        .with_tally(MultiviewSource::Program, MultiviewTally::Program)
        .with_tally(MultiviewSource::Input(input(7)), MultiviewTally::Preview)
        .with_meter(MultiviewSource::Program, MultiviewAudioMeter::new(255, 128))
        .with_meter(
            MultiviewSource::Input(input(7)),
            MultiviewAudioMeter::new(64, 0),
        )
        .with_clock("12:34:56");
    let render = |overlays| {
        render_multiview_frame_with_overlays(
            &definition(overlays),
            128,
            72,
            background,
            0,
            FitPolicy::Fit,
            &state,
            resolve,
        )
        .unwrap()
    };
    let none = render(MultiviewOverlays::NONE);
    assert_eq!(none.pixel(0, 0), Some(Rgba8::new(20, 30, 40, 255)));
    assert_eq!(none.pixel(64, 0), Some(Rgba8::new(50, 60, 70, 255)));

    let tally = render(MultiviewOverlays::none().with_tally(true));
    assert_eq!(tally.pixel(0, 0), Some(Rgba8::new(255, 0, 0, 255)));
    assert_eq!(tally.pixel(64, 0), Some(Rgba8::new(0, 255, 0, 255)));
    assert_eq!(tally.pixel(63, 71), Some(Rgba8::new(255, 0, 0, 255)));

    let labels = render(MultiviewOverlays::none().with_labels(true));
    let white_pixels = |frame: &ImageFrame| {
        pixels(frame)
            .into_iter()
            .filter(|pixel| *pixel == Rgba8::new(255, 255, 255, 255))
            .count()
    };
    assert!(white_pixels(&labels) > 0);
    assert_eq!(labels.pixel(0, 0), Some(Rgba8::new(20, 30, 40, 255)));

    let clock = render(MultiviewOverlays::none().with_clocks(true));
    assert!((0..12).any(|y| (70..128).any(|x| clock.pixel(x, y) == Some(WHITE))));

    let meters = render(MultiviewOverlays::none().with_meters(true));
    assert_eq!(meters.pixel(54, 51), Some(Rgba8::new(0, 220, 0, 255)));
    assert_eq!(meters.pixel(54, 4), Some(Rgba8::new(240, 40, 40, 255)));
    assert_eq!(meters.pixel(54, 51), Some(Rgba8::new(0, 220, 0, 255)));
    assert_ne!(meters.pixel(54, 20), Some(Rgba8::new(20, 30, 40, 255)));

    let all = render(MultiviewOverlays::ALL);
    assert_eq!(all.pixel(0, 0), Some(Rgba8::new(255, 0, 0, 255)));
    assert_eq!(all.pixel(54, 51), Some(Rgba8::new(0, 220, 0, 255)));
    assert!(white_pixels(&all) > 0);

    let single = MultiviewDefinition::new(
        "single",
        GridLayout::new(2, 1).unwrap(),
        vec![MultiviewSource::Program, MultiviewSource::Input(input(7))],
        ConfidenceMode::SingleInput(input(7)),
        MultiviewOverlays::none().with_tally(true).with_labels(true),
    )
    .unwrap();
    let frame = render_multiview_frame_with_overlays(
        &single,
        64,
        36,
        background,
        0,
        FitPolicy::Fit,
        &state,
        resolve,
    )
    .unwrap();
    assert_eq!(frame.pixel(0, 0), Some(Rgba8::new(0, 255, 0, 255)));
    assert!(white_pixels(&frame) > 0);
}

#[test]
fn multiview_overlays_default_labels_and_clip_to_cells() {
    let program = solid_image(64, 72, Rgba8::new(20, 30, 40, 255));
    let input7 = solid_image(64, 72, Rgba8::new(50, 60, 70, 255));
    let background = Rgba8::new(0, 0, 0, 255);
    let resolve = |source: MultiviewSource| match source {
        MultiviewSource::Program => Some(&program),
        MultiviewSource::Input(id) if id == input(7) => Some(&input7),
        _ => None,
    };
    let definition = MultiviewDefinition::new(
        "clip",
        GridLayout::new(2, 1).unwrap(),
        vec![MultiviewSource::Program, MultiviewSource::Input(input(7))],
        ConfidenceMode::None,
        MultiviewOverlays::none().with_labels(true),
    )
    .unwrap();
    let state = MultiviewOverlayState::new()
        .with_label(
            MultiviewSource::Program,
            "A VERY LONG LABEL THAT CANNOT FIT",
        )
        .with_label(MultiviewSource::Input(input(7)), "");
    let frame = render_multiview_frame_with_overlays(
        &definition,
        128,
        72,
        background,
        0,
        FitPolicy::Fit,
        &state,
        resolve,
    )
    .unwrap();
    let white = pixels(&frame)
        .into_iter()
        .filter(|pixel| *pixel == Rgba8::new(255, 255, 255, 255))
        .count();
    assert!(white > 0);
    for y in 0..72 {
        for x in 64..128 {
            assert_eq!(
                frame.pixel(x, y),
                Some(Rgba8::new(50, 60, 70, 255)),
                "overlay bled into cell at ({x}, {y})"
            );
        }
    }

    let default = MultiviewDefinition::new(
        "default",
        GridLayout::one_by_one(),
        vec![MultiviewSource::Program],
        ConfidenceMode::None,
        MultiviewOverlays::none().with_labels(true),
    )
    .unwrap();
    let frame = render_multiview_frame_with_overlays(
        &default,
        64,
        36,
        background,
        0,
        FitPolicy::Fit,
        &MultiviewOverlayState::new(),
        resolve,
    )
    .unwrap();
    assert!(
        pixels(&frame)
            .into_iter()
            .any(|pixel| pixel == Rgba8::new(255, 255, 255, 255))
    );
    assert_eq!(MultiviewSource::Program.default_label(), "PROGRAM");

    let tiny = MultiviewDefinition::new(
        "tiny",
        GridLayout::one_by_one(),
        vec![MultiviewSource::Program],
        ConfidenceMode::None,
        MultiviewOverlays::ALL,
    )
    .unwrap();
    let state = MultiviewOverlayState::new()
        .with_tally(MultiviewSource::Program, MultiviewTally::Program)
        .with_clock("12:34:56")
        .with_meter(MultiviewSource::Program, MultiviewAudioMeter::new(255, 255));
    let frame = render_multiview_frame_with_overlays(
        &tiny,
        1,
        1,
        background,
        0,
        FitPolicy::Fit,
        &state,
        resolve,
    )
    .unwrap();
    let pixel = frame.pixel(0, 0).unwrap();
    assert!(pixel.r > 0);
    assert_eq!((pixel.g, pixel.b, pixel.a), (0, 0, 255));
}

#[test]
fn multiview_rendering_honors_cells_and_confidence_modes() {
    let program = solid_image(2, 2, Rgba8::new(255, 0, 0, 255));
    let preview = solid_image(2, 2, Rgba8::new(0, 255, 0, 255));
    let input7 = solid_image(2, 2, Rgba8::new(0, 0, 255, 255));
    let background = Rgba8::new(9, 8, 7, 255);
    let resolve = |source: MultiviewSource| match source {
        MultiviewSource::Program => Some(&program),
        MultiviewSource::Preview => Some(&preview),
        MultiviewSource::Input(id) if id == input(7) => Some(&input7),
        _ => None,
    };
    let layout = GridLayout::two_by_two();
    let overlays = MultiviewOverlays::none();
    let definition = MultiviewDefinition::new(
        "grid",
        layout,
        vec![
            MultiviewSource::Program,
            MultiviewSource::Preview,
            MultiviewSource::Input(input(7)),
        ],
        ConfidenceMode::None,
        overlays,
    )
    .unwrap();
    let frame =
        render_multiview_frame(&definition, 4, 4, background, 0, FitPolicy::Fit, resolve).unwrap();
    assert_eq!(frame.pixel(1, 1).unwrap(), Rgba8::new(255, 0, 0, 255));
    assert_eq!(frame.pixel(3, 1).unwrap(), Rgba8::new(0, 255, 0, 255));
    assert_eq!(frame.pixel(1, 3).unwrap(), Rgba8::new(0, 0, 255, 255));
    assert_eq!(frame.pixel(3, 3).unwrap(), background);

    let inputs_only = MultiviewDefinition::new(
        "inputs",
        layout,
        vec![
            MultiviewSource::Program,
            MultiviewSource::Preview,
            MultiviewSource::Input(input(7)),
        ],
        ConfidenceMode::InputsOnly,
        overlays,
    )
    .unwrap();
    let frame =
        render_multiview_frame(&inputs_only, 4, 4, background, 0, FitPolicy::Fit, resolve).unwrap();
    assert_eq!(frame.pixel(1, 1).unwrap(), background);
    assert_eq!(frame.pixel(3, 1).unwrap(), background);
    assert_eq!(frame.pixel(1, 3).unwrap(), Rgba8::new(0, 0, 255, 255));
    assert_eq!(frame.pixel(3, 3).unwrap(), background);

    let single = MultiviewDefinition::new(
        "single",
        layout,
        vec![
            MultiviewSource::Program,
            MultiviewSource::Preview,
            MultiviewSource::Input(input(7)),
        ],
        ConfidenceMode::SingleInput(input(7)),
        overlays,
    )
    .unwrap();
    let frame =
        render_multiview_frame(&single, 4, 4, background, 0, FitPolicy::Fit, resolve).unwrap();
    for (x, y) in [(0, 0), (3, 0), (0, 3), (3, 3)] {
        assert_eq!(
            frame.pixel(x, y).unwrap(),
            Rgba8::new(0, 0, 255, 255),
            "({x}, {y})"
        );
    }

    let no_inputs = MultiviewDefinition::new(
        "no-inputs",
        GridLayout::one_by_one(),
        vec![MultiviewSource::Program],
        ConfidenceMode::InputsOnly,
        overlays,
    )
    .unwrap();
    assert_eq!(
        render_multiview_frame(&no_inputs, 2, 2, background, 0, FitPolicy::Fit, resolve),
        Err(MultiviewRenderError::NoConfidenceInputs)
    );
    assert_eq!(
        render_multiview_frame(&definition, 4, 4, background, 0, FitPolicy::Fit, |_| None),
        Err(MultiviewRenderError::Multiview(
            MultiviewError::UnresolvedSource {
                source: MultiviewSource::Program,
            }
        ))
    );
}

#[test]
fn hit_testing_honors_confidence_views_and_grid_bounds() {
    let definition = |confidence| {
        MultiviewDefinition::new(
            "confidence",
            GridLayout::new(2, 1).unwrap(),
            vec![MultiviewSource::Program, MultiviewSource::Input(input(7))],
            confidence,
            MultiviewOverlays::none(),
        )
        .unwrap()
    };
    let none = definition(ConfidenceMode::None);
    assert_eq!(
        hit_test_multiview(&none, 10, 4, 1, 1),
        Ok(Some(MultiviewSource::Program))
    );
    assert_eq!(
        hit_test_multiview(&none, 10, 4, 8, 1),
        Ok(Some(MultiviewSource::Input(input(7))))
    );
    assert_eq!(hit_test_multiview(&none, 10, 4, 10, 1), Ok(None));
    assert_eq!(hit_test_multiview(&none, 10, 4, 1, 4), Ok(None));

    let inputs_only = definition(ConfidenceMode::InputsOnly);
    assert_eq!(hit_test_multiview(&inputs_only, 10, 4, 1, 1), Ok(None));
    assert_eq!(
        hit_test_multiview(&inputs_only, 10, 4, 8, 1),
        Ok(Some(MultiviewSource::Input(input(7))))
    );

    let single = definition(ConfidenceMode::SingleInput(input(7)));
    assert_eq!(
        hit_test_multiview(&single, 10, 4, 0, 0),
        Ok(Some(MultiviewSource::Input(input(7))))
    );
    assert_eq!(hit_test_multiview(&single, 10, 4, 10, 0), Ok(None));
    assert_eq!(
        hit_test_multiview(&single, 0, 4, 0, 0),
        Err(MultiviewError::ZeroCanvasWidth)
    );
    assert_eq!(
        hit_test_multiview(&none, 1, 4, 0, 0),
        Err(MultiviewError::CanvasSmallerThanGrid {
            width: 1,
            height: 4,
            columns: 2,
            rows: 1,
        })
    );
}

#[test]
fn confidence_display_routes_the_confidence_view_inline_or_separately() {
    let definition = MultiviewDefinition::new(
        "routing",
        GridLayout::new(2, 1).unwrap(),
        vec![MultiviewSource::Program, MultiviewSource::Input(input(7))],
        ConfidenceMode::SingleInput(input(7)),
        MultiviewOverlays::none(),
    )
    .unwrap();
    let separate = definition
        .clone()
        .with_confidence_display(ConfidenceDisplay::Separate);
    assert_eq!(definition.confidence_display, ConfidenceDisplay::Inline);
    assert_eq!(separate.confidence_display, ConfidenceDisplay::Separate);

    let program = solid_image(8, 4, Rgba8::new(10, 20, 30, 255));
    let input7 = solid_image(16, 4, Rgba8::new(210, 90, 30, 255));
    let resolve = |source: MultiviewSource| match source {
        MultiviewSource::Program => Some(&program),
        MultiviewSource::Input(id) if id == input(7) => Some(&input7),
        _ => None,
    };
    let render = |definition: &MultiviewDefinition, view| {
        render_multiview_frame_view_with_overlays(
            definition,
            16,
            4,
            Rgba8::new(0, 0, 0, 255),
            0,
            FitPolicy::Fit,
            view,
            &MultiviewOverlayState::default(),
            resolve,
        )
        .unwrap()
    };

    // Inline keeps the confidence view in the slot frame.
    let inline = render(&definition, MultiviewView::Multiview);
    assert!(
        pixels(&inline)
            .iter()
            .all(|pixel| *pixel == Rgba8::new(210, 90, 30, 255))
    );

    // Separate leaves the slot frame as the full grid; the confidence view is
    // still available as its own routed frame.
    let grid = render(&separate, MultiviewView::Multiview);
    assert_eq!(grid.pixel(0, 0), Some(Rgba8::new(10, 20, 30, 255)));
    assert_eq!(grid.pixel(12, 2), Some(Rgba8::new(210, 90, 30, 255)));
    let confidence = render(&separate, MultiviewView::Confidence);
    assert!(
        pixels(&confidence)
            .iter()
            .all(|pixel| *pixel == Rgba8::new(210, 90, 30, 255))
    );

    // Hit testing follows the same routing.
    assert_eq!(
        hit_test_multiview_view(&separate, MultiviewView::Multiview, 16, 4, 1, 1),
        Ok(Some(MultiviewSource::Program))
    );
    assert_eq!(
        hit_test_multiview_view(&separate, MultiviewView::Confidence, 16, 4, 1, 1),
        Ok(Some(MultiviewSource::Input(input(7))))
    );

    // A confidence view request without a confidence mode is refused.
    let none = MultiviewDefinition::new(
        "none",
        GridLayout::one_by_one(),
        vec![MultiviewSource::Program],
        ConfidenceMode::None,
        MultiviewOverlays::none(),
    )
    .unwrap();
    assert_eq!(
        render_multiview_frame_view_with_overlays(
            &none,
            16,
            4,
            Rgba8::new(0, 0, 0, 255),
            0,
            FitPolicy::Fit,
            MultiviewView::Confidence,
            &MultiviewOverlayState::default(),
            resolve,
        ),
        Err(MultiviewRenderError::Multiview(
            MultiviewError::NoConfidenceView
        ))
    );
    assert_eq!(
        hit_test_multiview_view(&none, MultiviewView::Confidence, 16, 4, 1, 1),
        Err(MultiviewError::NoConfidenceView)
    );
}

#[test]
fn chosen_audio_meters_validate_and_restrict_meter_overlays() {
    let overlays = MultiviewOverlays::none().with_meters(true);
    let base = MultiviewDefinition::new(
        "meters",
        GridLayout::new(2, 1).unwrap(),
        vec![MultiviewSource::Program, MultiviewSource::Input(input(7))],
        ConfidenceMode::None,
        overlays,
    )
    .unwrap();
    assert_eq!(base.audio_meters, base.sources);
    assert_eq!(
        base.clone()
            .with_audio_meters(vec![MultiviewSource::Input(input(9))])
            .validate(),
        Err(MultiviewError::AudioMeterNotASource {
            source: MultiviewSource::Input(input(9)),
        })
    );
    assert_eq!(
        base.clone()
            .with_audio_meters(vec![MultiviewSource::Program, MultiviewSource::Program])
            .validate(),
        Err(MultiviewError::DuplicateAudioMeter {
            source: MultiviewSource::Program,
        })
    );
    assert_eq!(
        base.clone().with_audio_meters(Vec::new()).validate(),
        Err(MultiviewError::NoAudioMeters)
    );
    assert_eq!(
        MultiviewDefinition::new(
            "no overlay",
            GridLayout::one_by_one(),
            vec![MultiviewSource::Program],
            ConfidenceMode::None,
            MultiviewOverlays::none(),
        )
        .unwrap()
        .with_audio_meters(vec![MultiviewSource::Program])
        .validate(),
        Err(MultiviewError::AudioMetersWithoutOverlay)
    );

    let chosen = base.with_audio_meters(vec![MultiviewSource::Input(input(7))]);
    let program = solid_image(64, 72, Rgba8::new(20, 30, 40, 255));
    let input7 = solid_image(64, 72, Rgba8::new(50, 60, 70, 255));
    let resolve = |source: MultiviewSource| match source {
        MultiviewSource::Program => Some(&program),
        MultiviewSource::Input(id) if id == input(7) => Some(&input7),
        _ => None,
    };
    let state = MultiviewOverlayState::new()
        .with_meter(MultiviewSource::Program, MultiviewAudioMeter::new(255, 255))
        .with_meter(
            MultiviewSource::Input(input(7)),
            MultiviewAudioMeter::new(255, 255),
        );
    let frame = render_multiview_frame_with_overlays(
        &chosen,
        128,
        72,
        Rgba8::new(0, 0, 0, 255),
        0,
        FitPolicy::Fit,
        &state,
        resolve,
    )
    .unwrap();
    // The meter bars sit at the right edge of each cell; only the chosen
    // input cell draws green bars, while the Program cell keeps its picture.
    assert_eq!(frame.pixel(117, 51), Some(Rgba8::new(0, 220, 0, 255)));
    assert_eq!(frame.pixel(53, 51), Some(Rgba8::new(20, 30, 40, 255)));
}

#[test]
fn plan_multiview_view_applies_confidence_routing_and_filters_inputs_only() {
    let layout = GridLayout::new(3, 1).unwrap();
    let inline = MultiviewDefinition::new(
        "inline",
        layout,
        vec![
            MultiviewSource::Program,
            MultiviewSource::Input(input(7)),
            MultiviewSource::Mix(2),
        ],
        ConfidenceMode::SingleInput(input(7)),
        MultiviewOverlays::none(),
    )
    .unwrap();
    let full = plan_multiview_view(&inline, MultiviewView::Multiview, 12, 4).unwrap();
    assert_eq!(full.cells().len(), 1);
    let cell = full.cell(0).unwrap();
    assert_eq!(cell.source, MultiviewSource::Input(input(7)));
    assert_eq!((cell.x, cell.y, cell.width, cell.height), (0, 0, 12, 4));
    assert_eq!(
        plan_multiview_view(&inline, MultiviewView::Confidence, 12, 4),
        Ok(full)
    );

    let separate = inline
        .clone()
        .with_confidence_display(ConfidenceDisplay::Separate);
    let grid = plan_multiview_view(&separate, MultiviewView::Multiview, 12, 4).unwrap();
    assert_eq!(grid.cells().len(), 3);
    assert_eq!(grid.cell(0).unwrap().source, MultiviewSource::Program);
    assert_eq!(grid.cell(1).unwrap().width, 4);
    assert_eq!(grid.cell(2).unwrap().source, MultiviewSource::Mix(2));
    let confidence = plan_multiview_view(&separate, MultiviewView::Confidence, 12, 4).unwrap();
    assert_eq!(confidence.cells().len(), 1);
    assert_eq!(
        confidence.cell(0).unwrap().source,
        MultiviewSource::Input(input(7))
    );

    let inputs_only = MultiviewDefinition::new(
        "confidence",
        layout,
        vec![
            MultiviewSource::Program,
            MultiviewSource::Input(input(7)),
            MultiviewSource::Preview,
        ],
        ConfidenceMode::InputsOnly,
        MultiviewOverlays::none(),
    )
    .unwrap();
    let filtered = plan_multiview_view(&inputs_only, MultiviewView::Multiview, 12, 4).unwrap();
    assert_eq!(filtered.cells().len(), 1);
    let cell = filtered.cell(0).unwrap();
    assert_eq!(cell.source, MultiviewSource::Input(input(7)));
    assert_eq!((cell.x, cell.width), (4, 4));

    let no_confidence = MultiviewDefinition::new(
        "plain",
        layout,
        vec![MultiviewSource::Program],
        ConfidenceMode::None,
        MultiviewOverlays::none(),
    )
    .unwrap();
    assert_eq!(
        plan_multiview_view(&no_confidence, MultiviewView::Confidence, 12, 4),
        Err(MultiviewRenderError::Multiview(
            MultiviewError::NoConfidenceView
        ))
    );
    assert_eq!(
        plan_multiview_view(&no_confidence, MultiviewView::Multiview, 12, 4),
        Ok(plan_multiview(12, 4, &no_confidence).unwrap())
    );

    let no_inputs = MultiviewDefinition::new(
        "no-inputs",
        layout,
        vec![MultiviewSource::Program],
        ConfidenceMode::InputsOnly,
        MultiviewOverlays::none(),
    )
    .unwrap();
    assert_eq!(
        plan_multiview_view(&no_inputs, MultiviewView::Multiview, 12, 4),
        Err(MultiviewRenderError::NoConfidenceInputs)
    );
}
