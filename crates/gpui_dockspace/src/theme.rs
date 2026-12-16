use gpui::{Hsla, SharedString, rgb};

/// Colors used by the built-in docking skin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DockTheme {
    /// Workspace and panel background.
    pub surface: Hsla,
    /// Tab bar, menu, and window chrome background.
    pub chrome: Hsla,
    /// Selected tab background.
    pub selected: Hsla,
    /// Interactive hover background.
    pub hover: Hsla,
    /// Foreground for primary text and controls.
    pub text: Hsla,
    /// Foreground for secondary text and hints.
    pub muted: Hsla,
    /// Borders, dividers, and frame outlines.
    pub border: Hsla,
    /// Active indicators and drop guides.
    pub accent: Hsla,
    /// Text on solid accent surfaces.
    pub on_accent: Hsla,
    /// Unsaved changes and other actionable warnings.
    pub warning: Hsla,
    /// Destructive actions and invalid drop feedback.
    pub danger: Hsla,
}

impl DockTheme {
    /// Dark slate theme with a blue accent.
    pub fn dark() -> Self {
        Self {
            surface: rgb(0x0012_1722).into(),
            chrome: rgb(0x001a_2230).into(),
            selected: rgb(0x0026_3449).into(),
            hover: rgb(0x0030_3f54).into(),
            text: rgb(0x00e6_edf8).into(),
            muted: rgb(0x009a_acc4).into(),
            border: rgb(0x0036_465e).into(),
            accent: rgb(0x0080_c6ff).into(),
            on_accent: rgb(0x000c_2442).into(),
            warning: rgb(0x00f2_be73).into(),
            danger: rgb(0x00ff_9aa2).into(),
        }
    }

    /// Light slate theme with a blue accent.
    pub fn light() -> Self {
        Self {
            surface: rgb(0x00f8_faff).into(),
            chrome: rgb(0x00ea_f0f8).into(),
            selected: rgb(0x00d8_e7f9).into(),
            hover: rgb(0x00c9_dbf1).into(),
            text: rgb(0x0018_2741).into(),
            muted: rgb(0x004e_617c).into(),
            border: rgb(0x00b5_c4d9).into(),
            accent: rgb(0x0020_5bad).into(),
            on_accent: rgb(0x00f8_faff).into(),
            warning: rgb(0x0094_5b12).into(),
            danger: rgb(0x00b2_3145).into(),
        }
    }

    /// Whether the surface uses a dark background.
    pub fn is_dark(self) -> bool {
        self.surface.l < 0.5
    }
}

impl Default for DockTheme {
    fn default() -> Self {
        Self::dark()
    }
}

/// User-facing labels for the built-in skin and native window titles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DockSkinLabels {
    /// Close one panel, frame, or surface.
    pub close: SharedString,
    /// Close the other members of a tab container.
    pub close_other_tabs: SharedString,
    /// Close the members physically to the right of this tab.
    pub close_tabs_to_right: SharedString,
    /// Close every closable member of this tab group.
    pub close_all_tabs: SharedString,
    /// Move this tab into a pane to the right.
    pub split_right: SharedString,
    /// Move this tab into a pane below.
    pub split_down: SharedString,
    /// Open the active panel's actions menu.
    pub panel_actions: SharedString,
    /// Move a panel or frame into a native window.
    pub pop_out: SharedString,
    /// Move a panel into a contained floating frame.
    pub float: SharedString,
    /// Expand the current container to fill the docking area.
    pub zoom: SharedString,
    /// Restore the unzoomed layout.
    pub unzoom: SharedString,
    /// Return a floating frame to the dock.
    pub dock_back: SharedString,
    /// Return a pop-out to the primary window.
    pub dock_back_to_main: SharedString,
    /// Scroll the strip toward its first tab.
    pub scroll_backward: SharedString,
    /// Scroll the strip toward its last tab.
    pub scroll_forward: SharedString,
    /// Open the scrollable tab list.
    pub tab_list: SharedString,
    /// Open a collapsed drawer.
    pub open_drawer: SharedString,
    /// Collapse an open drawer.
    pub collapse_drawer: SharedString,
    /// Switch a reserved drawer to an elevated overlay.
    pub island_drawer: SharedString,
    /// Reserve space for an overlay drawer.
    pub dock_drawer: SharedString,
    /// Hint shown in an empty central tabs area.
    pub empty_central: SharedString,
    /// Hint shown on an empty docking surface.
    pub empty_surface: SharedString,
    /// Hint shown where the panel registration is missing.
    pub missing_panel: SharedString,
    /// Placeholder in a pane whose view is reserved by a tear-off preview.
    pub dragging_out: SharedString,
    /// Fallback label for an untitled nested layout tab.
    pub layout: SharedString,
    /// Default native pop-out title.
    pub window: SharedString,
    /// Fallback title for a contained frame or a multi-panel preview.
    pub floating: SharedString,
    /// Name used while dragging a tab group.
    pub group: SharedString,
    /// Hint describing the modifier for floating a drag source.
    pub float_hint: SharedString,
    /// Hint shown before Shift is pressed in Shift-to-dock mode.
    pub dock_hint: SharedString,
    /// Hint shown while Shift is held in Shift-to-dock mode.
    pub release_shift_to_float_hint: SharedString,
    /// Feedback for a drag without an allowed drop target.
    pub drop_not_allowed: SharedString,
}

impl Default for DockSkinLabels {
    fn default() -> Self {
        Self {
            close: "Close".into(),
            close_other_tabs: "Close Other Tabs".into(),
            close_tabs_to_right: "Close Tabs to the Right".into(),
            close_all_tabs: "Close All Tabs".into(),
            split_right: "Split Right".into(),
            split_down: "Split Down".into(),
            panel_actions: "Panel Actions".into(),
            pop_out: "Pop Out".into(),
            float: "Float".into(),
            zoom: "Zoom".into(),
            unzoom: "Restore".into(),
            dock_back: "Dock Back".into(),
            dock_back_to_main: "Dock Back to Main Window".into(),
            scroll_backward: "Previous Tabs".into(),
            scroll_forward: "More Tabs".into(),
            tab_list: "All Tabs".into(),
            open_drawer: "Open Drawer".into(),
            collapse_drawer: "Collapse Drawer".into(),
            island_drawer: "Show as Island".into(),
            dock_drawer: "Dock Drawer".into(),
            empty_central: "Drop a tab here".into(),
            empty_surface: "Drop a panel here".into(),
            missing_panel: "Panel unavailable".into(),
            dragging_out: "Dragging out…".into(),
            layout: "Layout".into(),
            window: "Dockspace".into(),
            floating: "Floating Panels".into(),
            group: "Group".into(),
            float_hint: "Shift: Float".into(),
            dock_hint: "Shift: Dock".into(),
            release_shift_to_float_hint: "Release Shift: Float".into(),
            drop_not_allowed: "Drop not allowed".into(),
        }
    }
}
