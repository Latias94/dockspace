//! Synchronous X11 capture reconciliation for one original primary press.

use std::time::Duration;

use dockspace::runtime::native::{NativePointerCaptureRequest, NativeWindowBinding};
use winit::event::{DeviceId, PointerPressToken};
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

#[cfg(target_os = "linux")]
use winit::platform::x11::{
    ActiveEventLoopExtX11 as _, X11PointerCaptureAcquisition, X11PointerCaptureRelease,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CaptureSource<'a> {
    pub(crate) window: WindowId,
    pub(crate) device: DeviceId,
    pub(crate) press: &'a PointerPressToken,
}

#[derive(Debug, Default)]
pub(crate) struct NativePointerCapture {
    #[cfg(target_os = "linux")]
    duty: Option<CaptureDuty>,
    #[cfg(target_os = "linux")]
    blocked: Option<NativePointerCaptureRequest>,
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
struct CaptureDuty {
    request: NativePointerCaptureRequest,
    window: WindowId,
    device: DeviceId,
    press: PointerPressToken,
    phase: Phase,
    retry_at: Duration,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Acquire,
    Acquired,
    Release,
}

impl NativePointerCapture {
    pub(crate) fn next_deadline(&self) -> Option<Duration> {
        #[cfg(target_os = "linux")]
        {
            self.duty
                .as_ref()
                .filter(|duty| duty.phase != Phase::Acquired)
                .map(|duty| duty.retry_at)
        }
        #[cfg(not(target_os = "linux"))]
        None
    }

    pub(crate) fn is_acquired(&self, _request: NativePointerCaptureRequest) -> bool {
        #[cfg(target_os = "linux")]
        {
            self.duty
                .as_ref()
                .is_some_and(|duty| duty.request == _request && duty.phase == Phase::Acquired)
        }
        #[cfg(not(target_os = "linux"))]
        false
    }

    pub(crate) fn retire_binding(&mut self, _binding: NativeWindowBinding) {
        #[cfg(target_os = "linux")]
        {
            if let Some(duty) = self.duty.as_mut()
                && duty.request.source_binding().window() == _binding
            {
                duty.phase = Phase::Release;
                duty.retry_at = Duration::ZERO;
            }
            if self
                .blocked
                .is_some_and(|request| request.source_binding().window() == _binding)
            {
                self.blocked = None;
            }
        }
    }

    /// Polls the same native duty until the backend confirms its acquire or release.
    #[cfg(target_os = "linux")]
    pub(crate) fn update(
        &mut self,
        event_loop: &ActiveEventLoop,
        request: Option<NativePointerCaptureRequest>,
        source: Option<CaptureSource<'_>>,
        now: Duration,
    ) {
        const RETRY_INTERVAL: Duration = Duration::from_millis(16);

        if !event_loop.is_x11() {
            return;
        }
        if self.blocked != request {
            self.blocked = None;
        }
        if let Some(duty) = self.duty.as_mut()
            && duty.phase != Phase::Release
            && (request != Some(duty.request)
                || source
                    != Some(CaptureSource {
                        window: duty.window,
                        device: duty.device,
                        press: &duty.press,
                    }))
        {
            duty.phase = Phase::Release;
            duty.retry_at = now;
        }
        if let Some(duty) = self
            .duty
            .as_mut()
            .filter(|duty| duty.phase == Phase::Release)
        {
            if now < duty.retry_at {
                return;
            }
            match event_loop.release_pointer_capture(duty.window, duty.device, &duty.press) {
                X11PointerCaptureRelease::Pending => {
                    duty.retry_at = now.saturating_add(RETRY_INTERVAL);
                    return;
                }
                X11PointerCaptureRelease::Released
                | X11PointerCaptureRelease::Unavailable
                | X11PointerCaptureRelease::Unsupported => {
                    self.duty = None;
                }
            }
        }
        if self.duty.is_none()
            && let (Some(request), Some(source)) = (request, source)
            && self.blocked != Some(request)
        {
            self.duty = Some(CaptureDuty {
                request,
                window: source.window,
                device: source.device,
                press: source.press.clone(),
                phase: Phase::Acquire,
                retry_at: now,
            });
        }
        let Some(duty) = self
            .duty
            .as_mut()
            .filter(|duty| duty.phase == Phase::Acquire && now >= duty.retry_at)
        else {
            return;
        };
        match event_loop.acquire_pointer_capture(duty.window, duty.device, &duty.press) {
            X11PointerCaptureAcquisition::Acquired => duty.phase = Phase::Acquired,
            X11PointerCaptureAcquisition::Pending => {
                duty.retry_at = now.saturating_add(RETRY_INTERVAL);
            }
            X11PointerCaptureAcquisition::Unavailable
            | X11PointerCaptureAcquisition::Unsupported => {
                self.blocked = Some(duty.request);
                duty.phase = Phase::Release;
                duty.retry_at = now;
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn update(
        &mut self,
        _event_loop: &ActiveEventLoop,
        _request: Option<NativePointerCaptureRequest>,
        _source: Option<CaptureSource<'_>>,
        _now: Duration,
    ) {
    }
}
