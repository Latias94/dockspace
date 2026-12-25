//! Headless visual & mouse-driven integration tests for `dockspace-ratatui-demo`.

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use dockspace::{
    ActiveResizeTarget, Axis, ClosePolicy, DockLayout, DockNode, DockRoot, DockSide, DockSurface,
    EdgeDockMode, EdgeDockSpec, FloatingId, FloatingSpec, GridShape, ItemId, ItemPolicyRule,
    LogicalPoint, LogicalRect, MAIN_ROOT, MAIN_SURFACE, NodeId, ResizeEdge, RootId, SurfaceId,
    TabKey,
};
use dockspace_chrome::{PopupMenuHit, TabStripHit};
use dockspace_ratatui_demo::{
    CELL_HEIGHT, CELL_WIDTH, DemoPane, RatatuiDockApp, cell_to_logical_point,
    logical_point_to_cell, logical_to_rect, split_status_bar,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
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

fn send(app: &mut RatatuiDockApp, kind: MouseEventKind, point: LogicalPoint) {
    app.handle_mouse(mouse(kind, point)).expect("mouse event");
}

fn click(app: &mut RatatuiDockApp, point: LogicalPoint) {
    send(app, MouseEventKind::Down(MouseButton::Left), point);
    send(app, MouseEventKind::Up(MouseButton::Left), point);
}

fn offset(point: LogicalPoint, columns: f64, rows: f64) -> LogicalPoint {
    LogicalPoint::new(
        point.x() + columns * CELL_WIDTH,
        point.y() + rows * CELL_HEIGHT,
    )
    .unwrap()
}

fn tab_point(app: &RatatuiDockApp, item: ItemId) -> LogicalPoint {
    app.last_strips()
        .values()
        .flat_map(|strip| &strip.tabs)
        .find(|tab| tab.key == TabKey::Item(item))
        .expect("visible tab")
        .visible_bounds
        .center()
}

fn tab_items(app: &RatatuiDockApp, node: NodeId) -> Vec<ItemId> {
    app.dockspace()
        .tabs_members(node)
        .expect("tab container")
        .iter()
        .map(|member| member.key.item().expect("item tab"))
        .collect()
}

#[test]
fn renders_switches_tabs_and_opens_edge_dock_by_click() {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("term");
    let mut app = RatatuiDockApp::demo().expect("demo");

    let screen = render(&mut terminal, &mut app);
    assert!(screen.contains("editor.rs"));
    assert!(screen.contains("Cargo.toml"));
    assert!(screen.contains("Terminal"));
    assert!(screen.contains("dockspace v0.11 + ratatui"));
    assert!(!screen.contains("EdgeDock drawer opened"));

    let manifest = tab_point(&app, ItemId::const_new::<2>());
    click(&mut app, manifest);
    let after_tab = render(&mut terminal, &mut app);
    assert!(after_tab.contains("dockspace_chrome = \"0.11\""));

    let (dock_area, _) = split_status_bar(terminal.get_frame().area());
    let collapsed = app.solve(dock_area).expect("solve").edge_docks[0]
        .collapsed_strip_bounds
        .expect("collapsed strip");
    click(&mut app, collapsed.center());
    let after_dock = render(&mut terminal, &mut app);
    assert!(after_dock.contains("EdgeDock drawer opened!"));
    assert!(
        app.dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom)
    );

    let layout = app.solve(dock_area).expect("solve open dock");
    let dock = &layout.edge_docks[0];
    let before_height = dock.bounds.height();
    let handle =
        logical_to_rect(dock.resize_handle.expect("handle"), dock_area).expect("handle cell");
    let start = cell_to_logical_point(handle.x + handle.width / 2, handle.y);
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    assert_eq!(
        app.dockspace().active_resize_target(),
        Some(ActiveResizeTarget::EdgeDock {
            surface: MAIN_SURFACE,
            side: DockSide::Bottom,
        })
    );
    let release = LogicalPoint::new(start.x(), start.y() - 3.0 * CELL_HEIGHT).unwrap();
    send(&mut app, MouseEventKind::Up(MouseButton::Left), release);
    let resized = app.solve(dock_area).expect("solve resized dock");
    assert_eq!(
        resized.edge_docks[0].bounds.height(),
        before_height + 3.0 * CELL_HEIGHT
    );
    assert!(!app.dockspace().is_resizing());

    // Event & effect queues stay bounded (drained at unified sync points).
    assert!(app.dockspace_mut().drain_events().is_empty());
    assert!(app.dockspace_mut().drain_effects().is_empty());
}

#[test]
fn tab_drag_commits_release_cell_and_live_shift_modifiers() {
    let mut app = RatatuiDockApp::demo().expect("demo");
    let dock_area = Rect::new(0, 0, 100, 29);
    app.solve(dock_area).expect("solve");
    let [editor, manifest, terminal, outline] =
        [1, 2, 3, 4].map(|id| ItemId::try_from(id).unwrap());
    let left = app.dockspace().item_location(editor).expect("editor").node;
    let right = app
        .dockspace()
        .item_location(terminal)
        .expect("terminal")
        .node;
    assert_eq!(tab_items(&app, left), [editor, manifest]);
    assert_eq!(tab_items(&app, right), [terminal, outline]);

    // The last drag event is before the second tab's midpoint. Release after both tabs.
    let start = tab_point(&app, editor);
    let before_manifest_midpoint = offset(tab_point(&app, manifest), -2.0, 0.0);
    let after_manifest = app.last_strips()[&left]
        .trailing_space
        .expect("trailing space")
        .center();
    assert_ne!(
        logical_point_to_cell(before_manifest_midpoint),
        logical_point_to_cell(after_manifest)
    );
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    send(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        before_manifest_midpoint,
    );
    assert!(app.dockspace().is_dragging());
    assert_eq!(tab_items(&app, left), [editor, manifest]);
    send(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        after_manifest,
    );
    assert_eq!(tab_items(&app, left), [manifest, editor]);
    assert!(!app.dockspace().is_dragging());

    // Shift was held during Drag, then released. The item docks at the release gap.
    app.solve(dock_area).expect("reordered strips");
    let start = tab_point(&app, editor);
    let insert_before_terminal = offset(tab_point(&app, terminal), -2.0, 0.0);
    let mut drag = mouse(
        MouseEventKind::Drag(MouseButton::Left),
        insert_before_terminal,
    );
    drag.modifiers = KeyModifiers::SHIFT;
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    app.handle_mouse(drag).expect("shift-drag over right strip");
    send(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        insert_before_terminal,
    );
    assert_eq!(tab_items(&app, left), [manifest]);
    assert_eq!(tab_items(&app, right), [editor, terminal, outline]);
    assert_eq!(app.dockspace().item_location(editor).unwrap().node, right);

    // Pressing Shift only on release turns a pending cross-container drop into a float.
    app.solve(dock_area).expect("merged strips");
    let start = tab_point(&app, editor);
    let drag_at = tab_point(&app, manifest);
    let release_at = offset(drag_at, 2.0, 0.0);
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), drag_at);
    let mut release = mouse(MouseEventKind::Up(MouseButton::Left), release_at);
    release.modifiers = KeyModifiers::SHIFT;
    app.handle_mouse(release)
        .expect("shift-release over left strip");
    let floating = app
        .dockspace()
        .item_location(editor)
        .unwrap()
        .floating
        .expect("floated editor");
    let bounds = app
        .dockspace()
        .floating_bounds(MAIN_SURFACE, floating)
        .unwrap();
    assert_eq!(
        bounds.min(),
        cell_to_logical_point(release.column, release.row)
    );
    assert_eq!(tab_items(&app, left), [manifest]);
    assert_eq!(tab_items(&app, right), [terminal, outline]);
    assert!(!app.dockspace().is_dragging());
}

#[test]
fn splitter_resize_commits_the_release_cell() {
    let mut app = RatatuiDockApp::demo().expect("demo");
    let area = Rect::new(0, 0, 100, 29);
    let before = app.solve(area).expect("solve");
    let before_layout = app.dockspace().to_layout();
    let splitter = before.main.as_ref().unwrap().splitters[0];
    let start = splitter.hit_bounds.center();
    let drag_at = offset(start, 3.0, 0.0);
    let release_at = offset(start, -6.0, 0.0);
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    assert_eq!(
        app.dockspace().active_resize_target(),
        Some(ActiveResizeTarget::Splitter(splitter.id))
    );
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), drag_at);
    let during = app.solve(area).expect("preview").main.unwrap().splitters[0];
    assert!((during.draw_bounds.x() - (splitter.draw_bounds.x() + 3.0 * CELL_WIDTH)).abs() < 1e-6);
    send(&mut app, MouseEventKind::Up(MouseButton::Left), release_at);
    let after = app.solve(area).expect("commit").main.unwrap().splitters[0];
    assert!((after.draw_bounds.x() - (splitter.draw_bounds.x() - 6.0 * CELL_WIDTH)).abs() < 1e-6);
    assert!(!app.dockspace().is_resizing());
    assert_ne!(app.dockspace().to_layout(), before_layout);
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
fn modal_occludes_a_real_splitter_cell_and_cancels_resize_on_release() {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("term");
    let mut app = RatatuiDockApp::demo().expect("demo");
    let (dock_area, _) = split_status_bar(terminal.get_frame().area());
    let layout = app.solve(dock_area).expect("solve");
    let before = app.dockspace().to_layout();
    let splitter = layout.main.as_ref().unwrap().splitters[0];
    let sp_rect = logical_to_rect(splitter.hit_bounds, dock_area).expect("splitter cell");

    app.toggle_modal();
    assert!(render(&mut terminal, &mut app).contains("Modal Overlay"));
    let modal = app.modal_rect(dock_area).expect("modal");
    let overlap = sp_rect.intersection(modal);
    assert!(
        !overlap.is_empty(),
        "test needs a splitter cell inside the modal"
    );
    let covered = cell_to_logical_point(overlap.x, overlap.y);
    send(&mut app, MouseEventKind::Down(MouseButton::Left), covered);
    assert!(!app.dockspace().is_resizing());
    send(&mut app, MouseEventKind::Up(MouseButton::Left), covered);

    app.toggle_modal();
    app.solve(dock_area).expect("unoccluded");
    send(&mut app, MouseEventKind::Down(MouseButton::Left), covered);
    assert_eq!(
        app.dockspace().active_resize_target(),
        Some(ActiveResizeTarget::Splitter(splitter.id))
    );
    app.toggle_modal();
    assert!(!app.dockspace().is_resizing());
    app.solve(dock_area).expect("occluded again");

    // The same splitter is still operable above the modal. Releasing inside rolls back the preview.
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
    app.handle_mouse(mouse_cell(
        MouseEventKind::Drag(MouseButton::Left),
        sp_rect.x + 4,
        press_row,
    ))
    .expect("resize above modal");
    let preview = app.solve(dock_area).expect("preview");
    assert_ne!(
        preview.main.unwrap().splitters[0].draw_bounds,
        splitter.draw_bounds
    );

    send(&mut app, MouseEventKind::Up(MouseButton::Left), covered);
    assert!(
        !app.dockspace().is_resizing(),
        "releasing inside modal MUST terminate active resize"
    );

    assert_eq!(app.dockspace().to_layout(), before);
    assert_eq!(app.solve(dock_area).expect("restored").main, layout.main);
}

#[test]
fn auto_hidden_floating_strip_is_retired_before_the_next_draw() {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let main = DockRoot::new(
        MAIN_ROOT,
        DockNode::central_tabs([ItemId::const_new::<3>()]),
    );
    let float = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<2>(), DockNode::tabs([a, b])).with_title("Tools"),
        LogicalRect::new(0.0, 0.0, CELL_WIDTH * 40.0, CELL_HEIGHT * 12.0).unwrap(),
    );
    let layout =
        DockLayout::new([DockSurface::new(MAIN_SURFACE, main).with_floating(float)]).unwrap();
    let mut app = RatatuiDockApp::from_layout(layout, BTreeMap::new()).unwrap();
    render(&mut terminal, &mut app);
    let node = app.dockspace().item_location(a).unwrap().node;
    assert_eq!(app.last_strips()[&node].tabs.len(), 2);
    app.dockspace_mut()
        .request_close(dockspace::CloseScope::Item(b))
        .unwrap();
    let screen = render(&mut terminal, &mut app);
    assert!(screen.contains("Tools"));
    assert!(app.dockspace().has_tabs(node));
    assert!(!app.last_strips().contains_key(&node));
    assert!(app.overflow_popup().is_none());
}

#[test]
fn rapid_scroll_presses_each_advance_the_strip() {
    let area = Rect::new(0, 0, 32, 20);
    let ids = (1..=20).map(|id| ItemId::try_from(id).unwrap());
    let mut app = RatatuiDockApp::from_layout(
        DockLayout::single(DockNode::central_tabs(ids)),
        BTreeMap::new(),
    )
    .unwrap();
    let node = app.solve(area).unwrap().main.unwrap().tabs[0].node;
    for ms in [0, 80, 160] {
        let strip = &app.last_strips()[&node];
        let point = strip.scroll_forward.unwrap().center();
        let before = strip.scroll_offset;
        for (dt, kind) in [
            (0, MouseEventKind::Down(MouseButton::Left)),
            (25, MouseEventKind::Up(MouseButton::Left)),
        ] {
            app.handle_mouse_at(mouse(kind, point), Duration::from_millis(ms + dt))
                .unwrap();
        }
        app.solve(area).unwrap();
        assert!(app.last_strips()[&node].scroll_offset > before);
    }
    app.dockspace_mut().policy_mut().locked = true;
    app.solve(area).unwrap();
    assert!(
        app.last_strips()[&node]
            .tabs
            .iter()
            .all(|tab| tab.close_slot().is_none())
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
        .map(|t| t.visible_bounds.center())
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
fn trailing_drop_marker_stays_in_the_last_viewport_cell() {
    // Three eight-cell tabs and two spaces exactly fill 26 columns. Also test
    // a neighboring split, full navigation controls, and a lone menu button.
    for width in [26, 53, 20, 7] {
        let [a, b, c, d] = [1, 2, 3, 4].map(|id| ItemId::try_from(id).unwrap());
        let tabs = DockNode::central_tabs([a, b, c]);
        let root = if width == 53 {
            DockNode::split(Axis::Horizontal, [(tabs, 0.5), (DockNode::tabs([d]), 0.5)]).unwrap()
        } else {
            tabs
        };
        let mut app =
            RatatuiDockApp::from_layout(DockLayout::single(root), BTreeMap::new()).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
        render(&mut terminal, &mut app);
        let node = app.dockspace().item_location(a).unwrap().node;
        let strip = &app.last_strips()[&node];
        let header = strip.header_bounds.center();
        let steps = (strip.max_scroll_offset / (4.0 * CELL_WIDTH)).ceil() as usize;
        for _ in 0..steps {
            send(&mut app, MouseEventKind::ScrollDown, header);
            render(&mut terminal, &mut app);
        }
        let before = terminal.backend().buffer().clone();
        let strip = &app.last_strips()[&node];
        assert_eq!(strip.overflow_menu.is_some(), width < 26);
        let viewport = logical_to_rect(strip.viewport, before.area).unwrap();
        let last = (viewport.right() - 1, viewport.y);
        let end = cell_to_logical_point(last.0, last.1);
        assert_eq!(strip.drop_index_at(end), 3);
        let start = strip.tabs[0].visible_bounds.center();
        send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
        send(&mut app, MouseEventKind::Drag(MouseButton::Left), end);
        render(&mut terminal, &mut app);
        let after = terminal.backend().buffer();
        assert_eq!(after[last].symbol(), "┃", "width {width}");
        for x in viewport.right()..width {
            assert_eq!(
                after[(x, viewport.y)],
                before[(x, viewport.y)],
                "width {width}, x {x}"
            );
        }
    }
}

#[test]
fn overflow_opens_on_an_offscreen_selection_and_hits_only_visible_rows() {
    let ids: Vec<_> = (1..=18).map(|id| ItemId::try_from(id).unwrap()).collect();
    let last = TabKey::Item(ids[17]);
    let layout =
        DockLayout::single(DockNode::central_tabs(ids.iter().copied())).with_hidden_items([ids[1]]);
    let mut app = RatatuiDockApp::from_layout(layout, BTreeMap::new()).unwrap();
    let node = app.dockspace().item_location(ids[0]).unwrap().node;
    app.dockspace_mut().select_tab(node, last).unwrap();
    let mut terminal = Terminal::new(TestBackend::new(34, 16)).unwrap();
    render(&mut terminal, &mut app);
    let strip = &app.last_strips()[&node];
    assert!(strip.hidden_tabs.contains(&last));
    let button = strip.overflow_menu.unwrap().center();
    click(&mut app, button);
    let screen = render(&mut terminal, &mut app);
    let (_, popup) = app.overflow_popup().unwrap();
    assert!(popup.scroll_offset > 0.0);
    let selected = popup.row(last).unwrap();
    assert!(selected.selected);
    assert_eq!((selected.member_ordinal, selected.row_index), (17, 16));
    assert!(screen.contains("Tab 18"));
    assert_eq!(selected.visible_bounds, Some(selected.bounds));
    let bounds = logical_to_rect(popup.bounds, terminal.backend().buffer().area).unwrap();
    let border = cell_to_logical_point(bounds.x, bounds.y);
    assert_eq!(popup.hit_test(border), None);
    click(&mut app, border);
    let (_, popup) = app.overflow_popup().expect("border leaves popup open");
    let row = popup.row(TabKey::Item(ids[16])).unwrap();
    let point = row.visible_bounds.unwrap().center();
    assert_eq!(popup.hit_test(point), Some(PopupMenuHit::RowBody(row.key)));
    click(&mut app, point);
    assert!(app.overflow_popup().is_none());
    assert!(app.dockspace().item_location(ids[16]).unwrap().active);
}

#[test]
fn short_overflow_menus_leave_the_text_row_borderless() {
    for height in [3, 4] {
        let mut terminal = Terminal::new(TestBackend::new(22, height)).unwrap();
        let ids = [1, 2, 3, 4].map(|id| ItemId::try_from(id).unwrap());
        let mut app = RatatuiDockApp::from_layout(
            DockLayout::single(DockNode::central_tabs(ids)),
            BTreeMap::new(),
        )
        .unwrap();
        render(&mut terminal, &mut app);
        let button = app
            .last_strips()
            .values()
            .next()
            .unwrap()
            .overflow_menu
            .unwrap()
            .center();
        click(&mut app, button);
        render(&mut terminal, &mut app);
        let (_, popup) = app.overflow_popup().unwrap();
        let buffer = terminal.backend().buffer();
        let rect = logical_to_rect(popup.bounds, buffer.area).unwrap();
        assert_eq!(rect.height, height - 2);
        let text: String = (rect.y..rect.bottom())
            .flat_map(|y| (rect.x..rect.right()).map(move |x| buffer[(x, y)].symbol()))
            .collect();
        assert!(text.contains("Tab 1"), "{text}");
        assert!(!text.contains(['┌', '└', '│', '─']), "{text}");
    }
}

#[test]
fn narrow_overflow_menus_keep_tab_labels_visible_inside_the_border() {
    for (width, labels) in [(4, ["Ta", "Ta"]), (8, ["Tab 1", "Tab 2"])] {
        let mut terminal = Terminal::new(TestBackend::new(width, 12)).unwrap();
        let ids = [1, 2, 3, 4].map(|id| ItemId::try_from(id).unwrap());
        let mut app = RatatuiDockApp::from_layout(
            DockLayout::single(DockNode::central_tabs(ids)),
            BTreeMap::new(),
        )
        .unwrap();
        render(&mut terminal, &mut app);
        let button = app
            .last_strips()
            .values()
            .next()
            .unwrap()
            .overflow_menu
            .unwrap();
        click(&mut app, button.center());
        let screen = render(&mut terminal, &mut app);
        let (_, popup) = app.overflow_popup().unwrap();
        let buffer = terminal.backend().buffer();
        for (item, label) in ids.into_iter().zip(labels) {
            let row = popup.row(TabKey::Item(item)).unwrap();
            let rect = logical_to_rect(row.visible_bounds.unwrap(), buffer.area).unwrap();
            let text: String = (rect.x..rect.right())
                .map(|x| buffer[(x, rect.y)].symbol())
                .collect();
            assert_eq!(text.trim(), label, "{screen}");
        }
    }
}

#[test]
fn keyboard_toggle_uses_policy_changes_before_the_next_solve() {
    let mut app = RatatuiDockApp::demo().unwrap();
    app.dockspace_mut().policy_mut().allow_edge_dock_toggle = false;
    let layout = app.solve(Rect::new(0, 0, 60, 24)).unwrap();
    assert!(!layout.edge_docks[0].can_expand());
    assert!(!layout.edge_docks[0].open);
    app.dockspace_mut().policy_mut().allow_edge_dock_toggle = true;
    app.toggle_bottom_dock();
    assert!(
        app.dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom)
    );
}

#[test]
fn closed_non_collapsible_drawer_expands_only_when_toggle_is_allowed() {
    for mode in [EdgeDockMode::Docked, EdgeDockMode::Island] {
        let root = DockRoot::new(
            MAIN_ROOT,
            DockNode::central_tabs([ItemId::const_new::<1>()]),
        );
        let edge = EdgeDockSpec::new(
            DockSide::Bottom,
            DockRoot::new(
                RootId::const_new::<2>(),
                DockNode::tabs([ItemId::const_new::<2>()]),
            ),
            8.0 * CELL_HEIGHT,
        )
        .with_mode(mode)
        .with_open(false)
        .with_collapsible(false);
        let layout =
            DockLayout::new([DockSurface::new(MAIN_SURFACE, root).with_edge_dock(edge)]).unwrap();
        let mut app = RatatuiDockApp::from_layout(layout, BTreeMap::new()).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(60, 24)).unwrap();
        app.dockspace_mut().policy_mut().allow_edge_dock_toggle = false;
        assert!(!render(&mut terminal, &mut app).contains("[+] Bottom dock"));
        let area = split_status_bar(terminal.get_frame().area()).0;
        let strip = app.solve(area).unwrap().edge_docks[0]
            .collapsed_strip_bounds
            .unwrap()
            .center();
        click(&mut app, strip);
        app.toggle_bottom_dock();
        assert!(
            !app.dockspace()
                .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom)
        );
        app.dockspace_mut().policy_mut().allow_edge_dock_toggle = true;
        assert!(render(&mut terminal, &mut app).contains("[+] Bottom dock"));
        click(&mut app, strip);
        let solved = app.solve(area).unwrap();
        assert!(solved.edge_docks[0].open);
        assert!(!solved.edge_docks[0].can_collapse());
        app.toggle_bottom_dock();
        assert!(
            app.dockspace()
                .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom)
        );
    }
}

#[test]
fn scrolling_overflow_menu_reveals_selected_tab_and_widening_dismisses_menu() {
    let mut terminal = Terminal::new(TestBackend::new(34, 20)).expect("narrow term");
    let ids: Vec<ItemId> = (1..=18).map(|id| ItemId::try_from(id).unwrap()).collect();
    let last = TabKey::Item(*ids.last().unwrap());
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
    render(&mut terminal, &mut app);
    assert_eq!(terminal.backend().buffer()[(33, 0)].symbol(), "v");

    // Wheel scroll advances scroll offset.
    let strip_before = app.last_strips().values().next().expect("strip").clone();
    assert!(strip_before.max_scroll_offset > 0.0);
    let header_pt = strip_before.header_bounds.center();
    app.handle_mouse(mouse(MouseEventKind::ScrollDown, header_pt))
        .expect("wheel scroll");
    let _ = render(&mut terminal, &mut app);
    let strip_after = app.last_strips().values().next().expect("strip").clone();
    assert!(strip_after.scroll_offset > strip_before.scroll_offset);

    let menu_btn = strip_after
        .overflow_menu
        .expect("overflow menu button bounds");
    click(&mut app, menu_btn.center());
    let popup_screen = render(&mut terminal, &mut app);
    assert!(popup_screen.contains("Document0"));
    let (_, popup) = app.overflow_popup().expect("popup open");
    assert!(popup.max_scroll_offset > 0.0);
    assert!(popup.rows.last().unwrap().visible_bounds.is_none());
    assert!(strip_after.hidden_tabs.contains(&last));
    let popup_point = popup.viewport.center();
    for _ in &ids {
        send(&mut app, MouseEventKind::ScrollDown, popup_point);
    }
    let (_, popup) = app.overflow_popup().expect("popup still open");
    assert_eq!(popup.scroll_offset, popup.max_scroll_offset);
    let last_row = popup.rows.last().unwrap();
    assert_eq!(last_row.key, last);
    let last_point = last_row
        .visible_bounds
        .expect("last row visible after scrolling")
        .center();
    click(&mut app, last_point);

    let final_screen = render(&mut terminal, &mut app);
    assert!(final_screen.contains("UNIQUE_BODY_FOR_TAB_17"));
    assert!(app.overflow_popup().is_none());
    let strip = app.last_strips().values().next().unwrap();
    let selected = strip
        .tabs
        .iter()
        .find(|tab| tab.key == last)
        .expect("selected last tab in strip");
    assert!(selected.selected);
    assert_eq!(selected.visible_bounds, selected.full_bounds);

    let menu_btn = strip.overflow_menu.expect("button before widening");
    click(&mut app, menu_btn.center());
    assert!(app.overflow_popup().is_some());
    let mut wide = Terminal::new(TestBackend::new(300, 20)).expect("wide terminal");
    render(&mut wide, &mut app);
    assert!(
        app.last_strips()
            .values()
            .all(|strip| strip.overflow_menu.is_none())
    );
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

    let editor_pt = tab_point(&app, ItemId::const_new::<1>());
    let outline_pt = tab_point(&app, ItemId::const_new::<4>());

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

#[test]
fn entering_modal_clears_hover_dwell_without_ending_drag() {
    let mut app = RatatuiDockApp::demo().expect("demo");
    let area = Rect::new(0, 0, 100, 29);
    app.toggle_modal();
    app.solve(area).expect("solve");
    let editor = tab_point(&app, ItemId::const_new::<1>());
    let outline_id = ItemId::const_new::<4>();
    let outline = tab_point(&app, outline_id);
    let modal = app.modal_rect(area).expect("modal");
    let covered = cell_to_logical_point(modal.x, modal.y);

    let now = Duration::from_secs(1);
    app.handle_mouse_at(mouse(MouseEventKind::Down(MouseButton::Left), editor), now)
        .unwrap();
    app.handle_mouse_at(mouse(MouseEventKind::Drag(MouseButton::Left), outline), now)
        .unwrap();
    assert!(app.dockspace().next_timer_deadline().is_some());
    app.handle_mouse_at(mouse(MouseEventKind::Drag(MouseButton::Left), covered), now)
        .unwrap();
    assert!(app.dockspace().is_dragging());
    assert_eq!(
        app.dockspace().active_drag_hover_state(),
        Some(dockspace::DragHoverState::OwnChrome)
    );
    assert!(app.dockspace().next_timer_deadline().is_none());
    assert!(!app.poll_timers_at(now + Duration::from_secs(2)));
    assert!(!app.dockspace().item_location(outline_id).unwrap().active);
    send(&mut app, MouseEventKind::Up(MouseButton::Left), covered);
    assert!(!app.dockspace().is_dragging());
}

#[test]
fn tab_navigation_controls_clear_drop_targets_and_consume_wheel_during_drag() {
    let area = Rect::new(0, 0, 32, 20);
    let ids: Vec<_> = (1..=10).map(|id| ItemId::try_from(id).unwrap()).collect();
    let mut app = RatatuiDockApp::from_layout(
        DockLayout::single(DockNode::central_tabs(ids.clone())),
        BTreeMap::new(),
    )
    .unwrap();
    let before = app.dockspace().to_layout();
    app.solve(area).expect("solve");
    let node = app.dockspace().item_location(ids[0]).unwrap().node;
    let origin = tab_point(&app, ids[0]);
    let second = tab_point(&app, ids[1]);
    let strip = &app.last_strips()[&node];
    let controls = [
        strip.scroll_backward.unwrap(),
        strip.scroll_forward.unwrap(),
        strip.overflow_menu.unwrap(),
    ];

    send(&mut app, MouseEventKind::Down(MouseButton::Left), origin);
    for control in controls {
        send(&mut app, MouseEventKind::Drag(MouseButton::Left), second);
        let overlay = app.solve(area).unwrap().overlay.expect("drag overlay");
        assert!(overlay.tab_gap.is_some());
        send(&mut app, MouseEventKind::ScrollDown, second);
        app.solve(area).expect("solve after wheel");
        assert_eq!(app.last_strips()[&node].scroll_offset, 0.0);
        send(
            &mut app,
            MouseEventKind::Drag(MouseButton::Left),
            control.center(),
        );
        assert!(app.dockspace().is_dragging());
        assert_eq!(
            app.dockspace().active_drag_hover_state(),
            Some(dockspace::DragHoverState::OwnChrome)
        );
        assert!(app.solve(area).unwrap().overlay.is_none());
    }
    send(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        controls[2].center(),
    );
    assert!(!app.dockspace().is_dragging());
    assert_eq!(app.dockspace().to_layout(), before);
}

#[test]
fn named_cjk_layout_tab_uses_display_width_and_keeps_close_cell_clickable() {
    let mut terminal = Terminal::new(TestBackend::new(38, 16)).expect("terminal");
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let title = "東西南北";
    let layout = DockLayout::single(DockNode::composed_tabs([
        DockNode::pane(a).named_tab(title),
        b.into(),
    ]));
    let mut app = RatatuiDockApp::from_layout(layout, BTreeMap::new()).unwrap();
    render(&mut terminal, &mut app);
    let tab = app
        .last_strips()
        .values()
        .next()
        .unwrap()
        .tabs
        .first()
        .unwrap();
    assert!(matches!(tab.key, TabKey::Layout(_)));
    assert_eq!(tab.full_bounds.width(), (8.0 + 2.0 + 1.0) * CELL_WIDTH);
    assert_eq!(tab.close_bounds(), tab.trailing_slot_bounds());
    let (x, y) = logical_point_to_cell(tab.close_bounds().expect("close").center());
    let buffer = terminal.backend().buffer();
    assert_eq!(buffer[(1, y)].symbol(), "東");
    assert_eq!(buffer[(7, y)].symbol(), "北");
    assert_eq!(buffer[(x, y)].symbol(), "×");
    let point = cell_to_logical_point(x, y);
    assert_eq!(
        app.last_strips().values().next().unwrap().hit_test(point),
        Some(TabStripHit::TabClose(tab.key))
    );
    click(&mut app, point);
    assert!(app.dockspace().item_location(a).is_none());
    assert!(app.dockspace().item_location(b).unwrap().active);
}

#[test]
fn custom_primary_surface_accepts_tab_drag_and_keyboard_drawer_toggle() {
    let surface = SurfaceId::const_new::<64>();
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let logs = ItemId::const_new::<3>();
    let root = DockRoot::new(RootId::const_new::<20>(), DockNode::central_tabs([a, b]));
    let edge = EdgeDockSpec::new(
        DockSide::Bottom,
        DockRoot::new(RootId::const_new::<21>(), DockNode::tabs([logs])),
        8.0 * CELL_HEIGHT,
    )
    .with_open(false);
    let layout = DockLayout::new([DockSurface::new(surface, root).with_edge_dock(edge)]).unwrap();
    let mut app = RatatuiDockApp::from_layout(layout, BTreeMap::new()).unwrap();
    let area = Rect::new(0, 0, 50, 23);
    assert_eq!(
        app.solve(area).expect("custom surface solve").surface,
        surface
    );
    app.toggle_bottom_dock();
    assert!(app.dockspace().is_edge_dock_open(surface, DockSide::Bottom));
    app.solve(area).expect("solve open dock");
    let node = app.dockspace().item_location(a).unwrap().node;
    let start = tab_point(&app, a);
    let end = app.last_strips()[&node].trailing_space.unwrap().center();
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), end);
    send(&mut app, MouseEventKind::Up(MouseButton::Left), end);
    assert_eq!(tab_items(&app, node), [b, a]);
}

#[test]
fn grid_junction_click_resizes_both_axes() {
    let mut terminal = Terminal::new(TestBackend::new(56, 23)).unwrap();
    let (area, _) = split_status_bar(terminal.get_frame().area());
    let grid = DockNode::grid(
        GridShape::Fixed {
            rows: NonZeroUsize::new(2).unwrap(),
            columns: NonZeroUsize::new(2).unwrap(),
        },
        (1..=4).map(|id| DockNode::pane(ItemId::try_from(id).unwrap())),
    )
    .unwrap();
    let mut app = RatatuiDockApp::from_layout(DockLayout::single(grid), BTreeMap::new()).unwrap();
    let before = app.solve(area).unwrap().main.unwrap();
    let junction = &before.junctions[0];
    assert!(junction.has_horizontal && junction.has_vertical);
    let hit = logical_to_rect(junction.hit_bounds, area).unwrap();
    let cell = (hit.x + hit.width / 2, hit.y + hit.height / 2);
    render(&mut terminal, &mut app);
    assert_eq!(terminal.backend().buffer()[cell].symbol(), "┼");
    let start = cell_to_logical_point(cell.0, cell.1);
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    assert_eq!(
        app.dockspace().active_resize_target(),
        Some(ActiveResizeTarget::Junction(junction.id.clone()))
    );
    let release = offset(start, 4.0, 2.0);
    send(&mut app, MouseEventKind::Up(MouseButton::Left), release);
    let after = app.solve(area).unwrap().main.unwrap();
    let old_pane = before.panes[0].layout_bounds;
    let new_pane = after.panes[0].layout_bounds;
    assert!((new_pane.width() - old_pane.width() - 4.0 * CELL_WIDTH).abs() < 1e-6);
    assert!((new_pane.height() - old_pane.height() - 2.0 * CELL_HEIGHT).abs() < 1e-6);
    assert!(!app.dockspace().is_resizing());
}

fn floating_app(bounds: LogicalRect, pane: DemoPane) -> RatatuiDockApp {
    let item = ItemId::const_new::<2>();
    let main = DockRoot::new(
        MAIN_ROOT,
        DockNode::central_tabs([ItemId::const_new::<1>()]),
    );
    let floating = FloatingSpec::new(
        FloatingId::const_new::<1>(),
        DockRoot::new(RootId::const_new::<20>(), DockNode::pane(item)).with_title("Scratch"),
        bounds,
    );
    let layout =
        DockLayout::new([DockSurface::new(MAIN_SURFACE, main).with_floating(floating)]).unwrap();
    RatatuiDockApp::from_layout(layout, BTreeMap::from([(item, pane)])).unwrap()
}

#[test]
fn all_eight_floating_resize_handles_commit_their_edges() {
    let area = Rect::new(0, 0, 60, 26);
    let initial = LogicalRect::new(
        12.0 * CELL_WIDTH,
        4.0 * CELL_HEIGHT,
        28.0 * CELL_WIDTH,
        12.0 * CELL_HEIGHT,
    )
    .unwrap();
    let id = FloatingId::const_new::<1>();
    for edge in ResizeEdge::ALL {
        let pane = DemoPane {
            title: "Notes".into(),
            body: String::new(),
            accent: Color::Cyan,
        };
        let mut app = floating_app(initial, pane);
        let solved = app.solve(area).unwrap();
        let floating = &solved.contained[0];
        let hit = floating
            .resize_edges
            .iter()
            .find(|slot| slot.edge == edge)
            .unwrap();
        let hit_cells = logical_to_rect(
            hit.hit_bounds.intersect(floating.clip_bounds).unwrap(),
            area,
        )
        .unwrap_or_else(|| panic!("{edge:?} must have a visible handle cell"));
        let start = cell_to_logical_point(
            hit_cells.x + hit_cells.width / 2,
            hit_cells.y + hit_cells.height / 2,
        );
        send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
        assert_eq!(
            app.dockspace().active_resize_target(),
            Some(ActiveResizeTarget::Floating {
                surface: MAIN_SURFACE,
                floating: id
            }),
            "{edge:?}"
        );
        send(
            &mut app,
            MouseEventKind::Up(MouseButton::Left),
            offset(start, 2.0, 2.0),
        );
        let after = app.dockspace().floating_bounds(MAIN_SURFACE, id).unwrap();
        let moved = |affected| if affected { 2.0 * CELL_WIDTH } else { 0.0 };
        assert_eq!(
            after.x(),
            initial.x() + moved(edge.affects_left()),
            "{edge:?}"
        );
        assert_eq!(
            after.y(),
            initial.y() + moved(edge.affects_top()),
            "{edge:?}"
        );
        assert_eq!(
            after.max().x(),
            initial.max().x() + moved(edge.affects_right()),
            "{edge:?}"
        );
        assert_eq!(
            after.max().y(),
            initial.max().y() + moved(edge.affects_bottom()),
            "{edge:?}"
        );
        assert!(!app.dockspace().is_resizing());
    }
}

#[test]
fn floating_move_uses_release_cell_and_current_surface_clamp() {
    let area = Rect::new(0, 0, 50, 25);
    let bounds = LogicalRect::new(
        10.0 * CELL_WIDTH,
        4.5 * CELL_HEIGHT,
        24.0 * CELL_WIDTH,
        10.0 * CELL_HEIGHT,
    )
    .unwrap();
    let pane = DemoPane {
        title: "Notes".into(),
        body: String::new(),
        accent: Color::Cyan,
    };
    let mut app = floating_app(bounds, pane);
    let solved = app.solve(area).unwrap();
    let floating = &solved.contained[0];
    let title = logical_to_rect(floating.title_bounds, area).unwrap();
    let start = cell_to_logical_point(title.x + title.width / 2, title.y);
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    assert!(app.dockspace().is_resizing());
    send(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        offset(start, 1.0, 2.0),
    );
    let preview = app.solve(area).unwrap().contained[0].outer_bounds;
    assert_eq!(preview.min(), offset(bounds.min(), 1.0, 2.0));
    send(
        &mut app,
        MouseEventKind::Up(MouseButton::Left),
        cell_to_logical_point(title.x + title.width / 2 + 3, area.height - 1),
    );
    let moved = app
        .dockspace()
        .floating_bounds(MAIN_SURFACE, floating.id)
        .unwrap();
    assert_eq!(moved.x(), bounds.x() + 3.0 * CELL_WIDTH);
    // Keep the top border and title row reachable at the bottom of this surface.
    assert_eq!(moved.y(), f64::from(area.height - 2) * CELL_HEIGHT);
    assert_eq!(moved.size(), bounds.size());
    assert!(!app.dockspace().is_resizing());
}

#[test]
fn partially_visible_float_is_a_crop_of_full_frame_and_pane() {
    let initial = LogicalRect::new(
        12.0 * CELL_WIDTH,
        4.0 * CELL_HEIGHT,
        32.0 * CELL_WIDTH,
        15.0 * CELL_HEIGHT,
    )
    .unwrap();
    let pane = DemoPane {
        title: "Notes".into(),
        body: "One two three four five six seven eight nine ten eleven.\nSecond line of content."
            .into(),
        accent: Color::Cyan,
    };
    let mut app = floating_app(initial, pane);
    let mut wide = Terminal::new(TestBackend::new(60, 25)).unwrap();
    let mut narrow = Terminal::new(TestBackend::new(29, 13)).unwrap();
    render(&mut wide, &mut app);
    render(&mut narrow, &mut app);

    for y in 4..12 {
        for x in 12..29 {
            assert_eq!(
                narrow.backend().buffer()[(x, y)],
                wide.backend().buffer()[(x, y)],
                "cell ({x}, {y}) must match the full render"
            );
        }
    }
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

#[test]
fn escape_focus_loss_and_unpressed_move_cancel_pointer_capture() {
    let mut app = RatatuiDockApp::demo().expect("demo");
    let area = Rect::new(0, 0, 100, 29);
    let solved = app.solve(area).expect("solve");
    let before = app.dockspace().to_layout();
    let from = tab_point(&app, ItemId::const_new::<1>());
    let to = tab_point(&app, ItemId::const_new::<3>());

    send(&mut app, MouseEventKind::Down(MouseButton::Left), from);
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), to);
    assert!(app.dockspace().is_dragging());
    app.handle_event(key(KeyCode::Esc)).expect("Escape");
    assert!(!app.dockspace().is_dragging());
    send(&mut app, MouseEventKind::Up(MouseButton::Left), to);
    assert_eq!(app.dockspace().to_layout(), before);

    let splitter = solved.main.as_ref().unwrap().splitters[0];
    let start = splitter.hit_bounds.center();
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    let moved = offset(start, 4.0, 0.0);
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), moved);
    assert!(app.dockspace().is_resizing());
    assert_ne!(app.solve(area).unwrap().main, solved.main);
    app.handle_event(Event::FocusLost).expect("focus lost");
    assert!(!app.dockspace().is_resizing());
    send(&mut app, MouseEventKind::Up(MouseButton::Left), moved);
    assert_eq!(app.dockspace().to_layout(), before);
    assert_eq!(app.solve(area).unwrap().main, solved.main);

    send(&mut app, MouseEventKind::Down(MouseButton::Left), from);
    send(&mut app, MouseEventKind::Moved, to);
    send(&mut app, MouseEventKind::Drag(MouseButton::Left), to);
    assert!(
        !app.dockspace().is_dragging(),
        "unpressed move clears the armed tab"
    );
    send(&mut app, MouseEventKind::Up(MouseButton::Left), to);
    assert_eq!(app.dockspace().to_layout(), before);
}

#[test]
fn locking_after_solve_blocks_a_cached_close_hit() {
    let item = ItemId::const_new::<1>();
    let layout = DockLayout::single(DockNode::central_tabs([item, ItemId::const_new::<2>()]));
    let mut app = RatatuiDockApp::from_layout(layout, BTreeMap::new()).unwrap();
    app.solve(Rect::new(0, 0, 48, 16)).unwrap();
    let close = app.last_strips().values().next().unwrap().tabs[0]
        .close_bounds()
        .unwrap()
        .center();
    app.dockspace_mut().policy_mut().locked = true;
    click(&mut app, close);
    assert!(app.dockspace().is_item_open(item));
    assert!(!app.dockspace().has_pending_closes());
    app.dockspace_mut().policy_mut().locked = false;
    click(&mut app, close);
    assert!(!app.dockspace().is_item_open(item));
}

#[test]
fn locking_after_close_prompt_blocks_approval_but_allows_veto() {
    let item = ItemId::const_new::<1>();
    let layout = DockLayout::single(DockNode::central_tabs([item, ItemId::const_new::<2>()]));
    let mut app = RatatuiDockApp::from_layout(layout, BTreeMap::new()).unwrap();
    let policy = app
        .dockspace()
        .policy()
        .clone()
        .with_close(ClosePolicy::Confirm);
    app.dockspace_mut().set_policy(policy);
    app.solve(Rect::new(0, 0, 48, 16)).unwrap();
    let close = app.last_strips().values().next().unwrap().tabs[0]
        .close_bounds()
        .unwrap()
        .center();
    click(&mut app, close);
    let pending = app.dockspace().pending_close_plans();
    assert_eq!(pending.len(), 1);
    app.dockspace_mut().policy_mut().locked = true;
    app.handle_event(key(KeyCode::Char('y'))).unwrap();
    assert!(app.dockspace().is_item_open(item));
    assert_eq!(app.dockspace().pending_close_plans(), pending);
    app.handle_event(key(KeyCode::Char('n'))).unwrap();
    assert!(!app.dockspace().has_pending_closes());
    assert!(app.dockspace().is_item_open(item));
}

#[test]
fn close_policy_hides_disabled_buttons_and_confirms_veto_or_approval() {
    let mut terminal = Terminal::new(TestBackend::new(48, 16)).expect("terminal");
    let a = ItemId::const_new::<1>();
    let b = ItemId::const_new::<2>();
    let layout = DockLayout::single(DockNode::central_tabs([a, b]));
    let mut app = RatatuiDockApp::from_layout(layout, BTreeMap::new()).unwrap();
    let policy = app
        .dockspace()
        .policy()
        .clone()
        .with_close(ClosePolicy::Confirm)
        .with_item_rule(
            b,
            ItemPolicyRule::default().with_close(ClosePolicy::Disabled),
        );
    *app.dockspace_mut().policy_mut() = policy;
    app.dockspace_mut().policy_mut().locked = true;
    assert!(!render(&mut terminal, &mut app).contains('×'));
    assert!(
        app.last_strips()
            .values()
            .flat_map(|strip| &strip.tabs)
            .all(|tab| tab.close_bounds().is_none())
    );
    app.dockspace_mut().policy_mut().locked = false;

    let screen = render(&mut terminal, &mut app);
    let strip = app.last_strips().values().next().unwrap();
    assert_eq!(screen.matches('×').count(), 1);
    assert_eq!(strip.tabs[1].key, TabKey::Item(b));
    assert!(strip.tabs[1].close_bounds().is_none());
    assert!(strip.tabs[1].trailing_slot_bounds().is_none());
    let close = strip.tabs[0]
        .close_bounds()
        .expect("confirmable tab close")
        .center();

    click(&mut app, close);
    assert!(app.dockspace().has_pending_closes());
    assert!(app.dockspace().is_item_open(a));
    let prompt = render(&mut terminal, &mut app);
    assert!(prompt.contains("[y] Approve [n] Veto"));
    app.handle_event(key(KeyCode::Char('n')))
        .expect("veto close");
    assert!(!app.dockspace().has_pending_closes());
    assert!(app.dockspace().is_item_open(a));
    assert!(!render(&mut terminal, &mut app).contains("[y] Approve"));

    click(&mut app, close);
    assert!(app.dockspace().has_pending_closes());
    app.handle_event(key(KeyCode::Char('y')))
        .expect("approve close");
    assert!(!app.dockspace().has_pending_closes());
    assert!(app.dockspace().item_location(a).is_none());
    assert!(app.dockspace().item_location(b).unwrap().active);
    assert!(!render(&mut terminal, &mut app).contains('×'));
}

#[test]
fn island_drawer_blocks_clicks_over_main_splitter() {
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    let left = ItemId::const_new::<1>();
    let right = ItemId::const_new::<2>();
    let island = ItemId::const_new::<3>();
    let drawer_root = RootId::const_new::<4>();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(
            MAIN_ROOT,
            DockNode::split(
                Axis::Horizontal,
                [
                    (DockNode::tabs([left]), 0.25),
                    (DockNode::tabs([right]), 0.75),
                ],
            )
            .expect("valid split"),
        ),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(drawer_root, DockNode::tabs([island])),
            640.0,
        )
        .with_mode(EdgeDockMode::Island),
    );
    let mut app = RatatuiDockApp::from_layout(
        DockLayout {
            surfaces: vec![surface],
            hidden_items: Default::default(),
            placeholder_hidden_items: Default::default(),
        },
        BTreeMap::new(),
    )
    .expect("island layout");
    let _ = render(&mut terminal, &mut app);
    let area = Rect::new(0, 0, 80, 24);
    let solved = app.solve(area).expect("solved layout");
    let main_splitter = solved
        .main
        .as_ref()
        .expect("main tree")
        .splitters
        .first()
        .expect("main splitter");
    let island_dock = solved
        .edge_docks
        .iter()
        .find(|d| d.root == drawer_root)
        .expect("island drawer");
    // Pick a point on the main splitter that lies inside the island drawer's body (below its tab bar).
    let click_point = LogicalPoint::new(
        main_splitter.hit_bounds.center().x(),
        island_dock
            .bounds
            .center()
            .y()
            .max(island_dock.bounds.y() + 80.0),
    )
    .expect("valid point");
    assert!(island_dock.bounds.contains(click_point));
    assert!(main_splitter.hit_bounds.contains(click_point));

    send(
        &mut app,
        MouseEventKind::Down(MouseButton::Left),
        click_point,
    );
    assert!(
        !app.dockspace().is_resizing(),
        "empty island content must block clicks from reaching the main splitter underneath"
    );
}

#[test]
fn popup_keyboard_reveals_rows_and_outside_click_does_not_activate_the_strip() {
    let ids: Vec<_> = (1..=18).map(|i| ItemId::try_new(i).unwrap()).collect();
    let mut app = RatatuiDockApp::from_layout(
        DockLayout::single(DockNode::central_tabs(ids.iter().copied())),
        BTreeMap::new(),
    )
    .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(34, 16)).unwrap();
    render(&mut terminal, &mut app);
    let node = app.dockspace().item_location(ids[0]).unwrap().node;
    let button = app.last_strips()[&node].overflow_menu.unwrap().center();
    let second = tab_point(&app, ids[1]);
    click(&mut app, button);
    render(&mut terminal, &mut app);
    click(&mut app, second);
    assert!(app.overflow_popup().is_none());
    assert!(app.dockspace().item_location(ids[0]).unwrap().active);
    click(&mut app, button);
    app.handle_event(key(KeyCode::End)).unwrap();
    render(&mut terminal, &mut app);
    assert!(app.overflow_popup().unwrap().1.scroll_offset > 0.0);
    app.handle_event(key(KeyCode::Up)).unwrap();
    app.handle_event(key(KeyCode::Enter)).unwrap();
    assert!(app.overflow_popup().is_none());
    assert!(app.dockspace().item_location(ids[16]).unwrap().active);
}

#[test]
fn reset_invalidates_a_mouse_capture_even_when_node_and_item_ids_repeat() {
    let mut app = RatatuiDockApp::demo().unwrap();
    let area = Rect::new(0, 0, 100, 30);
    app.solve(area).unwrap();
    let start = tab_point(&app, ItemId::const_new::<1>());
    send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
    let layout = app.dockspace().to_layout();
    app.dockspace_mut().reset_layout(layout).unwrap();
    app.solve(area).unwrap();
    send(
        &mut app,
        MouseEventKind::Drag(MouseButton::Left),
        offset(start, 2.0, 0.0),
    );
    assert!(!app.dockspace().has_active_gesture());
}

#[test]
fn arrow_keys_adjust_only_the_selected_splitter_axis() {
    let mut app = RatatuiDockApp::demo().unwrap();
    let area = Rect::new(0, 0, 100, 29);
    let split = app.solve(area).unwrap().main.unwrap().splitters[0];
    click(&mut app, split.hit_bounds.center());
    app.handle_event(key(KeyCode::Up)).unwrap();
    assert_eq!(
        app.solve(area).unwrap().main.unwrap().splitters[0].draw_bounds,
        split.draw_bounds
    );
    app.handle_event(key(KeyCode::Right)).unwrap();
    let after = app.solve(area).unwrap().main.unwrap().splitters[0];
    assert!((after.draw_bounds.x() - split.draw_bounds.x() - CELL_WIDTH).abs() < 1e-6);
}

#[test]
fn pinned_tabs_stay_leading_survive_interactive_close_and_render_in_strip_and_overflow() {
    use dockspace_ratatui_demo::PIN_GLYPH;
    use ratatui::buffer::CellWidth;

    assert_eq!(PIN_GLYPH, "*");
    assert!(
        PIN_GLYPH.is_ascii(),
        "pin glyph must be ASCII (unambiguous cell width across Western and CJK terminals)"
    );
    assert_eq!(
        PIN_GLYPH.cell_width(),
        1,
        "pin glyph must be exact cell-width 1"
    );

    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("term");
    let mut app = RatatuiDockApp::demo().expect("demo");
    let editor = ItemId::const_new::<1>();
    let manifest = ItemId::const_new::<2>();
    render(&mut terminal, &mut app);
    let left = app.dockspace().item_location(editor).unwrap().node;
    assert_eq!(tab_items(&app, left), [editor, manifest]);

    // Select second tab (`Cargo.toml`) and press `p` to pin it -> moves to leading prefix.
    let manifest_pt = tab_point(&app, manifest);
    click(&mut app, manifest_pt);
    render(&mut terminal, &mut app);
    app.handle_event(key(KeyCode::Char('p'))).unwrap();
    assert!(app.dockspace().is_tab_pinned(left, manifest.into()));
    assert_eq!(tab_items(&app, left), [manifest, editor]);

    // Render strip: pinned tab shows PIN_GLYPH and NO close button (`×`), while unpinned tab keeps `×`.
    let screen = render(&mut terminal, &mut app);
    let strip = &app.last_strips()[&left];
    assert_eq!(strip.tabs[0].key, TabKey::Item(manifest));
    assert!(strip.tabs[0].pinned);
    assert!(!strip.tabs[0].closable);
    assert!(strip.tabs[0].close_bounds().is_none());
    assert!(strip.tabs[1].closable);
    assert!(strip.tabs[1].close_bounds().is_some());
    assert!(screen.contains(PIN_GLYPH));
    let pinned_row = screen.lines().next().unwrap();
    assert!(
        pinned_row.contains(&format!("{PIN_GLYPH} Cargo.toml")),
        "expected leading pin glyph in tab strip row: {pinned_row:?}"
    );
    assert!(
        !pinned_row.contains("Cargo.toml ×"),
        "pinned tab must not render close glyph: {pinned_row:?}"
    );

    // Pinned tab survives middle-click close while unpinned tab closes cleanly.
    let manifest_pt = tab_point(&app, manifest);
    send(
        &mut app,
        MouseEventKind::Down(MouseButton::Middle),
        manifest_pt,
    );
    send(
        &mut app,
        MouseEventKind::Up(MouseButton::Middle),
        manifest_pt,
    );
    assert!(app.dockspace().is_item_open(manifest));
    assert!(app.dockspace().is_tab_pinned(left, manifest.into()));

    let editor_pt = tab_point(&app, editor);
    send(
        &mut app,
        MouseEventKind::Down(MouseButton::Middle),
        editor_pt,
    );
    send(&mut app, MouseEventKind::Up(MouseButton::Middle), editor_pt);
    assert!(!app.dockspace().is_item_open(editor));
    assert!(app.dockspace().is_item_open(manifest));

    // Pressing `p` while modal is open is ignored.
    app.toggle_modal();
    app.handle_event(key(KeyCode::Char('p'))).unwrap();
    assert!(app.dockspace().is_tab_pinned(left, manifest.into()));
    app.toggle_modal();

    // Pressing `p` again unpins the active tab via DockAction::UnpinTab and restores `×`.
    app.handle_event(key(KeyCode::Char('p'))).unwrap();
    assert!(!app.dockspace().is_tab_pinned(left, manifest.into()));
    render(&mut terminal, &mut app);
    assert!(app.last_strips()[&left].tabs[0].closable);
    assert!(app.last_strips()[&left].tabs[0].close_bounds().is_some());

    // Overflow menu also renders PIN_GLYPH cleanly on pinned rows and ignores `p` while open.
    let ids: Vec<_> = (1..=14).map(|id| ItemId::try_from(id).unwrap()).collect();
    let mut overflow_app = RatatuiDockApp::from_layout(
        DockLayout::single(DockNode::central_tabs(ids.iter().copied())),
        BTreeMap::new(),
    )
    .unwrap();
    let mut narrow = Terminal::new(TestBackend::new(34, 16)).unwrap();
    render(&mut narrow, &mut overflow_app);
    let node = overflow_app.dockspace().item_location(ids[0]).unwrap().node;
    overflow_app.handle_event(key(KeyCode::Char('p'))).unwrap();
    assert!(overflow_app.dockspace().is_tab_pinned(node, ids[0].into()));
    render(&mut narrow, &mut overflow_app);
    let menu_btn = overflow_app.last_strips()[&node]
        .overflow_menu
        .unwrap()
        .center();
    click(&mut overflow_app, menu_btn);
    let popup_screen = render(&mut narrow, &mut overflow_app);
    assert!(overflow_app.overflow_popup().is_some());
    assert!(
        popup_screen.contains(&format!("{PIN_GLYPH} Tab 1")),
        "expected pin glyph in overflow popup:\n{popup_screen}"
    );
    // `p` is ignored while popup is open.
    overflow_app.handle_event(key(KeyCode::Char('p'))).unwrap();
    assert!(overflow_app.dockspace().is_tab_pinned(node, ids[0].into()));
}

#[test]
fn pin_shortcut_ignores_collapsed_or_occluded_drawer_tabs() {
    let mut terminal = Terminal::new(TestBackend::new(100, 30)).expect("term");
    let mut app = RatatuiDockApp::demo().expect("demo");
    let editor = ItemId::const_new::<1>();
    let logs = ItemId::const_new::<5>();
    let left_node = app.dockspace().item_location(editor).unwrap().node;
    let logs_node = app.dockspace().item_location(logs).unwrap().node;

    // 1. Open bottom drawer, focus `Logs`, then collapse drawer and re-render before pressing `p`.
    render(&mut terminal, &mut app);
    app.handle_event(key(KeyCode::Char('b'))).unwrap();
    assert!(
        app.dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom)
    );
    render(&mut terminal, &mut app);
    let logs_pt = tab_point(&app, logs);
    click(&mut app, logs_pt);
    render(&mut terminal, &mut app);

    app.handle_event(key(KeyCode::Char('b'))).unwrap();
    assert!(
        !app.dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom)
    );
    render(&mut terminal, &mut app);

    app.handle_event(key(KeyCode::Char('p'))).unwrap();
    assert!(
        !app.dockspace().is_tab_pinned(logs_node, logs.into()),
        "hidden Logs tab in collapsed drawer must NOT be pinned"
    );
    assert!(
        app.dockspace().is_tab_pinned(left_node, editor.into()),
        "visible main tab should be pinned after collapsed drawer focus is cleared"
    );

    // 2. Fresh app: open bottom drawer, focus `Logs`, collapse drawer, and press `p` BEFORE render.
    let mut app2 = RatatuiDockApp::demo().expect("demo");
    let logs_node2 = app2.dockspace().item_location(logs).unwrap().node;
    let left_node2 = app2.dockspace().item_location(editor).unwrap().node;
    render(&mut terminal, &mut app2);
    app2.handle_event(key(KeyCode::Char('b'))).unwrap();
    render(&mut terminal, &mut app2);
    let logs_pt2 = tab_point(&app2, logs);
    click(&mut app2, logs_pt2);
    assert_eq!(app2.dockspace().zoomed(MAIN_SURFACE), None);
    app2.handle_event(key(KeyCode::Char('b'))).unwrap();
    assert!(
        !app2
            .dockspace()
            .is_edge_dock_open(MAIN_SURFACE, DockSide::Bottom)
    );
    app2.handle_event(key(KeyCode::Char('p'))).unwrap();
    assert!(
        !app2.dockspace().is_tab_pinned(logs_node2, logs.into()),
        "hidden Logs tab must NOT be pinned even before the next solve/render"
    );
    assert!(
        app2.dockspace().is_tab_pinned(left_node2, editor.into()),
        "visible main tab should be pinned when collapsed drawer focus is skipped before render"
    );

    // 3. Occluded focused tab container fails closed rather than pinning hidden/occluded tabs.
    let bg = ItemId::const_new::<1>();
    let fg = ItemId::const_new::<2>();
    let main_root = DockRoot::new(MAIN_ROOT, DockNode::central_tabs([bg, fg]));
    let mut occluded_app = RatatuiDockApp::from_layout(
        DockLayout::new([DockSurface::new(MAIN_SURFACE, main_root)]).unwrap(),
        BTreeMap::new(),
    )
    .unwrap();
    let bg_node = occluded_app.dockspace().item_location(bg).unwrap().node;
    render(&mut terminal, &mut occluded_app);
    let bg_pt = tab_point(&occluded_app, bg);
    click(&mut occluded_app, bg_pt);
    // Float `fg` across the entire surface so `bg_node` remains explicitly focused yet occluded.
    occluded_app
        .dockspace_mut()
        .float_source(
            dockspace::DragSource::Tab {
                tabs: bg_node,
                key: fg.into(),
            },
            MAIN_SURFACE,
            LogicalRect::new(0.0, 0.0, CELL_WIDTH * 100.0, CELL_HEIGHT * 29.0).unwrap(),
            Some("Cover".into()),
        )
        .unwrap();
    render(&mut terminal, &mut occluded_app);
    occluded_app.handle_event(key(KeyCode::Char('p'))).unwrap();
    assert!(
        !occluded_app.dockspace().is_tab_pinned(bg_node, bg.into()),
        "fully occluded background tab must NOT be pinned"
    );
}

#[test]
fn headerless_zoom_restores_from_the_rendered_corner_or_keyboard() {
    let item = ItemId::const_new::<1>();
    let mut app =
        RatatuiDockApp::from_layout(DockLayout::single(DockNode::pane(item)), BTreeMap::new())
            .unwrap();
    let mut terminal = Terminal::new(TestBackend::new(40, 8)).unwrap();
    for keyboard in [false, true] {
        app.dockspace_mut()
            .zoom(MAIN_SURFACE, dockspace::ZoomTarget::Item(item))
            .unwrap();
        let screen = render(&mut terminal, &mut app);
        assert!(screen.lines().next().unwrap().ends_with("[u] Restore"));
        if keyboard {
            app.handle_event(key(KeyCode::Char('u'))).unwrap();
        } else {
            click(&mut app, cell_to_logical_point(36, 0));
        }
        assert!(!app.dockspace().can_unzoom(MAIN_SURFACE));
        assert!(!render(&mut terminal, &mut app).contains("Restore"));
    }
}

#[test]
fn middle_drag_cannot_close_on_return_and_middle_up_cancels_primary_capture() {
    let mut app = RatatuiDockApp::demo().unwrap();
    let layout = app.solve(Rect::new(0, 0, 100, 29)).unwrap();
    let item = ItemId::const_new::<1>();
    let from = tab_point(&app, item);
    let to = tab_point(&app, ItemId::const_new::<3>());
    send(&mut app, MouseEventKind::Down(MouseButton::Middle), from);
    send(&mut app, MouseEventKind::Drag(MouseButton::Middle), to);
    send(&mut app, MouseEventKind::Drag(MouseButton::Middle), from);
    send(&mut app, MouseEventKind::Up(MouseButton::Middle), from);
    assert!(app.dockspace().is_item_open(item));
    let splitter = layout.main.unwrap().splitters[0].hit_bounds.center();
    for start in [from, splitter] {
        send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
        send(&mut app, MouseEventKind::Drag(MouseButton::Left), to);
        assert!(app.dockspace().is_dragging() || app.dockspace().is_resizing());
        send(&mut app, MouseEventKind::Up(MouseButton::Middle), to);
        assert!(!app.dockspace().is_dragging() && !app.dockspace().is_resizing());
        send(&mut app, MouseEventKind::Up(MouseButton::Left), to);
    }
    send(&mut app, MouseEventKind::Down(MouseButton::Middle), from);
    send(&mut app, MouseEventKind::Up(MouseButton::Middle), from);
    assert!(!app.dockspace().is_item_open(item));
}

#[test]
fn failed_solve_discards_popup_strips_and_capture_before_recovery() {
    let area = Rect::new(0, 0, 100, 29);
    for phase in ["armed", "drag", "resize", "popup"] {
        let mut app = RatatuiDockApp::demo().unwrap();
        let layout = app.solve(area).unwrap();
        let from = tab_point(&app, ItemId::const_new::<1>());
        let to = tab_point(&app, ItemId::const_new::<3>());
        match phase {
            "resize" => {
                let start = layout.main.unwrap().splitters[0].hit_bounds.center();
                send(&mut app, MouseEventKind::Down(MouseButton::Left), start);
                assert!(app.dockspace().is_resizing());
            }
            "popup" => {
                app.solve(Rect::new(0, 0, 36, 15)).unwrap();
                let button = app
                    .last_strips()
                    .values()
                    .find_map(|s| s.overflow_menu)
                    .unwrap();
                click(&mut app, button.center());
                assert!(app.overflow_popup().is_some());
            }
            _ => {
                send(&mut app, MouseEventKind::Down(MouseButton::Left), from);
                if phase == "drag" {
                    send(&mut app, MouseEventKind::Drag(MouseButton::Left), to);
                    assert!(app.dockspace().is_dragging());
                }
            }
        }
        assert!(!app.last_strips().is_empty());
        app.dockspace_mut().config_mut().surface_padding = dockspace::EdgeInsets::uniform(f64::NAN);
        assert!(app.solve(area).is_err());
        assert!(!app.dockspace().is_dragging() && !app.dockspace().is_resizing());
        assert!(app.last_strips().is_empty() && app.overflow_popup().is_none());
        if phase != "armed" {
            send(&mut app, MouseEventKind::Up(MouseButton::Left), from);
            app.handle_event(Event::FocusLost).unwrap();
        }
        app.dockspace_mut().config_mut().surface_padding = dockspace::EdgeInsets::ZERO;
        app.solve(area).unwrap();
        send(&mut app, MouseEventKind::Drag(MouseButton::Left), to);
        assert!(!app.dockspace().is_dragging());
        assert!(!app.last_strips().is_empty());
    }
}
