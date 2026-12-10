//! Platform coordinate and window-geometry conversions.

#[cfg(any(target_os = "macos", test))]
pub(crate) mod appkit {

    use dockspace::{PhysicalPoint, PhysicalRect};

    pub(crate) fn appkit_to_top_left_point(
        (x, y): (f64, f64),
        primary_height: f64,
    ) -> Option<PhysicalPoint> {
        PhysicalPoint::new(x, primary_height - y).ok()
    }

    pub(crate) fn appkit_rect_top_left(
        (x, y, _, height): (f64, f64, f64, f64),
        primary_height: f64,
    ) -> Option<PhysicalPoint> {
        appkit_to_top_left_point((x, y + height), primary_height)
    }

    pub(crate) fn appkit_to_top_left_rect(
        screen_rect: (f64, f64, f64, f64),
        primary_height: f64,
    ) -> Option<PhysicalRect> {
        let (_, _, width, height) = screen_rect;
        let origin = appkit_rect_top_left(screen_rect, primary_height)?;
        PhysicalRect::new(origin.x(), origin.y(), width.max(0.0), height.max(0.0)).ok()
    }

    pub(crate) fn top_left_to_appkit_point(
        point: PhysicalPoint,
        primary_height: f64,
    ) -> (f64, f64) {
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

        #[test]
        fn client_origin_keeps_nested_view_offsets_in_screen_coordinates() {
            // The content view spans (-800, 100) to (-160, 580) on a display left of primary.
            // AppKit's two convertRect calls place the nested view 48.5 points from the left
            // and 64.5 points from the top of that content view.
            let nested_view_on_screen = (-751.5, 315.5, 320.0, 200.0);
            assert_eq!(
                appkit_rect_top_left(nested_view_on_screen, PRIMARY_HEIGHT),
                PhysicalPoint::new(-751.5, 384.5).ok(),
            );
        }
    }
}

#[cfg(any(all(unix, not(target_os = "macos"), feature = "x11"), test))]
pub(crate) mod x11 {
    use dockspace::{PhysicalRect, PhysicalSize};

    pub(crate) fn expand_client_bounds(
        client: PhysicalRect,
        [left, right, top, bottom]: [u32; 4],
    ) -> Option<PhysicalRect> {
        PhysicalRect::new(
            client.x() - f64::from(left),
            client.y() - f64::from(top),
            client.width() + f64::from(left) + f64::from(right),
            client.height() + f64::from(top) + f64::from(bottom),
        )
        .ok()
    }

    pub(crate) fn outer_to_client_size(
        outer: PhysicalSize,
        [left, right, top, bottom]: [u32; 4],
    ) -> (u32, u32) {
        let inner = |size: f64, first, last| {
            (size - f64::from(first) - f64::from(last))
                .round()
                .clamp(1.0, f64::from(u16::MAX)) as u32
        };
        (
            inner(outer.width(), left, right),
            inner(outer.height(), top, bottom),
        )
    }

    /// Insets the output only at root-edge reservations that overlap it. Strut ranges include
    /// the final pixel, so a reservation ending at x=1279 does not affect an output at x=1280.
    pub(crate) fn output_work_area(
        bounds: PhysicalRect,
        root_size: PhysicalSize,
        struts: &[[u32; 12]],
    ) -> PhysicalRect {
        let (mut left, mut top) = (bounds.x(), bounds.y());
        let (mut right, mut bottom) = (bounds.max().x(), bounds.max().y());
        let overlaps = |start: f64, end: f64, range_start: u32, range_end: u32| {
            range_start <= range_end
                && start < f64::from(range_end) + 1.0
                && f64::from(range_start) < end
        };
        let along_y = |start, end| overlaps(bounds.y(), bounds.max().y(), start, end);
        let along_x = |start, end| overlaps(bounds.x(), bounds.max().x(), start, end);
        let root_width = root_size.width();
        let root_height = root_size.height();
        for &[
            left_depth,
            right_depth,
            top_depth,
            bottom_depth,
            left_start,
            left_end,
            right_start,
            right_end,
            top_start,
            top_end,
            bottom_start,
            bottom_end,
        ] in struts
        {
            let [left_depth, right_depth, top_depth, bottom_depth] =
                [left_depth, right_depth, top_depth, bottom_depth].map(f64::from);
            if left_depth > 0.0 && left_depth <= root_width && along_y(left_start, left_end) {
                left = left.max(left_depth);
            }
            if right_depth > 0.0 && right_depth <= root_width && along_y(right_start, right_end) {
                right = right.min(root_width - right_depth);
            }
            if top_depth > 0.0 && top_depth <= root_height && along_x(top_start, top_end) {
                top = top.max(top_depth);
            }
            if bottom_depth > 0.0
                && bottom_depth <= root_height
                && along_x(bottom_start, bottom_end)
            {
                bottom = bottom.min(root_height - bottom_depth);
            }
        }
        if right > left && bottom > top {
            PhysicalRect::new(left, top, right - left, bottom - top).unwrap_or(bounds)
        } else {
            bounds
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn partial_struts_only_reserve_space_on_the_overlapping_outputs() {
            let left = PhysicalRect::new(0.0, 0.0, 1280.0, 800.0).unwrap();
            let right = PhysicalRect::new(1280.0, 0.0, 1920.0, 1080.0).unwrap();
            let root_size = PhysicalSize::new(3200.0, 1080.0).unwrap();
            let top_left_panel = [0, 0, 24, 0, 0, 0, 0, 0, 0, 1279, 0, 0];
            let bottom_left_panel = [0, 0, 0, 312, 0, 0, 0, 0, 0, 0, 0, 1279];
            let struts = [top_left_panel, bottom_left_panel];
            assert_eq!(
                output_work_area(left, root_size, &struts),
                PhysicalRect::new(0.0, 24.0, 1280.0, 744.0).unwrap(),
            );
            assert_eq!(output_work_area(right, root_size, &struts), right);
            assert_eq!(output_work_area(left, root_size, &[]), left);
        }

        #[test]
        fn vertical_output_work_areas_respect_partial_left_and_right_struts() {
            let upper = PhysicalRect::new(0.0, 0.0, 1000.0, 700.0).unwrap();
            let lower = PhysicalRect::new(0.0, 700.0, 1000.0, 800.0).unwrap();
            let root_size = PhysicalSize::new(1000.0, 1500.0).unwrap();
            let left_panel = [40, 0, 0, 0, 700, 1499, 0, 0, 0, 0, 0, 0];
            let right_panel = [0, 36, 0, 0, 0, 0, 0, 699, 0, 0, 0, 0];
            assert_eq!(
                output_work_area(upper, root_size, &[left_panel, right_panel]),
                PhysicalRect::new(0.0, 0.0, 964.0, 700.0).unwrap(),
            );
            assert_eq!(
                output_work_area(lower, root_size, &[left_panel, right_panel]),
                PhysicalRect::new(40.0, 700.0, 960.0, 800.0).unwrap(),
            );
        }

        #[test]
        fn asymmetric_frame_extents_round_trip_outer_size() {
            let client = PhysicalRect::new(-120.0, 30.0, 80.0, 60.0).unwrap();
            assert_eq!(expand_client_bounds(client, [0; 4]), Some(client));
            let extents = [4, 6, 20, 8];
            let outer = expand_client_bounds(client, extents).unwrap();
            assert_eq!(outer, PhysicalRect::new(-124.0, 10.0, 90.0, 88.0).unwrap());
            assert_eq!(outer_to_client_size(outer.size(), extents), (80, 60));
            assert_eq!(
                outer_to_client_size(PhysicalSize::new(2.0, 2.0).unwrap(), extents),
                (1, 1),
            );
        }
    }
}
