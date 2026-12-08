//! Conversions between `AppKit` and global top-left desktop coordinates in logical points.

use dockspace::{PhysicalPoint, PhysicalRect};

pub(crate) fn appkit_to_top_left_point(
    (x, y): (f64, f64),
    primary_height: f64,
) -> Option<PhysicalPoint> {
    PhysicalPoint::new(x, primary_height - y).ok()
}

pub(crate) fn appkit_to_top_left_rect(
    (x, y, width, height): (f64, f64, f64, f64),
    primary_height: f64,
) -> Option<PhysicalRect> {
    PhysicalRect::new(
        x,
        primary_height - (y + height),
        width.max(0.0),
        height.max(0.0),
    )
    .ok()
}

pub(crate) fn top_left_to_appkit_point(point: PhysicalPoint, primary_height: f64) -> (f64, f64) {
    (point.x(), primary_height - point.y())
}

pub(crate) fn top_left_to_appkit_rect(
    origin: PhysicalPoint,
    (width, height): (f64, f64),
    primary_height: f64,
) -> (f64, f64, f64, f64) {
    let (x, y) = top_left_to_appkit_point(origin, primary_height);
    (x, y - height, width, height)
}

#[cfg(test)]
mod tests {
    use dockspace::{MonitorWorkArea, ScaleFactor};

    use super::*;

    const PRIMARY_HEIGHT: f64 = 900.0;

    fn assert_rect_round_trip(
        appkit: (f64, f64, f64, f64),
        desktop: (f64, f64, f64, f64),
    ) -> PhysicalRect {
        let (x, y, width, height) = desktop;
        let desktop = PhysicalRect::new(x, y, width, height).unwrap();
        assert_eq!(
            appkit_to_top_left_rect(appkit, PRIMARY_HEIGHT),
            Some(desktop)
        );
        assert_eq!(
            top_left_to_appkit_rect(desktop.min(), (width, height), PRIMARY_HEIGHT),
            appkit
        );
        desktop
    }

    #[test]
    fn cursor_round_trips_on_primary_left_and_upper_displays() {
        for (appkit, (x, y)) in [
            ((720.5, 450.5), (720.5, 449.5)),
            ((-640.0, 400.0), (-640.0, 500.0)),
            ((960.0, 1440.0), (960.0, -540.0)),
        ] {
            let desktop = PhysicalPoint::new(x, y).unwrap();
            assert_eq!(
                appkit_to_top_left_point(appkit, PRIMARY_HEIGHT),
                Some(desktop)
            );
            assert_eq!(top_left_to_appkit_point(desktop, PRIMARY_HEIGHT), appkit);
        }
    }

    #[test]
    fn monitor_bounds_and_work_areas_round_trip_in_logical_points() {
        let displays = [
            (
                (0.0, 0.0, 1440.0, 900.0),
                (0.0, 0.0, 1440.0, 900.0),
                (0.0, 40.0, 1440.0, 836.0),
                (0.0, 24.0, 1440.0, 836.0),
                2.0,
            ),
            (
                (-1280.0, 0.0, 1280.0, 800.0),
                (-1280.0, 100.0, 1280.0, 800.0),
                (-1280.0, 0.0, 1280.0, 776.0),
                (-1280.0, 124.0, 1280.0, 776.0),
                1.0,
            ),
            (
                (0.0, 900.0, 1920.0, 1080.0),
                (0.0, -1080.0, 1920.0, 1080.0),
                (0.0, 900.0, 1920.0, 1056.0),
                (0.0, -1056.0, 1920.0, 1056.0),
                1.0,
            ),
        ];
        for (idx, (frame, desktop_frame, visible_frame, desktop_visible_frame, scale)) in
            displays.into_iter().enumerate()
        {
            let bounds = assert_rect_round_trip(frame, desktop_frame);
            let work_area = assert_rect_round_trip(visible_frame, desktop_visible_frame);
            let scale = ScaleFactor::new(scale).unwrap();
            let monitor = MonitorWorkArea::logical_desktop(work_area, bounds, scale, idx == 0);
            assert_eq!(monitor.scale_factor, scale);
            assert_eq!(monitor.desktop_unit_scale, ScaleFactor::new(1.0).unwrap());
        }
    }

    #[test]
    fn move_window_frames_round_trip_with_size_preserved() {
        assert_rect_round_trip((40.5, 564.5, 640.0, 300.0), (40.5, 35.5, 640.0, 300.0));
        assert_rect_round_trip((-700.0, 290.0, 500.0, 420.0), (-700.0, 190.0, 500.0, 420.0));
        assert_rect_round_trip((100.0, 1000.0, 800.0, 500.0), (100.0, -600.0, 800.0, 500.0));
    }
}
