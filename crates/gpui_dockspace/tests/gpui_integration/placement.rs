use super::native_target;
use dockspace::{MonitorWorkArea, PhysicalRect, ScaleFactor, ViewportPlacement};

#[test]
fn physical_2x_probe_selects_primary_on_dual_logical_displays() {
    let displays = [0.0, 1440.0].map(|x| {
        let frame = PhysicalRect::new(x, 0.0, 1440.0, 900.0).unwrap();
        MonitorWorkArea::logical_desktop(frame, frame, ScaleFactor::new(2.0).unwrap(), x == 0.0)
    });
    let mut saved =
        ViewportPlacement::physical(PhysicalRect::new(1800.0, 200.0, 800.0, 600.0).unwrap());
    saved.scale_factor = 2.0;
    assert!(displays[1].bounds.contains(saved.bounds.center()));
    let target = native_target(saved, true, &displays).unwrap().unwrap();
    assert_eq!(
        target,
        PhysicalRect::new(900.0, 100.0, 400.0, 300.0).unwrap()
    );
    assert!(displays[0].bounds.contains(target.center()));
}

#[gpui::test]
fn missing_monitors_preserve_the_gpui_fallback_for_a_disconnected_display(
    cx: &mut gpui::TestAppContext,
) {
    let saved = ViewportPlacement::physical(PhysicalRect::new(50000.0, 0.0, 800.0, 600.0).unwrap());
    cx.update(|cx| {
        let fallback = super::window_bounds(saved, cx).get_bounds();
        assert_ne!(fallback.origin, super::logical_window_bounds(saved).origin);
        assert!(cx.primary_display().unwrap().bounds().intersects(&fallback));
    });
    for logical in [true, false] {
        assert_eq!(native_target(saved, logical, &[]).unwrap(), None);
    }
}
