use super::*;

pub(super) fn build_tree_layers(
    chrome: &SurfaceChrome,
    (owner, clip): (SurfaceHitOwner, LogicalRect),
    dock: Option<&SolvedEdgeDock>,
    tree: &SolvedTree,
    layers: &mut Layers,
    window: &mut Window,
    cx: &mut App,
) {
    let origin = chrome.bounds.origin;
    let skin = &chrome.skin;
    let style = &chrome.style;
    let surfaces = style.theme.surfaces;
    let metrics = &style.metrics;
    let radius = if matches!(owner, SurfaceHitOwner::IslandEdge(_)) {
        metrics.island_radius
    } else if chrome.wide_gutters {
        metrics.card_radius
    } else {
        None
    };

    let mut tab_indicators: Vec<(Bounds<Pixels>, AnyElement)> = Vec::new();
    // 1. Tabs containers (background + native TabBar headers with real prepaint tab measurement).
    for tabs in &tree.tabs {
        let Some(visible) = tabs.bounds.intersect(clip) else {
            continue;
        };
        let outer = logical_to_bounds(tabs.bounds, origin);
        let visible_count = tabs.members.iter().filter(|m| m.visible).count();
        let fill = if tabs.is_central && visible_count == 0 {
            Some(surfaces.empty_central)
        } else if chrome.wide_gutters {
            Some(surfaces.card)
        } else {
            None
        };
        if let Some(fill) = fill.filter(|color| color.a > 0.0) {
            let bg = div()
                .size_full()
                .rounded(ResolvedMetrics::radius_for(
                    radius,
                    outer.size.width,
                    outer.size.height,
                ))
                .bg(fill);
            layers.mount(
                bg.into_any_element(),
                outer,
                logical_to_bounds(visible, origin),
                window,
                cx,
            );
        }
        if tabs.is_central
            && visible_count == 0
            && let Some(content_clip) = tabs.content_clip.intersect(clip)
        {
            let content = skin.render_empty_central(chrome.surface, tabs, window, cx);
            layers.mount(
                content,
                logical_to_bounds(tabs.content_bounds, origin),
                logical_to_bounds(content_clip, origin),
                window,
                cx,
            );
        }

        if let Some(header_rect) = chrome
            .workspace
            .read(cx)
            .last_layout(chrome.surface)
            .and_then(|layout| layout.visible_header_bounds(tabs.node))
            .and_then(|rect| rect.intersect(clip))
        {
            let header_bounds = logical_to_bounds(header_rect, origin);
            let lookup = |id: ItemId| chrome.panel_for_chrome(id);
            let active_panel = tabs.selected.and_then(TabKey::item).and_then(lookup);
            let ws = chrome.workspace.read(cx);
            let dockspace = ws.dockspace();

            let can_dock_surface_back = ws.has_live_primary_window()
                && dockspace.surface_kind(chrome.surface) == Some(SurfaceKind::PopOut)
                && !matches!(owner, SurfaceHitOwner::Floating(_))
                && dockspace_host::actions::DockAction::DockPopOutBack(chrome.surface)
                    .eligible(dockspace, None);
            let edge_mode = dock.filter(|d| d.allow_mode_change).map(|d| {
                (
                    d.side,
                    dockspace
                        .edge_dock_mode(chrome.surface, d.side)
                        .unwrap_or(d.mode),
                )
            });
            let can_unzoom = dockspace.can_unzoom(chrome.surface);
            let can_zoom_container =
                can_unzoom || ws.can_zoom_tabs_in_chrome(chrome.surface, tabs.node, cx);
            let detached_panel_title = tabs.members.iter().find_map(|member| {
                let item = member.key.item()?;
                Some((item, ws.detached_panel_title(item)?))
            });
            let can_drag_group = dockspace.can_drag(DragSource::Tabs(tabs.node)).is_ok();
            let members: BTreeMap<_, _> = tabs
                .members
                .iter()
                .filter(|member| member.visible)
                .map(|member| {
                    let caps = dockspace.tab_capabilities(tabs.node, member.key);
                    (
                        member.key,
                        (
                            caps.is_some_and(|c| c.can_close)
                                && ws.can_close_scope_in_chrome(member.key.close_scope(), cx),
                            caps.is_some_and(|c| c.can_drag),
                            caps.is_some_and(|c| c.can_float),
                            caps.is_some_and(|c| c.can_pop_out),
                        ),
                    )
                })
                .collect();
            let scroll_handle = chrome
                .workspace
                .update(cx, |ws, _| ws.tab_scroll_handle(tabs.node));
            let recorder = TabSlotRecorder::new();

            let had_layout = scroll_handle.bounds().size.width > px(0.0);
            let offset_before = scroll_handle.offset().x;
            let bar = skin.render_tab_bar(
                TabBarRenderContext {
                    workspace: chrome.workspace.clone(),
                    surface: chrome.surface,
                    tabs,
                    active_panel,
                    lookup_panel: &lookup,
                    detached_panel_title,
                    can_close_member: &|key| members.get(&key).is_some_and(|m| m.0),
                    can_drag_member: &|key| members.get(&key).is_some_and(|m| m.1),
                    can_float_member: &|key| members.get(&key).is_some_and(|m| m.2),
                    can_pop_out_member: &|key| members.get(&key).is_some_and(|m| m.3),
                    can_dock_surface_back,
                    can_drag_group,
                    can_zoom_container,
                    can_unzoom,
                    is_focused_container: chrome.focused_node == Some(tabs.node),
                    hovered_tab: chrome
                        .hovered_tab
                        .and_then(|(node, key)| (node == tabs.node).then_some(key)),
                    hovered_tab_dwell: chrome
                        .hovered_tab_dwell
                        .filter(|dwell| dwell.tabs_node == tabs.node),
                    active_drag_source: chrome.active_drag_source,
                    collapsible_edge_dock: dock
                        .filter(|d| d.can_collapse())
                        .map(|d| (d.side, d.physical_side)),
                    edge_mode,
                    scroll_handle: scroll_handle.clone(),
                    tab_slot_recorder: recorder.clone(),
                },
                window,
                cx,
            );
            let new_order = recorder.scroll_order();
            chrome.workspace.update(cx, |ws, _| {
                ws.reveal_selected_tab_for_prepaint(chrome.surface, tabs, new_order);
            });
            let handle = chrome.workspace.update(cx, |ws, cx| {
                ws.ownership_focus_handle(chrome.surface, FocusOwner::TabBar(tabs.node), cx)
            });
            let bar = PassiveFocusScope { handle, child: bar }.into_any_element();
            layers.mount(bar, header_bounds, header_bounds, window, cx);
            chrome.workspace.update(cx, |ws, _| {
                ws.finish_rtl_initial_reveal(
                    tabs,
                    new_order,
                    had_layout,
                    offset_before,
                    &scroll_handle,
                    window,
                );
            });

            let measured = recorder.take();
            let raw_tabs = measured.tabs;
            let raw_suffix = measured.suffix_bounds;
            let rendered_rtl = measured.rendered_rtl;
            let rtl_leading_children = measured.rtl_leading_children;
            if let Some(indicator) = measured.indicator {
                tab_indicators.push((header_bounds, indicator));
            }
            let local_tabs: Vec<dockspace_chrome::NativeTabSlot> = raw_tabs
                .into_iter()
                .filter_map(|slot| {
                    let bounds = bounds_to_local_rect(slot.bounds, origin)?;
                    let visible_bounds = bounds_to_local_rect(slot.visible_bounds, origin)?
                        .intersect(header_rect)?;
                    Some(dockspace_chrome::NativeTabSlot {
                        key: slot.key,
                        ordinal: slot.ordinal,
                        closable: false,
                        close_bounds: None,
                        full_bounds: bounds,
                        visible_bounds,
                    })
                })
                .collect();
            let suffix_local =
                raw_suffix.and_then(|b| bounds_to_local_rect(b, origin)?.intersect(header_rect));

            layers.geometry.tab_bars.push(MeasuredTabBar::measured(
                tabs,
                owner,
                header_rect,
                suffix_local,
                local_tabs,
                chrome.direction,
                (rendered_rtl, rtl_leading_children),
            ));
        }
    }

    // 2. Active application panes (mounted directly as original GPUI AnyView with content mask!).
    for pane in &tree.panes {
        let Some(visible) = pane.clip_bounds.intersect(clip) else {
            continue;
        };
        let layout_bounds = logical_to_bounds(pane.layout_bounds, origin);
        let clip_bounds = logical_to_bounds(visible, origin);
        if clip_bounds.size.width <= px(0.5) || clip_bounds.size.height <= px(0.5) {
            continue;
        }
        let pane_radius = ResolvedMetrics::radius_for(
            radius,
            layout_bounds.size.width,
            layout_bounds.size.height,
        );
        if chrome.wide_gutters && pane.tabs_node.is_none() && surfaces.card.a > 0.0 {
            let card = div().size_full().rounded(pane_radius).bg(surfaces.card);
            layers.mount(
                card.into_any_element(),
                layout_bounds,
                clip_bounds,
                window,
                cx,
            );
        }
        let paint_pane_bg =
            surfaces.pane.a > 0.0 && (!chrome.wide_gutters || surfaces.pane != surfaces.card);
        let pane_el = if let Some(handle) = chrome.panels.get(&pane.item) {
            let view = handle.view();
            if chrome.detached_panel == Some(view.entity_id()) {
                skin.render_dragging_out(cx)
            } else {
                div()
                    .size_full()
                    .when(paint_pane_bg, |d| d.bg(surfaces.pane))
                    .rounded(pane_radius)
                    .child(view)
                    .into_any_element()
            }
        } else {
            div()
                .size_full()
                .when(paint_pane_bg, |d| d.bg(surfaces.pane))
                .rounded(pane_radius)
                .child(skin.render_missing_panel(pane.item, cx))
                .into_any_element()
        };
        let (node, focus_scope) = chrome.workspace.update(cx, |ws, cx| {
            (
                pane.tabs_node.unwrap_or(pane.node),
                ws.ownership_focus_handle(chrome.surface, FocusOwner::Pane(pane.item), cx),
            )
        });
        let pane_el = PassiveFocusScope {
            handle: focus_scope.clone(),
            child: pane_el,
        }
        .into_any_element();
        layers.mount(pane_el, layout_bounds, clip_bounds, window, cx);
        // Register after the pane's widgets so their own hitboxes cannot block pane focus.
        // Later siblings, floating frames and root overlays can still occlude this probe.
        layers.geometry.panes.push(PaneHitbox {
            node,
            focus_scope,
            owner,
            hitbox: window.insert_hitbox(clip_bounds, HitboxBehavior::Normal),
        });
    }

    if chrome.wide_gutters {
        for (bounds, clip_source) in tree
            .tabs
            .iter()
            .map(|tabs| (tabs.bounds, tabs.bounds))
            .chain(
                tree.panes
                    .iter()
                    .filter(|pane| pane.tabs_node.is_none())
                    .map(|pane| (pane.layout_bounds, pane.clip_bounds)),
            )
        {
            if dock.is_none_or(|dock| !dock.is_island() || dock.bounds != bounds)
                && let Some(visible) = clip_source.intersect(clip)
            {
                mount_card_border(
                    layers,
                    (metrics.card_radius, surfaces.border),
                    logical_to_bounds(bounds, origin),
                    logical_to_bounds(visible, origin),
                    window,
                    cx,
                );
            }
        }
    }

    if metrics.focus_border_width > 0.0
        && let Some(node) = chrome.focused_node
    {
        let container = tree.tabs.iter().find(|tabs| tabs.node == node);
        let target = if metrics.show_headerless_focus_border {
            tree.panes
                .iter()
                .find(|pane| {
                    Some(pane.item) == chrome.focused_item
                        && (pane.tabs_node.is_none()
                            || container.is_some_and(|tabs| tabs.header_bounds.is_none()))
                })
                .map(|pane| (pane.layout_bounds, pane.clip_bounds))
        } else {
            None
        };
        let target = target.or_else(|| {
            container
                .filter(|tabs| metrics.show_docked_focus_border && tabs.header_bounds.is_some())
                .map(|tabs| (tabs.bounds, tabs.bounds))
        });
        if let Some((rect, clip_source)) = target
            && let Some(visible) = clip_source.intersect(clip)
        {
            let bounds = logical_to_bounds(rect, origin);
            let width =
                px(metrics.focus_border_width).min(bounds.size.width.min(bounds.size.height) * 0.5);
            let corners =
                ResolvedMetrics::radius_for(radius, bounds.size.width, bounds.size.height);
            let outline = div()
                .size_full()
                .rounded(corners)
                .border(width)
                .border_color(surfaces.focused_border)
                .child(
                    div()
                        .size_full()
                        .rounded(ResolvedMetrics::concentric_radius(corners, width, rect))
                        .border(width)
                        .border_color(surfaces.focus_ring),
                );
            layers.mount(
                outline.into_any_element(),
                bounds,
                logical_to_bounds(visible, origin),
                window,
                cx,
            );
        }
    }

    // Paint tab focus indicators above card and focus borders so thin 1px top indicators
    // remain crisp even when wide-gutter cards or docked focus borders are enabled.
    for (header_bounds, indicator) in tab_indicators {
        layers.mount(indicator, header_bounds, header_bounds, window, cx);
    }

    // 3. Split / Grid dividers.
    for sp in &tree.splitters {
        let Some(visible) = sp.hit_bounds.intersect(clip) else {
            continue;
        };
        let hit_bounds = logical_to_bounds(visible, origin);
        let target = ActiveResizeTarget::Splitter(sp.id);
        let hovered = chrome.resize_hover.as_ref() == Some(&target);
        let active = chrome.active_resize.as_ref() == Some(&target);
        let splitter_ctx = crate::skin::SplitterRenderContext {
            splitter: sp,
            hit_bounds: logical_to_bounds(sp.hit_bounds, Point::default()),
            visual_draw_bounds: sp
                .draw_bounds_in_hit_space()
                .map(|rect| logical_to_bounds(rect, Point::default())),
            hovered,
            active,
        };
        let el = skin.render_splitter_with_context(splitter_ctx, cx);
        layers.mount(
            el,
            logical_to_bounds(sp.hit_bounds, origin),
            hit_bounds,
            window,
            cx,
        );
        if sp.operable {
            let hitbox = window.insert_hitbox(hit_bounds, HitboxBehavior::Normal);
            layers.geometry.resize.push(ResizeHitbox {
                owner,
                target,
                hitbox,
            });
        }
    }

    // 4. Multi-arm orthogonal junctions.
    for j in &tree.junctions {
        let Some(visible) = j.hit_bounds.intersect(clip) else {
            continue;
        };
        let hit_bounds = logical_to_bounds(visible, origin);
        let hovered =
            matches!(&chrome.resize_hover, Some(ActiveResizeTarget::Junction(id)) if id == &j.id);
        let active =
            matches!(&chrome.active_resize, Some(ActiveResizeTarget::Junction(id)) if id == &j.id);
        let el = skin.render_junction(j, hovered, active, cx);
        layers.mount(
            el,
            logical_to_bounds(j.hit_bounds, origin),
            hit_bounds,
            window,
            cx,
        );
        if j.operable {
            let hitbox = window.insert_hitbox(hit_bounds, HitboxBehavior::Normal);
            layers.geometry.resize.push(ResizeHitbox {
                owner,
                target: ActiveResizeTarget::Junction(j.id.clone()),
                hitbox,
            });
        }
    }
}
