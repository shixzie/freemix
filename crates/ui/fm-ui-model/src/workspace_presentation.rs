//! Toolkit-free workspace geometry, tab fitting and dock-drop helpers.
//!
//! The dock layout model owns every dockable panel and node; these helpers
//! turn it into split extents, drop zones and fitted tab widths, and fit
//! monitor wells into tiles. Shells only map their own rectangle/vector
//! types to these scalar values and draw the result.

use crate::dock::{DropZone, PanelId};
use crate::i18n::{Locale, Msg};
use crate::monitor_presentation::{
    DEFAULT_CANVAS, MONITOR_HEADER_HEIGHT, MONITOR_METER_HEIGHT, monitor_video_height,
};

/// Height of a tile's tab bar.
pub const TAB_BAR_HEIGHT: f32 = 26.0;
/// Width of the gap between tiles, which is also the splitter handle.
pub const GAP: f32 = 8.0;

/// What a drag in the workspace carries.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DragSource {
    /// One panel, dragged by its tab.
    Tab(PanelId),
    /// The whole tab group holding this panel, dragged by its grip.
    Group(PanelId),
}

/// The menu name of a docked tab group: its panels' titles.
#[must_use]
pub fn group_title(locale: Locale, panels: &[PanelId]) -> String {
    panels
        .iter()
        .map(|panel| locale.text(panel.title()))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// The localized title of a drop zone.
#[must_use]
pub const fn zone_title(zone: DropZone) -> Msg {
    match zone {
        DropZone::Center => Msg::DockZoneCenter,
        DropZone::Left => Msg::DockZoneLeft,
        DropZone::Right => Msg::DockZoneRight,
        DropZone::Top => Msg::DockZoneTop,
        DropZone::Bottom => Msg::DockZoneBottom,
    }
}

/// Whether dropping `source` at `zone` of a tile with `tile_panels` would
/// change nothing: a group onto itself, or a lone tab onto its own tile or
/// a tab into its own group.
#[must_use]
pub fn drop_is_noop(source: DragSource, tile_panels: &[PanelId], zone: DropZone) -> bool {
    match source {
        DragSource::Tab(panel) => {
            tile_panels.contains(&panel) && (tile_panels.len() == 1 || zone == DropZone::Center)
        }
        DragSource::Group(panel) => tile_panels.contains(&panel),
    }
}

/// The first child's extent of a split `extent` long: its ratio, kept
/// within both children's minimums when they fit, else shared in
/// proportion to them.
#[must_use]
pub fn first_extent(extent: f32, ratio: u16, min_first: f32, min_second: f32) -> f32 {
    let available = (extent - GAP).max(0.0);
    if min_first + min_second <= available {
        (available * f32::from(ratio) / 1_000.0)
            .clamp(min_first, available - min_second)
            .round()
    } else if min_first + min_second > 0.0 {
        (available * min_first / (min_first + min_second)).round()
    } else {
        (available / 2.0).round()
    }
}

/// Where a tab dropped at `(x, y)` over a rect at `(left, top)` of
/// `(width, height)` lands: the middle (or the tab bar) tabs it in, else
/// the nearest edge splits beside it.
#[must_use]
pub fn drop_zone(left: f32, top: f32, width: f32, height: f32, x: f32, y: f32) -> DropZone {
    if y < top + TAB_BAR_HEIGHT {
        return DropZone::Center;
    }
    let u = (x - left) / width.max(1.0);
    let v = (y - top) / height.max(1.0);
    if (0.3..=0.7).contains(&u) && (0.3..=0.7).contains(&v) {
        return DropZone::Center;
    }
    let edges = [
        (u, DropZone::Left),
        (1.0 - u, DropZone::Right),
        (v, DropZone::Top),
        (1.0 - v, DropZone::Bottom),
    ];
    edges
        .into_iter()
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(DropZone::Center, |(_, zone)| zone)
}

/// The width and video height of a monitor well fitted inside a body
/// `(width, height)` (header included): the canvas shape is kept, so a
/// 16:9 canvas shows 16:9 whatever the tile's shape, letterboxed in spare
/// room.
#[must_use]
pub fn monitor_fit(width: f32, height: f32, canvas: (u16, u16)) -> (f32, f32) {
    let (canvas_width, canvas_height) = if canvas.0 == 0 || canvas.1 == 0 {
        DEFAULT_CANVAS
    } else {
        canvas
    };
    let aspect = f32::from(canvas_width) / f32::from(canvas_height);
    let video_budget = (height - MONITOR_HEADER_HEIGHT).max(40.0);
    let width = width.min(video_budget * aspect).floor().max(80.0);
    (width, monitor_video_height(width, canvas, video_budget))
}

/// Where a monitor well `(well_width, video_height)` sits in a body
/// `(width, height)`: its left and top offsets, centring it both ways.
#[must_use]
pub fn monitor_offset(width: f32, height: f32, well_width: f32, video_height: f32) -> (f32, f32) {
    let full_height = video_height + MONITOR_HEADER_HEIGHT;
    (
        ((width - well_width) / 2.0).max(0.0).floor(),
        ((height - full_height) / 2.0).max(0.0).floor(),
    )
}

/// Whether a monitor body `height` has room under a well `video_height`
/// tall for the level strip, with some band left over.
#[must_use]
pub fn monitor_meters_fit(height: f32, video_height: f32) -> bool {
    height - MONITOR_HEADER_HEIGHT - video_height >= MONITOR_METER_HEIGHT + 24.0
}

/// The tabs a group's tab bar shows: each tab's width, or `None` for a tab
/// with no room (listed under More tabs).
#[derive(Clone, Debug, PartialEq)]
pub struct TabFit {
    pub widths: Vec<Option<f32>>,
    /// Whether some tab has no room, so the More tabs key shows.
    pub overflow: bool,
}

/// Fits tabs of `natural` widths into `room`: every tab at its natural
/// width when they all fit; otherwise the active tab and, in order, as
/// many others as fit whole beside it and a `more`-wide More tabs key.
/// A label is never cut to a few letters; only an active tab wider than
/// the whole room is narrowed.
#[must_use]
pub fn fit_tabs(natural: &[f32], active: usize, room: f32, more: f32) -> TabFit {
    const TAB_GAP: f32 = 2.0;
    let total: f32 = natural.iter().map(|width| width + TAB_GAP).sum();
    if total <= room {
        return TabFit {
            widths: natural.iter().copied().map(Some).collect(),
            overflow: false,
        };
    }
    let room = (room - more - TAB_GAP).max(0.0);
    let mut widths = vec![None; natural.len()];
    let Some(active_width) = natural.get(active) else {
        return TabFit {
            widths,
            overflow: !natural.is_empty(),
        };
    };
    let active_width = active_width.min(room).max(24.0);
    widths[active] = Some(active_width);
    let mut left = room - active_width - TAB_GAP;
    for (index, width) in natural.iter().enumerate() {
        if index != active && width + TAB_GAP <= left {
            widths[index] = Some(*width);
            left -= width + TAB_GAP;
        }
    }
    TabFit {
        widths,
        overflow: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_extents_drop_zones_and_noop_drops_follow_layout() {
        assert!((first_extent(1_008.0, 500, 100.0, 100.0) - 500.0).abs() < 0.5);
        assert!((first_extent(1_008.0, 950, 100.0, 300.0) - 700.0).abs() < 0.5);
        assert!((first_extent(308.0, 500, 100.0, 300.0) - 75.0).abs() < 0.5);
        assert!((first_extent(4.0, 500, 0.0, 0.0)).abs() < 0.5);

        let (left, top, width, height) = (0.0, 0.0, 400.0, 300.0);
        assert_eq!(
            drop_zone(left, top, width, height, 200.0, 10.0),
            DropZone::Center
        );
        assert_eq!(
            drop_zone(left, top, width, height, 200.0, 150.0),
            DropZone::Center
        );
        assert_eq!(
            drop_zone(left, top, width, height, 20.0, 150.0),
            DropZone::Left
        );
        assert_eq!(
            drop_zone(left, top, width, height, 390.0, 160.0),
            DropZone::Right
        );
        assert_eq!(
            drop_zone(left, top, width, height, 200.0, 50.0),
            DropZone::Top
        );
        assert_eq!(
            drop_zone(left, top, width, height, 180.0, 290.0),
            DropZone::Bottom
        );

        let tiles = [PanelId::Preview, PanelId::Program];
        assert!(drop_is_noop(
            DragSource::Group(PanelId::Preview),
            &tiles,
            DropZone::Left
        ));
        assert!(!drop_is_noop(
            DragSource::Tab(PanelId::Preview),
            &tiles,
            DropZone::Left
        ));
        assert!(drop_is_noop(
            DragSource::Tab(PanelId::Preview),
            &tiles,
            DropZone::Center
        ));
    }

    #[test]
    fn monitors_keep_their_canvas_shape_and_center_in_any_tile() {
        let (width, video) = monitor_fit(900.0, 300.0, (1_920, 1_080));
        assert!((width / video - 16.0 / 9.0).abs() < 0.02, "{width}x{video}");
        assert!(video + MONITOR_HEADER_HEIGHT <= 300.5);
        let (width, video) = monitor_fit(320.0, 700.0, (1_920, 1_080));
        assert!((width - 320.0).abs() < 0.5);
        assert!((width / video - 16.0 / 9.0).abs() < 0.02, "{width}x{video}");
        let (width, video) = monitor_fit(900.0, 400.0, (1_440, 1_080));
        assert!((width / video - 4.0 / 3.0).abs() < 0.02, "{width}x{video}");

        let (width, video) = monitor_fit(540.0, 430.0, (1_920, 1_080));
        let (left, top) = monitor_offset(540.0, 430.0, width, video);
        assert!(left.abs() < 0.5, "{left}");
        let bottom = 430.0 - top - MONITOR_HEADER_HEIGHT - video;
        assert!((top - bottom).abs() <= 1.0, "{top} vs {bottom}");
        assert!(top > 20.0);

        let (width, video) = monitor_fit(900.0, 300.0, (1_920, 1_080));
        let (left, top) = monitor_offset(900.0, 300.0, width, video);
        assert!(top.abs() <= 1.0);
        assert!((left - (900.0 - width) / 2.0).abs() <= 1.0);
        assert!(monitor_meters_fit(440.0, 293.0));
        assert!(!monitor_meters_fit(250.0, 188.0));
    }

    #[test]
    fn tabs_fit_whole_or_fold_under_more_and_group_titles_are_localized() {
        let fit = fit_tabs(&[80.0, 80.0, 60.0], 0, 400.0, 24.0);
        assert_eq!(fit.widths, vec![Some(80.0), Some(80.0), Some(60.0)]);
        assert!(!fit.overflow);
        let fit = fit_tabs(&[90.0, 90.0, 70.0, 80.0, 70.0, 60.0], 5, 300.0, 24.0);
        assert!(fit.overflow);
        assert_eq!(fit.widths[5], Some(60.0));
        assert_eq!(fit.widths[0], Some(90.0));
        assert_eq!(fit.widths[1], Some(90.0));
        assert!(fit.widths[2..5].iter().all(Option::is_none), "{fit:?}");
        let shown: f32 = fit.widths.iter().flatten().map(|width| width + 2.0).sum();
        assert!(shown + 24.0 <= 300.0, "{fit:?}");
        let fit = fit_tabs(&[400.0, 50.0], 0, 200.0, 24.0);
        assert_eq!(fit.widths[1], None);
        assert!(fit.widths[0].unwrap() <= 200.0 - 24.0);

        assert_eq!(
            group_title(Locale::ENGLISH, &[PanelId::Preview, PanelId::Program]),
            "Preview · Program"
        );
        assert_eq!(zone_title(DropZone::Left), Msg::DockZoneLeft);
    }
}
