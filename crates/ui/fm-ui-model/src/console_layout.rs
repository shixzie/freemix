//! The console's panel arrangement and progressive-disclosure toggles.
//!
//! Shared layout preference state: shell-owned between frames and persisted
//! by the host as `layout.*` preference lines. The dock model itself lives in
//! [`crate::dock`]; shells draw the arrangement.

use crate::dock::{
    DockLayout, LayoutNameProblem, MAX_SAVED_LAYOUTS, NamedLayout, PopOut, ToolWindow,
    WindowGeometry, check_layout_name,
};
use crate::i18n::Msg;

/// The Save layout / Rename layout dialog state.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LayoutNameDialog {
    /// The saved layout being renamed; `None` saves the current layout.
    pub rename: Option<usize>,
    pub name: String,
    pub focus_pending: bool,
}

impl LayoutNameDialog {
    /// A dialog seeded from the saved layout being renamed, or an empty name
    /// when saving the current layout.
    #[must_use]
    pub fn new(rename: Option<usize>, saved: &[NamedLayout]) -> Self {
        let name = rename
            .and_then(|index| saved.get(index))
            .map(|saved| saved.name.clone())
            .unwrap_or_default();
        Self {
            rename,
            name,
            focus_pending: true,
        }
    }

    /// The dialog title.
    #[must_use]
    pub const fn title(&self) -> Msg {
        if self.rename.is_some() {
            Msg::LayoutRenameTitle
        } else {
            Msg::LayoutSaveTitle
        }
    }

    /// Whether saving a new layout is blocked by the saved-layout limit.
    #[must_use]
    pub fn too_many(&self, saved: &[NamedLayout]) -> bool {
        self.rename.is_none() && saved.len() >= MAX_SAVED_LAYOUTS
    }

    /// Why the trimmed name cannot be saved, or `None` when it can.
    #[must_use]
    pub fn problem(&self, saved: &[NamedLayout]) -> Option<Msg> {
        if self.too_many(saved) {
            return Some(Msg::LayoutTooMany);
        }
        check_layout_name(self.name.trim(), saved, self.rename)
            .err()
            .map(LayoutNameProblem::message)
    }

    /// Applies the valid dialog: renames the saved layout or appends the
    /// current dock under the trimmed name. Returns whether it applied.
    pub fn apply(&self, saved: &mut Vec<NamedLayout>, dock: &DockLayout) -> bool {
        if self.problem(saved).is_some() {
            return false;
        }
        let name = self.name.trim().to_owned();
        if let Some(index) = self.rename {
            if let Some(saved) = saved.get_mut(index) {
                saved.name = name;
                true
            } else {
                false
            }
        } else {
            saved.push(NamedLayout {
                name,
                layout: dock.clone(),
            });
            true
        }
    }
}

/// The console's panel arrangement and progressive-disclosure toggles;
/// stored in the shell between frames and, by the host, between sessions.
#[allow(clippy::struct_excessive_bools)] // each flag is one independent toggle
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ConsoleLayout {
    /// The docked panels and the panels popped out into their own windows.
    pub dock: DockLayout,
    /// The tool windows (Colour, Animation, layer designer) shown in their
    /// own native windows instead of floating over the console.
    pub tool_windows: Vec<PopOut<ToolWindow>>,
    /// The operator's saved layouts, kept across Reset layout.
    pub saved_layouts: Vec<NamedLayout>,
    pub show_status_bar: bool,
    /// Progressive disclosure: the mixer strips' typed gain, balance, and
    /// delay entries. Hidden by default; the fader, Mute, Solo, and AFV
    /// keys always show.
    pub show_mixer_details: bool,
    /// Progressive disclosure: the manual T-bar's exact position, Commit
    /// and Cancel keys, and status card while no manual transition is
    /// active. Hidden by default; they always show during a transition.
    pub show_manual_details: bool,
    /// Whether the Animation window is docked along the bottom of the
    /// console instead of floating over it.
    pub animation_docked: bool,
    /// The floating Animation window's size the operator resized it to, in
    /// points; `None` uses the default size. Clamped to the window when
    /// drawn.
    pub animation_size: Option<(u16, u16)>,
    /// The docked Animation panel's height the operator dragged to, in
    /// points; `None` uses the default height.
    pub animation_dock_height: Option<u16>,
    /// Set when a persisted layout entry could not be used and the default
    /// was put in its place; the shell announces it once and clears it.
    /// Never written to preferences.
    pub rejected: bool,
}

impl Default for ConsoleLayout {
    fn default() -> Self {
        Self {
            dock: DockLayout::default(),
            tool_windows: Vec::new(),
            saved_layouts: Vec::new(),
            show_status_bar: true,
            show_mixer_details: false,
            show_manual_details: false,
            animation_docked: false,
            animation_size: None,
            animation_dock_height: None,
            rejected: false,
        }
    }
}

impl ConsoleLayout {
    /// Smallest floating Animation window side kept, in points.
    pub const MIN_ANIMATION_SIDE: u16 = 360;
    /// Largest floating Animation window side kept, in points.
    pub const MAX_ANIMATION_SIDE: u16 = 4_000;
    /// Lowest docked Animation panel kept, in points.
    pub const MIN_ANIMATION_DOCK_HEIGHT: u16 = 240;
    /// Tallest docked Animation panel kept, in points.
    pub const MAX_ANIMATION_DOCK_HEIGHT: u16 = 2_000;

    /// Preference keys, in the order [`Self::preference_entries`] writes
    /// them; `layout.saved` is written once per saved layout.
    pub const PREFERENCE_KEYS: [&'static str; 10] = [
        "layout.dock",
        "layout.popouts",
        "layout.tool_windows",
        "layout.status_bar",
        "layout.mixer_details",
        "layout.manual_details",
        "layout.animation",
        "layout.animation_size",
        "layout.animation_dock_height",
        "layout.saved",
    ];

    /// Whether this is the default arrangement; saved layouts do not count.
    #[must_use]
    pub fn is_default_arrangement(&self) -> bool {
        Self {
            saved_layouts: Vec::new(),
            ..self.clone()
        } == Self::default()
    }

    /// `key = value` pairs that reproduce this layout in a preferences file.
    /// The dock tree and pop-outs use the [`DockLayout`] text forms; an
    /// automatic size or height is written as `auto`; the Animation window
    /// as `docked` or `floating`, its size as `<width>x<height>`; each
    /// saved layout as `name | tree | popouts`.
    #[must_use]
    pub fn preference_entries(&self) -> Vec<(&'static str, String)> {
        let shown = |shown: bool| if shown { "shown" } else { "hidden" }.to_owned();
        let points =
            |value: Option<u16>| value.map_or_else(|| "auto".to_owned(), |value| value.to_string());
        let [
            dock,
            popouts,
            tools,
            status,
            mixer_details,
            manual_details,
            animation,
            animation_size,
            animation_dock_height,
            saved,
        ] = Self::PREFERENCE_KEYS;
        let mut entries = vec![
            (dock, self.dock.encode_tree()),
            (popouts, self.dock.encode_popouts()),
            (tools, crate::dock::encode_popouts(&self.tool_windows)),
            (status, shown(self.show_status_bar)),
            (mixer_details, shown(self.show_mixer_details)),
            (manual_details, shown(self.show_manual_details)),
            (
                animation,
                if self.animation_docked {
                    "docked"
                } else {
                    "floating"
                }
                .to_owned(),
            ),
            (
                animation_size,
                self.animation_size.map_or_else(
                    || "auto".to_owned(),
                    |(width, height)| format!("{width}x{height}"),
                ),
            ),
            (animation_dock_height, points(self.animation_dock_height)),
        ];
        entries.extend(
            self.saved_layouts
                .iter()
                .map(|layout| (saved, layout.encode())),
        );
        entries
    }

    /// `value` as points within `range`.
    fn parse_points(value: &str, range: &core::ops::RangeInclusive<u16>) -> Option<u16> {
        value
            .parse::<u16>()
            .ok()
            .filter(|points| range.contains(points))
    }

    /// Stores `value`, `auto` (`None`) or points within `range`, in `slot`.
    /// Returns `false`, leaving `slot` unchanged, for any other value.
    fn apply_points(
        slot: &mut Option<u16>,
        value: &str,
        range: &core::ops::RangeInclusive<u16>,
    ) -> bool {
        if value == "auto" {
            *slot = None;
            return true;
        }
        Self::parse_points(value, range)
            .map(|points| *slot = Some(points))
            .is_some()
    }

    /// Applies one dock entry's outcome: a value this version does not
    /// write puts the default dock in place and flags [`Self::rejected`].
    fn apply_dock_entry(&mut self, result: Result<(), crate::dock::DockError>) {
        if result.is_err() {
            self.dock = DockLayout::default();
            self.rejected = true;
        }
    }

    /// Adds (or replaces, by name, ignoring case as the name check does)
    /// one saved layout.
    fn apply_saved_layout(&mut self, value: &str) {
        let Some(layout) = NamedLayout::decode(value) else {
            self.rejected = true;
            return;
        };
        if let Some(existing) = self
            .saved_layouts
            .iter_mut()
            .find(|saved| saved.name.to_lowercase() == layout.name.to_lowercase())
        {
            *existing = layout;
        } else if self.saved_layouts.len() < crate::dock::MAX_SAVED_LAYOUTS {
            self.saved_layouts.push(layout);
        }
    }

    /// Applies one preference entry. Returns `false`, leaving the layout
    /// unchanged, for an unknown key or a value it cannot use. A dock,
    /// pop-out, tool window, or saved layout entry it cannot use is
    /// answered with the default in its place and [`Self::rejected`] set,
    /// so the operator is told.
    pub fn apply_preference(&mut self, key: &str, value: &str) -> bool {
        let shown = match value {
            "shown" | "true" | "on" => Some(true),
            "hidden" | "false" | "off" => Some(false),
            _ => None,
        };
        let [
            dock,
            popouts,
            tools,
            status,
            mixer_details,
            manual_details,
            animation,
            animation_size,
            animation_dock_height,
            saved,
        ] = Self::PREFERENCE_KEYS;
        let flag = match key {
            key if key == status => &mut self.show_status_bar,
            key if key == mixer_details => &mut self.show_mixer_details,
            key if key == manual_details => &mut self.show_manual_details,
            key if key == dock => {
                let result = self.dock.set_tree(value);
                self.apply_dock_entry(result);
                return true;
            }
            key if key == popouts => {
                let result = self.dock.set_popouts(value);
                self.apply_dock_entry(result);
                return true;
            }
            key if key == tools => {
                if let Some(windows) = crate::dock::decode_popouts(value) {
                    self.tool_windows = windows;
                } else {
                    self.tool_windows.clear();
                    self.rejected = true;
                }
                return true;
            }
            key if key == saved => {
                self.apply_saved_layout(value);
                return true;
            }
            key if key == animation => {
                self.animation_docked = match value {
                    "docked" => true,
                    "floating" => false,
                    _ => return false,
                };
                return true;
            }
            key if key == animation_size => {
                if value == "auto" {
                    self.animation_size = None;
                    return true;
                }
                let range = Self::MIN_ANIMATION_SIDE..=Self::MAX_ANIMATION_SIDE;
                let parsed = value.split_once('x').and_then(|(width, height)| {
                    Some((
                        Self::parse_points(width, &range)?,
                        Self::parse_points(height, &range)?,
                    ))
                });
                return parsed
                    .map(|sides| self.animation_size = Some(sides))
                    .is_some();
            }
            key if key == animation_dock_height => {
                return Self::apply_points(
                    &mut self.animation_dock_height,
                    value,
                    &(Self::MIN_ANIMATION_DOCK_HEIGHT..=Self::MAX_ANIMATION_DOCK_HEIGHT),
                );
            }
            _ => return false,
        };
        match shown {
            Some(shown) => {
                *flag = shown;
                true
            }
            None => false,
        }
    }

    /// Records a floating Animation window size the operator resized to,
    /// clamped to the kept range.
    pub fn record_animation_size(&mut self, width: f32, height: f32) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped first
        let clamped = |value: f32| {
            value.round().clamp(
                f32::from(Self::MIN_ANIMATION_SIDE),
                f32::from(Self::MAX_ANIMATION_SIDE),
            ) as u16
        };
        self.animation_size = Some((clamped(width), clamped(height)));
    }

    /// Records a docked Animation panel height the operator dragged to,
    /// clamped to the kept range.
    pub fn record_animation_dock_height(&mut self, height: f32) {
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped first
        let points = height.round().clamp(
            f32::from(Self::MIN_ANIMATION_DOCK_HEIGHT),
            f32::from(Self::MAX_ANIMATION_DOCK_HEIGHT),
        ) as u16;
        self.animation_dock_height = Some(points);
    }

    /// `Some` (with its last place, if known) when `tool` is in its own
    /// native window.
    #[must_use]
    pub fn tool_popped(&self, tool: ToolWindow) -> Option<Option<WindowGeometry>> {
        self.tool_windows
            .iter()
            .find(|popout| popout.key == tool)
            .map(|popout| popout.geometry)
    }

    /// Moves `tool` into its own window, or back over the console.
    pub fn set_tool_popped(&mut self, tool: ToolWindow, popped: bool) {
        if !popped {
            self.tool_windows.retain(|popout| popout.key != tool);
        } else if self.tool_popped(tool).is_none() {
            self.tool_windows.push(PopOut {
                key: tool,
                geometry: None,
            });
        }
    }

    /// Records where popped-out `tool`'s window is.
    pub fn set_tool_geometry(&mut self, tool: ToolWindow, geometry: WindowGeometry) {
        if let Some(popout) = self.tool_windows.iter_mut().find(|p| p.key == tool) {
            popout.geometry = Some(geometry);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_layout(name: &str) -> NamedLayout {
        NamedLayout {
            name: name.to_owned(),
            layout: DockLayout::default(),
        }
    }

    #[test]
    fn layout_name_dialog_validates_trims_and_applies_save_and_rename() {
        let saved = vec![saved_layout("Show"), saved_layout("Studio")];
        let mut dialog = LayoutNameDialog::new(None, &saved);
        assert_eq!(dialog.rename, None);
        assert!(dialog.name.is_empty());
        assert!(dialog.focus_pending);
        assert_eq!(dialog.title(), Msg::LayoutSaveTitle);
        assert_eq!(dialog.problem(&saved), Some(Msg::ReasonNameEmpty));
        assert!(!dialog.too_many(&saved));

        dialog.name = " Tour ".into();
        assert_eq!(dialog.problem(&saved), None);
        let mut layouts = saved.clone();
        assert!(dialog.apply(&mut layouts, &DockLayout::default()));
        assert_eq!(layouts.last().unwrap().name, "Tour");

        let mut rename = LayoutNameDialog::new(Some(0), &layouts);
        assert_eq!(rename.name, "Show");
        assert_eq!(rename.title(), Msg::LayoutRenameTitle);
        rename.name = "Renamed".into();
        assert_eq!(rename.problem(&layouts), None);
        assert!(rename.apply(&mut layouts, &DockLayout::default()));
        assert_eq!(layouts[0].name, "Renamed");

        rename.name = "studio".into();
        assert_eq!(rename.problem(&layouts), Some(Msg::LayoutNameTaken));
        rename.name = "Bad|name".into();
        assert_eq!(rename.problem(&layouts), Some(Msg::LayoutNameBadCharacter));
        rename.name = "x".repeat(crate::dock::MAX_LAYOUT_NAME_CHARS + 1);
        assert_eq!(rename.problem(&layouts), Some(Msg::LayoutNameTooLong));
        assert!(!rename.apply(&mut layouts, &DockLayout::default()));

        let full: Vec<NamedLayout> = (0..MAX_SAVED_LAYOUTS)
            .map(|index| saved_layout(&format!("L{index}")))
            .collect();
        let mut new = LayoutNameDialog::new(None, &full);
        new.name = "New".into();
        assert!(new.too_many(&full));
        assert_eq!(new.problem(&full), Some(Msg::LayoutTooMany));
        let mut unchanged = full.clone();
        assert!(!new.apply(&mut unchanged, &DockLayout::default()));
        assert_eq!(unchanged.len(), MAX_SAVED_LAYOUTS);
    }
}
