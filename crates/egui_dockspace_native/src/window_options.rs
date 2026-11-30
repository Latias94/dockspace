//! Application-owned appearance for managed child OS windows.

use std::sync::Arc;

use egui::{IconData, WindowLevel};
use winit::dpi::LogicalSize;
use winit::window::{Icon, Window, WindowAttributes};

/// Appearance defaults or per-surface overrides for managed child OS windows.
///
/// The external root uses the application's native window attributes.
/// In a surface override, `None` inherits the corresponding global option. A
/// field left unset after inheritance uses Dockspace's defaults: decorations and
/// Windows taskbar presence are enabled, the window level is normal, and there
/// is no window icon. Live properties return to these defaults when an override
/// is removed; taskbar presence remains fixed for the current window lifetime.
/// The all-`None` [`Default`] remains suitable for an override
/// that inherits every global field. Platform support for decorations, taskbar
/// presence, icons and stacking may differ.
/// Initial and recovery placement, visibility, activation and pointer passthrough
/// remain owned by Dockspace's native lifecycle. Once a window is live, the
/// application may request ordinary window movement through its UI host; core
/// consumes the provider's fresh geometry observations rather than treating the
/// requested position as fact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NativeChildWindowOptions {
    /// Whether the platform should draw window decorations; defaults to `true`.
    pub decorations: Option<bool>,
    /// Whether the user can resize this window; defaults to `true`.
    pub resizable: Option<bool>,
    /// Minimum client size in native logical points, when supplied.
    pub min_inner_size: Option<LogicalSize<u32>>,
    /// Maximum client size in native logical points, when supplied.
    pub max_inner_size: Option<LogicalSize<u32>>,
    /// Whether a new child should appear in the Windows taskbar; defaults to `true`.
    ///
    /// This is fixed at the first declaration of each native window lifetime.
    /// Changes apply to subsequently created or replaced windows. Egui can only
    /// change it by recreating the OS window, which must not bypass Dockspace's
    /// native retirement and first-live protocol.
    pub taskbar: Option<bool>,
    /// Requested stacking level, such as [`WindowLevel::AlwaysOnTop`].
    /// Defaults to [`WindowLevel::Normal`] after inheritance.
    /// This does not order peers within the same level or establish a native parent relationship.
    pub window_level: Option<WindowLevel>,
    /// Application icon for the configured managed child windows.
    ///
    /// In an override, `None` inherits the global icon. A final `None` clears a
    /// previously configured icon.
    pub icon: Option<Arc<IconData>>,
}

impl NativeChildWindowOptions {
    pub(crate) fn with_overrides(&self, overrides: &Self) -> Self {
        Self {
            decorations: overrides.decorations.or(self.decorations),
            resizable: overrides.resizable.or(self.resizable),
            min_inner_size: overrides.min_inner_size.or(self.min_inner_size),
            max_inner_size: overrides.max_inner_size.or(self.max_inner_size),
            taskbar: overrides.taskbar.or(self.taskbar),
            window_level: overrides.window_level.or(self.window_level),
            icon: overrides.icon.as_ref().or(self.icon.as_ref()).cloned(),
        }
    }

    pub(crate) fn attributes(&self, title: String) -> WindowAttributes {
        let mut attributes = Window::default_attributes()
            .with_title(title)
            .with_decorations(self.decorations.unwrap_or(true))
            .with_resizable(self.resizable.unwrap_or(true))
            .with_window_level(self.level())
            .with_window_icon(self.window_icon());
        attributes.min_inner_size = self.min_inner_size.map(Into::into);
        attributes.max_inner_size = self.max_inner_size.map(Into::into);
        #[cfg(target_os = "windows")]
        let attributes = {
            use winit::platform::windows::WindowAttributesExtWindows as _;
            attributes.with_skip_taskbar(!self.taskbar.unwrap_or(true))
        };
        attributes
    }

    pub(crate) fn apply_changes(&self, window: &Window, previous: &Self) {
        if self.decorations.unwrap_or(true) != previous.decorations.unwrap_or(true) {
            window.set_decorations(self.decorations.unwrap_or(true));
        }
        if self.resizable.unwrap_or(true) != previous.resizable.unwrap_or(true) {
            window.set_resizable(self.resizable.unwrap_or(true));
        }
        if self.min_inner_size != previous.min_inner_size {
            window.set_min_inner_size(self.min_inner_size);
        }
        if self.max_inner_size != previous.max_inner_size {
            window.set_max_inner_size(self.max_inner_size);
        }
        if self.level() != previous.level() {
            window.set_window_level(self.level());
        }
        if self.icon != previous.icon {
            window.set_window_icon(self.window_icon());
        }
    }

    pub(crate) fn level(&self) -> winit::window::WindowLevel {
        match self.window_level.unwrap_or(WindowLevel::Normal) {
            WindowLevel::AlwaysOnBottom => winit::window::WindowLevel::AlwaysOnBottom,
            WindowLevel::Normal => winit::window::WindowLevel::Normal,
            WindowLevel::AlwaysOnTop => winit::window::WindowLevel::AlwaysOnTop,
        }
    }

    fn window_icon(&self) -> Option<Icon> {
        let icon = self.icon.as_ref()?;
        Icon::from_rgba(icon.rgba.clone(), icon.width, icon.height).ok()
    }
}
