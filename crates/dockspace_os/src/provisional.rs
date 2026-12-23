//! Ordered, individually retryable preview-window changes.

use dockspace::PhysicalRect;
use raw_window_handle::WindowHandle;

/// Outcome of one native request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ApplyStatus {
    /// The backend accepted the requested change.
    Applied,
    /// The backend rejected the change.
    Failed,
    /// The resulting state cannot be verified, for example after connection loss.
    Unknown,
    /// Omitted, already satisfied, or blocked by a failed prerequisite.
    Skipped,
}

impl ApplyStatus {
    /// Whether the requested operation needs another attempt.
    #[must_use]
    pub const fn needs_retry(self) -> bool {
        matches!(self, Self::Failed | Self::Unknown)
    }
}

/// Independent results for one ordered update. Native changes are not atomic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProvisionalApplyReport {
    /// Move and resize result.
    pub placement: ApplyStatus,
    /// Show or hide result.
    pub visibility: ApplyStatus,
    /// Input passthrough and preview style result.
    pub passthrough: ApplyStatus,
}

impl ProvisionalApplyReport {
    /// True if every requested change was applied or already satisfied.
    #[must_use]
    pub const fn all_ok(self) -> bool {
        !self.needs_retry()
    }

    /// True if a failure or uncertain outcome requires reconciliation.
    #[must_use]
    pub const fn needs_retry(self) -> bool {
        self.placement.needs_retry()
            || self.visibility.needs_retry()
            || self.passthrough.needs_retry()
    }
}

/// Requested preview changes. A missing field leaves that property alone.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProvisionalWindowDesired {
    /// Outer frame in desktop units.
    pub placement: Option<PhysicalRect>,
    /// Whether the window should be shown without activation.
    pub visible: Option<bool>,
    /// Whether to install preview styles and let pointer events pass through.
    pub passthrough: Option<bool>,
}

/// Last confirmed requests for one window instance. Reset when replacing the window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProvisionalWindowState {
    /// Last accepted outer frame in desktop units.
    pub placement: Option<PhysicalRect>,
    /// Last accepted visibility.
    pub visible: Option<bool>,
    /// Last accepted input style.
    pub passthrough: Option<bool>,
    /// Whether preview setup succeeded, including any requested placement.
    pub native_configured: bool,
    /// Generation that owns the confirmed requests. Zero for unversioned backends.
    pub connection_generation: u64,
}

/// Native operations bound to one preview window for the duration of an update.
/// Return [`ApplyStatus::Unknown`] for changes that may have partially succeeded.
pub trait ProvisionalBackend {
    /// Current connection generation, or zero when there is no connection cache.
    fn connection_generation(&self) -> u64 {
        0
    }
    /// Installs preview style or restores the previous input style.
    fn set_passthrough(&mut self, enabled: bool) -> ApplyStatus;
    /// Moves and resizes without changing visibility.
    fn set_placement(&mut self, placement: PhysicalRect) -> ApplyStatus;
    /// Shows or hides without activating the window.
    fn set_visible(&mut self, visible: bool) -> ApplyStatus;
}

fn update<T: Copy + PartialEq>(
    last: &mut Option<T>,
    desired: Option<T>,
    apply: impl FnOnce(T) -> ApplyStatus,
) -> ApplyStatus {
    let Some(value) = desired.filter(|v| Some(*v) != *last) else {
        return ApplyStatus::Skipped;
    };
    match apply(value) {
        ApplyStatus::Applied => {
            *last = Some(value);
            ApplyStatus::Applied
        }
        ApplyStatus::Failed => ApplyStatus::Failed,
        ApplyStatus::Skipped | ApplyStatus::Unknown => {
            *last = None;
            ApplyStatus::Unknown
        }
    }
}

/// Applies an ordered delta using a host-supplied backend. Retry with the same desired
/// state after a partial failure. Confirmed properties are skipped on the next call.
#[must_use]
pub fn apply_provisional_delta_with(
    backend: &mut dyn ProvisionalBackend,
    applied: &mut ProvisionalWindowState,
    desired: ProvisionalWindowDesired,
) -> ProvisionalApplyReport {
    use ApplyStatus::{Applied, Skipped, Unknown};
    let generation = backend.connection_generation();
    if applied.connection_generation != generation {
        *applied = ProvisionalWindowState {
            connection_generation: generation,
            ..Default::default()
        };
    }
    let mut report = ProvisionalApplyReport {
        placement: Skipped,
        visibility: Skipped,
        passthrough: Skipped,
    };
    if desired.visible == Some(false) {
        report.visibility = update(&mut applied.visible, desired.visible, |v| {
            backend.set_visible(v)
        });
    }
    // Never make a still-visible ghost interactive after a failed hide.
    if !(report.visibility.needs_retry() && desired.passthrough == Some(false)) {
        report.passthrough = update(&mut applied.passthrough, desired.passthrough, |v| {
            backend.set_passthrough(v)
        });
    }
    report.placement = update(&mut applied.placement, desired.placement, |r| {
        backend.set_placement(r)
    });
    if desired.visible == Some(true)
        && report.all_ok()
        && generation == backend.connection_generation()
    {
        report.visibility = update(&mut applied.visible, desired.visible, |v| {
            backend.set_visible(v)
        });
    }
    let current = backend.connection_generation();
    if generation != current {
        // Do not carry confirmations across a reset, even if it happened mid-update.
        for status in [
            &mut report.passthrough,
            &mut report.placement,
            &mut report.visibility,
        ] {
            if *status == Applied {
                *status = Unknown;
            }
        }
        if report.all_ok() {
            report.passthrough = Unknown;
        }
        *applied = ProvisionalWindowState {
            connection_generation: current,
            ..Default::default()
        };
    } else if desired.passthrough.is_some() || desired.placement.is_some() {
        applied.native_configured = applied.passthrough == Some(true)
            && !report.passthrough.needs_retry()
            && !report.placement.needs_retry();
    }
    report
}

struct NativePreview<'a> {
    handle: WindowHandle<'a>,
    #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
    generation: u64,
}

fn outcome(success: bool) -> ApplyStatus {
    if success {
        ApplyStatus::Applied
    } else {
        ApplyStatus::Failed
    }
}

// A frame refresh can fail after the input style has already changed.
fn style_outcome(success: bool) -> ApplyStatus {
    if success {
        ApplyStatus::Applied
    } else {
        ApplyStatus::Unknown
    }
}

impl ProvisionalBackend for NativePreview<'_> {
    fn connection_generation(&self) -> u64 {
        crate::x11_connection_generation()
    }

    fn set_passthrough(&mut self, enabled: bool) -> ApplyStatus {
        if !enabled {
            return style_outcome(crate::set_hit_test_passthrough(self.handle, false));
        }
        #[cfg(target_os = "windows")]
        let configured = crate::win32::prepare_preview(self.handle);
        #[cfg(target_os = "macos")]
        let configured = crate::macos::prepare_preview(self.handle);
        #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
        let configured = crate::x11::DEFAULT_DISPLAY.prepare_preview(self.handle);
        #[cfg(not(any(target_os = "windows", target_os = "macos", all(unix, feature = "x11"))))]
        let configured = false;
        style_outcome(configured)
    }

    fn set_placement(&mut self, placement: PhysicalRect) -> ApplyStatus {
        outcome(crate::move_window(
            self.handle,
            placement.min(),
            Some(placement.size()),
        ))
    }

    fn set_visible(&mut self, visible: bool) -> ApplyStatus {
        #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
        if visible {
            return outcome(crate::x11::DEFAULT_DISPLAY.show_preview(self.handle, self.generation));
        }
        outcome(crate::set_window_visible(self.handle, visible))
    }
}

/// Applies preview changes at the host's event-loop boundary, after releasing framework
/// borrows. Hides first and shows only after requested input and frame changes succeed.
/// Supply `Some(true)` for passthrough when showing a click-through preview.
#[must_use]
pub fn apply_provisional_delta(
    handle: WindowHandle<'_>,
    applied: &mut ProvisionalWindowState,
    desired: ProvisionalWindowDesired,
) -> ProvisionalApplyReport {
    let mut backend = NativePreview {
        handle,
        #[cfg(all(unix, not(target_os = "macos"), feature = "x11"))]
        generation: crate::x11::DEFAULT_DISPLAY.preview_generation(),
    };
    apply_provisional_delta_with(&mut backend, applied, desired)
}

#[cfg(test)]
mod tests;
