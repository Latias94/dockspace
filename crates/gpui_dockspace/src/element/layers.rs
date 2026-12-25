use super::*;

impl Painter<'_> {
    pub(super) fn tree(
        &mut self,
        tree: &SolvedTree,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        drawer: Option<&SolvedEdgeDock>,
        overlay: Option<&SolvedOverlay>,
    ) {
        let config = self.workspace.read(self.cx).core.config();
        let cards = config.pane_gap > config.splitter_thickness;
        for tabs in &tree.tabs {
            let empty = tabs.is_central && tabs.selected.is_none();
            let clip = if empty {
                self.fill(
                    self.style.theme.surfaces.empty_central,
                    tabs.content_bounds,
                    clip,
                );
                if !self.style.labels.empty_central.is_empty() {
                    self.draw(
                        self.skin.render_hint(DockHint::EmptyCentral, &self.style),
                        tabs.content_bounds,
                        clip,
                    );
                }
                Some(clip)
            } else if cards {
                self.card(tabs.bounds, clip)
            } else {
                Some(clip)
            };
            if let Some(clip) = clip {
                self.tabs(tabs, clip, owner, drawer, overlay);
            }
        }
        for pane in &tree.panes {
            let Some(pane_clip) = pane.clip_bounds.intersect(clip) else {
                continue;
            };
            if pane_clip.width() <= 0.0 || pane_clip.height() <= 0.0 {
                continue;
            }
            let clip = if cards {
                if let Some(tabs) = tree
                    .tabs
                    .iter()
                    .find(|tabs| Some(tabs.node) == pane.tabs_node)
                {
                    card_clip(tabs.bounds, pane_clip)
                } else {
                    self.card(pane.layout_bounds, pane_clip)
                }
            } else {
                Some(pane_clip)
            };
            let Some(clip) = clip else {
                continue;
            };
            let ws = self.workspace.read(self.cx);
            let element = if ws.windows.reserves_panel(pane.item) {
                self.skin.render_hint(DockHint::DraggingOut, &self.style)
            } else if let Some(panel) = ws.panel(pane.item) {
                self.frame.mounted.insert(pane.item);
                panel.view().into_any_element()
            } else {
                self.skin
                    .render_hint(DockHint::MissingPanel(pane.item), &self.style)
            };
            if !cards {
                self.draw(
                    self.skin
                        .render_container_frame(ContainerFrameKind::Docked, &self.style),
                    pane.layout_bounds,
                    clip,
                );
            }
            self.draw(
                div()
                    .size_full()
                    .overflow_hidden()
                    .child(element)
                    .into_any_element(),
                pane.layout_bounds,
                clip,
            );
            let focus_node = pane
                .tabs_node
                .or_else(|| {
                    let ws = self.workspace.read(self.cx);
                    tree.tabs
                        .iter()
                        .rev()
                        .find(|tabs| {
                            tabs.selected.is_some()
                                && ws
                                    .core
                                    .any_in_scope(CloseScope::Node(tabs.node), |item| {
                                        item == pane.item
                                    })
                                    .unwrap_or(false)
                        })
                        .map(|tabs| tabs.node)
                })
                .unwrap_or(pane.node);
            if pane.tabs_node.is_none()
                && self.style.metrics.show_headerless_focus_border
                && self
                    .focused_item
                    .map_or(self.focused_node == Some(pane.node), |item| {
                        item == pane.item
                    })
            {
                self.focus_border(pane.layout_bounds, pane_clip, cards);
            }
            let hitbox = self.hitbox(clip, HitboxBehavior::Normal);
            self.painting.panes.push((focus_node, pane.item, hitbox));
        }
        for tabs in &tree.tabs {
            let show = if tabs.header_bounds.is_none() {
                self.style.metrics.show_headerless_focus_border
            } else {
                self.style.metrics.show_docked_focus_border
            };
            if show && self.focused_node == Some(tabs.node) {
                self.focus_border(tabs.bounds, clip, cards);
            }
        }
        for splitter in &tree.splitters {
            if splitter.operable
                && let Some(hit) = splitter.hit_bounds.intersect(clip)
            {
                self.resize_hit(ResizeControl::Splitter(splitter.id, splitter.axis), hit);
            }
            let ws = self.workspace.read(self.cx);
            let active =
                ws.core.active_resize_target() == Some(ActiveResizeTarget::Splitter(splitter.id));
            let hovered = splitter.operable
                && ws.resize_hovered(self.session.stamp, &ResizeHover::Splitter(splitter.id));
            let line = splitter.draw_bounds;
            if line.width() > 0.0
                && line.height() > 0.0
                && let Some(visible) = line.intersect(clip)
            {
                self.draw(
                    self.skin
                        .render_splitter(splitter.axis, false, false, &self.style),
                    line,
                    visible,
                );
            }
            if (hovered || active)
                && let Some(pill) = splitter.pill_bounds(
                    if active {
                        f64::from(self.style.metrics.splitter_pill_active_length)
                    } else {
                        f64::from(self.style.metrics.splitter_pill_hover_length)
                    },
                    f64::from(self.style.metrics.splitter_pill_thickness),
                )
                && let Some(hit) = pill.intersect(clip)
            {
                self.draw(
                    self.skin
                        .render_splitter(splitter.axis, hovered, active, &self.style),
                    pill,
                    hit,
                );
            }
        }
        for junction in &tree.junctions {
            if junction.operable
                && let Some(hit) = junction.hit_bounds.intersect(clip)
            {
                let cursor = match (junction.has_horizontal, junction.has_vertical) {
                    (true, true) => CursorStyle::ResizeUpLeftDownRight,
                    (true, false) => CursorStyle::ResizeLeftRight,
                    _ => CursorStyle::ResizeUpDown,
                };
                self.resize_hit(ResizeControl::Junction(junction.id.clone(), cursor), hit);
                let ws = self.workspace.read(self.cx);
                let active = ws.core.active_resize_target()
                    == Some(ActiveResizeTarget::Junction(junction.id.clone()));
                let hovered = ws.resize_hovered(
                    self.session.stamp,
                    &ResizeHover::Junction(junction.id.clone()),
                );
                if (hovered || active) && junction.has_horizontal && junction.has_vertical {
                    let center = junction.hit_bounds.center();
                    if let Ok(marker) =
                        LogicalRect::new(center.x() - 6.0, center.y() - 6.0, 12.0, 12.0)
                    {
                        self.draw(self.skin.render_junction(active, &self.style), marker, clip);
                    }
                }
            }
        }
    }

    pub(super) fn drawer(&mut self, dock: &SolvedEdgeDock, layout: &SurfaceLayout) {
        let owner = dock.owner();
        self.drop_plane(dock.bounds, owner, HitboxBehavior::BlockMouse);
        if dock.is_island() {
            // Paint the island shadow against the full surface plane so `shadow_lg` is not hard-clipped
            // by `padded_bounds`, while keeping the drawer's child tree clipped inside the island card.
            self.draw(
                self.skin
                    .render_container_frame(ContainerFrameKind::Island, &self.style),
                dock.bounds,
                layout.bounds,
            );
        }
        let clip = if dock.is_island() && dock.open {
            card_clip(dock.bounds, layout.padded_bounds)
        } else {
            Some(dock.bounds)
        };
        if let Some(tree) = layout.owner_tree(owner)
            && let Some(clip) = clip
        {
            self.tree(tree, clip, owner, Some(dock), layout.overlay.as_ref());
        }
        let strip = dock
            .collapsed_strip_bounds
            .and_then(|bounds| clip.and_then(|clip| bounds.intersect(clip)))
            .map(|bounds| {
                SolvedEdgeStrip::solve(
                    bounds,
                    dock.physical_side,
                    self.direction,
                    dock.allow_mode_change,
                    CONTROL_WIDTH,
                    4.0,
                )
            });
        if let Some(strip) = strip {
            let ws = self.workspace.read(self.cx);
            let panel_titles: Vec<_> = ws
                .core
                .items_in_root(dock.root)
                .into_iter()
                .filter(|&item| ws.core.item_location(item).is_some_and(|loc| loc.visible))
                .filter_map(|item| ws.panel(item))
                .map(|panel| panel.title(self.cx))
                .collect();
            let tooltip = if panel_titles.is_empty() {
                self.style.labels.open_drawer.clone()
            } else {
                panel_titles
                    .iter()
                    .map(SharedString::as_ref)
                    .collect::<Vec<_>>()
                    .join(", ")
                    .into()
            };
            let content = self.skin.render_edge_dock_strip(
                EdgeDockStripContext {
                    dock,
                    panel_titles: &panel_titles,
                    direction: self.direction,
                },
                &self.style,
            );
            let strip_button = self.button(
                format!("drawer-{:?}", dock.side),
                Some(tooltip),
                content,
                dock.can_expand(),
                Action::Dock(DockAction::ToggleEdgeDock(
                    self.session.stamp.surface,
                    dock.side,
                )),
            );
            self.draw(strip_button, strip.expand_bounds, strip.content_bounds);
        }
        if !dock.auto_collapsed
            && let Some(handle) = dock.resize_handle
        {
            self.resize_hit(ResizeControl::Drawer(dock.side), handle);
            if dock.open {
                let ws = self.workspace.read(self.cx);
                let active = ws.core.active_resize_target()
                    == Some(ActiveResizeTarget::EdgeDock {
                        surface: self.session.stamp.surface,
                        side: dock.side,
                    });
                let hovered =
                    ws.resize_hovered(self.session.stamp, &ResizeHover::EdgeDock(dock.side));
                self.draw(
                    self.skin
                        .render_edge_dock_handle(dock, hovered, active, &self.style),
                    handle,
                    handle,
                );
            }
        }
        if let Some(mode) = strip.and_then(|s| s.mode_bounds) {
            self.drawer_mode_pill(dock, mode);
        }
        if dock.open
            && strip.is_none()
            && let Some(clip) = clip
            && !dock.tree.as_ref().is_some_and(|tree| {
                tree.tabs.iter().any(|tabs| {
                    layout
                        .visible_header_bounds(tabs.node)
                        .is_some_and(|header| header.intersect(clip).is_some())
                })
            })
        {
            self.drawer_mode_pill(dock, clip);
        }
        self.layer_overlays(layout, owner);
    }

    fn drawer_mode_pill(&mut self, dock: &SolvedEdgeDock, clip: LogicalRect) {
        let Some((icon, label, enabled, action)) = drawer_mode_control(
            self.workspace.read(self.cx),
            self.session.stamp.surface,
            dock,
        ) else {
            return;
        };
        let size = CONTROL_WIDTH.min(clip.width()).min(clip.height());
        let pad = 6.0_f64
            .min((clip.width() - size) * 0.5)
            .min((clip.height() - size) * 0.5);
        let x = if self.direction == LayoutDirection::Rtl {
            clip.x() + pad
        } else {
            clip.max().x() - size - pad
        };
        let y = clip.y() + pad;
        let Ok(rect) = LogicalRect::new(x, y, size, size) else {
            return;
        };
        self.frame.chrome.register_edge_dock_action(
            dock.root,
            dockspace_chrome::SolvedHeaderAction {
                id: HeaderActionId::Pin,
                bounds: rect,
            },
        );
        self.hitbox(rect, HitboxBehavior::BlockMouse);
        let button = self.pill_button(
            format!("drawer-mode-{:?}", dock.side),
            Some(label),
            div()
                .size_full()
                .rounded_full()
                .bg(self.style.theme.drawers.mode_pill_bg)
                .border_1()
                .border_color(self.style.theme.drawers.mode_pill_border)
                .child(self.skin.render_control(icon, enabled, &self.style))
                .into_any_element(),
            enabled,
            action,
        );
        self.draw(button, rect, clip);
    }

    fn focus_border(&mut self, bounds: LogicalRect, clip: LogicalRect, cards: bool) {
        let metrics = &self.style.metrics;
        let radius = if cards {
            metrics.card_radius
        } else {
            metrics.container_radius
        };
        let radius = ResolvedMetrics::radius(radius, bounds);
        self.draw(
            self.skin.render_focus_border(px(radius), &self.style),
            bounds,
            clip,
        );
    }

    fn card(&mut self, bounds: LogicalRect, clip: LogicalRect) -> Option<LogicalRect> {
        self.draw(
            self.skin
                .render_container_frame(ContainerFrameKind::Card, &self.style),
            bounds,
            clip,
        );
        card_clip(bounds, clip)
    }

    pub(super) fn floating(
        &mut self,
        floating: &SolvedFloating,
        plane: LogicalRect,
        overlay: Option<&SolvedOverlay>,
    ) {
        let clip = floating.clip_bounds;
        self.drop_plane(
            clip,
            SurfaceHitOwner::Floating(floating.id),
            HitboxBehavior::BlockMouse,
        );
        self.draw(
            self.skin.render_floating_frame(floating, &self.style),
            floating.outer_bounds,
            plane,
        );
        let ws = self.workspace.read(self.cx);
        let border_width = px(ws.core.config().floating_border_width.max(0.0) as f32);
        let source = DragSource::Floating(floating.id);
        let title = floating.title.as_ref().map_or_else(
            || ws.source_title(source, self.cx),
            |title| title.clone().into(),
        );
        if let Some(header) = floating.visible_title_bounds() {
            let panel = floating_panel(floating);
            let dirty = panel.is_some_and(|(_, key)| ws.tab_is_dirty(key, self.cx));
            let [dock_back, pop_out, close] = floating_controls(
                ws,
                self.session.stamp.surface,
                floating,
                &self.style.labels,
                self.cx,
            );
            let mut buttons = vec![
                (HeaderActionId::DockBack, dock_back),
                (HeaderActionId::PopOut, pop_out),
                (HeaderActionId::Close, close),
            ];
            let menu_button = |kind| {
                (
                    HeaderActionId::PaneMenu,
                    (
                        DockIcon::Ellipsis,
                        self.style.labels.panel_actions.clone(),
                        true,
                        Action::Menu(kind, header),
                    ),
                )
            };
            if let Some((node, key)) = panel {
                buttons.insert(0, menu_button(MenuKind::Actions(node, key)));
            }
            // Keep some label space beyond the title's padding before adding a full
            // row of controls alongside an unsaved indicator.
            let min_grip = if dirty { 48.0 } else { 24.0 };
            let mut solved = solve_title(header, self.direction, &buttons, dirty, min_grip);
            if !solved.hidden_actions.is_empty() {
                buttons = vec![menu_button(MenuKind::Floating(floating.id))];
                let min_grip = (header.width() - MIN_TITLE_BUTTON_WIDTH).clamp(20.0, 24.0);
                solved = solve_title(header, self.direction, &buttons, dirty, min_grip);
            }
            let grip = solved.content_bounds;
            let mut title_style = (*self.style).clone();
            title_style.metrics.floating_radius = ResolvedMetrics::inner_radius(
                ResolvedMetrics::radius(self.style.metrics.floating_radius, floating.outer_bounds),
                f32::from(border_width),
                header,
            );
            self.draw(
                self.skin.render_title_bar(
                    title,
                    floating.is_frontmost,
                    self.direction,
                    px((header.width() - grip.width()) as f32),
                    &title_style,
                ),
                header,
                header,
            );
            self.resize_hit(ResizeControl::FloatingMove(floating.id), grip);
            if grip.width() > 0.0 {
                // A context trigger must survive even when no inline control fits.
                self.frame.floating_grips.push((floating.id, grip));
                let kind = MenuKind::FloatingGrip(floating.id);
                let workspace = self.workspace.clone();
                let session = self.session;
                self.draw(
                    div()
                        .size_full()
                        .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                            workspace.update(cx, |ws, cx| {
                                Action::Menu(kind, grip).run(session, ws, window, cx);
                            });
                            cx.stop_propagation();
                        })
                        .into_any_element(),
                    grip,
                    grip,
                );
            }
            self.header_controls(
                &solved,
                header,
                SurfaceHitOwner::Floating(floating.id),
                buttons,
                &format!("floating-{}", floating.id.get()),
            );
        }
        if let Some(body_clip) = clip.intersect(floating.content_bounds) {
            self.tree(
                &floating.tree,
                body_clip,
                SurfaceHitOwner::Floating(floating.id),
                None,
                overlay,
            );
        }
        if let Some(border) = self
            .skin
            .render_floating_border(floating, border_width, &self.style)
        {
            self.draw(border, floating.outer_bounds, plane);
        }
        // Corners take priority over edges when their expanded hit regions overlap.
        for edge in floating
            .resize_edges
            .iter()
            .rev()
            .filter(|edge| edge.operable)
        {
            if let Some(rect) = edge.hit_bounds.intersect(clip) {
                self.resize_hit(ResizeControl::FloatingEdge(floating.id, edge.edge), rect);
            }
        }
        let hit = self.hitbox(clip, HitboxBehavior::Normal);
        self.painting.floats.push((floating.id, hit));
    }
}

fn card_clip(bounds: LogicalRect, clip: LogicalRect) -> Option<LogicalRect> {
    bounds
        .inset(dockspace::EdgeInsets::uniform(2.0))
        .ok()
        .and_then(|inner| inner.intersect(clip))
        .filter(|rect| rect.width() > 0.0 && rect.height() > 0.0)
}
