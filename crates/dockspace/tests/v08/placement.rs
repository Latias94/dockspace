use super::*;
use ViewportCoordinateSpace::{Logical, Physical};

fn area(x: f64, y: f64, w: f64, h: f64) -> PhysicalRect {
    PhysicalRect::new(x, y, w, h).unwrap()
}
fn scale(n: f64) -> ScaleFactor {
    ScaleFactor::new(n).unwrap()
}

#[test]
fn convert_saved_pixels_before_choosing_between_retina_displays() {
    let monitors = [0.0, 1440.0].map(|x| {
        let bounds = area(x, 0.0, 1440.0, 900.0);
        MonitorWorkArea::logical_desktop(bounds, bounds, scale(2.0), x == 0.0)
    });
    let saved = ViewportPlacement::new(
        area(1600.0, 200.0, 1000.0, 800.0),
        Physical,
        2.0,
        ViewportWindowState::Maximized,
    )
    .unwrap();
    let resolved = saved
        .resolve_for_monitors(&monitors, PlacementOptions::new(Logical))
        .unwrap();
    assert_eq!(resolved.monitor_index, Some(0));
    assert_eq!(resolved.bounds, area(800.0, 100.0, 500.0, 400.0));
    assert_eq!(resolved.desktop_unit_scale, ScaleFactor::ONE);
    assert_eq!(resolved.scale_factor, scale(2.0));
    assert_eq!(resolved.coordinate_space, Logical);
    assert_eq!(resolved.state, ViewportWindowState::Maximized);

    let second = ViewportPlacement {
        bounds: area(1800.0, 200.0, 800.0, 600.0),
        ..saved
    };
    let resolved = second
        .resolve_for_monitors(&monitors, PlacementOptions::new(Logical))
        .unwrap();
    assert_eq!(resolved.monitor_index, Some(0));
    assert_eq!(resolved.bounds, area(900.0, 100.0, 400.0, 300.0));
}

#[test]
fn seams_negative_origins_and_nearest_monitor_use_selected_scale() {
    let left = area(-1200.0, -150.0, 1200.0, 900.0);
    let right = area(0.0, 0.0, 1600.0, 900.0);
    let monitors = [
        MonitorWorkArea::physical(left, left, scale(1.5), false),
        MonitorWorkArea::physical(right, right, scale(2.0), true),
    ];
    let resolve = |saved: ViewportPlacement| {
        saved
            .resolve_for_monitors(&monitors, PlacementOptions::new(Physical))
            .unwrap()
    };
    let seam = area(-150.0, 100.0, 300.0, 200.0);
    assert_eq!(seam.center(), PhysicalPoint::new(0.0, 200.0).unwrap());
    let resolved = resolve(ViewportPlacement::physical(seam));
    assert_eq!(resolved.monitor_index, Some(1));
    assert_eq!(resolved.bounds, area(0.0, 100.0, 600.0, 400.0));
    let offscreen = resolve(ViewportPlacement::physical(area(
        -3000.0, -500.0, 300.0, 200.0,
    )));
    assert_eq!(offscreen.monitor_index, Some(0));
    assert_eq!(offscreen.bounds, area(-1200.0, -150.0, 450.0, 300.0));
    let scaled =
        resolve(ViewportPlacement::logical(area(-500.0, 50.0, 300.0, 200.0), 2.0).unwrap());
    assert_eq!(scaled.bounds, area(-750.0, 75.0, 450.0, 300.0));
    assert_eq!(scaled.desktop_unit_scale, scale(1.5));
}

#[test]
fn tiny_desktops_cap_minimum_and_empty_lists_use_fallback_scale() {
    let saved = ViewportPlacement::logical(area(-15.0, 40.0, 20.0, 10.0), 2.0).unwrap();
    let options = PlacementOptions::new(Physical).with_default_scale(scale(2.0));
    let fallback = saved.resolve_for_monitors(&[], options).unwrap();
    assert_eq!(fallback.bounds, area(-30.0, 80.0, 480.0, 360.0));
    assert_eq!(fallback.monitor_index, None);
    let tiny = area(50.0, -100.0, 80.0, 90.0);
    let monitor = MonitorWorkArea::physical(tiny, tiny, scale(1.5), true);
    assert_eq!(
        saved
            .resolve_for_monitors(&[monitor], options)
            .unwrap()
            .bounds,
        tiny
    );
    for bad in [0.5, 0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert!(
            saved
                .resolve_for_monitors(&[], options.with_min_size(bad, 100.0))
                .is_err()
        );
        assert!(
            saved
                .resolve_for_monitors(&[], options.with_min_size(100.0, bad))
                .is_err()
        );
    }
    let invalid = ViewportPlacement {
        scale_factor: 0.0,
        ..saved
    };
    assert!(invalid.resolve_for_monitors(&[], options).is_err());
}

#[test]
fn client_origin_and_zoom_preserve_the_full_window_and_round_trip() {
    let outer = area(-850.0, 10.0, 800.0, 600.0);
    let client = area(-840.0, 40.0, 780.0, 560.0);
    let element = rect(20.0, 40.0, 400.0, 200.0);
    let snapshot = ViewportSnapshot::from_client_origin_and_element(
        MAIN_SURFACE,
        outer,
        client.min(),
        element,
        Some(client),
        scale(2.0),
        scale(1.25),
        true,
    )
    .unwrap();
    assert_eq!(snapshot.outer_bounds, outer);
    assert_eq!(snapshot.window_client_bounds, Some(client));
    assert_eq!(snapshot.client_bounds, area(-815.0, 90.0, 500.0, 250.0));
    assert_eq!(
        snapshot
            .desktop_to_local(snapshot.client_bounds.center())
            .unwrap(),
        element.center()
    );
    assert_eq!(
        snapshot.local_to_desktop(element.min()).unwrap(),
        snapshot.client_bounds.min()
    );
    assert!(snapshot.is_focused);
    assert_eq!(snapshot.scale_factor, scale(2.0));
    assert_eq!(snapshot.desktop_unit_scale, scale(1.25));
}

#[test]
fn monitor_ownership_includes_the_taskbar_before_clamping_to_work_area() {
    let left = area(0.0, 0.0, 1920.0, 1080.0);
    let right = area(1920.0, 0.0, 1920.0, 1080.0);
    let monitors = [
        MonitorWorkArea::physical(left, left, scale(1.0), true),
        MonitorWorkArea::physical(area(1968.0, 0.0, 1872.0, 1080.0), right, scale(1.0), false),
    ];
    let saved = ViewportPlacement::physical(area(1730.0, 100.0, 400.0, 200.0));
    let resolved = saved
        .resolve_for_monitors(&monitors, PlacementOptions::new(Physical))
        .unwrap();
    assert_eq!(resolved.monitor_index, Some(1));
    assert_eq!(resolved.bounds, area(1968.0, 100.0, 400.0, 200.0));
}

#[test]
fn mixed_dpi_projects_per_display_and_breaks_ties_using_the_primary_scale() {
    let primary = area(0.0, 0.0, 1920.0, 1080.0);
    let secondary = area(1920.0, 0.0, 3840.0, 2880.0);
    let monitors = [
        MonitorWorkArea::physical(secondary, secondary, scale(2.0), false),
        MonitorWorkArea::physical(primary, primary, scale(1.0), true),
    ];
    let resolve = |y| {
        ViewportPlacement::logical(area(1200.0, y, 400.0, 200.0), 1.0)
            .unwrap()
            .resolve_for_monitors(&monitors, PlacementOptions::new(Physical))
            .unwrap()
    };
    let resolved = resolve(1100.0);
    assert_eq!(resolved.monitor_index, Some(0));
    assert_eq!(resolved.desktop_unit_scale, scale(2.0));
    assert_eq!(resolved.bounds, area(2400.0, 2200.0, 800.0, 400.0));
    assert_eq!(resolve(100.0).monitor_index, Some(1));
    // Outside both displays, the closer logical distance wins despite the larger pixel gap.
    assert_eq!(resolve(1800.0).monitor_index, Some(0));
}
