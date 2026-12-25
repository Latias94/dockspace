use super::*;

pub(super) fn drawer_mode_control(
    ws: &DockWorkspace,
    surface: SurfaceId,
    dock: &SolvedEdgeDock,
) -> Option<Control> {
    if !dock.allow_mode_change {
        return None;
    }
    let committed = ws
        .core
        .edge_dock_mode(surface, dock.side)
        .unwrap_or(dock.mode);
    let (icon, label, mode) = if committed == dockspace::EdgeDockMode::Island {
        (
            DockIcon::DockBack,
            ws.labels().dock_drawer.clone(),
            dockspace::EdgeDockMode::Docked,
        )
    } else {
        (
            DockIcon::Float,
            ws.labels().island_drawer.clone(),
            dockspace::EdgeDockMode::Island,
        )
    };
    Some((
        icon,
        label,
        true,
        Action::Dock(DockAction::SetEdgeDockMode(surface, dock.side, mode)),
    ))
}

pub(super) fn floating_panel(floating: &SolvedFloating) -> Option<(NodeId, TabKey)> {
    match floating.title_target()? {
        dockspace::FloatingTitleTarget::Tab { tabs, key } => Some((tabs, key)),
        dockspace::FloatingTitleTarget::Pane(item) => floating
            .tree
            .panes
            .iter()
            .find(|p| p.item == item)
            .map(|pane| (pane.node, item.into())),
    }
}

pub(super) fn floating_controls(
    ws: &DockWorkspace,
    surface: SurfaceId,
    floating: &SolvedFloating,
    labels: &DockSkinLabels,
    cx: &App,
) -> [Control; 3] {
    let source = DragSource::Floating(floating.id);
    let scope = CloseScope::Root(floating.root);
    [
        (
            DockIcon::DockBack,
            labels.dock_back.clone(),
            ws.core.can_dock_floating_back(surface, floating.id).is_ok(),
            Action::Dock(DockAction::DockFloatingBack(surface, floating.id)),
        ),
        (
            DockIcon::PopOut,
            labels.pop_out.clone(),
            ws.core.can_pop_out(source).is_ok() && ws.require_floatable(source, cx).is_ok(),
            Action::Dock(DockAction::PopOut(source)),
        ),
        (
            DockIcon::Close,
            labels.close.clone(),
            ws.can_close_scope(scope, cx),
            Action::Dock(DockAction::Close(scope)),
        ),
    ]
}

fn control_bounds(bounds: LogicalRect, clip: LogicalRect) -> Option<(LogicalRect, LogicalRect)> {
    let inset_x = 1.0_f64.min(bounds.width() * 0.2);
    let inset_y = 3.0_f64.min(bounds.height() * 0.2);
    let rect = LogicalRect::new(
        bounds.x() + inset_x,
        bounds.y() + inset_y,
        bounds.width() - 2.0 * inset_x,
        bounds.height() - 2.0 * inset_y,
    )
    .ok()?;
    Some((rect, rect.intersect(clip)?))
}

pub(super) type Control = (DockIcon, SharedString, bool, Action);

const DIRTY_STATUS: HeaderActionId = HeaderActionId::Custom(0);

pub(super) fn solve_title(
    header: LogicalRect,
    direction: LayoutDirection,
    buttons: &[(HeaderActionId, Control)],
    dirty: bool,
    grip: f64,
) -> SolvedHeader {
    let status_width = if dirty { 16.0 } else { 0.0 };
    let width = ((header.width() - grip - status_width) / buttons.len().max(1) as f64)
        .clamp(MIN_TITLE_BUTTON_WIDTH, CONTROL_WIDTH);
    let slots = dirty
        .then_some(HeaderActionSlot::new(DIRTY_STATUS, status_width, 0).normalized())
        .into_iter()
        .chain(
            buttons
                .iter()
                .map(|(id, _)| HeaderActionSlot::new(*id, width, 1)),
        )
        .collect::<Vec<_>>();
    SolvedHeader::solve(header, direction, 0.0, grip, &[], &slots)
}

impl Painter<'_> {
    // GPUI retains pending mouse-down state by element ID across redraws. A physical
    // window can survive several documents with identical root and floating IDs.
    pub(super) fn chrome_id(&self, local: impl std::fmt::Display) -> SharedString {
        let stamp = self.session.identity();
        format!(
            "dock-{:?}-{}-{}-{}-{local}",
            self.workspace.entity_id(),
            stamp.session.generation(),
            stamp.instance.0.get(),
            stamp.instance.1
        )
        .into()
    }

    pub(super) fn header_controls(
        &mut self,
        solved: &SolvedHeader,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        buttons: Vec<(HeaderActionId, Control)>,
        id: &str,
    ) {
        self.header_controls_rounded(solved, clip, owner, buttons, id, false);
    }

    pub(super) fn header_controls_rounded(
        &mut self,
        solved: &SolvedHeader,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        buttons: Vec<(HeaderActionId, Control)>,
        id: &str,
        rounded_pill: bool,
    ) {
        for slot in &solved.trailing_actions {
            if let Some(bounds) = solved.visible_action_bounds(slot.id, clip) {
                self.frame.controls.push(LayerHit { bounds, owner });
                if slot.id == DIRTY_STATUS {
                    self.draw(dirty_dot(&self.style), slot.bounds, bounds);
                } else if let SurfaceHitOwner::Floating(floating_id) = owner {
                    self.frame
                        .chrome
                        .register_floating_action(floating_id, *slot);
                }
            }
        }
        for (action, button) in buttons {
            if let Some(bounds) = solved.action_bounds(action) {
                self.header_button_styled(
                    format!("{id}-{action:?}"),
                    button,
                    bounds,
                    clip,
                    rounded_pill,
                );
            }
        }
    }

    pub(super) fn header_toolbar(
        &mut self,
        id: String,
        element: AnyElement,
        bounds: LogicalRect,
        clip: LogicalRect,
    ) {
        if let Some((rect, clip)) = control_bounds(bounds, clip) {
            self.draw(
                div()
                    .id(self.chrome_id(id))
                    .size_full()
                    .overflow_hidden()
                    .child(element)
                    .into_any_element(),
                rect,
                clip,
            );
        }
    }

    pub(super) fn header_button(
        &mut self,
        id: String,
        control: Control,
        bounds: LogicalRect,
        clip: LogicalRect,
    ) {
        self.header_button_styled(id, control, bounds, clip, false);
    }

    fn header_button_styled(
        &mut self,
        id: String,
        control: Control,
        bounds: LogicalRect,
        clip: LogicalRect,
        rounded_pill: bool,
    ) {
        if let Some((rect, clip)) = control_bounds(bounds, clip) {
            let (icon, label, enabled, mut action) = control;
            if let Action::Menu(kind, _) = action {
                let hit = self.hitbox(clip, HitboxBehavior::Normal);
                self.frame.menu_anchors.push((kind, clip, hit));
                action = Action::Menu(kind, clip);
            }
            let id = if let Action::SurfaceUnzoomFallback(_, target) = action {
                format!("{id}-{target:?}")
            } else {
                id
            };
            let el = if rounded_pill {
                self.pill_button(
                    id,
                    Some(label),
                    self.skin.render_control(icon, enabled, &self.style),
                    enabled,
                    action,
                )
            } else {
                self.button(
                    id,
                    Some(label),
                    self.skin.render_control(icon, enabled, &self.style),
                    enabled,
                    action,
                )
            };
            self.draw(el, rect, clip);
        }
    }

    // Close slots capture presses before GPUI's bubbling active-state handler runs.
    pub(super) fn tab_pressed(&self, node: NodeId, part: TabPressPart) -> bool {
        let ws = self.workspace.read(self.cx);
        ws.press
            .captured()
            .and_then(|press| press.tab)
            .is_some_and(|target| target == TabTarget::new(ws, self.session.stamp, node, part))
    }

    pub(super) fn button(
        &self,
        id: impl std::fmt::Display,
        label: Option<SharedString>,
        element: AnyElement,
        enabled: bool,
        action: Action,
    ) -> AnyElement {
        let ws = self.workspace.clone();
        let session = self.session;
        // Keyboard activation also reaches GPUI's click handler without a pointer capture.
        let tab = match action {
            Action::Dock(DockAction::CloseTab(node, key)) => Some(TabTarget::new(
                ws.read(self.cx),
                session.stamp,
                node,
                TabPressPart::Close(key),
            )),
            _ => None,
        };
        self.click_button_styled(id, label, element, enabled, false, move |window, cx| {
            ws.update(cx, |ws, cx| {
                if tab.is_none_or(|target| target.is_live(ws, window)) {
                    action.run(session, ws, window, cx);
                }
            });
        })
    }

    pub(super) fn pill_button(
        &self,
        id: impl std::fmt::Display,
        label: Option<SharedString>,
        element: AnyElement,
        enabled: bool,
        action: Action,
    ) -> AnyElement {
        let ws = self.workspace.clone();
        let session = self.session;
        self.click_button_styled(id, label, element, enabled, true, move |window, cx| {
            ws.update(cx, |ws, cx| action.run(session, ws, window, cx));
        })
    }

    pub(super) fn click_button(
        &self,
        id: impl std::fmt::Display,
        label: Option<SharedString>,
        element: AnyElement,
        enabled: bool,
        activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        self.click_button_styled(id, label, element, enabled, false, activate)
    }

    fn click_button_styled(
        &self,
        id: impl std::fmt::Display,
        label: Option<SharedString>,
        element: AnyElement,
        enabled: bool,
        rounded_full: bool,
        activate: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let style = self.style.clone();
        let ring = style.theme.surfaces.focus_ring;
        let mut control = div()
            .id(self.chrome_id(id))
            .role(Role::Button)
            .size_full()
            .overflow_hidden()
            .when(rounded_full, gpui::Styled::rounded_full)
            .child(element)
            .when_some(label.clone(), gpui::StatefulInteractiveElement::aria_label);
        if enabled {
            control = control
                .when(label.is_some(), |el| {
                    el.focusable()
                        .tab_stop(true)
                        .focus_visible(move |style| style.bg(ring.opacity(0.18)))
                })
                .cursor_pointer()
                .active(move |style| style.bg(ring.opacity(0.28)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    activate(window, cx);
                    cx.stop_propagation();
                });
        }
        control
            .when_some(label, |el, label| {
                el.tooltip(move |_, cx| {
                    cx.new(|_| Tip {
                        label: label.clone(),
                        style: style.clone(),
                    })
                    .into()
                })
            })
            .into_any_element()
    }
}
