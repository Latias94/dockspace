use super::*;

fn indicator_rect(
    metrics: &crate::DockChromeMetrics,
    bounds: LogicalRect,
    visible: LogicalRect,
) -> Option<LogicalRect> {
    let inset = f64::from(metrics.tab_indicator_inset_x);
    let height = f64::from(metrics.tab_indicator_thickness).min(bounds.height());
    let top = match metrics.tab_indicator_placement {
        TabIndicatorPlacement::None => return None,
        TabIndicatorPlacement::Top => bounds.y(),
        TabIndicatorPlacement::Bottom => bounds.max().y() - height,
    };
    LogicalRect::new(
        bounds.x() + inset,
        top,
        bounds.width() - 2.0 * inset,
        height,
    )
    .ok()?
    .intersect(visible)
}

struct TabDetails {
    title: SharedString,
    tooltip: Option<SharedString>,
    label_width: f64,
    icon: Option<AnyElement>,
    close: bool,
    dirty: bool,
}

#[derive(Clone, Copy)]
struct TabAppearance {
    focused: bool,
    hovered: bool,
    dragging: bool,
    close_inset: f64,
}

pub(super) fn tab_title(
    ws: &DockWorkspace,
    member: &TabMemberInfo,
    labels: &DockSkinLabels,
    cx: &App,
) -> SharedString {
    let title = if let Some(title) = &member.layout_title {
        title.clone().into()
    } else if let Some(item) = member.key.item() {
        ws.panel(item)
            .map_or_else(|| labels.missing_panel.clone(), |p| p.title(cx))
    } else {
        labels.layout.clone()
    };
    one_line(title)
}

impl Painter<'_> {
    pub(super) fn tabs(
        &mut self,
        tabs: &SolvedTabs,
        clip: LogicalRect,
        owner: SurfaceHitOwner,
        drawer: Option<&SolvedEdgeDock>,
        overlay: Option<&SolvedOverlay>,
    ) {
        let Some(header) = tabs.header_bounds else {
            return;
        };
        let Some(header_clip) = header.intersect(clip) else {
            return;
        };
        if !matches!(owner, SurfaceHitOwner::Floating(_)) {
            self.frame.has_tab_header = true;
        }
        self.draw(self.skin.render_tab_bar(&self.style), header, header_clip);
        let ws = self.workspace.read(self.cx);
        let focused = self.focused_node == Some(tabs.node);
        let hovered = ws.hovered_tab(self.session.stamp);
        let source = ws.core.active_drag_source();
        let active = tabs
            .selected
            .and_then(TabKey::item)
            .and_then(|item| ws.panel(item));
        let mut buttons = Vec::new();
        if let Some(dock) = drawer.filter(|dock| dock.can_collapse()) {
            buttons.push((
                edge_icon(dock.physical_side, true),
                self.style.labels.collapse_drawer.clone(),
                true,
                Action::Dock(DockAction::ToggleEdgeDock(
                    self.session.stamp.surface,
                    dock.side,
                )),
            ));
        }
        if let Some(dock) = drawer {
            buttons.extend(drawer_mode_control(ws, self.session.stamp.surface, dock));
        }
        if ws.is_pop_out(self.session.stamp.surface)
            && !matches!(owner, SurfaceHitOwner::Floating(_))
        {
            buttons.push((
                DockIcon::DockBack,
                self.style.labels.dock_back_to_main.clone(),
                ws.can_dock_surface_back(self.session.stamp.surface),
                Action::Dock(DockAction::DockPopOutBack(self.session.stamp.surface)),
            ));
        }
        if ws.core.can_unzoom(self.session.stamp.surface) {
            buttons.push((
                DockIcon::Minimize,
                self.style.labels.unzoom.clone(),
                true,
                Action::Dock(DockAction::Unzoom(self.session.stamp.surface)),
            ));
        } else if ws.can_zoom(self.session.stamp.surface, tabs.node, self.cx) {
            buttons.push((
                DockIcon::Maximize,
                self.style.labels.zoom.clone(),
                true,
                Action::ToggleZoom(tabs.node),
            ));
        }
        if let Some(key) = tabs.selected {
            buttons.push((
                DockIcon::Ellipsis,
                self.style.labels.panel_actions.clone(),
                true,
                Action::Menu(MenuKind::Actions(tabs.node, key), header),
            ));
        }
        let font = self.window.text_style().font();
        let text = self.window.text_system();
        let style = self.style.clone();
        let font_size = px(style.metrics.tab_font_size);
        // Keep original ordinals, including hidden members, for constant-time projection.
        let mut details: Vec<_> = tabs
            .members
            .iter()
            .map(|member| {
                if !member.visible {
                    return None;
                }
                let panel = member.key.item().and_then(|item| ws.panel(item));
                let icon = match member.key {
                    TabKey::Item(_) => panel.as_ref().and_then(|panel| panel.tab_icon(self.cx)),
                    TabKey::Layout(_) => {
                        Some(DockIcon::LayoutGrid.render(style.theme.tabs.inactive_ink))
                    }
                };
                let title = tab_title(ws, member, &self.style.labels, self.cx);
                let run = TextRun {
                    len: title.len(),
                    font: gpui::Font {
                        weight: style.metrics.tab_weight(member.selected),
                        ..font.clone()
                    },
                    color: style.theme.tabs.active_ink,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let width = f64::from(
                    text.shape_line(title.clone(), font_size, &[run], None)
                        .width,
                );
                // Account for the selected tab's side borders.
                let label_width = width.ceil() + 2.0;
                Some(TabDetails {
                    title,
                    tooltip: member
                        .layout_title
                        .as_ref()
                        .map(|title| SharedString::from(title.clone()))
                        .or_else(|| panel.as_ref().and_then(|panel| panel.tab_tooltip(self.cx))),
                    label_width,
                    icon,
                    // Solved members already belong to this strip. Recheck membership on click.
                    close: !member.pinned
                        && ws.core.can_close_tab(tabs.node, member.key)
                        && ws.can_close_scope(member.key.close_scope(), self.cx),
                    dirty: ws.tab_is_dirty(member.key, self.cx),
                })
            })
            .collect();
        let can_drag_group = ws.core.can_drag(DragSource::Tabs(tabs.node)).is_ok();
        let (offset, selection, reveal) = ws.tab_scroll(tabs.node, &tabs.members);
        let toolbar = active.map_or_else(Vec::new, |panel| {
            panel.toolbar_buttons(self.window, self.cx)
        });
        let config = style.metrics.tab_strip;
        let mut toolbar: Vec<_> = toolbar.into_iter().map(Some).collect();
        let mut slots: Vec<_> = (0..toolbar.len())
            .map(|index| {
                HeaderActionSlot::new(HeaderActionId::Custom(index as u32), CONTROL_WIDTH, 10)
            })
            .collect();
        let mut controls = BTreeMap::new();
        for button in buttons {
            let (id, priority) = match button.3 {
                Action::Dock(DockAction::ToggleEdgeDock(..)) => {
                    (HeaderActionId::CollapseDrawer, 90)
                }
                Action::Dock(DockAction::SetEdgeDockMode(..)) => (HeaderActionId::Pin, 80),
                Action::Dock(DockAction::DockPopOutBack(_)) => (HeaderActionId::DockBack, 70),
                Action::Dock(DockAction::Unzoom(_)) | Action::ToggleZoom(_) => {
                    (HeaderActionId::Zoom, 50)
                }
                Action::Menu(..) => (HeaderActionId::PaneMenu, 255),
                _ => unreachable!("unsupported tab header action"),
            };
            slots.push(HeaderActionSlot::new(id, CONTROL_WIDTH, priority).normalized());
            controls.insert(id, button);
        }

        let direction = self.direction;
        let mut visible_details = details.iter().flatten();
        let mut measured = MeasuredTabStrip::from_measurements(&tabs.members, |member| {
            let detail = visible_details
                .next()
                .expect("each visible member has details");
            let measurement = TabMeasurement::new(detail.label_width)
                .with_leading(if detail.icon.is_some() { 16.0 } else { 0.0 })
                .with_closable(detail.close);
            if config.close_button_extent <= 0.0 {
                match (detail.dirty, member.pinned) {
                    (true, true) => measurement.with_status(24.0),
                    (true, false) => measurement.with_status(8.0),
                    (false, true) => measurement.with_status(16.0),
                    (false, false) => measurement,
                }
            } else if member.pinned && detail.dirty {
                measurement
                    .with_status(8.0)
                    .with_reserve_trailing_slot(true)
            } else {
                measurement.with_reserve_trailing_slot(detail.dirty || member.pinned)
            }
        })
        .with_config(config)
        .with_actions(&[], &slots);
        let list = (
            DockIcon::ChevronsUpDown,
            style.labels.tab_list.clone(),
            true,
            Action::Menu(MenuKind::Tabs(tabs.node), header),
        );
        let mut strip = measured.reproject(header, offset, direction);
        if tabs.is_switchable() && strip.max_scroll_offset == 0.0 {
            let id = HeaderActionId::TabList;
            slots.insert(toolbar.len(), HeaderActionSlot::new(id, CONTROL_WIDTH, 1));
            measured = measured.with_actions(&[], &slots);
            let wide = measured.reproject(header, offset, direction);
            if wide.max_scroll_offset == 0.0
                && wide.overflow_menu.is_none()
                && wide.visible_action_bounds(id, header_clip).is_some()
            {
                controls.insert(id, list.clone());

                strip = wide;
            } else {
                slots.remove(toolbar.len());
                measured = measured.with_actions(&[], &slots);
            }
        }
        if reveal
            && strip.viewport.width() > 0.0
            && let Some(key) = tabs.selected
        {
            let next = strip.ensure_tab_visible(key);
            if (next - strip.scroll_offset).abs() > f64::EPSILON {
                measured.reproject_into(header, next, direction, &mut strip);
            }
        }
        let viewport = strip.viewport;
        let rtl = direction == LayoutDirection::Rtl;
        for bounds in [strip.leading_band(), strip.trailing_band()]
            .into_iter()
            .flatten()
            .filter_map(|b| b.intersect(header_clip))
        {
            self.frame.controls.push(LayerHit { bounds, owner });
        }
        let id = format!("tabs-{}", tabs.node.get());
        for slot in &strip.trailing_actions {
            let key = format!("{id}-{:?}", slot.id);
            if let Some(control) = controls.remove(&slot.id) {
                self.header_button(key, control, slot.bounds, header_clip);
            } else if let HeaderActionId::Custom(index) = slot.id
                && let Some(element) = toolbar[index as usize].take()
            {
                self.header_toolbar(key, element, slot.bounds, header_clip);
            }
        }
        if let Some(bounds) = strip.overflow_menu {
            self.header_button(format!("{id}-list"), list, bounds, header_clip);
        }
        for (backward, bounds, enabled, label) in [
            (
                true,
                strip.scroll_backward,
                strip.can_scroll_backward,
                &style.labels.scroll_backward,
            ),
            (
                false,
                strip.scroll_forward,
                strip.can_scroll_forward,
                &style.labels.scroll_forward,
            ),
        ] {
            if let Some(bounds) = bounds {
                let icon = if backward == rtl {
                    DockIcon::ChevronRight
                } else {
                    DockIcon::ChevronLeft
                };
                let delta = viewport.width() * if backward { -0.8 } else { 0.8 };
                self.header_button(
                    format!("{id}-scroll-{backward}"),
                    (
                        icon,
                        label.clone(),
                        enabled,
                        Action::Scroll(tabs.node, delta, strip.max_scroll_offset),
                    ),
                    bounds,
                    header_clip,
                );
            }
        }
        let Some(strip_clip) = viewport.intersect(header_clip) else {
            return;
        };
        self.workspace.update(self.cx, |ws, _| {
            ws.sync_scroll(tabs.node, strip.scroll_offset, selection);
        });
        let mut previous_inactive = false;
        for tab in &strip.tabs {
            let Some(mut detail) = details[tab.ordinal].take() else {
                continue;
            };
            let Some(visible) = tab.visible_bounds.intersect(strip_clip) else {
                continue;
            };
            let key = tab.key;
            if matches!(key, TabKey::Layout(_)) {
                let text = tab.text_layout_bounds();
                let left = if direction == LayoutDirection::Rtl {
                    text.max().x() - detail.label_width
                } else {
                    text.x()
                };
                let clipped = detail.label_width > text.width()
                    || left < visible.x()
                    || left + detail.label_width > visible.max().x();
                if !clipped {
                    detail.tooltip = None;
                }
            }
            let node = tabs.node;
            let is_hovered = hovered == Some((node, key));
            let dragging = matches!(source,
                Some(DragSource::Tab { tabs, key: dragged }) if tabs == node && dragged == key)
                || source == Some(DragSource::Tabs(node));
            self.tab(
                node,
                tab,
                detail,
                visible,
                TabAppearance {
                    focused,
                    hovered: is_hovered,
                    dragging,
                    close_inset: effective_close_inset(config.tab_horizontal_padding),
                },
            );
            if previous_inactive && !tab.selected {
                let leading = match self.direction {
                    LayoutDirection::Ltr => tab.full_bounds.x(),
                    LayoutDirection::Rtl => tab.full_bounds.max().x() - 1.0,
                };
                if let Ok(divider) = LogicalRect::new(
                    leading,
                    header.y() + f64::from(style.metrics.tab_divider_inset_y),
                    1.0,
                    (header.height() - 2.0 * f64::from(style.metrics.tab_divider_inset_y)).max(0.0),
                ) {
                    self.draw(
                        div()
                            .size_full()
                            .bg(style.theme.tabs.divider)
                            .into_any_element(),
                        divider,
                        visible,
                    );
                }
            }
            previous_inactive = !tab.selected;
            if !tab.selected
                && let Some(dwell) = overlay
                    .and_then(|overlay| overlay.hovered_tab_dwell)
                    .filter(|dwell| dwell.tabs_node == node && dwell.tab == key)
            {
                let width = visible.width() * f64::from(dwell.progress);
                let x = if direction == LayoutDirection::Ltr {
                    visible.x()
                } else {
                    visible.max().x() - width
                };
                if let Ok(mark) = LogicalRect::new(x, visible.max().y() - 2.0, width, 2.0) {
                    self.draw(
                        div()
                            .size_full()
                            .bg(style.theme.overlays.tab_dwell_bar)
                            .into_any_element(),
                        mark,
                        visible,
                    );
                }
            }
        }
        if tabs.selected.is_some() && (focused || style.metrics.show_unfocused_tab_indicator) {
            let span = match style.metrics.tab_indicator_scope {
                TabIndicatorScope::ActiveTab => strip
                    .tabs
                    .iter()
                    .find(|tab| tab.selected)
                    .map(|tab| (tab.full_bounds, tab.visible_bounds)),
                TabIndicatorScope::TabBar => Some((header, header_clip)),
            };
            if let Some((bounds, visible)) = span
                && let Some(rect) = indicator_rect(&style.metrics, bounds, visible)
            {
                let color = if focused {
                    style.theme.tabs.active_indicator
                } else {
                    style.theme.tabs.unfocused_indicator
                };
                self.fill(color, rect, header_clip);
            }
        }
        if let Some(space) = strip
            .trailing_space
            .and_then(|space| space.intersect(strip_clip))
        {
            self.tab_target(tabs.node, TabPressPart::Header(tabs.selected), space);
            self.draw(
                div()
                    .size_full()
                    .when(can_drag_group, |el| el.cursor(CursorStyle::OpenHand))
                    .into_any_element(),
                space,
                space,
            );
        }
        let hitbox = self.hitbox(strip_clip, HitboxBehavior::Normal);
        self.frame
            .chrome
            .set_strip(self.session.stamp.surface, tabs.node, strip);
        self.frame.tabs.push(TabBar {
            node: tabs.node,
            owner,
            clip: strip_clip,
            hitbox,
        });
    }

    fn tab(
        &mut self,
        node: NodeId,
        tab: &SolvedTabItem,
        detail: TabDetails,
        visible: LogicalRect,
        appearance: TabAppearance,
    ) {
        let TabAppearance {
            focused,
            hovered,
            dragging,
            close_inset: inset,
        } = appearance;
        let session = self.session;
        let stamp = session.stamp;
        let key = tab.key;
        let opacity = if dragging {
            self.style.theme.tabs.dragging_opacity
        } else {
            1.0
        };
        let status = tab.status_slot();
        let trailing = status.map_or(0.0, |slot| {
            slot.layout_bounds.width() + self.style.metrics.tab_strip.status_slot_spacing
        }) + tab
            .trailing_slot()
            .map_or(0.0, |slot| slot.layout_bounds.width());
        let content = self.skin.render_tab(
            TabChrome {
                title: detail.title,
                icon: detail.icon,
                selected: tab.selected,
                focused,
                hovered,
                direction: self.direction,
                close_extent: px(trailing as f32),
            },
            &self.style,
        );
        self.tab_target(node, TabPressPart::Body(key), visible);
        let open_menu = self.workspace.clone();
        let middle = self.workspace.clone();
        let element = div()
            .id(SharedString::from(format!("tab-{node:?}-{key:?}")))
            .size_full()
            .overflow_hidden()
            .opacity(opacity)
            .cursor_pointer()
            .child(content)
            .on_mouse_down(MouseButton::Right, move |event, window, cx| {
                open_menu.update(cx, |ws, cx| {
                    if session.matches(ws, window)
                        && let Some(anchor) = ws.menu_anchor(stamp, event.position)
                    {
                        ws.focus_node(stamp.surface, node, cx);
                        Action::Menu(MenuKind::Context(node, key), anchor)
                            .run(session, ws, window, cx);
                    }
                });
                cx.stop_propagation();
            })
            .when(!tab.pinned, |el| {
                el.on_mouse_down(MouseButton::Middle, move |event, window, cx| {
                    let closed = middle.update(cx, |ws, cx| {
                        if !session.matches(ws, window)
                            || ws.has_active_gesture()
                            || ws.core.is_tab_pinned(node, key)
                        {
                            return false;
                        }
                        let target = TabTarget {
                            stamp,
                            node,
                            part: TabPressPart::Body(key),
                        };
                        if !target.is_live(ws, window) || !ws.middle_tab(target, event.position, cx)
                        {
                            return false;
                        }
                        Action::Dock(DockAction::CloseTab(node, key)).run(session, ws, window, cx);
                        true
                    });
                    if closed {
                        cx.stop_propagation();
                    }
                })
            })
            .when_some(detail.tooltip, |el, tooltip| {
                let style = self.style.clone();
                el.tooltip(move |_, cx| {
                    cx.new(|_| Tip {
                        label: tooltip.clone(),
                        style: style.clone(),
                    })
                    .into()
                })
            });
        self.draw(element.into_any_element(), tab.full_bounds, visible);

        if let Some(slot) = status
            && let Some(clip) = slot.clipped_to(visible)
        {
            let indicator = if detail.dirty && tab.pinned && tab.trailing_slot().is_none() {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .when(self.direction == LayoutDirection::Rtl, |el| {
                        el.flex_row_reverse()
                    })
                    .child(
                        div()
                            .w(px(8.0))
                            .h_full()
                            .flex_none()
                            .child(dirty_dot(&self.style)),
                    )
                    .child(div().w(px(16.0)).h_full().flex_none().child(pin_badge(
                        &self.style,
                        tab.selected,
                        focused,
                    )))
                    .into_any_element()
            } else if detail.dirty {
                dirty_dot(&self.style)
            } else {
                pin_badge(&self.style, tab.selected, focused)
            };
            self.draw(
                div()
                    .size_full()
                    .opacity(opacity)
                    .child(indicator)
                    .into_any_element(),
                slot.layout_bounds,
                clip,
            );
        }
        if tab.pinned {
            let Some(slot) = tab.trailing_slot() else {
                return;
            };
            let full = slot.layout_bounds;
            let Ok(bounds) = LogicalRect::new(
                full.x(),
                full.y() + inset,
                full.width(),
                (full.height() - 2.0 * inset).max(0.0),
            ) else {
                return;
            };
            let Some(clip) = slot
                .clipped_to(visible)
                .and_then(|rect| bounds.intersect(rect))
            else {
                return;
            };
            self.draw(
                div()
                    .size_full()
                    .opacity(opacity)
                    .child(pin_badge(&self.style, tab.selected, focused))
                    .into_any_element(),
                bounds,
                clip,
            );
            return;
        }
        if status.is_some() {
            return;
        }
        let pressed = detail.close && self.tab_pressed(node, TabPressPart::Close(key));
        let show_dirty = detail.dirty && !(detail.close && (hovered || pressed));
        let show_close = detail.close && (tab.selected || hovered || pressed) && !show_dirty;
        let slot = if show_close {
            tab.close_slot()
        } else if show_dirty {
            tab.trailing_slot()
        } else {
            None
        };
        let Some(slot) = slot else {
            return;
        };
        let full = slot.layout_bounds;
        let Ok(bounds) = LogicalRect::new(
            full.x(),
            full.y() + inset,
            full.width(),
            (full.height() - 2.0 * inset).max(0.0),
        ) else {
            return;
        };
        let Some(clip) = slot
            .clipped_to(visible)
            .and_then(|rect| bounds.intersect(rect))
        else {
            return;
        };
        let slot = if show_close {
            if !slot.is_center_visible_in(clip) {
                return;
            }
            self.tab_target(node, TabPressPart::Close(key), clip);
            self.button(
                format!("tab-slot-{node:?}-{key:?}").into(),
                Some(self.style.labels.close.clone()),
                self.skin.render_control(DockIcon::Close, true, &self.style),
                true,
                Action::Dock(DockAction::CloseTab(node, key)),
            )
        } else {
            dirty_dot(&self.style)
        };
        let slot = div()
            .size_full()
            .opacity(opacity)
            .when(pressed, |el| {
                el.bg(self.style.theme.surfaces.focus_ring.opacity(0.28))
            })
            .child(slot)
            .into_any_element();
        self.draw(slot, bounds, clip);
    }
}
