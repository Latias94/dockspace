use super::*;

pub(super) fn build_edge_layer(
    chrome: &SurfaceChrome,
    layout: &SurfaceLayout,
    dock: &SolvedEdgeDock,
    layers: &mut Layers,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = chrome.bounds.origin;
    let bounds = logical_to_bounds(dock.bounds, origin);
    let owner = dock.owner();
    let strip = crate::skin::solve_edge_strip(dock, chrome.direction);
    let rtl = chrome.direction == LayoutDirection::Rtl;
    let extent = px(24.).min(bounds.size.width).min(bounds.size.height);
    if dock.is_island() {
        let style = &chrome.style;
        let card = div()
            .size_full()
            .rounded(ResolvedMetrics::radius_for(
                style.metrics.island_radius,
                bounds.size.width,
                bounds.size.height,
            ))
            .bg(style.theme.drawers.island_bg)
            .when(style.shadows, gpui::Styled::shadow_lg);
        layers.mount(card.into_any_element(), bounds, chrome.bounds, window, cx);
    }
    if let Some(tree) = &dock.tree {
        build_tree_layers(
            chrome,
            (owner, dock.bounds),
            Some(dock),
            tree,
            layers,
            window,
            cx,
        );
    } else if let Some(strip) = strip {
        let strip_bounds = logical_to_bounds(strip.expand_bounds, origin);
        let dockspace = chrome.workspace.read(cx).dockspace();
        let items: Vec<_> = dockspace
            .items_in_root(dock.root)
            .into_iter()
            .filter(|&item| dockspace.is_item_open(item))
            .collect();
        let strip = chrome.skin.render_edge_dock_strip(
            EdgeDockStripContext {
                workspace: chrome.workspace.clone(),
                surface: chrome.surface,
                dock,
                items: &items,
                lookup_panel: &|item| chrome.panel_for_chrome(item),
            },
            cx,
        );
        layers.mount(strip, strip_bounds, strip_bounds, window, cx);
    }
    if dock.is_island() {
        mount_card_border(
            layers,
            (
                chrome.style.metrics.island_radius,
                chrome.style.theme.drawers.island_border,
            ),
            bounds,
            bounds,
            window,
            cx,
        );
    }
    if !dock.auto_collapsed
        && let Some(handle_rect) = dock.resize_handle
    {
        let hb_bounds = logical_to_bounds(handle_rect, origin);
        let target = ActiveResizeTarget::EdgeDock {
            surface: chrome.surface,
            side: dock.side,
        };
        let hovered = chrome.resize_hover.as_ref() == Some(&target);
        let active = chrome.active_resize.as_ref() == Some(&target);
        let handle = chrome
            .skin
            .render_edge_dock_handle(dock, hovered, active, cx);
        layers.mount(handle, hb_bounds, hb_bounds, window, cx);
        layers.geometry.resize.push(ResizeHitbox {
            owner,
            target,
            hitbox: window.insert_hitbox(hb_bounds, HitboxBehavior::Normal),
        });
    }
    let has_header = dock.tree.as_ref().is_some_and(|tree| {
        tree.tabs.iter().any(|t| {
            layout
                .visible_header_bounds(t.node)
                .and_then(|rect| rect.intersect(dock.bounds))
                .is_some()
        })
    });
    if !has_header && dock.allow_mode_change {
        let mode_bounds = if let Some(strip) = strip {
            let Some(rect) = strip.mode_bounds else {
                return;
            };
            logical_to_bounds(rect, origin)
        } else {
            let margin = px(6.);
            let x = if rtl {
                (bounds.left() + margin).min(bounds.right() - extent)
            } else {
                (bounds.right() - margin - extent).max(bounds.left())
            };
            let y = (bounds.top() + margin).min(bounds.bottom() - extent);
            Bounds::new(gpui::point(x, y), size(extent, extent))
        };
        let pill =
            chrome
                .skin
                .render_edge_mode_pill(chrome.workspace.clone(), chrome.surface, dock, cx);
        layers.mount(pill, mode_bounds, bounds, window, cx);
    }
}

pub(super) fn mount_card_border(
    layers: &mut Layers,
    (radius, color): (Option<f32>, gpui::Hsla),
    bounds: Bounds<Pixels>,
    clip: Bounds<Pixels>,
    window: &mut Window,
    cx: &mut App,
) {
    let border = div()
        .size_full()
        .rounded(ResolvedMetrics::radius_for(
            radius,
            bounds.size.width,
            bounds.size.height,
        ))
        .border_1()
        .border_color(color);
    layers.mount(border.into_any_element(), bounds, clip, window, cx);
}

pub(super) fn build_floating_layer(
    chrome: &SurfaceChrome,
    layout: &Rc<SurfaceLayout>,
    floating: &SolvedFloating,
    layers: &mut Layers,
    window: &mut Window,
    cx: &mut App,
) -> FloatingHitboxes {
    let origin = chrome.bounds.origin;
    let outer = logical_to_bounds(floating.outer_bounds, origin);
    let clip = logical_to_bounds(floating.clip_bounds, origin);
    window.insert_hitbox(clip, HitboxBehavior::BlockMouse);
    // This probe belongs to the floating layer. The frame blocks the probes of surfaces
    // underneath it, while occluding children of this float can still block its probe.
    let drop_hitbox = window.insert_hitbox(clip, HitboxBehavior::Normal);

    let ws = chrome.workspace.read(cx);
    let panel_lookup = |item| chrome.panel_for_chrome(item);
    let context = FloatingChromeContext {
        workspace: chrome.workspace.clone(),
        surface: chrome.surface,
        floating,
        can_close: ws.can_close_scope_in_chrome(CloseScope::Root(floating.root), cx),
        can_pop_out: ws
            .dockspace()
            .can_pop_out(DragSource::Floating(floating.id))
            .is_ok(),
        can_dock_back: ws
            .dockspace()
            .can_dock_floating_back(chrome.surface, floating.id)
            .is_ok(),
        lookup_panel: &panel_lookup,
        border_width: chrome.floating_border_width,
    };
    let title = context.visible_title_bounds().map(|bounds| {
        let bounds = logical_to_bounds(bounds, origin);
        let title = chrome
            .skin
            .render_floating_title_bar(context.clone(), window, cx);
        (title, bounds)
    });

    // Prepaint the solved chrome and panes as children of the skinned frame. Their coordinates
    // remain surface-local, while the frame determines the surrounding visual treatment.
    let geometry = Rc::new(RefCell::new(TreeGeometry::default()));
    let measured = Rc::clone(&geometry);
    let inner_chrome = chrome.clone();
    let layout = Rc::clone(layout);
    let floating_id = floating.id;
    let root = (SurfaceHitOwner::Floating(floating.id), floating.clip_bounds);
    let body = canvas(
        move |_, window, cx| {
            let mut layers = Layers::default();
            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                let tree = &layout
                    .floating(floating_id)
                    .expect("frame in immutable layout")
                    .tree;
                if let Some((title, title_bounds)) = title {
                    layers.mount(title, title_bounds, title_bounds, window, cx);
                }
                build_tree_layers(&inner_chrome, root, None, tree, &mut layers, window, cx);
            });
            *measured.borrow_mut() = layers.geometry;
            layers.children
        },
        |_, mut children, window, cx| paint_children(&mut children, window, cx),
    )
    .size_full()
    .into_any_element();
    let frame = chrome.skin.render_floating_frame(context, body, cx);
    layers.mount(frame, outer, chrome.bounds, window, cx);
    let geometry = std::mem::take(&mut *geometry.borrow_mut());
    layers.geometry.resize.extend(geometry.resize);
    layers.geometry.panes.extend(geometry.panes);
    layers.geometry.tab_bars.extend(geometry.tab_bars);

    for slot in &floating.resize_edges {
        if !slot.operable {
            continue;
        }
        let Some(visible) = slot.hit_bounds.intersect(floating.clip_bounds) else {
            continue;
        };
        let bounds = logical_to_bounds(visible, origin);
        let cursor = div()
            .size_full()
            .cursor(cursor_for_resize_edge(slot.edge))
            .into_any_element();
        layers.mount(cursor, bounds, bounds, window, cx);
    }

    FloatingHitboxes {
        id: floating.id,
        frame_hitbox: window.insert_hitbox(clip, HitboxBehavior::Normal),
        drop_hitbox,
    }
}

pub(super) fn mount_corner(
    chrome: &SurfaceChrome,
    instance: SurfaceInstance,
    layout: &SurfaceLayout,
    dock_back: Option<LogicalRect>,
    layers: &mut Layers,
    window: &mut Window,
    cx: &mut App,
) {
    let surface = instance.surface();
    let origin = chrome.bounds.origin;
    let main = logical_to_bounds(layout.main_bounds, origin);
    if let Some(rect) = dock_back {
        let workspace = chrome.workspace.clone();
        let back = crate::skin::corner_button(
            &chrome.style,
            ("dockspace-surface-dockback", surface.get()).into(),
            gpui_kit::component::Icon::default().data(crate::skin::DOCK_BACK_SVG),
            chrome.style.labels.dock_back_to_main.clone(),
            Rc::new(move |window, cx| {
                workspace.update(cx, |ws, cx| {
                    if ws.matches_window(instance, window)
                        && ws.can_dock_surface_back(surface)
                        && ws
                            .last_layout(surface)
                            .is_some_and(|l| !l.has_visible_non_floating_tab_header())
                    {
                        let _ = ws.dock_surface_back_to_primary(surface, cx);
                    }
                });
            }),
            cx,
        );
        layers.mount(back, logical_to_bounds(rect, origin), main, window, cx);
    }
    if let (Some(rect), Some(target)) = (layout.surface_unzoom_fallback_bounds(), layout.zoomed) {
        let workspace = chrome.workspace.clone();
        let on_restore = Rc::new(move |window: &mut Window, cx: &mut App| {
            let ws = workspace.read(cx);
            if !ws.matches_window(instance, window)
                || ws.surface_unzoom_fallback_policy()
                    != crate::SurfaceUnzoomFallbackPolicy::Builtin
                || ws.dockspace().zoomed(surface) != Some(target)
                || !ws.dockspace().can_unzoom(surface)
                || !ws
                    .last_layout(surface)
                    .is_some_and(SurfaceLayout::needs_surface_unzoom_fallback)
            {
                return;
            }
            if let Some(handler) = ws.surface_unzoom_handler() {
                handler(surface, window, cx);
            } else {
                workspace.update(cx, |ws, cx| {
                    let _ = ws.unzoom(surface, cx);
                });
            }
        });
        let context = crate::skin::SurfaceUnzoomFallbackContext::new(
            chrome.workspace.clone(),
            surface,
            rect,
            chrome.direction,
            chrome.style.labels.restore_layout.clone(),
            on_restore,
        );
        let restore = gpui::InteractiveElement::id(div(), zoom_target_id(target))
            .size_full()
            .child(
                chrome
                    .skin
                    .render_surface_unzoom_fallback(context, window, cx),
            )
            .into_any_element();
        layers.mount(restore, logical_to_bounds(rect, origin), main, window, cx);
    }
}

const fn zoom_target_id(target: dockspace::ZoomTarget) -> (&'static str, u64) {
    match target {
        dockspace::ZoomTarget::Item(id) => ("dockspace-zoom-item", id.get()),
        dockspace::ZoomTarget::Node(id) => ("dockspace-zoom-node", id.get()),
        dockspace::ZoomTarget::Root(id) => ("dockspace-zoom-root", id.get()),
    }
}
