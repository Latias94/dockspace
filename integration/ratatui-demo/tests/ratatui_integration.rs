//! Headless visual & mouse-driven integration tests for `dockspace-ratatui-demo` v0.3.0.

use std::collections::BTreeMap;
use std::time::Duration;

use dockspace::{
    DockLayout, DockNode, DockRoot, DockSurface, DragSource, FloatingId, FloatingSpec, ItemId,
    LogicalPoint, LogicalRect, MAIN_ROOT, MAIN_SURFACE, RootId, TabKey,
};
use dockspace_ratatui_demo::{
    CELL_HEIGHT, CELL_WIDTH, DemoPane, RatatuiDockApp, cell_to_logical_point,
    logical_point_to_cell, logical_to_rect, split_status_bar,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::Color;

fn mouse(kind: MouseEventKind, point: LogicalPoint) -> MouseEvent {
    let (column, row) = logical_point_to_cell(point);
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn mouse_cell(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

fn render(terminal: &mut Terminal<TestBackend>, app: &mut RatatuiDockApp) -> String {
    let area = terminal.get_frame().area();
    let (dock_area, _) = split_status_bar(area);
    let layout = app.solve(dock_area).expect("solve");
    terminal
        .draw(|frame| app.draw(frame, &layout))
        .expect("draw");
    let buf = terminal.backend().buffer();
    let mut text = String::new();
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            text.push_str(buf[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

fn center(rect: LogicalRect) -> LogicalPoint {
    rect.center()
}

#[test]
fn ratatui_v030_renders_switches_tabs_toggles_edge_dock_and_blocks_modal() {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("term");
    let mut app = RatatuiDockApp::demo().expect("demo");

    let screen = render(&mut terminal, &mut app);
    assert!(screen.contains("editor.rs"));
    assert!(screen.contains("Cargo.toml"));
    assert!(screen.contains("Terminal"));
    assert!(screen.contains("dockspace v0.3.0 + ratatui"));
    assert!(!screen.contains("EdgeDock drawer opened"));

    // Locate Cargo.toml tab via `dockspace_chrome::SolvedTabStrip`.
    let manifest_tab_pt = app
        .last_strips()
        .values()
        .flat_map(|s| s.tabs.iter())
        .find(|t| t.key == TabKey::Item(ItemId::const_new::<2>()))
        .map(|t| center(t.visible_bounds))
        .expect("Cargo.toml tab visible");

    // Modal blocks clicks inside its area.
    app.toggle_modal();
    let modal_screen = render(&mut terminal, &mut app);
    assert!(modal_screen.contains("Modal Overlay"));
    let modal_rect = app
        .modal_rect(split_status_bar(terminal.get_frame().area()).0)
        .expect("modal rect");
    let blocked_pt = cell_to_logical_point(modal_rect.x + 2, modal_rect.y + 1);
    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), blocked_pt))
        .expect("down");
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), blocked_pt))
        .expect("up");
    assert!(
        app.dockspace()
            .item_location(ItemId::const_new::<1>())
            .expect("loc")
            .active
    );

    // Close modal and click Cargo.toml tab.
    app.toggle_modal();
    let _ = render(&mut terminal, &mut app);
    app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        manifest_tab_pt,
    ))
    .expect("down");
    app.handle_mouse(mouse(
        MouseEventKind::Up(MouseButton::Left),
        manifest_tab_pt,
    ))
    .expect("up");
    let after_tab = render(&mut terminal, &mut app);
    assert!(after_tab.contains("dockspace_chrome = \"0.3.0\""));

    // Toggle collapsible bottom edge dock open.
    app.toggle_bottom_dock();
    let after_dock = render(&mut terminal, &mut app);
    assert!(after_dock.contains("EdgeDock drawer opened!"));

    // Event & effect queues stay bounded (drained at unified sync points).
    assert!(app.dockspace_mut().drain_events().is_empty());
    assert!(app.dockspace_mut().drain_effects().is_empty());
}

#[test]
fn half_cell_rasterization_matches_cell_center_hit_testing_exactly() {
    let clip = Rect::new(0, 0, 20, 10);
    let half_cell = LogicalRect::new(CELL_WIDTH * 0.5, CELL_HEIGHT * 0.5, CELL_WIDTH, CELL_HEIGHT)
        .expect("rect");
    let drawn = logical_to_rect(half_cell, clip).expect("drawn rect");
    assert_eq!(drawn, Rect::new(0, 0, 1, 1));

    // Every drawn cell's center MUST be contained in `half_cell`, and adjacent cells MUST NOT be.
    for row in 0..5 {
        for col in 0..5 {
            let pt = cell_to_logical_point(col, row);
            let inside_rect = col >= drawn.left()
                && col < drawn.right()
                && row >= drawn.top()
                && row < drawn.bottom();
            assert_eq!(
                half_cell.contains(pt),
                inside_rect,
                "mismatch at cell ({col}, {row})"
            );
        }
    }
}

#[test]
fn release_inside_modal_cancels_active_splitter_resize_and_modal_open_cancels_drag() {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("term");
    let mut app = RatatuiDockApp::demo().expect("demo");
    let (dock_area, _) = split_status_bar(terminal.get_frame().area());

    // Open modal first, then grab the vertical splitter exposed ABOVE the centered modal.
    app.toggle_modal();
    let layout = app.solve(dock_area).expect("solve");
    let modal = app.modal_rect(dock_area).expect("modal");
    let splitter = layout
        .main
        .as_ref()
        .expect("main")
        .splitters
        .first()
        .expect("vertical splitter");
    let sp_rect = logical_to_rect(splitter.hit_bounds, dock_area).expect("splitter cell");
    // Row 2 is well above centered modal (modal starts near row 11).
    let press_row = 2;
    assert!(press_row < modal.top());

    app.handle_mouse(mouse_cell(
        MouseEventKind::Down(MouseButton::Left),
        sp_rect.x,
        press_row,
    ))
    .expect("press exposed splitter");
    assert!(
        app.dockspace().is_resizing(),
        "expected resize to start on exposed splitter"
    );

    // Move pointer into modal and release Left button inside modal.
    app.handle_mouse(mouse_cell(
        MouseEventKind::Drag(MouseButton::Left),
        modal.x + 2,
        modal.y + 2,
    ))
    .expect("drag inside modal");
    app.handle_mouse(mouse_cell(
        MouseEventKind::Up(MouseButton::Left),
        modal.x + 2,
        modal.y + 2,
    ))
    .expect("release inside modal");
    assert!(
        !app.dockspace().is_resizing(),
        "releasing inside modal MUST terminate active resize"
    );

    // Closing modal, starting a drag, and opening modal mid-drag MUST cancel the drag.
    app.toggle_modal();
    let _ = app.solve(dock_area).expect("solve");
    let tabs_node = app.last_strips().keys().copied().next().expect("tabs node");
    app.dockspace_mut()
        .begin_drag(
            DragSource::Tab {
                tabs: tabs_node,
                key: TabKey::Item(ItemId::const_new::<1>()),
            },
            LogicalPoint::ZERO,
            None,
        )
        .expect("begin drag");
    assert!(app.dockspace().is_dragging());
    app.toggle_modal();
    assert!(
        !app.dockspace().is_dragging(),
        "opening modal MUST cancel active drag"
    );
}

#[test]
fn contained_float_z_order_occludes_background_drawing_and_clicks() {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("term");
    let bg_a = ItemId::const_new::<1>();
    let bg_b = ItemId::const_new::<2>();
    let fl_item = ItemId::const_new::<3>();

    let main_root = DockRoot::new(MAIN_ROOT, DockNode::central_tabs([bg_a, bg_b]));
    let float_spec = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<20>(), DockNode::tabs([fl_item]))
            .with_title("FrontFloat"),
        LogicalRect::new(0.0, 0.0, CELL_WIDTH * 40.0, CELL_HEIGHT * 12.0).expect("float bounds"),
    );
    let surface = DockSurface::new(MAIN_SURFACE, main_root).with_floating(float_spec);
    let layout = DockLayout::new([surface]).expect("layout");

    let mut panes = BTreeMap::new();
    panes.insert(
        bg_a,
        DemoPane {
            title: "BgAlpha".into(),
            body: "BG_ALPHA_BODY".into(),
            accent: Color::Cyan,
        },
    );
    panes.insert(
        bg_b,
        DemoPane {
            title: "BgBeta".into(),
            body: "BG_BETA_BODY".into(),
            accent: Color::Yellow,
        },
    );
    panes.insert(
        fl_item,
        DemoPane {
            title: "FloatDoc".into(),
            body: "FLOAT_DOC_UNIQUE_TEXT".into(),
            accent: Color::Green,
        },
    );

    let mut app = RatatuiDockApp::from_layout(layout, panes).expect("app");
    let screen = render(&mut terminal, &mut app);
    assert!(
        screen.contains("FrontFloat"),
        "floating title must be visible above background"
    );
    assert!(
        screen.contains("FLOAT_DOC_UNIQUE_TEXT"),
        "floating pane body must not be erased by background panes"
    );

    // Clicking over the covered background tab `BgBeta` (inside floating bounds [0..40, 0..12])
    // must be occluded by the floating window and MUST NOT switch the background tab!
    let bg_beta_pt = app
        .last_strips()
        .values()
        .flat_map(|s| s.tabs.iter())
        .find(|t| t.key == TabKey::Item(bg_b))
        .map(|t| center(t.visible_bounds))
        .expect("BgBeta strip exists");
    assert!(
        bg_beta_pt.x() < CELL_WIDTH * 40.0 && bg_beta_pt.y() < CELL_HEIGHT * 12.0,
        "test setup requires BgBeta to sit behind FrontFloat"
    );

    app.handle_mouse(mouse(MouseEventKind::Down(MouseButton::Left), bg_beta_pt))
        .expect("click overlapped region");
    app.handle_mouse(mouse(MouseEventKind::Up(MouseButton::Left), bg_beta_pt))
        .expect("release");

    assert!(
        app.dockspace().item_location(bg_a).expect("bg_a").active,
        "background tab behind floating window must NOT be clicked through"
    );
}

#[test]
fn narrow_terminal_overflow_menu_and_wheel_select_overflowed_last_tab() {
    let mut terminal = Terminal::new(TestBackend::new(34, 20)).expect("narrow term");
    let ids: Vec<ItemId> = (1..=6).map(|id| ItemId::try_from(id).unwrap()).collect();
    let main_root = DockRoot::new(MAIN_ROOT, DockNode::central_tabs(ids.clone()));
    let layout = DockLayout::new([DockSurface::new(MAIN_SURFACE, main_root)]).expect("layout");
    let mut panes = BTreeMap::new();
    for (idx, id) in ids.iter().enumerate() {
        panes.insert(
            *id,
            DemoPane {
                title: format!("Document{idx}"),
                body: format!("UNIQUE_BODY_FOR_TAB_{idx}"),
                accent: Color::Cyan,
            },
        );
    }
    let mut app = RatatuiDockApp::from_layout(layout, panes).expect("app");
    let screen = render(&mut terminal, &mut app);
    assert!(
        screen.contains('▼'),
        "narrow overflowing tab strip must render overflow menu button ▼"
    );

    // Wheel scroll advances scroll offset.
    let strip_before = app.last_strips().values().next().expect("strip").clone();
    assert!(strip_before.max_scroll_offset > 0.0);
    let header_pt = center(strip_before.header_bounds);
    app.handle_mouse(mouse(MouseEventKind::ScrollDown, header_pt))
        .expect("wheel scroll");
    let _ = render(&mut terminal, &mut app);
    let strip_after = app.last_strips().values().next().expect("strip").clone();
    assert!(strip_after.scroll_offset > strip_before.scroll_offset);

    // Click ▼ overflow menu button to open popup, then select the last tab (Document5).
    let menu_btn = strip_after
        .overflow_menu
        .expect("overflow menu button bounds");
    app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        center(menu_btn),
    ))
    .expect("open overflow popup");
    let popup_screen = render(&mut terminal, &mut app);
    assert!(
        popup_screen.contains("Document5"),
        "overflow popup must list overflowed last tab"
    );
    let (_, popup) = app.overflow_popup().expect("popup open");
    let last_row = popup
        .rows
        .iter()
        .find(|r| r.key == TabKey::Item(ItemId::const_new::<6>()))
        .and_then(|r| r.visible_bounds)
        .expect("Document5 row visible in popup");
    app.handle_mouse(mouse(
        MouseEventKind::Down(MouseButton::Left),
        center(last_row),
    ))
    .expect("click Document5 in popup");

    let final_screen = render(&mut terminal, &mut app);
    assert!(final_screen.contains("UNIQUE_BODY_FOR_TAB_5"));
    assert!(app.overflow_popup().is_none());
    assert!(app.dockspace_mut().drain_events().is_empty());
}

#[test]
fn hover_tab_dwell_activates_inactive_tab_when_timers_poll() {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("term");
    let mut app = RatatuiDockApp::demo().expect("demo");
    let _ = render(&mut terminal, &mut app);

    // Outline (ItemId 4) is inactive in the right Tabs container (Terminal = ItemId 3 is active).
    assert!(
        !app.dockspace()
            .item_location(ItemId::const_new::<4>())
            .expect("loc")
            .active
    );

    let editor_pt = app
        .last_strips()
        .values()
        .flat_map(|s| s.tabs.iter())
        .find(|t| t.key == TabKey::Item(ItemId::const_new::<1>()))
        .map(|t| center(t.visible_bounds))
        .expect("editor.rs tab");
    let outline_pt = app
        .last_strips()
        .values()
        .flat_map(|s| s.tabs.iter())
        .find(|t| t.key == TabKey::Item(ItemId::const_new::<4>()))
        .map(|t| center(t.visible_bounds))
        .expect("Outline tab");

    let t0 = Duration::from_secs(1);
    app.handle_mouse_at(
        mouse(MouseEventKind::Down(MouseButton::Left), editor_pt),
        t0,
    )
    .expect("press editor");
    // Drag straight over inactive Outline tab (well past 1-cell threshold).
    app.handle_mouse_at(
        mouse(MouseEventKind::Drag(MouseButton::Left), outline_pt),
        t0 + Duration::from_millis(50),
    )
    .expect("hover over Outline");
    assert!(app.dockspace().is_dragging());
    assert!(
        app.dockspace().next_timer_deadline().is_some(),
        "hovering an inactive tab during drag MUST arm the hover-tab dwell timer"
    );

    // Advance timer past dwell threshold without any extra mouse movement!
    let changed = app.poll_timers_at(t0 + Duration::from_secs(2));
    assert!(changed, "poll_timers_at must fire dwell activation");
    assert!(
        app.dockspace()
            .item_location(ItemId::const_new::<4>())
            .expect("loc")
            .active,
        "Outline tab must become active after hover dwell expires"
    );
}
