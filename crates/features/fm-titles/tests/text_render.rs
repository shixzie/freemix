//! Font rasterization tests.
//!
//! These need a real font file. They look for `FM_TITLES_FONT`, then well
//! known system font paths, then scan the system font roots. When nothing is
//! found they skip, unless `FM_REQUIRE_FONT=1` makes absence a failure.

use fm_titles::{
    Alignment, AssetCatalog, AutoFit, Bounds, Color, Degradation, DegradedElement, Element,
    ElementId, ElementKind, FieldDefinition, FieldId, FieldValue, FontStyle, HorizontalAlignment,
    MAX_GLYPHS_PER_ELEMENT, ReferenceRenderer, Style, TemplateId, TextOutline, TextShadow,
    TickerDirection, TickerSpec, TitleId, TitleTemplate, VerticalAlignment,
};
use std::fs;
use std::num::NonZeroU128;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const FAMILY: &str = "test-face";

const DIRECT_FONTS: &[&str] = &[
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
    "/System/Library/Fonts/Supplemental/Arial.ttf",
    "C:\\Windows\\Fonts\\arial.ttf",
];

const FONT_ROOTS: &[&str] = &[
    "/usr/share/fonts",
    "/usr/local/share/fonts",
    "/Library/Fonts",
    "/System/Library/Fonts",
    "C:\\Windows\\Fonts",
];

fn font_bytes() -> Option<Vec<u8>> {
    if let Some(bytes) = discover_font() {
        return Some(bytes);
    }
    assert!(
        std::env::var("FM_REQUIRE_FONT").as_deref() != Ok("1"),
        "FM_REQUIRE_FONT=1 but no usable font file was found"
    );
    eprintln!("skipping title text rendering: no font file available");
    None
}

fn discover_font() -> Option<Vec<u8>> {
    if let Ok(path) = std::env::var("FM_TITLES_FONT") {
        return fs::read(path).ok();
    }
    for path in DIRECT_FONTS {
        if let Ok(bytes) = fs::read(path) {
            return Some(bytes);
        }
    }
    FONT_ROOTS
        .iter()
        .find_map(|root| scan_for_font(Path::new(root), 0))
}

fn scan_for_font(directory: &Path, depth: u32) -> Option<Vec<u8>> {
    if depth > 4 {
        return None;
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(directory)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    entries.sort();
    for path in entries.iter().filter(|path| path.is_file()) {
        let usable = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("ttf") || extension.eq_ignore_ascii_case("otf")
            });
        if usable && let Ok(bytes) = fs::read(path) {
            return Some(bytes);
        }
    }
    entries
        .iter()
        .filter(|path| path.is_dir())
        .find_map(|path| scan_for_font(path, depth + 1))
}

fn catalog() -> Option<AssetCatalog> {
    let bytes = font_bytes()?;
    Some(
        AssetCatalog::new()
            .with_font_bytes(FAMILY, bytes)
            .expect("system font parses"),
    )
}

fn field_id(value: u128) -> FieldId {
    FieldId::new(NonZeroU128::new(value).unwrap())
}

fn text_style(size_px: u32, fill: Color, alignment: Alignment) -> Style {
    Style {
        fill,
        background: None,
        opacity: 255,
        font: Some(FontStyle {
            family: FAMILY.into(),
            size_px,
        }),
        alignment,
        ..Style::default()
    }
}

fn text_element(bounds: Bounds, style: Style) -> Element {
    Element {
        id: ElementId::new(NonZeroU128::new(1).unwrap()),
        name: "text".into(),
        bounds,
        z_index: 0,
        visible: true,
        style,
        color_field: None,
        kind: ElementKind::Text { field: field_id(1) },
    }
}

fn scene_of(text: &str, width: u32, height: u32, element: Element) -> TitleTemplate {
    TitleTemplate {
        id: TemplateId::new(NonZeroU128::new(1).unwrap()),
        name: "text template".into(),
        width,
        height,
        background: Color::TRANSPARENT,
        fields: vec![FieldDefinition {
            id: field_id(1),
            name: "message".into(),
            default: FieldValue::Text(text.into()),
            exposed: true,
        }],
        elements: vec![element],
        animation: fm_titles::TitleAnimation::default(),
    }
}

/// Bounding box of every pixel with non-zero alpha, as `(min_x, min_y, max_x, max_y)`.
fn ink_bounds(pixels: &[u8], width: u32) -> Option<(u32, u32, u32, u32)> {
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for (index, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if pixel[3] == 0 {
            continue;
        }
        let index = u32::try_from(index).unwrap();
        let (x, y) = (index % width, index / width);
        bounds = Some(match bounds {
            None => (x, y, x, y),
            Some((min_x, min_y, max_x, max_y)) => {
                (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y))
            }
        });
    }
    bounds
}

#[test]
fn identical_input_renders_byte_identical_output() {
    let Some(assets) = catalog() else { return };
    let bounds = Bounds {
        x: 4,
        y: 4,
        width: 120,
        height: 56,
    };
    let mut template = scene_of(
        "Live production\ntitle text",
        128,
        64,
        text_element(
            bounds,
            text_style(
                18,
                Color::new(240, 230, 210, 255),
                Alignment {
                    horizontal: HorizontalAlignment::Center,
                    vertical: VerticalAlignment::Center,
                },
            ),
        ),
    );
    let mut ticker = text_element(
        Bounds { y: 44, ..bounds },
        text_style(12, Color::new(0, 180, 255, 255), Alignment::default()),
    );
    ticker.id = ElementId::new(NonZeroU128::new(2).unwrap());
    ticker.z_index = 1;
    ticker.kind = ElementKind::Ticker(TickerSpec {
        field: field_id(1),
        direction: TickerDirection::Left,
        pixels_per_second: 40,
        gap_px: 8,
        starts_at_ms: 0,
    });
    template.elements.push(ticker);

    let scene = template
        .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
        .expect("valid template");
    let first = ReferenceRenderer.render(&scene, 1_234, &assets).unwrap();
    let second = ReferenceRenderer.render(&scene, 1_234, &assets).unwrap();
    // A separately instantiated scene must also rasterize identically: no
    // cached or accumulated state may leak between renders.
    let reinstantiated = template
        .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
        .expect("valid template");
    let third = ReferenceRenderer
        .render(&reinstantiated, 1_234, &assets)
        .unwrap();

    assert_eq!(first.frame.pixels(), second.frame.pixels());
    assert_eq!(first.frame.pixels(), third.frame.pixels());
    assert!(
        first.frame.pixels().iter().any(|channel| *channel != 0),
        "expected rasterized ink"
    );
    assert_eq!(first.report.missing_fonts, Vec::new());
}

#[test]
fn glyph_coverage_is_premultiplied_over_a_transparent_background() {
    let Some(assets) = catalog() else { return };
    let template = scene_of(
        "Ag",
        64,
        48,
        text_element(
            Bounds {
                x: 0,
                y: 0,
                width: 64,
                height: 48,
            },
            text_style(
                32,
                Color::new(255, 0, 0, 255),
                Alignment {
                    horizontal: HorizontalAlignment::Center,
                    vertical: VerticalAlignment::Center,
                },
            ),
        ),
    );
    let scene = template
        .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
        .expect("valid template");
    let output = ReferenceRenderer.render(&scene, 0, &assets).unwrap();

    let mut partial = 0_u32;
    let mut opaque = 0_u32;
    for pixel in output.frame.pixels().as_chunks::<4>().0 {
        let (red, green, blue, alpha) = (pixel[0], pixel[1], pixel[2], pixel[3]);
        // Pure red at full opacity: premultiplication must scale the colour by
        // coverage exactly as it scales alpha, and must not leave colour in
        // fully transparent pixels.
        assert_eq!(
            red, alpha,
            "red channel must equal alpha for premultiplied opaque red"
        );
        assert_eq!(
            (green, blue),
            (0, 0),
            "no colour bleed into unused channels"
        );
        match alpha {
            0 => {}
            u8::MAX => opaque += 1,
            _ => partial += 1,
        }
    }
    assert!(partial > 0, "expected anti-aliased edge coverage");
    assert!(opaque > 0, "expected fully covered interior pixels");
}

#[test]
fn text_wraps_inside_and_is_clipped_to_the_element_box() {
    let Some(assets) = catalog() else { return };
    let message = "AAAA AAAA AAAA AAAA AAAA AAAA";
    let box_bounds = Bounds {
        x: 20,
        y: 10,
        width: 120,
        height: 40,
    };
    let narrow = scene_of(
        message,
        400,
        120,
        text_element(
            box_bounds,
            text_style(20, Color::new(255, 255, 255, 255), Alignment::default()),
        ),
    )
    .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
    .expect("valid template");
    let wide = scene_of(
        message,
        400,
        120,
        text_element(
            Bounds {
                x: 0,
                y: 10,
                width: 400,
                height: 40,
            },
            text_style(20, Color::new(255, 255, 255, 255), Alignment::default()),
        ),
    )
    .instantiate(TitleId::new(NonZeroU128::new(2).unwrap()))
    .expect("valid template");

    let narrow = ReferenceRenderer.render(&narrow, 0, &assets).unwrap();
    let wide = ReferenceRenderer.render(&wide, 0, &assets).unwrap();
    let (min_x, min_y, max_x, max_y) =
        ink_bounds(narrow.frame.pixels(), 400).expect("expected rasterized ink");
    let (_, _, wide_max_x, wide_max_y) =
        ink_bounds(wide.frame.pixels(), 400).expect("expected ink");

    // Every inked pixel stays inside the element box: overflow is clipped, and
    // wrapping never lets a line escape the box width.
    assert!(min_x >= box_bounds.x.try_into().unwrap(), "ink left of box");
    assert!(min_y >= box_bounds.y.try_into().unwrap(), "ink above box");
    assert!(max_x < 20 + box_bounds.width, "ink right of box");
    assert!(max_y < 10 + box_bounds.height, "ink below box");
    // The same text fits on one line in the wide box, so it must be wider than
    // the narrow box: the narrow render really is wrapping, and its extra
    // lines push ink further down.
    assert!(
        wide_max_x > box_bounds.width,
        "the sample text should not fit the narrow box on one line"
    );
    assert!(
        max_y > wide_max_y,
        "narrow box should wrap onto more lines: {max_y} vs {wide_max_y}"
    );
}

/// Renders `message` into a 400x120 frame through a 120x40 box at 20 px, and
/// returns the raw pixels. The box is narrow enough that a mis-placed line
/// leaves the frame entirely.
fn render_in_narrow_box(assets: &AssetCatalog, message: &str) -> Vec<u8> {
    let scene = scene_of(
        message,
        400,
        120,
        text_element(
            Bounds {
                x: 20,
                y: 10,
                width: 120,
                height: 40,
            },
            text_style(20, Color::new(255, 255, 255, 255), Alignment::default()),
        ),
    )
    .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
    .expect("valid template");
    ReferenceRenderer
        .render(&scene, 0, assets)
        .expect("frame renders")
        .frame
        .pixels()
        .to_vec()
}

#[test]
fn leading_whitespace_never_hides_text_and_a_tab_is_one_space() {
    let Some(assets) = catalog() else { return };
    // An operator pasting "    John Smith" out of a spreadsheet: leading
    // whitespace used to advance the pen without committing a glyph, so the
    // wrap test was skipped, the word was laid out past the box, and every
    // pixel of it was clipped. `render` returned Ok with an empty report and
    // the name never appeared on air.
    let plain = render_in_narrow_box(&assets, "WWWW");
    assert!(
        ink_bounds(&plain, 400).is_some(),
        "the sample word must ink at all"
    );
    for indent in [4, 20, 40] {
        let indented = render_in_narrow_box(&assets, &format!("{}WWWW", " ".repeat(indent)));
        assert_eq!(
            indented, plain,
            "{indent} leading spaces must be dropped, not indent the line off the box"
        );
    }

    // Interior whitespace still separates words, and a tab is exactly one
    // space rather than a control character that vanishes.
    let tabbed = render_in_narrow_box(&assets, "W\tW");
    assert_eq!(
        tabbed,
        render_in_narrow_box(&assets, "W W"),
        "a tab must lay out as one space"
    );
    assert_ne!(
        tabbed,
        render_in_narrow_box(&assets, "WW"),
        "a tab must not be dropped, joining the words on either side"
    );
}

#[test]
fn whitespace_only_input_is_bounded_by_the_element_cap() {
    let Some(assets) = catalog() else { return };
    // Newlines and spaces used to be laid out before the cap was charged: each
    // newline pushed a line into an uncapped Vec and each space walked the pen,
    // so this input allocated hundreds of megabytes and took seconds inside a
    // 16 ms frame budget, then returned Ok.
    let mut message = "\n".repeat(2_000_000);
    message.push_str(&" ".repeat(2_000_000));
    message.push_str("END");
    let scene = scene_of(
        &message,
        64,
        64,
        text_element(
            Bounds {
                x: 0,
                y: 0,
                width: 64,
                height: 64,
            },
            text_style(8, Color::new(255, 255, 255, 255), Alignment::default()),
        ),
    )
    .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
    .expect("valid template");

    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let output = ReferenceRenderer
            .render(&scene, 0, &assets)
            .expect("frame renders");
        sender.send(output.report.degraded).ok();
    });
    let degraded = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("layout must be bounded by the cap, not by the length of the input");

    assert_eq!(
        degraded,
        vec![DegradedElement {
            element: ElementId::new(NonZeroU128::new(1).unwrap()),
            reason: Degradation::TextTruncated {
                maximum: MAX_GLYPHS_PER_ELEMENT
            },
        }],
        "whitespace must be charged against the cap and reported"
    );
}

#[test]
fn text_over_the_element_cap_degrades_one_element_not_the_frame() {
    let Some(assets) = catalog() else { return };
    let bounds = Bounds {
        x: 0,
        y: 0,
        width: 64,
        height: 64,
    };
    let message = "A".repeat(MAX_GLYPHS_PER_ELEMENT + 1);
    let scene = scene_of(
        &message,
        64,
        64,
        text_element(
            bounds,
            text_style(8, Color::new(255, 255, 255, 255), Alignment::default()),
        ),
    )
    .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
    .expect("valid template");

    // One over-long field used to fail the whole render: the frame that was
    // supposed to go to air did not exist at all.
    let output = ReferenceRenderer
        .render(&scene, 0, &assets)
        .expect("an over-long field must not take the frame off air");
    assert!(
        ink_bounds(output.frame.pixels(), 64).is_some(),
        "the element must still draw the text that fit"
    );
    assert_eq!(
        output.report.degraded,
        vec![DegradedElement {
            element: ElementId::new(NonZeroU128::new(1).unwrap()),
            reason: Degradation::TextTruncated {
                maximum: MAX_GLYPHS_PER_ELEMENT
            },
        }],
        "the truncation must be reported, not silent"
    );

    // One character fewer is exactly at the cap and is not degraded, so the
    // cap is exact rather than a symptom of the text being large.
    let scene = scene_of(
        &message[..MAX_GLYPHS_PER_ELEMENT],
        64,
        64,
        text_element(
            bounds,
            text_style(8, Color::new(255, 255, 255, 255), Alignment::default()),
        ),
    )
    .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
    .expect("valid template");
    assert_eq!(
        ReferenceRenderer
            .render(&scene, 0, &assets)
            .expect("frame renders")
            .report
            .degraded,
        Vec::new()
    );
}

fn render_text_style(
    assets: &AssetCatalog,
    text: &str,
    canvas: (u32, u32),
    bounds: Bounds,
    style: Style,
) -> (Vec<u8>, fm_titles::RenderReport) {
    let scene = scene_of(text, canvas.0, canvas.1, text_element(bounds, style))
        .instantiate(TitleId::new(NonZeroU128::new(1).unwrap()))
        .expect("valid template");
    let output = ReferenceRenderer
        .render(&scene, 0, assets)
        .expect("frame renders");
    (output.frame.pixels().to_vec(), output.report)
}

fn color_bounds(pixels: &[u8], width: u32, color: [u8; 4]) -> Option<(u32, u32, u32, u32)> {
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for (index, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if *pixel != color {
            continue;
        }
        let index = u32::try_from(index).unwrap();
        let (x, y) = (index % width, index / width);
        bounds = Some(match bounds {
            None => (x, y, x, y),
            Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x), y1.max(y)),
        });
    }
    bounds
}

#[test]
fn text_outline_dilates_ink_and_shadow_offsets_it() {
    let Some(assets) = catalog() else { return };
    let bounds = Bounds {
        x: 20,
        y: 20,
        width: 140,
        height: 90,
    };
    let white = [255, 255, 255, 255];
    let red = [255, 0, 0, 255];
    let blue = [0, 0, 255, 255];
    let base_style = text_style(
        40,
        Color::new(255, 255, 255, 255),
        Alignment {
            horizontal: HorizontalAlignment::Center,
            vertical: VerticalAlignment::Center,
        },
    );
    let (base, base_report) =
        render_text_style(&assets, "H", (180, 130), bounds, base_style.clone());
    assert_eq!(base_report.degraded, Vec::new());
    let base_ink = ink_bounds(&base, 180).expect("baseline glyph has ink");
    assert!(color_bounds(&base, 180, white).is_some());
    assert!(color_bounds(&base, 180, red).is_none());
    assert!(color_bounds(&base, 180, blue).is_none());

    let mut outline_style = base_style.clone();
    outline_style.outline = Some(TextOutline {
        color: Color::new(255, 0, 0, 255),
        width_px: 2,
    });
    let (outlined, outlined_report) =
        render_text_style(&assets, "H", (180, 130), bounds, outline_style);
    assert_eq!(outlined_report.degraded, Vec::new());
    assert_eq!(
        ink_bounds(&outlined, 180),
        Some((
            base_ink.0 - 2,
            base_ink.1 - 2,
            base_ink.2 + 2,
            base_ink.3 + 2
        ))
    );
    assert!(color_bounds(&outlined, 180, red).is_some());
    assert!(color_bounds(&outlined, 180, white).is_some());

    let mut shadow_style = base_style.clone();
    shadow_style.shadow = Some(TextShadow {
        color: Color::new(0, 0, 255, 255),
        offset_x_px: 4,
        offset_y_px: 3,
    });
    let (shadowed, _) = render_text_style(&assets, "H", (180, 130), bounds, shadow_style);
    assert_eq!(
        ink_bounds(&shadowed, 180),
        Some((base_ink.0, base_ink.1, base_ink.2 + 4, base_ink.3 + 3))
    );
    assert!(color_bounds(&shadowed, 180, blue).is_some());
    assert!(color_bounds(&shadowed, 180, white).is_some());

    let mut both_style = base_style;
    both_style.outline = Some(TextOutline {
        color: Color::new(255, 0, 0, 255),
        width_px: 2,
    });
    both_style.shadow = Some(TextShadow {
        color: Color::new(0, 0, 255, 255),
        offset_x_px: 4,
        offset_y_px: 3,
    });
    let (both, both_report) = render_text_style(&assets, "H", (180, 130), bounds, both_style);
    assert_eq!(both_report.degraded, Vec::new());
    let blue_ink = color_bounds(&both, 180, blue).expect("shadow composites");
    let red_ink = color_bounds(&both, 180, red).expect("outline composites");
    assert!(blue_ink.3 >= red_ink.3);
    assert!(blue_ink.2 >= red_ink.2);
    assert!(ink_bounds(&both, 180).unwrap().2 >= base_ink.2 + 4);
    assert!(color_bounds(&both, 180, white).is_some());
}

#[test]
fn text_auto_fit_shrinks_to_the_largest_fitting_size_and_reports_its_floor() {
    let Some(assets) = catalog() else { return };
    let bounds = Bounds {
        x: 0,
        y: 0,
        width: 120,
        height: 24,
    };
    let base = text_style(40, Color::new(255, 255, 255, 255), Alignment::default());
    let mut fitted_style = base.clone();
    fitted_style.auto_fit = Some(AutoFit { min_size_px: 8 });
    let (fitted, fitted_report) =
        render_text_style(&assets, "MMMM MMMM MMMM", (120, 24), bounds, fitted_style);
    assert_eq!(fitted_report.degraded, Vec::new());
    let matched = (8..40).find(|size| {
        let style = text_style(*size, Color::new(255, 255, 255, 255), Alignment::default());
        render_text_style(&assets, "MMMM MMMM MMMM", (120, 24), bounds, style).0 == fitted
    });
    assert!(
        matched.is_some(),
        "auto-fit output must equal an explicit smaller font size"
    );
    let full = render_text_style(&assets, "MMMM MMMM MMMM", (120, 24), bounds, base).0;
    assert_ne!(fitted, full);

    let mut floor_style = text_style(20, Color::new(255, 255, 255, 255), Alignment::default());
    floor_style.auto_fit = Some(AutoFit { min_size_px: 8 });
    let (_, floor_report) = render_text_style(
        &assets,
        "A\nA\nA\nA\nA\nA\nA\nA\nA\nA",
        (120, 24),
        Bounds {
            x: 0,
            y: 0,
            width: 120,
            height: 12,
        },
        floor_style,
    );
    assert_eq!(
        floor_report.degraded,
        vec![DegradedElement {
            element: ElementId::new(NonZeroU128::new(1).unwrap()),
            reason: Degradation::AutoFitFloor { minimum_px: 8 },
        }]
    );
}
