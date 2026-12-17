use fm_titles::{
    Alignment, AssetCatalog, AutoFit, Bounds, ClockDirection, ClockFormat, ClockSpec, Color,
    Element, ElementId, ElementKind, FieldDefinition, FieldId, FieldType, FieldValue, FontError,
    FontFace, FontStyle, ImageFilter, ImageFit, ImageSource, MAX_FONT_SIZE_PX, MAX_OUTPUT_WIDTH,
    MAX_TEXT_OUTLINE_PX, MAX_TEXT_SHADOW_OFFSET_PX, ReferenceRenderer, RenderError, Style,
    TemplateId, TextOutline, TextShadow, TickerDirection, TickerSpec, TitleId, TitleTemplate,
    UpdateError, ValidationError, evaluate_clock, evaluate_ticker_position, validate_template,
};
use std::num::NonZeroU128;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn field_id(value: u128) -> FieldId {
    FieldId::new(NonZeroU128::new(value).unwrap())
}

fn element_id(value: u128) -> ElementId {
    ElementId::new(NonZeroU128::new(value).unwrap())
}

fn template_id(value: u128) -> TemplateId {
    TemplateId::new(NonZeroU128::new(value).unwrap())
}

fn title_id(value: u128) -> TitleId {
    TitleId::new(NonZeroU128::new(value).unwrap())
}

fn style(fill: Color) -> Style {
    Style {
        fill,
        background: None,
        opacity: 255,
        font: None,
        alignment: Alignment::default(),
        ..Style::default()
    }
}

fn rectangle(id: u128, z_index: i32, fill: Color, bounds: Bounds) -> Element {
    Element {
        id: element_id(id),
        name: format!("rectangle-{id}"),
        bounds,
        z_index,
        visible: true,
        style: style(fill),
        color_field: None,
        kind: ElementKind::Rectangle,
    }
}

fn template(
    fields: Vec<FieldDefinition>,
    elements: Vec<Element>,
    width: u32,
    height: u32,
) -> TitleTemplate {
    TitleTemplate {
        id: template_id(1),
        name: "test template".into(),
        width,
        height,
        background: Color::TRANSPARENT,
        fields,
        elements,
        animation: fm_titles::TitleAnimation::default(),
    }
}

#[test]
fn fields_are_typed_and_ids_survive_instantiation() {
    let fields = vec![
        FieldDefinition {
            id: field_id(1),
            name: "name".into(),
            default: FieldValue::Text("Ada".into()),
            exposed: true,
        },
        FieldDefinition {
            id: field_id(2),
            name: "score".into(),
            default: FieldValue::Number(3),
            exposed: true,
        },
        FieldDefinition {
            id: field_id(3),
            name: "logo".into(),
            default: FieldValue::Image(ImageSource::new("logo.png")),
            exposed: true,
        },
        FieldDefinition {
            id: field_id(4),
            name: "accent".into(),
            default: FieldValue::Color(Color::new(1, 2, 3, 255)),
            exposed: true,
        },
    ];
    assert_eq!(fields[0].field_type(), FieldType::Text);
    assert_eq!(fields[1].field_type(), FieldType::Number);
    assert_eq!(fields[2].field_type(), FieldType::Image);
    assert_eq!(fields[3].field_type(), FieldType::Color);

    let mut scene = template(fields, Vec::new(), 16, 9)
        .instantiate(title_id(9))
        .unwrap();
    assert_eq!(scene.id(), title_id(9));
    assert_eq!(scene.template_id(), template_id(1));
    assert_eq!(scene.field_value(field_id(2)), Some(&FieldValue::Number(3)));

    assert_eq!(
        scene.update_field(0, field_id(2), FieldValue::Number(4)),
        Ok(1)
    );
    let mismatch = scene.update_field(1, field_id(2), FieldValue::Text("four".into()));
    assert_eq!(
        mismatch,
        Err(UpdateError::TypeMismatch {
            field: field_id(2),
            expected: FieldType::Number,
            actual: FieldType::Text,
        })
    );
    assert_eq!(scene.field_value(field_id(2)), Some(&FieldValue::Number(4)));
    assert_eq!(scene.revision(), 1);
}

#[test]
fn z_order_controls_exact_pixels() {
    let bounds = Bounds {
        x: 0,
        y: 0,
        width: 2,
        height: 2,
    };
    let elements = vec![
        rectangle(1, 10, Color::new(255, 0, 0, 255), bounds),
        rectangle(2, -10, Color::new(0, 0, 255, 255), bounds),
    ];
    let scene = template(Vec::new(), elements, 2, 2)
        .instantiate(title_id(1))
        .unwrap();
    let output = ReferenceRenderer
        .render(&scene, 0, &AssetCatalog::new())
        .unwrap();

    assert_eq!(
        output.frame.pixel(0, 0).unwrap().to_bytes(),
        [255, 0, 0, 255]
    );
    assert_eq!(
        output.frame.pixel(1, 1).unwrap().to_bytes(),
        [255, 0, 0, 255]
    );
}

#[test]
fn template_animation_is_validated_with_the_template() {
    use fm_titles::fm_animation::{Easing, Keyframe, Phase, Property, Track, TrackKey, Value};
    let mut template = template(
        Vec::new(),
        vec![rectangle(
            1,
            0,
            Color::BLACK,
            Bounds {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
            },
        )],
        2,
        2,
    );
    let track = |element: u128| {
        Track::new(
            TrackKey::new(element_id(element), Phase::In, Property::PositionX),
            vec![Keyframe::new(0, Value::Scalar(-2), Easing::Linear)],
        )
    };
    template.animation.clip.set_track(track(1)).unwrap();
    assert!(validate_template(&template, &AssetCatalog::new()).is_valid());
    template.animation.clip.set_track(track(9)).unwrap();
    assert_eq!(
        validate_template(&template, &AssetCatalog::new()).errors,
        vec![ValidationError::AnimationTargetUnknown(element_id(9))]
    );
    assert!(template.instantiate(title_id(1)).is_err());
}

#[test]
fn ticker_wrap_and_both_clock_directions_are_stable() {
    let ticker = TickerSpec {
        field: field_id(1),
        direction: TickerDirection::Left,
        pixels_per_second: 10,
        gap_px: 10,
        starts_at_ms: 0,
    };
    assert_eq!(evaluate_ticker_position(ticker, 0, 100, 20), 100);
    assert_eq!(evaluate_ticker_position(ticker, 5_000, 100, 20), 50);
    assert_eq!(evaluate_ticker_position(ticker, 13_000, 100, 20), 100);

    let count_up = ClockSpec {
        direction: ClockDirection::CountUp,
        start_value_ms: 59_000,
        starts_at_ms: 1_000,
        format: ClockFormat::MinutesSeconds,
    };
    assert_eq!(evaluate_clock(count_up, 0), "00:59");
    assert_eq!(evaluate_clock(count_up, 2_500), "01:00");

    let count_down = ClockSpec {
        direction: ClockDirection::CountDown,
        start_value_ms: 3_600_000,
        starts_at_ms: 500,
        format: ClockFormat::HoursMinutesSeconds,
    };
    assert_eq!(evaluate_clock(count_down, 1_500), "00:59:59");
    assert_eq!(evaluate_clock(count_down, 4_000_000), "00:00:00");
}

#[test]
fn optimistic_conflicts_and_batch_errors_are_atomic() {
    let fields = vec![
        FieldDefinition {
            id: field_id(1),
            name: "left".into(),
            default: FieldValue::Number(1),
            exposed: true,
        },
        FieldDefinition {
            id: field_id(2),
            name: "right".into(),
            default: FieldValue::Number(2),
            exposed: true,
        },
    ];
    let mut scene = template(fields, Vec::new(), 1, 1)
        .instantiate(title_id(1))
        .unwrap();
    scene
        .update_field(0, field_id(1), FieldValue::Number(10))
        .unwrap();
    // A stale edit of the field that changed is refused; a base the title
    // has not reached yet is refused too.
    assert_eq!(
        scene.update_field(0, field_id(1), FieldValue::Number(11)),
        Err(UpdateError::StaleField {
            field: field_id(1),
            expected: 0,
            changed: 1,
        })
    );
    assert_eq!(
        scene.update_field(2, field_id(2), FieldValue::Number(20)),
        Err(UpdateError::RevisionConflict {
            expected: 2,
            actual: 1,
        })
    );

    let bad_batch = [
        (field_id(1), FieldValue::Number(11)),
        (field_id(2), FieldValue::Text("wrong".into())),
    ];
    assert!(matches!(
        scene.update_fields(1, &bad_batch),
        Err(UpdateError::TypeMismatch { field, .. }) if field == field_id(2)
    ));
    assert_eq!(
        scene.field_value(field_id(1)),
        Some(&FieldValue::Number(10))
    );
    assert_eq!(scene.field_value(field_id(2)), Some(&FieldValue::Number(2)));
    assert_eq!(scene.revision(), 1);

    // Another editor's edit of a different field made against the same
    // revision applies without clobbering the first (GX-006).
    assert_eq!(
        scene.update_field(0, field_id(2), FieldValue::Number(20)),
        Ok(2)
    );
    assert_eq!(
        scene.field_value(field_id(1)),
        Some(&FieldValue::Number(10))
    );
    assert_eq!(
        scene.field_value(field_id(2)),
        Some(&FieldValue::Number(20))
    );
    assert_eq!(scene.field_set().field_revision(field_id(1)), Some(1));
    assert_eq!(scene.field_set().field_revision(field_id(2)), Some(2));
}

#[test]
fn live_update_rejects_a_blank_image_asset_the_template_would_reject() {
    let logo = FieldDefinition {
        id: field_id(1),
        name: "logo".into(),
        default: FieldValue::Image(ImageSource::new("logo.png")),
        exposed: true,
    };
    let mut blank_default = logo.clone();
    blank_default.default = FieldValue::Image(ImageSource::new("  "));
    assert!(
        template(vec![blank_default], Vec::new(), 1, 1)
            .instantiate(title_id(1))
            .is_err()
    );

    let mut scene = template(vec![logo], Vec::new(), 1, 1)
        .instantiate(title_id(1))
        .unwrap();
    assert_eq!(
        scene.update_field(0, field_id(1), FieldValue::Image(ImageSource::new(" "))),
        Err(UpdateError::EmptyImageAsset(field_id(1)))
    );
    assert_eq!(
        scene.field_value(field_id(1)),
        Some(&FieldValue::Image(ImageSource::new("logo.png")))
    );
    assert_eq!(scene.revision(), 0);
}

#[test]
fn validation_and_rendering_report_missing_assets_and_limitations() {
    let logo = field_id(1);
    let fields = vec![FieldDefinition {
        id: logo,
        name: "logo".into(),
        default: FieldValue::Image(ImageSource::new("missing-logo.png")),
        exposed: true,
    }];
    let element = Element {
        id: element_id(1),
        name: "logo".into(),
        bounds: Bounds {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        },
        z_index: 0,
        visible: true,
        style: Style {
            fill: Color::new(255, 255, 255, 255),
            background: Some(Color::BLACK),
            opacity: 255,
            font: Some(FontStyle {
                family: "Missing Sans".into(),
                size_px: 8,
            }),
            alignment: Alignment::default(),
            ..Style::default()
        },
        color_field: None,
        kind: ElementKind::Image {
            field: logo,
            fit: ImageFit::default(),
            filter: ImageFilter::default(),
        },
    };
    let template = template(fields, vec![element], 8, 8);
    let report = validate_template(&template, &AssetCatalog::new());
    assert!(report.is_valid());
    assert_eq!(report.missing_fonts[0].family, "Missing Sans");
    assert_eq!(report.missing_images[0].asset, "missing-logo.png");

    let scene = template.instantiate(title_id(1)).unwrap();
    let rendered = ReferenceRenderer
        .render(&scene, 0, &AssetCatalog::new())
        .unwrap();
    assert_eq!(rendered.report.missing_fonts, report.missing_fonts);
    assert_eq!(rendered.report.missing_images, report.missing_images);
    assert!(
        rendered
            .report
            .limitations
            .iter()
            .any(|limitation| limitation.contains("no complex-script shaping"))
    );
    assert!(
        rendered
            .report
            .limitations
            .iter()
            .any(|limitation| limitation.contains("no mipmapping"))
    );
    assert!(
        rendered
            .report
            .limitations
            .iter()
            .all(|limitation| !limitation.contains("never decoded")),
        "decoded image frames are rendered now, not only reported"
    );
}

#[test]
fn text_elements_require_a_resolvable_font_style() {
    let message = field_id(1);
    let fields = vec![FieldDefinition {
        id: message,
        name: "message".into(),
        default: FieldValue::Text("hello".into()),
        exposed: true,
    }];
    let bounds = Bounds {
        x: 0,
        y: 0,
        width: 8,
        height: 8,
    };
    let mut element = Element {
        id: element_id(1),
        name: "text".into(),
        bounds,
        z_index: 0,
        visible: true,
        style: style(Color::new(255, 255, 255, 255)),
        color_field: None,
        kind: ElementKind::Text { field: message },
    };
    let without_font = template(fields.clone(), vec![element.clone()], 8, 8);
    assert!(
        validate_template(&without_font, &AssetCatalog::new())
            .errors
            .contains(&ValidationError::MissingFontStyle(element_id(1)))
    );

    element.style.font = Some(FontStyle {
        family: "  ".into(),
        size_px: 8,
    });
    let blank_family = template(fields, vec![element], 8, 8);
    assert!(
        validate_template(&blank_family, &AssetCatalog::new())
            .errors
            .contains(&ValidationError::EmptyFontFamily(element_id(1)))
    );
}

#[test]
fn font_sizes_above_the_render_limit_are_rejected_at_validation() {
    let message = field_id(1);
    let fields = vec![FieldDefinition {
        id: message,
        name: "message".into(),
        default: FieldValue::Text("hello".into()),
        exposed: true,
    }];
    let mut element = Element {
        id: element_id(1),
        name: "text".into(),
        bounds: Bounds {
            x: 0,
            y: 0,
            width: 8,
            height: 8,
        },
        z_index: 0,
        visible: true,
        style: style(Color::new(255, 255, 255, 255)),
        color_field: None,
        kind: ElementKind::Text { field: message },
    };
    element.style.font = Some(FontStyle {
        family: "Sans".into(),
        size_px: MAX_FONT_SIZE_PX,
    });
    let at_limit = template(fields.clone(), vec![element.clone()], 8, 8);
    assert_eq!(
        validate_template(&at_limit, &AssetCatalog::new()).errors,
        Vec::new()
    );

    element.style.font = Some(FontStyle {
        family: "Sans".into(),
        size_px: MAX_FONT_SIZE_PX + 1,
    });
    let oversized = template(fields, vec![element], 8, 8);
    let expected = ValidationError::FontSizeTooLarge {
        element: element_id(1),
        size_px: MAX_FONT_SIZE_PX + 1,
        maximum: MAX_FONT_SIZE_PX,
    };
    assert_eq!(
        validate_template(&oversized, &AssetCatalog::new()).errors,
        vec![expected.clone()]
    );
    let error = oversized.instantiate(title_id(1)).unwrap_err();
    assert_eq!(error.errors, vec![expected]);
}

#[test]
fn invalid_font_bytes_produce_typed_errors() {
    assert_eq!(
        FontFace::from_bytes(Vec::new()).err(),
        Some(FontError::Empty)
    );
    assert_eq!(
        FontFace::from_bytes(vec![0; 64]).err(),
        Some(FontError::Unparsable)
    );
    // A plausible-looking TrueType header with no tables must be refused too,
    // rather than parsing into a face that panics during layout.
    let mut truncated = vec![0x00, 0x01, 0x00, 0x00, 0x00, 0x09];
    truncated.extend_from_slice(&[0xff; 250]);
    assert!(FontFace::from_bytes(truncated).is_err());
}

#[test]
fn an_element_far_larger_than_the_canvas_costs_only_the_canvas() {
    // Element extents are `u32` and animatable to `u32::MAX`, so an operator
    // can put this on air with a valid template. Filling it must iterate the
    // canvas intersection; iterating the declared extent and discarding the
    // off-canvas pixels one at a time never finishes.
    let bounds = Bounds {
        x: -1_000_000,
        y: -1_000_000,
        width: 4_000_000_000,
        height: 4_000_000_000,
    };
    let scene = template(
        Vec::new(),
        vec![rectangle(1, 0, Color::new(0, 255, 0, 255), bounds)],
        64,
        64,
    )
    .instantiate(title_id(1))
    .unwrap();

    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let output = ReferenceRenderer
            .render(&scene, 0, &AssetCatalog::new())
            .unwrap();
        sender.send(output.frame.pixels().to_vec()).ok();
    });
    let pixels = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("a 64x64 render must be bounded by the canvas, not by the element extent");

    // The canvas is entirely inside the element, so every pixel is filled.
    assert!(
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .all(|pixel| *pixel == [0, 255, 0, 255]),
        "the clipped fill must still cover the whole canvas"
    );
}

#[test]
fn oversized_output_is_refused_before_allocating() {
    let scene = template(Vec::new(), Vec::new(), MAX_OUTPUT_WIDTH + 1, 16)
        .instantiate(title_id(1))
        .unwrap();
    let error = ReferenceRenderer
        .render(&scene, 0, &AssetCatalog::new())
        .unwrap_err();
    assert!(
        matches!(
            error,
            RenderError::OutputTooLarge {
                max_width: MAX_OUTPUT_WIDTH,
                ..
            }
        ),
        "expected an output size cap error, got {error}"
    );
}

#[test]
#[allow(clippy::too_many_lines)] // each refusal case is its own construction
fn text_outline_shadow_and_auto_fit_are_validated() {
    let field = |id, value| FieldDefinition {
        id: field_id(id),
        name: format!("field-{id}"),
        default: value,
        exposed: true,
    };
    let text_element = |id: u128, style: Style| Element {
        id: element_id(id),
        name: "text".into(),
        bounds: Bounds {
            x: 0,
            y: 0,
            width: 100,
            height: 40,
        },
        z_index: 0,
        visible: true,
        style,
        color_field: None,
        kind: ElementKind::Text { field: field_id(1) },
    };
    let base = Style {
        fill: Color::new(255, 255, 255, 255),
        font: Some(FontStyle {
            family: "Sans".into(),
            size_px: 24,
        }),
        ..Style::default()
    };
    let fields = vec![field(1, FieldValue::Text("Hi".into()))];

    let mut style = base.clone();
    style.outline = Some(TextOutline {
        color: Color::BLACK,
        width_px: 0,
    });
    assert_eq!(
        validate_template(
            &template(fields.clone(), vec![text_element(1, style)], 100, 40),
            &AssetCatalog::new()
        )
        .errors,
        vec![ValidationError::TextOutlineWidth {
            element: element_id(1),
            width_px: 0
        }]
    );

    let mut style = base.clone();
    style.outline = Some(TextOutline {
        color: Color::BLACK,
        width_px: MAX_TEXT_OUTLINE_PX + 1,
    });
    assert_eq!(
        validate_template(
            &template(fields.clone(), vec![text_element(1, style)], 100, 40),
            &AssetCatalog::new()
        )
        .errors,
        vec![ValidationError::TextOutlineWidth {
            element: element_id(1),
            width_px: MAX_TEXT_OUTLINE_PX + 1
        }]
    );

    let mut style = base.clone();
    style.shadow = Some(TextShadow {
        color: Color::BLACK,
        offset_x_px: MAX_TEXT_SHADOW_OFFSET_PX + 1,
        offset_y_px: 0,
    });
    assert_eq!(
        validate_template(
            &template(fields.clone(), vec![text_element(1, style)], 100, 40),
            &AssetCatalog::new()
        )
        .errors,
        vec![ValidationError::TextShadowOffset {
            element: element_id(1),
            offset_x_px: MAX_TEXT_SHADOW_OFFSET_PX + 1,
            offset_y_px: 0
        }]
    );

    let mut style = base.clone();
    style.auto_fit = Some(AutoFit { min_size_px: 0 });
    assert_eq!(
        validate_template(
            &template(fields.clone(), vec![text_element(1, style)], 100, 40),
            &AssetCatalog::new()
        )
        .errors,
        vec![ValidationError::AutoFitMinimum {
            element: element_id(1),
            min_size_px: 0,
            maximum: 24
        }]
    );

    let mut style = base.clone();
    style.font = None;
    style.auto_fit = Some(AutoFit { min_size_px: 8 });
    assert_eq!(
        validate_template(
            &template(fields.clone(), vec![text_element(1, style)], 100, 40),
            &AssetCatalog::new()
        )
        .errors,
        vec![
            ValidationError::MissingFontStyle(element_id(1)),
            ValidationError::AutoFitWithoutFont(element_id(1))
        ]
    );
}
