//! Deterministic scope report rendering.

use fm_scopes::{
    MonitorScopeKind, MonitorScopeSelection, SCOPE_PANEL_GAP, SCOPE_PANEL_HEIGHT,
    SCOPE_PANEL_WIDTH, ScopeMonitor, ScopeMonitorConfig, ScopeRenderError, render_scope_report,
};
use fm_video::{ImageFrame, Rgba8};

#[allow(clippy::cast_possible_truncation)] // sample channels stay in 0..=255
fn sample_frame() -> ImageFrame {
    let width = 32_u32;
    let height = 18_u32;
    let pixels = (0..width * height)
        .map(|index| {
            let x = index % width;
            let y = index / width;
            Rgba8::new((x * 8) as u8, (y * 14) as u8, ((x + y) * 5) as u8, 255)
        })
        .collect::<Vec<_>>();
    let bytes = pixels
        .into_iter()
        .flat_map(Rgba8::to_bytes)
        .collect::<Vec<_>>();
    ImageFrame::new(width, height, (width * 4) as usize, bytes).unwrap()
}

fn report_for(kind: Option<MonitorScopeKind>) -> fm_scopes::ScopeMonitorReport {
    let mut selection = MonitorScopeSelection::none();
    if let Some(kind) = kind {
        assert!(selection.insert(kind));
    }
    let monitor = ScopeMonitor::new(ScopeMonitorConfig {
        scopes: selection,
        ..ScopeMonitorConfig::default()
    })
    .unwrap();
    monitor.analyse(0, &sample_frame()).unwrap()
}

#[test]
fn all_selected_scopes_render_in_a_deterministic_two_column_sheet() {
    let report = ScopeMonitor::new(ScopeMonitorConfig::default())
        .unwrap()
        .analyse(0, &sample_frame())
        .unwrap();
    let image = render_scope_report(&report).unwrap();
    assert_eq!(image.width(), SCOPE_PANEL_WIDTH * 2 + SCOPE_PANEL_GAP);
    assert_eq!(image.height(), SCOPE_PANEL_HEIGHT * 2 + SCOPE_PANEL_GAP);
    let again = render_scope_report(&report).unwrap();
    assert_eq!(image, again, "the same report renders identical pixels");
    // The gap between panels is the dark canvas background, not a panel trace.
    let gap = image.pixel(SCOPE_PANEL_WIDTH, 0).unwrap();
    assert_eq!(gap, Rgba8::new(6, 6, 10, 255));
}

#[test]
fn every_selected_scope_draws_its_own_trace_colors() {
    // Waveform: green-dominant luma trace.
    let waveform = render_scope_report(&report_for(Some(MonitorScopeKind::Waveform))).unwrap();
    assert_eq!(waveform.width(), SCOPE_PANEL_WIDTH);
    assert_eq!(waveform.height(), SCOPE_PANEL_HEIGHT);
    let mut green = 0_usize;
    for y in 1..SCOPE_PANEL_HEIGHT - 1 {
        for x in 1..SCOPE_PANEL_WIDTH - 1 {
            let pixel = waveform.pixel(x, y).unwrap();
            if pixel.g > pixel.r && pixel.g > pixel.b && pixel.g > 0 {
                green += 1;
            }
        }
    }
    assert!(green > 100, "waveform trace pixels: {green}");

    // Parade: red, green, and blue sections all draw their own channel.
    let parade = render_scope_report(&report_for(Some(MonitorScopeKind::Parade))).unwrap();
    let (mut red, mut green, mut blue) = (0_usize, 0_usize, 0_usize);
    for y in 1..SCOPE_PANEL_HEIGHT - 1 {
        for x in 1..SCOPE_PANEL_WIDTH - 1 {
            let pixel = parade.pixel(x, y).unwrap();
            if pixel.r > pixel.g && pixel.r > pixel.b && pixel.r > 0 {
                red += 1;
            } else if pixel.g > pixel.r && pixel.g > pixel.b && pixel.g > 0 {
                green += 1;
            } else if pixel.b > pixel.r && pixel.b > pixel.g && pixel.b > 0 {
                blue += 1;
            }
        }
    }
    assert!(red > 0 && green > 0 && blue > 0, "{red} {green} {blue}");

    // Vectorscope: cyan (U/V) occupancy trace and a centre tick.
    let vector = render_scope_report(&report_for(Some(MonitorScopeKind::Vectorscope))).unwrap();
    let mut cyan = 0_usize;
    for y in 1..SCOPE_PANEL_HEIGHT - 1 {
        for x in 1..SCOPE_PANEL_WIDTH - 1 {
            let pixel = vector.pixel(x, y).unwrap();
            if pixel.b == pixel.g && pixel.b > pixel.r && pixel.b > 0 {
                cyan += 1;
            }
        }
    }
    assert!(cyan > 0, "vectorscope trace pixels: {cyan}");

    // Histogram: the four channel sections draw white and RGB bars.
    let histogram = render_scope_report(&report_for(Some(MonitorScopeKind::Histogram))).unwrap();
    let (mut white, mut red, mut green, mut blue) = (0_usize, 0_usize, 0_usize, 0_usize);
    for y in 1..SCOPE_PANEL_HEIGHT - 1 {
        for x in 1..SCOPE_PANEL_WIDTH - 1 {
            let pixel = histogram.pixel(x, y).unwrap();
            if pixel == Rgba8::new(225, 225, 225, 255) {
                white += 1;
            } else if pixel == Rgba8::new(255, 90, 90, 255) {
                red += 1;
            } else if pixel == Rgba8::new(90, 255, 130, 255) {
                green += 1;
            } else if pixel == Rgba8::new(110, 160, 255, 255) {
                blue += 1;
            }
        }
    }
    assert!(
        white > 0 && red > 0 && green > 0 && blue > 0,
        "{white} {red} {green} {blue}"
    );
}

#[test]
fn a_report_without_selected_scopes_is_refused() {
    let report = report_for(None);
    assert_eq!(
        render_scope_report(&report),
        Err(ScopeRenderError::NoScopes)
    );
    assert_eq!(
        ScopeRenderError::NoScopes.to_string(),
        "scope report has no selected scopes"
    );
}

#[test]
fn two_scopes_share_a_row_and_three_wrap_to_a_second_row() {
    let mut selection = MonitorScopeSelection::none();
    assert!(selection.insert(MonitorScopeKind::Waveform));
    assert!(selection.insert(MonitorScopeKind::Histogram));
    let report = ScopeMonitor::new(ScopeMonitorConfig {
        scopes: selection,
        ..ScopeMonitorConfig::default()
    })
    .unwrap()
    .analyse(0, &sample_frame())
    .unwrap();
    let image = render_scope_report(&report).unwrap();
    assert_eq!(image.width(), SCOPE_PANEL_WIDTH * 2 + SCOPE_PANEL_GAP);
    assert_eq!(image.height(), SCOPE_PANEL_HEIGHT);
}
