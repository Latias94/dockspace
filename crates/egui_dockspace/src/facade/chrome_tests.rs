//! Regression coverage for real tab layout, keyboard navigation, and chrome.

use dockspace::model::{
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, ItemId, RootId,
    SurfaceId,
};
use dockspace::runtime::paint::SurfacePresentationResult;
use egui::accesskit::{Node, NodeId, Role};
use egui::{Context, Event, FullOutput, Key, Pos2, RawInput, Rect, Ui, vec2};

use super::Dockspace;
use crate::{DockMenu, DockMenuAction, DockStyle, PaneResponse, PaneView};

const SURFACE: SurfaceId = SurfaceId::new(1);

mod composable;
mod composable_receivers;
mod contained_keyboard;
mod group_menu;
mod menu_keyboard;
mod presentation_keyboard;
mod preview_drag;
mod scroll;
mod splitters;
mod tab_menu;
mod tab_shortcuts;
mod tab_visuals;
mod visibility;

struct Panes {
    titles: Vec<String>,
    text: String,
    focused_tabs: Vec<ItemId>,
    focused_tab_rect: Option<Rect>,
    no_focus_target: Option<ItemId>,
    customize_menu: Option<fn(&mut DockMenu)>,
    menu_actions: Vec<DockMenuAction>,
}

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        self.titles
            .get(item.get() as usize - 1)
            .map(|title| title.clone().into())
    }

    fn ui(&mut self, item: ItemId, ui: &mut Ui) -> PaneResponse {
        let Some(target) = self.focus_target(item) else {
            return PaneResponse::from(&ui.label("Read-only pane"));
        };
        let response = ui.add(egui::TextEdit::singleline(&mut self.text).id(target));
        PaneResponse::from(&response)
    }

    fn focus_target(&self, item: ItemId) -> Option<egui::Id> {
        (self.no_focus_target != Some(item)).then(|| egui::Id::unique(("chrome-test-editor", item)))
    }

    fn tab_ui(&mut self, ui: &mut Ui, tab: &crate::Tab<'_>) -> crate::TabVisuals {
        let Some(item) = tab.item() else {
            return tab.paint(ui);
        };
        if tab.pane_focused {
            self.focused_tabs.push(item);
            self.focused_tab_rect = Some(tab.visible_rect);
        }
        tab.paint(ui)
    }

    fn customize_menu(&self, menu: &mut DockMenu) {
        if let Some(customize) = self.customize_menu {
            customize(menu);
        }
    }

    fn on_menu_action(&mut self, action: DockMenuAction) {
        self.menu_actions.push(action);
    }
}

struct Harness {
    context: Context,
    dockspace: Dockspace,
    panes: Panes,
    frame: u32,
    local_style: Option<egui::Style>,
}

impl Harness {
    fn new(titles: Vec<String>, selected: ItemId, style: DockStyle) -> Self {
        let context = Context::default();
        context.enable_accesskit();
        let items = (1..=titles.len()).map(|index| ItemId::new(index as u64));
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(
                RootId::new(1),
                DockspaceNode::central_tabs_with_selection(items, Some(selected)).unwrap(),
            ),
        )])
        .unwrap();
        Self {
            context,
            dockspace: Dockspace::builder("chrome-regression", layout)
                .style(style)
                .build()
                .unwrap(),
            panes: Panes {
                titles,
                text: String::new(),
                focused_tabs: Vec::new(),
                focused_tab_rect: None,
                no_focus_target: None,
                customize_menu: None,
                menu_actions: Vec::new(),
            },
            frame: 0,
            local_style: None,
        }
    }

    fn tabs(selected: u64) -> Self {
        Self::new(
            (1..=6).map(|index| format!("Document {index}")).collect(),
            ItemId::new(selected),
            DockStyle {
                tab_min_width: 120.0,
                ..Default::default()
            },
        )
    }

    fn run(&mut self, width: f32, events: Vec<Event>) -> FullOutput {
        self.frame += 1;
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.0))),
            time: Some(f64::from(self.frame) * 0.1),
            events,
            ..Default::default()
        };
        self.run_input(raw)
    }

    fn run_input(&mut self, raw: RawInput) -> FullOutput {
        self.panes.focused_tabs.clear();
        self.panes.focused_tab_rect = None;
        let output = if let Some(style) = &self.local_style {
            crate::run_ui(&self.context, raw, |ui| {
                ui.set_style(style.clone());
                self.dockspace
                    .show_single_surface(SURFACE, ui, &mut self.panes)
                    .unwrap();
            })
        } else {
            self.dockspace
                .run_single_surface(&self.context, raw, SURFACE, &mut self.panes)
                .unwrap()
                .0
        };
        let (mut output, receipt) = output.into_parts();
        receipt.report(SurfacePresentationResult::Presented);
        output.textures_delta.clear();
        output
    }

    fn focus_tab(&mut self, width: f32, label: &str) {
        self.focus(width, Role::Tab, label);
    }

    fn focus(&mut self, width: f32, role: Role, label: &str) {
        for _ in 0..100 {
            let output = self.run(width, vec![key(Key::Tab)]);
            let focused = self
                .context
                .memory(egui::Memory::focused)
                .map(|id| id.value());
            if nodes(&output).iter().any(|(id, node)| {
                Some(id.0) == focused && node.role() == role && node.label() == Some(label)
            }) {
                return;
            }
        }
        panic!("control {label:?} never received keyboard focus");
    }
}

#[derive(Clone, Copy, Debug)]
enum KeyboardOcclusion {
    Popup,
    MemoryPopup,
    Unfocused,
    FocusInterrupted,
}

const KEYBOARD_OCCLUSIONS: [KeyboardOcclusion; 4] = [
    KeyboardOcclusion::Popup,
    KeyboardOcclusion::MemoryPopup,
    KeyboardOcclusion::Unfocused,
    KeyboardOcclusion::FocusInterrupted,
];

fn assert_occluded_keys_remain(
    harness: &mut Harness,
    width: f32,
    keys: &[Key],
    occlusion: KeyboardOcclusion,
) {
    let mut events: Vec<_> = keys.iter().copied().map(key).collect();
    if matches!(occlusion, KeyboardOcclusion::FocusInterrupted) {
        events.splice(
            ..0,
            [Event::WindowFocused(false), Event::WindowFocused(true)],
        );
    }
    harness.frame += 1;
    let raw = RawInput {
        focused: !matches!(occlusion, KeyboardOcclusion::Unfocused),
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.0))),
        time: Some(f64::from(harness.frame) * 0.1),
        events,
        ..Default::default()
    };
    let popup_id = egui::Id::unique("occluding-chrome-keyboard-test");
    let (output, receipt) = crate::run_ui(&harness.context, raw, |ui| {
        if matches!(
            occlusion,
            KeyboardOcclusion::Popup | KeyboardOcclusion::MemoryPopup
        ) {
            let popup = egui::Popup::new(
                popup_id,
                ui.ctx().clone(),
                Pos2::new(400.0, 100.0),
                ui.layer_id(),
            );
            let popup = if matches!(occlusion, KeyboardOcclusion::MemoryPopup) {
                egui::Popup::open_id(ui.ctx(), popup_id);
                popup.open_memory(None)
            } else {
                popup
            };
            popup.show(|ui| ui.label("Popup content"));
        }
        harness.dockspace.show(ui, &mut harness.panes).unwrap();
        for &key in keys {
            assert!(
                ui.input(|input| input.key_pressed(key)),
                "{occlusion:?} consumed {key:?}"
            );
        }
    })
    .into_parts();
    output.drop_without_applying_deltas();
    receipt.report(SurfacePresentationResult::Presented);
    egui::Popup::close_id(&harness.context, popup_id);
}

fn nodes(output: &FullOutput) -> &[(NodeId, Node)] {
    &output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
}

fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn texts(output: &FullOutput) -> Vec<(Rect, &egui::epaint::TextShape)> {
    fn visit<'a>(
        clip: Rect,
        shape: &'a egui::Shape,
        result: &mut Vec<(Rect, &'a egui::epaint::TextShape)>,
    ) {
        match shape {
            egui::Shape::Text(text) => result.push((clip, text)),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(clip, shape, result);
                }
            }
            _ => {}
        }
    }
    let mut result = Vec::new();
    for clipped in &output.shapes {
        visit(clipped.clip_rect, &clipped.shape, &mut result);
    }
    result
}

fn floating_harness(style: DockStyle) -> Harness {
    use crate::{DockspaceContainedLayout, FloatingPresentationId, LogicalRect};
    let mut harness = Harness::new(
        vec!["Editor".to_owned(), "Inspector".to_owned()],
        ItemId::new(1),
        style.clone(),
    );
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(
            RootId::new(1),
            DockspaceNode::central_tabs([ItemId::new(1)]),
        ),
    )
    .with_contained(DockspaceContainedLayout::new(
        FloatingPresentationId::new(1),
        DockspaceRootLayout::new(RootId::new(2), DockspaceNode::tabs([ItemId::new(2)])),
        LogicalRect::new(160.0, 100.0, 320.0, 300.0).unwrap(),
    ))])
    .unwrap();
    harness.dockspace = Dockspace::builder("floating-chrome-regression", layout)
        .style(style)
        .build()
        .unwrap();
    harness
}

#[test]
fn contained_resize_keeps_the_active_edge_cursor_away_from_the_handle() {
    let mut harness = floating_harness(DockStyle::default());
    for _ in 0..3 {
        harness.run(640.0, Vec::new());
    }
    let output = harness.run(640.0, Vec::new());
    let edge = nodes(&output)
        .iter()
        .find(|(_, node)| node.label() == Some("Resize floating right edge"))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    let point = Pos2::new(
        ((edge.x0 + edge.x1) * 0.5) as f32,
        ((edge.y0 + edge.y1) * 0.5) as f32,
    );
    let away = point + vec2(-75.0, -190.0);
    harness.run(640.0, vec![Event::PointerMoved(point)]);
    harness.run(
        640.0,
        vec![Event::PointerButton {
            pos: point,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    let output = harness.run(640.0, vec![Event::PointerMoved(away)]);
    assert!(harness.dockspace.has_active_gesture());
    assert_eq!(
        output.platform_output.cursor_icon,
        egui::CursorIcon::ResizeHorizontal
    );
    let released = harness.run(640.0, vec![key(Key::Escape)]);
    assert_ne!(
        released.platform_output.cursor_icon,
        egui::CursorIcon::ResizeHorizontal
    );
}

#[test]
fn floating_resize_edge_paints_keyboard_focus_and_adjusts_the_same_edge() {
    let focus_color = egui::Color32::from_rgb(29, 213, 117);
    let mut style = DockStyle::default();
    style.visuals.splitter_hover_color = Some(focus_color);
    let mut harness = floating_harness(style);
    for _ in 0..3 {
        harness.run(640.0, Vec::new());
    }
    harness.focus(640.0, Role::Splitter, "Resize floating right edge");
    let before = harness.run(640.0, Vec::new());
    let edge = nodes(&before)
        .iter()
        .find(|(_, node)| node.label() == Some("Resize floating right edge"))
        .unwrap();
    let right_before = edge.1.bounds().unwrap().x1;
    assert_eq!(
        harness
            .context
            .memory(egui::Memory::focused)
            .map(|id| id.value()),
        Some(edge.0.0)
    );
    assert!(before.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Rect(rect) if rect.fill == focus_color && rect.rect.is_positive())));
    harness.run(640.0, vec![key(Key::ArrowRight)]);
    let after = harness.run(640.0, Vec::new());
    let edge_after = nodes(&after)
        .iter()
        .find(|(_, node)| node.label() == Some("Resize floating right edge"))
        .unwrap();
    assert_eq!(edge_after.1.bounds().unwrap().x1 - right_before, 16.0);
    assert_eq!(
        harness
            .context
            .memory(egui::Memory::focused)
            .map(|id| id.value()),
        Some(edge_after.0.0)
    );
}

fn pane_focus_cues(output: &FullOutput, color: egui::Color32) -> Vec<Rect> {
    fn visit(shape: &egui::Shape, color: egui::Color32, cues: &mut Vec<Rect>) {
        match shape {
            egui::Shape::Rect(rect) if rect.fill == color && rect.rect.height() == 2.0 => {
                cues.push(rect.rect);
            }
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    visit(shape, color, cues);
                }
            }
            _ => {}
        }
    }
    let mut cues = Vec::new();
    for clipped in &output.shapes {
        visit(&clipped.shape, color, &mut cues);
    }
    cues
}

#[test]
fn pane_focus_cue_tracks_content_across_split_and_floating_groups_without_changing_selection() {
    use crate::{DockspaceAxis, DockspaceContainedLayout, FloatingPresentationId, LogicalRect};

    let color = egui::Color32::from_rgb(17, 192, 123);
    let mut style = DockStyle::default();
    style.visuals.pane_focus_stroke = Some(egui::Stroke::new(2.0, color));
    let mut harness = Harness::new(
        ["Editor", "Hidden", "Outline", "Inspector"]
            .map(str::to_owned)
            .to_vec(),
        ItemId::new(1),
        style.clone(),
    );
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(
            RootId::new(1),
            DockspaceNode::split(
                DockspaceAxis::Horizontal,
                [
                    (DockspaceNode::tabs([ItemId::new(1), ItemId::new(2)]), 0.5),
                    (DockspaceNode::tabs([ItemId::new(3)]), 0.5),
                ],
            )
            .unwrap(),
        ),
    )
    .with_contained(DockspaceContainedLayout::new(
        FloatingPresentationId::new(1),
        DockspaceRootLayout::new(RootId::new(2), DockspaceNode::tabs([ItemId::new(4)])),
        LogicalRect::new(160.0, 200.0, 320.0, 250.0).unwrap(),
    ))])
    .unwrap();
    harness.dockspace = Dockspace::builder("split-pane-focus-regression", layout)
        .style(style)
        .build()
        .unwrap();
    for _ in 0..3 {
        let output = harness.run(900.0, Vec::new());
        assert!(pane_focus_cues(&output, color).is_empty());
    }
    let selected = |harness: &Harness| {
        (1..=4)
            .filter(|item| {
                harness
                    .dockspace
                    .view()
                    .item(ItemId::new(*item))
                    .unwrap()
                    .is_active()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(selected(&harness), [1, 3, 4]);
    for (item, title) in [(1, "Editor"), (3, "Outline"), (4, "Inspector")] {
        let target = harness.panes.focus_target(ItemId::new(item)).unwrap();
        harness
            .context
            .memory_mut(|memory| memory.request_focus(target));
        for _ in 0..2 {
            let output = harness.run(900.0, Vec::new());
            let cues = pane_focus_cues(&output, color);
            assert_eq!(cues.len(), 1, "{title} must be the only focused pane");
            assert!(!harness.panes.focused_tabs.is_empty());
            assert!(
                harness
                    .panes
                    .focused_tabs
                    .iter()
                    .all(|focused| *focused == ItemId::new(item))
            );
            let tab = harness.panes.focused_tab_rect.unwrap();
            assert!(cues[0].bottom() <= tab.bottom() - 2.0);
            assert!(cues[0].left() > tab.left());
            assert!(cues[0].right() < tab.right());
            assert_eq!(selected(&harness), [1, 3, 4]);
            assert_eq!(harness.context.memory(egui::Memory::focused), Some(target));
        }
    }
    harness.focus_tab(900.0, "Editor");
    let output = harness.run(900.0, Vec::new());
    assert!(
        pane_focus_cues(&output, color).is_empty(),
        "tab focus is separate from content focus"
    );
    assert_eq!(selected(&harness), [1, 3, 4]);
}

#[test]
fn pane_focus_cue_follows_local_theme_and_clears_on_blur_or_unknown_focus() {
    let color = egui::Color32::from_rgb(29, 157, 211);
    let mut harness = floating_harness(DockStyle::default());
    let mut theme = (*harness.context.global_style()).clone();
    theme.visuals.selection.stroke.color = color;
    harness.local_style = Some(theme);
    for _ in 0..3 {
        harness.run(640.0, Vec::new());
    }
    let target = harness.panes.focus_target(ItemId::new(1)).unwrap();
    harness
        .context
        .memory_mut(|memory| memory.request_focus(target));
    let output = harness.run(640.0, Vec::new());
    assert_eq!(pane_focus_cues(&output, color).len(), 1);

    let mut blurred = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640.0, 600.0))),
        time: Some(f64::from(harness.frame) * 0.1 + 0.05),
        focused: false,
        ..Default::default()
    };
    blurred
        .viewports
        .entry(egui::ViewportId::ROOT)
        .or_default()
        .focused = Some(false);
    let output = harness.run_input(blurred);
    assert!(pane_focus_cues(&output, color).is_empty());

    harness
        .context
        .memory_mut(|memory| memory.request_focus(egui::Id::unique("unknown-focused-widget")));
    let output = harness.run(640.0, Vec::new());
    assert!(
        pane_focus_cues(&output, color).is_empty(),
        "unregistered focus cannot revive pane history"
    );

    harness
        .context
        .memory_mut(|memory| memory.request_focus(target));
    let output = harness.run(640.0, Vec::new());
    assert_eq!(pane_focus_cues(&output, color).len(), 1);
    let mut style = DockStyle::default();
    style.visuals.pane_focus_stroke = Some(egui::Stroke::NONE);
    harness.dockspace.set_style(style).unwrap();
    let output = harness.run(640.0, Vec::new());
    assert!(pane_focus_cues(&output, color).is_empty());
    assert_eq!(harness.context.memory(egui::Memory::focused), Some(target));
}

#[test]
fn focused_pane_with_a_hidden_tab_bar_has_an_inset_border() {
    use dockspace::policy::{DockPolicy, TabBarInteraction, TabBarPolicy, TabBarVisibility};

    let color = egui::Color32::from_rgb(22, 186, 142);
    let mut style = DockStyle::default();
    style.visuals.pane_focus_stroke = Some(egui::Stroke::new(2.0, color));
    let mut harness = Harness::new(vec!["Editor".into()], ItemId::new(1), style);
    let mut policy = DockPolicy::default();
    policy.set_tab_bar(TabBarPolicy::new(
        TabBarVisibility::AutoHideSingle,
        TabBarInteraction::Enabled,
    ));
    harness.dockspace.set_policy(policy).unwrap();
    for _ in 0..3 {
        harness.run(640.0, Vec::new());
    }
    let target = harness.panes.focus_target(ItemId::new(1)).unwrap();
    harness
        .context
        .memory_mut(|memory| memory.request_focus(target));
    let output = harness.run(640.0, Vec::new());
    assert!(
        nodes(&output)
            .iter()
            .all(|(_, node)| node.role() != Role::Tab)
    );
    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
        egui::Shape::Rect(rect) if rect.rect.height() > 200.0
        && rect.stroke == egui::Stroke::new(2.0, color)
        && rect.stroke_kind == egui::StrokeKind::Inside
    )));
}

#[test]
fn clicking_a_read_only_pane_dims_other_selected_groups_without_claiming_focus() {
    let active = egui::Color32::from_rgb(45, 128, 159);
    let idle = egui::Color32::from_rgb(45, 51, 64);
    let dimmed = active.lerp_to_gamma(idle, 0.5);
    let mut style = DockStyle::default();
    style.visuals.tab_active_fill = Some(active);
    style.visuals.tab_fill = Some(idle);
    let mut harness = Harness::new(
        vec!["Read only".into(), "Editor".into()],
        ItemId::new(1),
        style.clone(),
    );
    let layout = DockspaceLayout::single(
        DockspaceNode::equal_split(
            crate::DockspaceAxis::Horizontal,
            [
                DockspaceNode::tabs([ItemId::new(1)]),
                DockspaceNode::tabs([ItemId::new(2)]),
            ],
        )
        .unwrap(),
    )
    .unwrap();
    harness.dockspace = Dockspace::builder("read-only-pane-group", layout)
        .style(style)
        .build()
        .unwrap();
    harness.panes.no_focus_target = Some(ItemId::new(1));
    let count = |output: &FullOutput, color| {
        output
            .shapes
            .iter()
            .filter(
                |clipped| matches!(&clipped.shape, egui::Shape::Rect(rect) if rect.fill == color),
            )
            .count()
    };
    for _ in 0..3 {
        harness.run(800.0, Vec::new());
    }
    assert_eq!(count(&harness.run(800.0, Vec::new()), active), 2);
    let point = Pos2::new(140.0, 120.0);
    harness.run(800.0, vec![Event::PointerMoved(point)]);
    for pressed in [true, false] {
        harness.run(
            800.0,
            vec![Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
    let output = harness.run(800.0, Vec::new());
    assert_eq!(count(&output, active), 1);
    assert_eq!(count(&output, dimmed), 1);
    assert!(harness.panes.focused_tabs.is_empty());
    assert_eq!(harness.dockspace.focused_pane(), None);
}

#[test]
fn egui_derived_geometry_keeps_large_tab_and_floating_title_glyphs_inside_their_clips() {
    for override_font in [false, true] {
        let mut harness = floating_harness(DockStyle::default());
        harness.context.global_style_mut(|style| {
            if override_font {
                style.override_font_id = Some(egui::FontId::proportional(36.0));
            } else {
                style
                    .text_styles
                    .get_mut(&egui::TextStyle::Button)
                    .unwrap()
                    .size = 36.0;
            }
            style.spacing.interact_size.y = 40.0;
        });
        let mut derived = None;
        harness
            .context
            .run_ui(RawInput::default(), |ui| {
                derived = Some(DockStyle::from_egui(ui))
            })
            .drop_without_applying_deltas();
        let derived = derived.unwrap();
        derived.validate().unwrap();
        assert!(derived.tab_bar_height >= 40.0);
        harness.dockspace.set_style(derived).unwrap();
        for _ in 0..3 {
            harness.run(640.0, Vec::new());
        }
        let output = harness.run(640.0, Vec::new());
        let titles = texts(&output)
            .into_iter()
            .filter(|(_, text)| matches!(text.galley.job.text.as_str(), "Inspector" | "Tabs"))
            .collect::<Vec<_>>();
        assert_eq!(
            titles.len(),
            2,
            "the floating title and its tab must both paint"
        );
        for (clip, text) in titles {
            assert!(
                clip.expand(1.0).contains_rect(text.visual_bounding_rect()),
                "override={override_font}: {:?} outside {clip:?}",
                text.visual_bounding_rect()
            );
        }
    }
}

#[test]
fn compact_density_keeps_short_tabs_operable_without_shrinking_fonts() {
    use crate::DockDensity;

    for font_size in [13.0, 36.0, 64.0] {
        let mut harness = Harness::new(
            vec!["I".into(), "W".into()],
            ItemId::new(1),
            DockStyle::default(),
        );
        harness.context.global_style_mut(|style| {
            style.override_font_id = Some(egui::FontId::proportional(font_size));
            style.spacing.button_padding = vec2(10.0, 8.0);
        });
        let mut styles = None;
        harness
            .context
            .run_ui(RawInput::default(), |ui| {
                styles = Some((
                    DockStyle::from_egui_with_density(ui, DockDensity::Comfortable),
                    DockStyle::from_egui_with_density(ui, DockDensity::Compact),
                ));
            })
            .drop_without_applying_deltas();
        let (comfortable, compact) = styles.unwrap();
        assert!(compact.tab_bar_height < comfortable.tab_bar_height);
        assert!(compact.tab_min_width <= comfortable.tab_min_width);
        assert!(compact.tab_horizontal_padding < comfortable.tab_horizontal_padding);
        assert!(compact.tab_group_grip_extent < compact.tab_bar_height);
        assert!(compact.tab_close_extent < comfortable.tab_close_extent);
        assert_eq!(
            compact.touch_resize_hit_extent,
            comfortable.touch_resize_hit_extent
        );
        harness.dockspace.set_style(compact.clone()).unwrap();
        for _ in 0..3 {
            harness.run(1100.0, Vec::new());
        }
        let output = harness.run(1100.0, Vec::new());
        assert_eq!(
            nodes(&output)
                .iter()
                .filter(|(_, node)| node.role() == Role::Tab)
                .count(),
            2
        );
        for title in ["I", "W"] {
            let tab = nodes(&output)
                .iter()
                .find(|(_, node)| node.role() == Role::Tab && node.label() == Some(title))
                .unwrap()
                .1
                .bounds()
                .unwrap();
            assert!(tab.x1 - tab.x0 >= f64::from(compact.tab_close_extent));
            let close_title = format!("Close {title}");
            assert!(
                nodes(&output)
                    .iter()
                    .any(|(_, node)| node.label() == Some(close_title.as_str()))
            );
            let (_, text) = texts(&output)
                .into_iter()
                .find(|(_, text)| text.galley.job.text == title)
                .unwrap();
            assert_eq!(text.galley.job.sections[0].format.font_id.size, font_size);
        }
        harness.focus_tab(1100.0, "W");
        harness.run(1100.0, vec![key(Key::Enter)]);
        harness.run(1100.0, Vec::new());
        assert!(
            harness
                .dockspace
                .view()
                .item(ItemId::new(2))
                .unwrap()
                .is_active()
        );
    }
}

#[test]
fn long_tab_ellipsis_fits_the_final_allocation_at_each_ui_zoom() {
    let title = "M".repeat(48);
    for zoom in [1.0, 1.5] {
        let mut harness = Harness::new(
            vec![title.clone(), "Other".to_owned()],
            ItemId::new(1),
            DockStyle::default(),
        );
        harness.context.set_zoom_factor(zoom);
        for _ in 0..3 {
            harness.run(1000.0, Vec::new());
        }
        let output = harness.run(1000.0, Vec::new());
        let (clip, text) = texts(&output)
            .into_iter()
            .find(|(_, text)| text.galley.job.text == title)
            .unwrap();
        assert!(text.galley.elided);
        let glyph = text.galley.rows[0].glyphs.last().unwrap();
        assert_eq!(glyph.chr, '…');
        assert!(text.pos.x + glyph.max_x() <= clip.right() + 0.5);
        assert!(clip.expand(1.0).contains_rect(text.visual_bounding_rect()));
    }
}

#[test]
fn presentation_menu_uses_local_theme_and_docking_visual_overrides() {
    let theme_fill = egui::Color32::from_rgb(31, 43, 57);
    let theme_border = egui::Color32::from_rgb(26, 131, 151);
    let override_fill = egui::Color32::from_rgb(67, 23, 79);
    let override_border = egui::Color32::from_rgb(197, 101, 43);
    for customize in [false, true] {
        let mut style = DockStyle::default();
        if customize {
            style.visuals.popup.fill = Some(override_fill);
            style.visuals.popup.border_color = Some(override_border);
        }
        let mut harness = Harness::new(vec!["Document".into()], ItemId::new(1), style);
        let mut theme = (*harness.context.global_style()).clone();
        theme.visuals.window_fill = theme_fill;
        theme.visuals.menu_corner_radius = egui::CornerRadius::same(12);
        theme.visuals.window_stroke = egui::Stroke::new(3.0, theme_border);
        harness.local_style = Some(theme);
        harness.focus(640.0, Role::Button, "Layout actions");
        harness.run(640.0, vec![key(Key::Enter)]);
        let mut output = harness.run(640.0, Vec::new());
        for _ in 0..3 {
            output = harness.run(640.0, Vec::new());
        }
        assert!(nodes(&output).iter().any(|(_, node)| {
            node.role() == Role::Menu && node.label() == Some("Layout actions")
        }));
        let (fill, border) = if customize {
            (override_fill, override_border)
        } else {
            (theme_fill, theme_border)
        };
        fn has_frame(shape: &egui::Shape, fill: egui::Color32, border: egui::Color32) -> bool {
            match shape {
                egui::Shape::Rect(rect) => {
                    rect.fill == fill
                        && rect.stroke.color == border
                        && rect.stroke.width == 3.0
                        && rect.corner_radius == egui::CornerRadius::same(12)
                }
                egui::Shape::Vec(shapes) => {
                    shapes.iter().any(|shape| has_frame(shape, fill, border))
                }
                _ => false,
            }
        }
        assert!(
            output
                .shapes
                .iter()
                .any(|shape| has_frame(&shape.shape, fill, border)),
            "presentation menu must retain the local egui frame and apply docking overrides: {customize}"
        );
    }
}

#[test]
fn overflow_rows_use_full_titles_and_native_popup_theme() {
    let title = "Document with a descriptive title and a unique suffix.rs".to_owned();
    let mut harness = Harness::new(
        vec![title.clone(), "Other".to_owned()],
        ItemId::new(1),
        DockStyle {
            tab_min_width: 400.0,
            tab_max_width: 400.0,
            ..Default::default()
        },
    );
    let theme_color = egui::Color32::from_rgb(180, 30, 130);
    let border_color = egui::Color32::from_rgb(50, 140, 190);
    let mut theme = (*harness.context.global_style()).clone();
    theme.visuals.override_text_color = Some(theme_color);
    theme.visuals.menu_corner_radius = egui::CornerRadius::same(12);
    theme.visuals.window_stroke = egui::Stroke::new(3.0, border_color);
    theme.spacing.button_padding.y = 6.0;
    harness.local_style = Some(theme.clone());
    let mut output = harness.run(640.0, Vec::new());
    for _ in 0..3 {
        output = harness.run(640.0, Vec::new());
    }
    let trigger = nodes(&output)
        .iter()
        .find(|(_, node)| node.label() == Some("List tabs"))
        .unwrap()
        .0;
    harness.run(
        640.0,
        vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node: trigger,
                data: None,
            },
        )],
    );
    for _ in 0..3 {
        output = harness.run(640.0, Vec::new());
    }
    let menu = nodes(&output)
        .iter()
        .find(|(_, node)| node.role() == Role::Menu)
        .unwrap()
        .1
        .bounds()
        .unwrap();
    let row = nodes(&output)
        .iter()
        .find(|(_, node)| node.role() == Role::MenuItem && node.label() == Some(title.as_str()))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    assert_eq!(
        row.x0 - menu.x0,
        f64::from(theme.spacing.menu_margin.left) + 3.0
    );
    assert_eq!(
        row.y0 - menu.y0,
        f64::from(theme.spacing.menu_margin.top) + 3.0
    );
    let (_, text) = texts(&output)
        .into_iter()
        .find(|(_, text)| text.galley.job.text == title && text.pos.y > 28.0)
        .unwrap();
    assert!(
        !text.galley.elided,
        "the menu has room for the complete title"
    );
    assert!(text.galley.size().x > 220.0);
    assert_eq!(text.override_text_color, Some(theme_color));
    fn has_frame(shape: &egui::Shape, border: egui::Color32) -> bool {
        match shape {
            egui::Shape::Rect(rect) => {
                rect.stroke.color == border
                    && rect.stroke.width == 3.0
                    && rect.corner_radius == egui::CornerRadius::same(12)
            }
            egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_frame(shape, border)),
            _ => false,
        }
    }
    assert!(
        output
            .shapes
            .iter()
            .any(|shape| has_frame(&shape.shape, border_color))
    );
}

#[test]
fn keyboard_navigation_reveals_hidden_targets_and_preserves_tab_focus() {
    let mut harness = Harness::tabs(1);
    for _ in 0..3 {
        harness.run(360.0, Vec::new());
    }
    harness.focus_tab(360.0, "Document 1");
    for (navigation, destination) in [
        (Key::End, 6),
        (Key::Home, 1),
        (Key::ArrowLeft, 6),
        (Key::ArrowRight, 1),
    ] {
        let title = format!("Document {destination}");
        harness.run(360.0, vec![key(navigation)]);
        for _ in 0..3 {
            let output = harness.run(360.0, Vec::new());
            let (id, node) = nodes(&output)
                .iter()
                .find(|(_, node)| node.role() == Role::Tab && node.label() == Some(title.as_str()))
                .expect("navigation must reveal its target");
            assert_eq!(node.is_selected(), Some(true), "{navigation:?}");
            assert_eq!(
                harness
                    .context
                    .memory(egui::Memory::focused)
                    .map(|id| id.value()),
                Some(id.0),
                "{navigation:?}"
            );
            assert!(
                harness
                    .dockspace
                    .view()
                    .item(ItemId::new(destination))
                    .unwrap()
                    .is_active()
            );
        }
    }
    harness.run(360.0, vec![key(Key::Enter)]);
    for _ in 0..3 {
        harness.run(360.0, Vec::new());
    }
    assert_eq!(
        harness.context.memory(egui::Memory::focused),
        harness.panes.focus_target(ItemId::new(1))
    );
    harness.run(
        360.0,
        vec![Event::Text("typed after navigation".to_owned())],
    );
    assert_eq!(harness.panes.text, "typed after navigation");
}

struct OverflowNavigationLateDiscard {
    remaining: usize,
}

impl egui::plugin::Plugin for OverflowNavigationLateDiscard {
    fn debug_name(&self) -> &'static str {
        "product_chrome_tests::overflow_navigation_late_discard"
    }

    fn output_hook(&mut self, _context: &Context, output: &mut FullOutput) {
        if self.remaining > 0 {
            self.remaining -= 1;
            output
                .platform_output
                .request_discard_reasons
                .push(egui::RepaintCause::new_reason(
                    "retry overflow keyboard navigation after its output hook",
                ));
        }
    }
}

fn overflow_menu_with_first_row_focused() -> (Harness, f32, NodeId) {
    let mut harness = Harness::new(
        vec!["A".to_owned(), "B".to_owned()],
        ItemId::new(2),
        DockStyle {
            tab_min_width: 400.0,
            tab_max_width: 400.0,
            ..Default::default()
        },
    );
    // Keep room for one minimum-width tab and the optional overflow controls.
    let width = 640.0;
    let mut output = harness.run(width, Vec::new());
    for _ in 0..3 {
        output = harness.run(width, Vec::new());
    }
    let trigger = nodes(&output)
        .iter()
        .find(|(_, node)| node.label() == Some("List tabs"))
        .expect("the 640-point fixture keeps the overflow trigger beside a minimum-width tab")
        .0;
    harness.run(
        width,
        vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node: trigger,
                data: None,
            },
        )],
    );
    for _ in 0..3 {
        harness.run(width, Vec::new());
    }
    harness.run(width, vec![key(Key::Home)]);
    for _ in 0..3 {
        output = harness.run(width, Vec::new());
    }
    let first_row = nodes(&output)
        .iter()
        .find(|(_, node)| node.role() == Role::MenuItem && node.label() == Some("A"))
        .unwrap()
        .0;
    assert_eq!(
        harness
            .context
            .memory(egui::Memory::focused)
            .map(|id| id.value()),
        Some(first_row.0),
        "Home must establish the first menu row before testing keyboard traversal",
    );
    assert!(
        harness
            .dockspace
            .view()
            .item(ItemId::new(2))
            .unwrap()
            .is_active()
    );
    (harness, width, first_row)
}

fn assert_overflow_arrow_up_then_enter(discarded_passes: usize) {
    let (mut harness, width, first_row) = overflow_menu_with_first_row_focused();
    harness.context.options_mut(|options| {
        options.max_passes = std::num::NonZeroUsize::new(discarded_passes + 1).unwrap();
    });
    harness.context.add_plugin(OverflowNavigationLateDiscard {
        remaining: discarded_passes,
    });
    let arrow = harness.run(width, vec![key(Key::ArrowUp)]);
    assert_eq!(
        arrow.platform_output.num_completed_passes,
        discarded_passes + 1
    );
    let focus_after_arrow = harness
        .context
        .memory(egui::Memory::focused)
        .map(|id| id.value());

    harness
        .context
        .with_plugin(|plugin: &mut OverflowNavigationLateDiscard| {
            plugin.remaining = discarded_passes;
        })
        .unwrap();
    let enter = harness.run(width, vec![key(Key::Enter)]);
    assert_eq!(
        enter.platform_output.num_completed_passes,
        discarded_passes + 1
    );
    let mut output = harness.run(width, Vec::new());
    for _ in 0..2 {
        output = harness.run(width, Vec::new());
    }
    assert_eq!(
        (
            focus_after_arrow,
            harness
                .dockspace
                .view()
                .item(ItemId::new(1))
                .unwrap()
                .is_active(),
            harness.context.memory(egui::Memory::focused),
        ),
        (
            Some(first_row.0),
            true,
            harness.panes.focus_target(ItemId::new(1)),
        ),
        "ArrowUp must stay on the first row and the immediately following Enter must select its content, discarded_passes={discarded_passes}",
    );
    assert!(
        nodes(&output)
            .iter()
            .all(|(_, node)| node.role() != Role::Menu)
    );
}

#[test]
fn overflow_arrow_up_then_enter_keeps_the_first_menu_row() {
    assert_overflow_arrow_up_then_enter(0);
}

#[test]
fn overflow_arrow_up_then_enter_keeps_the_first_menu_row_across_late_discards() {
    assert_overflow_arrow_up_then_enter(2);
}

fn assert_overflow_tab_then_enter(discarded_passes: usize, reverse: bool) {
    let (mut harness, width, _) = overflow_menu_with_first_row_focused();
    if reverse {
        let output = harness.run(width, vec![key(Key::Tab)]);
        let second_row = nodes(&output)
            .iter()
            .find(|(_, node)| node.role() == Role::MenuItem && node.label() == Some("B"))
            .unwrap()
            .0;
        assert_eq!(
            harness
                .context
                .memory(egui::Memory::focused)
                .map(|id| id.value()),
            Some(second_row.0),
            "Shift+Tab must start from the second row reached by real Tab traversal"
        );
    }
    harness.context.options_mut(|options| {
        options.max_passes = std::num::NonZeroUsize::new(discarded_passes + 1).unwrap();
    });
    harness.context.add_plugin(OverflowNavigationLateDiscard {
        remaining: discarded_passes,
    });
    let traversal = harness.run(
        width,
        vec![Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers {
                shift: reverse,
                ..Default::default()
            },
        }],
    );
    assert_eq!(
        traversal.platform_output.num_completed_passes,
        discarded_passes + 1
    );
    if !reverse {
        let second_row = nodes(&traversal)
            .iter()
            .find(|(_, node)| node.role() == Role::MenuItem && node.label() == Some("B"))
            .unwrap()
            .0;
        assert_eq!(
            harness
                .context
                .memory(egui::Memory::focused)
                .map(|id| id.value()),
            Some(second_row.0),
            "Tab must reach B without a discarded pass restoring A, discarded_passes={discarded_passes}"
        );
    }
    assert!(
        harness
            .dockspace
            .view()
            .item(ItemId::new(2))
            .unwrap()
            .is_active(),
        "Tab traversal must not activate a row, reverse={reverse}, discarded_passes={discarded_passes}"
    );

    harness
        .context
        .with_plugin(|plugin: &mut OverflowNavigationLateDiscard| {
            plugin.remaining = discarded_passes;
        })
        .unwrap();
    // Enter follows immediately. egui applies Shift+Tab's deferred destination
    // at its start; no idle pass may silently restore the former row.
    let enter = harness.run(width, vec![key(Key::Enter)]);
    assert_eq!(
        enter.platform_output.num_completed_passes,
        discarded_passes + 1
    );
    for _ in 0..3 {
        harness.run(width, Vec::new());
    }
    let expected = ItemId::new(if reverse { 1 } else { 2 });
    assert!(
        harness.dockspace.view().item(expected).unwrap().is_active(),
        "Enter must activate the row reached by Tab traversal, reverse={reverse}, discarded_passes={discarded_passes}"
    );
    assert_eq!(
        harness.context.memory(egui::Memory::focused),
        harness.panes.focus_target(expected),
        "the activated row must focus its content"
    );
}

#[test]
fn overflow_tab_then_enter_activates_the_terminal_framework_target() {
    assert_overflow_tab_then_enter(0, false);
}

#[test]
fn overflow_tab_then_enter_activates_the_terminal_framework_target_across_late_discards() {
    assert_overflow_tab_then_enter(2, false);
}

#[test]
fn overflow_shift_tab_then_enter_activates_the_terminal_framework_target() {
    assert_overflow_tab_then_enter(0, true);
}

#[test]
fn overflow_shift_tab_then_enter_activates_the_terminal_framework_target_across_late_discards() {
    assert_overflow_tab_then_enter(2, true);
}

fn overflow_with_external_buttons(
    harness: &mut Harness,
    width: f32,
    events: Vec<Event>,
    clicks: &mut [usize; 2],
) -> FullOutput {
    overflow_with_external_buttons_and_focus(harness, width, events, clicks, None)
}

fn overflow_with_external_buttons_and_focus(
    harness: &mut Harness,
    width: f32,
    events: Vec<Event>,
    clicks: &mut [usize; 2],
    request_focus: Option<usize>,
) -> FullOutput {
    let Harness {
        context,
        dockspace,
        panes,
        frame,
        ..
    } = harness;
    *frame += 1;
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.0))),
        time: Some(f64::from(*frame) * 0.1),
        events,
        ..Default::default()
    };
    let output = crate::run_ui(context, raw, |ui| {
        dockspace.show_single_surface(SURFACE, ui, panes).unwrap();
        for (index, (label, top)) in [("External first", 500.0), ("External second", 540.0)]
            .into_iter()
            .enumerate()
        {
            let response = ui.put(
                Rect::from_min_size(egui::pos2(width - 160.0, top), vec2(140.0, 28.0)),
                egui::Button::new(label),
            );
            if response.clicked() {
                clicks[index] += 1;
            }
            if request_focus == Some(index) {
                response.request_focus();
            }
        }
    });
    let (mut output, receipt) = output.into_parts();
    output.textures_delta.clear();
    receipt.report(SurfacePresentationResult::Presented);
    output
}

#[test]
fn overflow_consecutive_tabs_leave_for_real_buttons_without_activating_the_old_row() {
    for discarded_passes in [0, 2] {
        let (mut harness, width, _) = overflow_menu_with_first_row_focused();
        let mut clicks = [0, 0];
        overflow_with_external_buttons(&mut harness, width, Vec::new(), &mut clicks);
        harness.context.options_mut(|options| {
            options.max_passes = std::num::NonZeroUsize::new(discarded_passes + 1).unwrap();
        });
        harness
            .context
            .add_plugin(OverflowNavigationLateDiscard { remaining: 0 });
        for (role, label) in [
            (Role::MenuItem, "B"),
            (Role::Button, "External first"),
            (Role::Button, "External second"),
        ] {
            harness
                .context
                .with_plugin(|plugin: &mut OverflowNavigationLateDiscard| {
                    plugin.remaining = discarded_passes;
                })
                .unwrap();
            let output = overflow_with_external_buttons(
                &mut harness,
                width,
                vec![key(Key::Tab)],
                &mut clicks,
            );
            assert_eq!(
                output.platform_output.num_completed_passes,
                discarded_passes + 1
            );
            let target = nodes(&output)
                .iter()
                .find(|(_, node)| node.role() == role && node.label() == Some(label))
                .unwrap()
                .0;
            assert_eq!(
                harness
                    .context
                    .memory(egui::Memory::focused)
                    .map(|id| id.value()),
                Some(target.0),
                "consecutive Tab must reach {label}, discarded_passes={discarded_passes}"
            );
        }
        // A new core focus edge for B must not pull focus back from the buttons.
        overflow_with_external_buttons(&mut harness, width, vec![key(Key::Enter)], &mut clicks);
        assert_eq!(clicks, [0, 1]);
        for _ in 0..3 {
            overflow_with_external_buttons(&mut harness, width, Vec::new(), &mut clicks);
        }
        assert!(
            harness
                .dockspace
                .view()
                .item(ItemId::new(2))
                .unwrap()
                .is_active()
        );
        assert!(
            !harness
                .dockspace
                .view()
                .item(ItemId::new(1))
                .unwrap()
                .is_active()
        );
    }
}

#[test]
fn overflow_focus_confirmation_preserves_a_new_accesskit_focus_request() {
    for discarded_passes in [0, 2] {
        let (mut harness, width, _) = overflow_menu_with_first_row_focused();
        let mut clicks = [0, 0];
        let output = overflow_with_external_buttons(&mut harness, width, Vec::new(), &mut clicks);
        let external = nodes(&output)
            .iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some("External first"))
            .unwrap()
            .0;
        overflow_with_external_buttons(&mut harness, width, vec![key(Key::Tab)], &mut clicks);
        harness.context.options_mut(|options| {
            options.max_passes = std::num::NonZeroUsize::new(discarded_passes + 1).unwrap();
        });
        harness.context.add_plugin(OverflowNavigationLateDiscard {
            remaining: discarded_passes,
        });
        let output = overflow_with_external_buttons(
            &mut harness,
            width,
            vec![Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Focus,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: external,
                    data: None,
                },
            )],
            &mut clicks,
        );
        assert_eq!(
            output.platform_output.num_completed_passes,
            discarded_passes + 1
        );
        assert_eq!(
            harness
                .context
                .memory(egui::Memory::focused)
                .map(|id| id.value()),
            Some(external.0),
            "the old core confirmation must preserve the new AccessKit focus, discarded_passes={discarded_passes}"
        );
        overflow_with_external_buttons(&mut harness, width, vec![key(Key::Enter)], &mut clicks);
        assert_eq!(clicks, [1, 0]);
        assert!(
            harness
                .dockspace
                .view()
                .item(ItemId::new(2))
                .unwrap()
                .is_active()
        );
    }
}

#[test]
fn overflow_focus_confirmation_preserves_before_docking_application_focus() {
    for discarded_passes in [0, 2] {
        let (mut harness, width, _) = overflow_menu_with_first_row_focused();
        harness.run(width, vec![key(Key::Tab)]);
        harness.context.options_mut(|options| {
            options.max_passes = std::num::NonZeroUsize::new(discarded_passes + 1).unwrap();
        });
        harness.context.add_plugin(OverflowNavigationLateDiscard {
            remaining: discarded_passes,
        });
        harness.frame += 1;
        let mut request_focus = true;
        let mut external = None;
        let (output, _) = harness
            .dockspace
            .run_single_surface_with_ui(
                &harness.context,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 600.0))),
                    time: Some(f64::from(harness.frame) * 0.1),
                    ..Default::default()
                },
                SURFACE,
                &mut harness.panes,
                |ui| {
                    let response = ui.put(
                        Rect::from_min_size(egui::pos2(width - 160.0, 540.0), vec2(140.0, 28.0)),
                        egui::Button::new("Application focus"),
                    );
                    external = Some(response.id);
                    if request_focus {
                        response.request_focus();
                        request_focus = false;
                    }
                },
            )
            .unwrap();
        let (mut output, receipt) = output.into_parts();
        receipt.report(SurfacePresentationResult::Presented);
        output.textures_delta.clear();
        assert_eq!(
            output.platform_output.num_completed_passes,
            discarded_passes + 1
        );
        assert_eq!(
            harness.context.memory(egui::Memory::focused),
            external,
            "core acknowledgement must preserve a new before_docking focus request, discarded_passes={discarded_passes}"
        );
    }
}

#[test]
fn overflow_focus_confirmation_preserves_application_focus_from_the_previous_run() {
    for discarded_passes in [0, 2] {
        let (mut harness, width, _) = overflow_menu_with_first_row_focused();
        let mut clicks = [0, 0];
        overflow_with_external_buttons(&mut harness, width, Vec::new(), &mut clicks);
        let output = overflow_with_external_buttons_and_focus(
            &mut harness,
            width,
            vec![key(Key::Tab)],
            &mut clicks,
            Some(0),
        );
        let external = nodes(&output)
            .iter()
            .find(|(_, node)| node.role() == Role::Button && node.label() == Some("External first"))
            .unwrap()
            .0;
        harness.context.options_mut(|options| {
            options.max_passes = std::num::NonZeroUsize::new(discarded_passes + 1).unwrap();
        });
        harness.context.add_plugin(OverflowNavigationLateDiscard {
            remaining: discarded_passes,
        });
        let output = overflow_with_external_buttons(&mut harness, width, Vec::new(), &mut clicks);
        assert_eq!(
            output.platform_output.num_completed_passes,
            discarded_passes + 1
        );
        assert_eq!(
            harness
                .context
                .memory(egui::Memory::focused)
                .map(|id| id.value()),
            Some(external.0),
            "core confirmation must not reclaim focus moved after docking, discarded_passes={discarded_passes}"
        );
        overflow_with_external_buttons(&mut harness, width, vec![key(Key::Enter)], &mut clicks);
        assert_eq!(clicks, [1, 0]);
    }
}

#[test]
fn shrinking_a_strip_reveals_selection_without_overriding_later_manual_scroll() {
    let mut harness = Harness::tabs(6);
    for _ in 0..3 {
        harness.run(1000.0, Vec::new());
    }
    let output = harness.run(360.0, Vec::new());
    assert!(
        nodes(&output)
            .iter()
            .any(|(_, node)| node.role() == Role::Tab
                && node.label() == Some("Document 6")
                && node.is_selected() == Some(true))
    );

    let backward = nodes(&output)
        .iter()
        .find(|(_, node)| node.label() == Some("Scroll tabs backward"))
        .unwrap()
        .0;
    for _ in 0..6 {
        harness.run(
            360.0,
            vec![Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Click,
                    target_tree: egui::accesskit::TreeId::ROOT,
                    target_node: backward,
                    data: None,
                },
            )],
        );
        harness.run(360.0, Vec::new());
    }
    for _ in 0..3 {
        let output = harness.run(360.0, Vec::new());
        assert!(
            !nodes(&output)
                .iter()
                .any(|(_, node)| node.role() == Role::Tab && node.label() == Some("Document 6"))
        );
        assert!(
            harness
                .dockspace
                .view()
                .item(ItemId::new(6))
                .unwrap()
                .is_active()
        );
    }
    harness.focus_tab(360.0, "Document 1");
    harness.run(360.0, vec![key(Key::End)]);
    for _ in 0..3 {
        let output = harness.run(360.0, Vec::new());
        let (id, _) = nodes(&output)
            .iter()
            .find(|(_, node)| node.role() == Role::Tab && node.label() == Some("Document 6"))
            .expect("navigating back to the unchanged selection must reveal it");
        assert_eq!(
            harness
                .context
                .memory(egui::Memory::focused)
                .map(|id| id.value()),
            Some(id.0)
        );
    }
}

#[test]
fn explicit_tab_text_color_wins_over_global_color_during_keyboard_focus() {
    let mut style = DockStyle::default();
    let color = egui::Color32::from_rgb(20, 230, 50);
    style.visuals.tab_text_color = Some(color);
    let mut harness = Harness::new(
        vec!["First".to_owned(), "Second".to_owned()],
        ItemId::new(1),
        style,
    );
    harness.context.global_style_mut(|style| {
        style.visuals.override_text_color = Some(egui::Color32::from_rgb(180, 30, 130))
    });
    for _ in 0..3 {
        harness.run(640.0, Vec::new());
    }
    harness.focus_tab(640.0, "Second");
    let output = harness.run(640.0, Vec::new());
    let (_, text) = texts(&output)
        .into_iter()
        .find(|(_, text)| text.galley.job.text == "Second")
        .unwrap();
    assert_eq!(text.override_text_color, Some(color));
}

struct RichTitlePanes {
    title: egui::WidgetText,
}

impl PaneView for RichTitlePanes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        Some(if item == ItemId::new(1) {
            self.title.clone()
        } else {
            "Other".into()
        })
    }

    fn ui(&mut self, _item: ItemId, _ui: &mut Ui) -> PaneResponse {
        PaneResponse::default()
    }
}

fn rich_title() -> egui::WidgetText {
    let mut job = egui::text::LayoutJob::default();
    for (text, color) in [("Red ", egui::Color32::RED), ("Blue", egui::Color32::BLUE)] {
        job.append(
            text,
            0.0,
            egui::TextFormat {
                color,
                ..Default::default()
            },
        );
    }
    job.into()
}

fn run_rich_title_frame(
    harness: &mut Harness,
    title: egui::WidgetText,
    enabled: bool,
    events: Vec<Event>,
) -> FullOutput {
    harness.frame += 1;
    let raw = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640.0, 600.0))),
        time: Some(f64::from(harness.frame) * 0.1),
        events,
        ..Default::default()
    };
    let mut panes = RichTitlePanes { title };
    let output = crate::run_ui(&harness.context, raw, |ui| {
        if let Some(style) = &harness.local_style {
            ui.set_style(style.clone());
        }
        if !enabled {
            ui.disable();
        }
        ui.label(egui::RichText::new("Reference").color(egui::Color32::RED));
        harness
            .dockspace
            .show_single_surface(SURFACE, ui, &mut panes)
            .unwrap();
    });
    let (mut output, receipt) = output.into_parts();
    receipt.report(SurfacePresentationResult::Presented);
    output.textures_delta.clear();
    output
}

#[test]
fn rich_tab_titles_preserve_explicit_colors_and_global_overrides() {
    let global = egui::Color32::from_rgb(113, 191, 53);
    let docking = egui::Color32::from_rgb(211, 109, 37);
    for selected in [1, 2] {
        for override_kind in [0, 1, 2] {
            let mut style = DockStyle::default();
            if override_kind == 2 {
                style.visuals.tab_text_color = Some(docking);
                style.visuals.tab_active_text_color = Some(docking);
            }
            let mut harness = Harness::new(
                vec!["Red Blue".into(), "Other".into()],
                ItemId::new(selected),
                style,
            );
            if override_kind > 0 {
                let mut local = (*harness.context.global_style()).clone();
                local.visuals.override_text_color = Some(global);
                harness.local_style = Some(local);
            }
            for _ in 0..3 {
                run_rich_title_frame(&mut harness, rich_title(), true, Vec::new());
            }
            let output = run_rich_title_frame(&mut harness, rich_title(), true, Vec::new());
            let (_, text) = texts(&output)
                .into_iter()
                .find(|(_, text)| text.galley.job.text == "Red Blue")
                .unwrap();
            match override_kind {
                0 => {
                    assert_eq!(text.override_text_color, None);
                    for color in [egui::Color32::RED, egui::Color32::BLUE] {
                        assert!(text.galley.rows.iter().any(|row| {
                            row.visuals
                                .mesh
                                .vertices
                                .iter()
                                .any(|vertex| vertex.color == color)
                        }));
                    }
                }
                1 => assert_eq!(text.override_text_color, Some(global)),
                2 => assert_eq!(text.override_text_color, Some(docking)),
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn rich_tab_titles_keep_standard_disabled_tint() {
    let mut harness = Harness::new(vec!["Red".into()], ItemId::new(1), DockStyle::default());
    for _ in 0..3 {
        run_rich_title_frame(
            &mut harness,
            egui::RichText::new("Red").color(egui::Color32::RED).into(),
            false,
            Vec::new(),
        );
    }
    let output = run_rich_title_frame(
        &mut harness,
        egui::RichText::new("Red").color(egui::Color32::RED).into(),
        false,
        Vec::new(),
    );
    let painted = texts(&output);
    let title = painted
        .iter()
        .find(|(_, text)| text.galley.job.text == "Red")
        .unwrap()
        .1;
    let reference = painted
        .iter()
        .find(|(_, text)| text.galley.job.text == "Reference")
        .unwrap()
        .1;
    let reference_color = reference.galley.rows[0].visuals.mesh.vertices[0].color;
    assert_ne!(reference_color, egui::Color32::RED);
    assert_eq!(title.override_text_color, None);
    assert!(title.galley.rows.iter().all(|row| {
        row.visuals
            .mesh
            .vertices
            .iter()
            .all(|vertex| vertex.color == reference_color)
    }));
}

#[test]
fn rich_overflow_titles_preserve_span_colors() {
    let mut harness = Harness::new(
        vec!["Red Blue".into(), "Other".into()],
        ItemId::new(1),
        DockStyle {
            tab_min_width: 400.0,
            tab_max_width: 400.0,
            ..Default::default()
        },
    );
    let mut output = run_rich_title_frame(&mut harness, rich_title(), true, Vec::new());
    for _ in 0..3 {
        output = run_rich_title_frame(&mut harness, rich_title(), true, Vec::new());
    }
    let trigger = nodes(&output)
        .iter()
        .find(|(_, node)| node.label() == Some("List tabs"))
        .unwrap()
        .0;
    run_rich_title_frame(
        &mut harness,
        rich_title(),
        true,
        vec![Event::AccessKitActionRequest(
            egui::accesskit::ActionRequest {
                action: egui::accesskit::Action::Click,
                target_tree: egui::accesskit::TreeId::ROOT,
                target_node: trigger,
                data: None,
            },
        )],
    );
    for _ in 0..3 {
        output = run_rich_title_frame(&mut harness, rich_title(), true, Vec::new());
    }
    let row = nodes(&output)
        .iter()
        .find(|(_, node)| node.role() == Role::MenuItem && node.label() == Some("Red Blue"))
        .unwrap()
        .1
        .bounds()
        .unwrap();
    let (_, text) = texts(&output)
        .into_iter()
        .find(|(_, text)| {
            text.galley.job.text == "Red Blue"
                && f64::from(text.pos.y) >= row.y0
                && f64::from(text.pos.y) < row.y1
        })
        .unwrap();
    assert_eq!(text.override_text_color, None);
    for color in [egui::Color32::RED, egui::Color32::BLUE] {
        assert!(text.galley.rows.iter().any(|row| {
            row.visuals
                .mesh
                .vertices
                .iter()
                .any(|vertex| vertex.color == color)
        }));
    }
}

#[test]
fn rich_drag_ghost_preserves_span_colors() {
    let mut harness = Harness::new(
        vec!["Red Blue".into(), "Other".into()],
        ItemId::new(1),
        DockStyle::default(),
    );
    let mut output = run_rich_title_frame(&mut harness, rich_title(), true, Vec::new());
    for _ in 0..7 {
        output = run_rich_title_frame(&mut harness, rich_title(), true, Vec::new());
    }
    let source = texts(&output)
        .into_iter()
        .find(|(_, text)| text.galley.job.text == "Red Blue")
        .unwrap()
        .1
        .visual_bounding_rect()
        .center();
    run_rich_title_frame(
        &mut harness,
        rich_title(),
        true,
        vec![
            Event::PointerMoved(source),
            Event::PointerButton {
                pos: source,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    run_rich_title_frame(
        &mut harness,
        rich_title(),
        true,
        vec![Event::PointerMoved(source + vec2(12.0, 8.0))],
    );
    let output = run_rich_title_frame(
        &mut harness,
        rich_title(),
        true,
        vec![Event::PointerMoved(egui::pos2(520.0, 400.0))],
    );
    assert!(harness.dockspace.session.has_active_gesture());
    let (_, ghost) = texts(&output)
        .into_iter()
        .find(|(_, text)| text.galley.job.text == "Red Blue" && text.pos.y > 300.0)
        .expect("the active drag paints its title at the pointer");
    assert_eq!(ghost.override_text_color, None);
    for color in [egui::Color32::RED, egui::Color32::BLUE] {
        assert!(ghost.galley.rows.iter().any(|row| {
            row.visuals
                .mesh
                .vertices
                .iter()
                .any(|vertex| vertex.color == color)
        }));
    }
}

#[test]
fn focused_pane_queries_track_observed_content_focus_and_clear_on_external_focus() {
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(
            RootId::new(1),
            DockspaceNode::split(
                dockspace::model::DockspaceAxis::Horizontal,
                [
                    (DockspaceNode::tabs([ItemId::new(1)]), 0.5),
                    (DockspaceNode::tabs([ItemId::new(2)]), 0.5),
                ],
            )
            .unwrap(),
        ),
    )])
    .unwrap();
    let context = egui::Context::default();
    let mut dockspace = Dockspace::builder("focused-pane-top-level", layout)
        .build()
        .unwrap();
    let mut panes = Panes {
        titles: vec!["Left".into(), "Right".into()],
        text: String::new(),
        focused_tabs: Vec::new(),
        focused_tab_rect: None,
        no_focus_target: None,
        customize_menu: None,
        menu_actions: Vec::new(),
    };
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 360.0));
    let run = |dockspace: &mut Dockspace, panes: &mut Panes| {
        let (output, _response) = dockspace
            .run_single_surface(
                &context,
                egui::RawInput {
                    screen_rect: Some(screen),
                    focused: true,
                    ..Default::default()
                },
                SURFACE,
                panes,
            )
            .expect("surface updates");
        let (mut full_output, receipt) = output.into_parts();
        receipt.report(SurfacePresentationResult::Presented);
        full_output.textures_delta.clear();
    };
    run(&mut dockspace, &mut panes);
    assert_eq!(dockspace.focused_pane(), None);
    assert_eq!(dockspace.focused_pane_on(SURFACE), None);

    for item in [ItemId::new(1), ItemId::new(2)] {
        let target = panes.focus_target(item).unwrap();
        context.memory_mut(|memory| memory.request_focus(target));
        for _ in 0..3 {
            run(&mut dockspace, &mut panes);
        }
        assert_eq!(dockspace.focused_pane(), Some(item));
        assert_eq!(dockspace.focused_pane_on(SURFACE), Some(item));
        assert_eq!(dockspace.focused_pane_on(SurfaceId::new(99)), None);
    }

    context.memory_mut(|memory| memory.request_focus(egui::Id::unique("outside-toolbar-input")));
    for _ in 0..3 {
        run(&mut dockspace, &mut panes);
    }
    assert_eq!(dockspace.focused_pane(), None);
    assert_eq!(dockspace.focused_pane_on(SURFACE), None);
}

#[test]
fn empty_central_ui_renders_placeholder_handles_clicks_clears_docking_and_reappears_when_hidden() {
    struct PlaceholderPanes {
        empty_calls: Vec<RootId>,
        button_rect: Option<egui::Rect>,
        clicked: usize,
        sidebar_tab_label: &'static str,
    }

    impl PaneView for PlaceholderPanes {
        fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
            match item.get() {
                1 => Some(self.sidebar_tab_label.into()),
                2 => Some("Untitled".into()),
                _ => None,
            }
        }

        fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> PaneResponse {
            PaneResponse::from(&ui.label(format!("Pane {}", item.get())))
        }

        fn empty_central_ui(&mut self, root: RootId, ui: &mut egui::Ui) -> PaneResponse {
            self.empty_calls.push(root);
            let label = ui.label("No open documents");
            let button = ui.button("New Document");
            self.button_rect = Some(button.rect);
            if button.clicked() {
                self.clicked += 1;
            }
            PaneResponse::default()
                .with_content(&label)
                .with_content(&button)
        }
    }

    let root = RootId::new(1);
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(
            root,
            DockspaceNode::split(
                dockspace::model::DockspaceAxis::Horizontal,
                [
                    (DockspaceNode::tabs([ItemId::new(1)]), 0.3),
                    (DockspaceNode::central_tabs([]), 0.7),
                ],
            )
            .unwrap(),
        ),
    )])
    .unwrap();
    let context = egui::Context::default();
    context.enable_accesskit();
    let mut dockspace = Dockspace::builder("empty-central-placeholder", layout)
        .build()
        .unwrap();
    let mut panes = PlaceholderPanes {
        empty_calls: Vec::new(),
        button_rect: None,
        clicked: 0,
        sidebar_tab_label: "Outline",
    };
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720.0, 420.0));
    let run = |dockspace: &mut Dockspace, panes: &mut PlaceholderPanes, events: Vec<Event>| {
        let (output, _response) = dockspace
            .run_single_surface(
                &context,
                egui::RawInput {
                    screen_rect: Some(screen),
                    focused: true,
                    events,
                    ..Default::default()
                },
                SURFACE,
                panes,
            )
            .expect("surface updates");
        let (mut full_output, receipt) = output.into_parts();
        receipt.report(SurfacePresentationResult::Presented);
        full_output.textures_delta.clear();
        full_output
    };

    let mut output = run(&mut dockspace, &mut panes, Vec::new());
    for _ in 0..3 {
        output = run(&mut dockspace, &mut panes, Vec::new());
    }
    assert!(
        !panes.empty_calls.is_empty() && panes.empty_calls.iter().all(|called| *called == root),
        "empty_central_ui must be invoked with the empty central root"
    );
    assert!(
        texts(&output)
            .iter()
            .any(|(_, text)| text.galley.job.text == "No open documents"),
        "placeholder text must be painted inside the empty central container"
    );

    // Clicking the button inside empty_central_ui works normally.
    let button_center = panes
        .button_rect
        .expect("placeholder button painted")
        .center();
    run(
        &mut dockspace,
        &mut panes,
        vec![
            Event::PointerMoved(button_center),
            Event::PointerButton {
                pos: button_center,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    run(
        &mut dockspace,
        &mut panes,
        vec![Event::PointerButton {
            pos: button_center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(panes.clicked, 1, "placeholder button must receive clicks");

    // Dragging a tab from the sidebar over the declared placeholder button still shows
    // the empty central center drop guide and docks into the central area.
    let outline_pos = texts(&output)
        .into_iter()
        .find(|(_, text)| text.galley.job.text == "Outline")
        .expect("Outline tab painted")
        .1
        .visual_bounding_rect()
        .center();
    run(
        &mut dockspace,
        &mut panes,
        vec![
            Event::PointerMoved(outline_pos),
            Event::PointerButton {
                pos: outline_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ],
    );
    run(
        &mut dockspace,
        &mut panes,
        vec![Event::PointerMoved(outline_pos + vec2(12.0, 8.0))],
    );
    let hover_output = run(
        &mut dockspace,
        &mut panes,
        vec![Event::PointerMoved(button_center)],
    );
    let center_guide = nodes(&hover_output)
        .into_iter()
        .find(|(_, node)| node.label() == Some("Dockspace center drop guide"))
        .and_then(|(_, node)| node.bounds())
        .map(|b| egui::pos2(((b.x0 + b.x1) * 0.5) as f32, ((b.y0 + b.y1) * 0.5) as f32))
        .expect("hovering over declared placeholder content must reveal the center drop guide");
    run(
        &mut dockspace,
        &mut panes,
        vec![Event::PointerMoved(center_guide)],
    );
    run(
        &mut dockspace,
        &mut panes,
        vec![Event::PointerButton {
            pos: center_guide,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    panes.empty_calls.clear();
    for _ in 0..3 {
        run(&mut dockspace, &mut panes, Vec::new());
    }
    assert!(
        panes.empty_calls.is_empty(),
        "empty_central_ui must stop running once the central area holds a visible tab"
    );

    // Closing the only central item leaves the empty central container and brings
    // empty_central_ui back.
    let close = dockspace
        .request_close_item(ItemId::new(1))
        .expect("close request submits");
    let crate::DockspaceCloseRequestStatus::Requested(request) = close.status() else {
        panic!("expected a pending close plan, got {:?}", close.status());
    };
    let plan = request.plan();
    let decision = &plan.items()[0];
    let _ = dockspace
        .resolve_close(
            plan.request(),
            decision.token(),
            dockspace::close::CloseDecision::Allow,
        )
        .expect("allowing the central close succeeds");
    for _ in 0..3 {
        run(&mut dockspace, &mut panes, Vec::new());
    }
    assert!(
        !panes.empty_calls.is_empty(),
        "empty_central_ui must reappear once the central area is empty again"
    );
}
