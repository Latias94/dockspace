//! Regressions for passive visual output over real tab strips.

use std::time::Duration;

use super::*;

fn painted_title<'a>(output: &'a FullOutput, title: &str) -> (Pos2, &'a egui::Galley) {
    let (clip, shape) = texts(output)
        .into_iter()
        .find(|(_, shape)| shape.galley.job.text == title)
        .expect("the tab title must be painted");
    (
        clip.intersect(shape.visual_bounding_rect()).center(),
        &shape.galley,
    )
}

#[test]
fn ordinary_short_tab_hover_neither_schedules_nor_shows_a_tooltip() {
    let mut harness = Harness::new(vec!["Editor".into()], ItemId::new(1), DockStyle::default());
    harness.context.global_style_mut(|style| {
        style.interaction.tooltip_delay = 1.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    for _ in 0..3 {
        harness.run(720.0, Vec::new());
    }
    let output = harness.run(720.0, Vec::new());
    let (point, title) = painted_title(&output, "Editor");
    assert!(!title.elided);
    harness.run(720.0, vec![Event::PointerMoved(point)]);

    let mut pending_repaint = Duration::MAX;
    for step in 0..14 {
        let output = harness.run(720.0, Vec::new());
        if (3..8).contains(&step) {
            // Sample after the pointer update has settled and before tooltip dwell expires.
            pending_repaint =
                pending_repaint.min(output.viewport_output[&egui::ViewportId::ROOT].repaint_delay);
        }
    }
    let tooltip_age = egui::Tooltip::seconds_since_last_tooltip(&harness.context);
    assert!(
        pending_repaint == Duration::MAX && tooltip_age.is_infinite(),
        "hover scheduled a repaint in {pending_repaint:?}, last tooltip age {tooltip_age}s"
    );
}

#[test]
fn wrapped_panes_paint_custom_short_and_builtin_truncated_tooltips() {
    use crate::TabKey;

    const SHORT: &str = "Editor";
    const LONG: &str = "Build output with a title much longer than the visible tab";
    const CUSTOM: &str = "Custom editor tooltip";
    const EDITOR: ItemId = ItemId::new(1);
    const BUILD: ItemId = ItemId::new(2);

    struct TooltipPanes;

    impl PaneView for TooltipPanes {
        fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
            Some(if item == EDITOR { SHORT } else { LONG }.into())
        }

        fn ui(&mut self, _item: ItemId, _ui: &mut Ui) -> PaneResponse {
            PaneResponse::default()
        }

        fn has_tab_tooltip(&self, key: TabKey) -> bool {
            key.item() == Some(EDITOR)
        }

        fn tab_tooltip_ui(&self, key: TabKey, ui: &mut Ui) -> bool {
            assert_eq!(key.item(), Some(EDITOR));
            ui.label(CUSTOM);
            true
        }
    }

    for (title, elided, tooltip) in [(SHORT, false, CUSTOM), (LONG, true, LONG)] {
        let context = Context::default();
        let layout = DockspaceLayout::single(DockspaceNode::tabs([EDITOR, BUILD])).unwrap();
        let mut dockspace = Dockspace::builder("tab-tooltip-regression", layout)
            .style(DockStyle {
                tab_max_width: 120.0,
                ..DockStyle::default()
            })
            .build()
            .unwrap();
        let mut provider = TooltipPanes;
        let borrowed: &mut dyn PaneView = &mut provider;
        let mut panes: Box<dyn PaneView + '_> = Box::new(borrowed);
        let mut paint = |events| {
            let raw = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(720.0, 480.0))),
                time: Some(context.input(|input| input.time) + 0.1),
                events,
                ..RawInput::default()
            };
            let (output, _) = dockspace
                .run_single_surface(&context, raw, SURFACE, &mut panes)
                .unwrap();
            let (mut output, receipt) = output.into_parts();
            receipt.report(SurfacePresentationResult::Presented);
            output.textures_delta.clear();
            output
        };
        for _ in 0..3 {
            paint(Vec::new());
        }
        let output = paint(Vec::new());
        let (point, galley) = painted_title(&output, title);
        assert_eq!(galley.elided, elided, "{title}");
        paint(vec![Event::PointerMoved(point)]);
        let mut shown = false;
        for _ in 0..10 {
            let output = paint(Vec::new());
            shown |= texts(&output)
                .into_iter()
                .any(|(_, shape)| shape.galley.job.text == tooltip && !shape.galley.elided);
        }
        assert!(shown, "hovering {title:?} must paint {tooltip:?}");
        assert!(egui::Tooltip::seconds_since_last_tooltip(&context).is_finite());
    }
}

#[cfg(feature = "motion")]
#[track_caller]
fn focus_underline(output: &FullOutput, color: egui::Color32) -> (Rect, Rect) {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(shape) if shape.fill == color => {
                let visible = shape.rect.intersect(clipped.clip_rect);
                visible
                    .is_positive()
                    .then_some((visible, clipped.clip_rect))
            }
            _ => None,
        })
        .expect("the focused pane must have a visible underline")
}

#[cfg(feature = "motion")]
fn pointer_focus_motion() -> crate::motion::MotionSettings {
    use crate::motion::{Curve, MotionSettings, Transition};

    MotionSettings {
        layout: Transition::Instant,
        drop_preview: Transition::Instant,
        pointer_focus: Transition::Tween {
            duration: Duration::from_secs(1),
            curve: Curve::Linear,
        },
        ..MotionSettings::default()
    }
}

#[cfg(feature = "motion")]
fn pointer_click(harness: &mut Harness, width: f32, point: Pos2) {
    harness.run(width, vec![Event::PointerMoved(point)]);
    for pressed in [true, false] {
        harness.run(
            width,
            vec![Event::PointerButton {
                pos: point,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }],
        );
    }
}

#[cfg(feature = "motion")]
#[test]
fn pointer_focus_underline_travels_beyond_the_target_tab_inside_the_scroll_arrows() {
    const WIDTH: f32 = 470.0;
    let color = egui::Color32::from_rgb(17, 201, 137);
    let tab_fill = egui::Color32::from_rgb(26, 42, 72);
    let mut style = DockStyle {
        tab_min_width: 120.0,
        tab_max_width: 120.0,
        ..DockStyle::default()
    };
    style.visuals.pane_focus_stroke = Some(egui::Stroke::new(2.0, color));
    style.visuals.tab_fill = Some(tab_fill);
    style.visuals.tab_hover_fill = Some(tab_fill);
    let item = ItemId::new(2);
    let mut harness = Harness::new(
        (1..=6).map(|index| format!("Document {index}")).collect(),
        item,
        style,
    );
    harness
        .dockspace
        .set_motion_settings(pointer_focus_motion());
    for _ in 0..3 {
        harness.run(WIDTH, Vec::new());
    }
    let editor = harness.panes.focus_target(item).unwrap();
    let point = harness.context.read_response(editor).unwrap().rect.center();
    pointer_click(&mut harness, WIDTH, point);
    for _ in 0..3 {
        harness.run(WIDTH, Vec::new());
    }
    assert_eq!(harness.dockspace.focused_pane(), Some(item));
    let settled = harness.run(WIDTH, Vec::new());
    let (origin, _) = focus_underline(&settled, color);
    let origin_tab = harness.panes.focused_tab_rect.unwrap();
    assert!(origin.left() > origin_tab.left() && origin.right() < origin_tab.right());

    harness.run(WIDTH, vec![Event::PointerMoved(origin_tab.center())]);
    let scrolled = harness.run(
        WIDTH,
        vec![
            (egui::TouchPhase::Start, egui::Vec2::ZERO),
            (egui::TouchPhase::Move, vec2(-100.0, 0.0)),
        ]
        .into_iter()
        .map(|(phase, delta)| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta,
            phase,
            modifiers: egui::Modifiers::NONE,
            source: egui::MouseWheelSource::Trackpad,
        })
        .collect(),
    );
    let output = if harness.panes.focused_tab_rect == Some(origin_tab) {
        harness.run(WIDTH, Vec::new())
    } else {
        scrolled
    };
    let target_tab = harness.panes.focused_tab_rect.unwrap();
    assert!(target_tab.right() < origin.right() - 32.0, "{target_tab:?}");
    let (moving, clip) = focus_underline(&output, color);
    assert!(
        moving.right() > target_tab.right(),
        "the travelling underline must remain visible beyond the target tab: {moving:?} / {target_tab:?}"
    );
    let arrow_bounds = |label| {
        nodes(&output)
            .iter()
            .find_map(|(_, node)| {
                (node.label() == Some(label))
                    .then(|| node.bounds())
                    .flatten()
            })
            .expect("the overflowing strip reserves both scroll arrows")
    };
    assert!(f64::from(clip.left()) >= arrow_bounds("Scroll tabs backward").x1);
    assert!(f64::from(clip.right()) <= arrow_bounds("Scroll tabs forward").x0);

    let probe = egui::pos2(
        target_tab
            .right()
            .max(moving.left())
            .midpoint(moving.right()),
        moving.center().y,
    );
    let fills: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Rect(shape)
                if [tab_fill, color].contains(&shape.fill)
                    && shape.rect.intersect(clipped.clip_rect).contains(probe) =>
            {
                Some(shape.fill)
            }
            _ => None,
        })
        .collect();
    assert_eq!(fills, [tab_fill, color], "paint over the neighboring tab");

    for _ in 0..12 {
        harness.run(WIDTH, Vec::new());
    }
    let settled = harness.run(WIDTH, Vec::new());
    let (destination, _) = focus_underline(&settled, color);
    let destination_tab = harness.panes.focused_tab_rect.unwrap();
    assert!(destination.left() > destination_tab.left());
    assert!(destination.right() < destination_tab.right());
    assert_eq!(destination.size(), origin.size());
}

#[cfg(feature = "motion")]
#[test]
fn pointer_focus_underline_travels_within_a_group_and_snaps_between_groups() {
    const WIDTH: f32 = 900.0;
    const FIRST: ItemId = ItemId::new(1);
    const SECOND: ItemId = ItemId::new(2);
    const THIRD: ItemId = ItemId::new(3);
    let color = egui::Color32::from_rgb(31, 193, 153);
    let mut style = DockStyle::default();
    style.visuals.pane_focus_stroke = Some(egui::Stroke::new(2.0, color));
    let mut harness = Harness::new(
        ["Editor", "Console", "Inspector"].map(str::to_owned).into(),
        FIRST,
        style.clone(),
    );
    let layout = DockspaceLayout::single(
        DockspaceNode::equal_split(
            crate::DockspaceAxis::Horizontal,
            [
                DockspaceNode::tabs([FIRST, SECOND]),
                DockspaceNode::tabs([THIRD]),
            ],
        )
        .unwrap(),
    )
    .unwrap();
    harness.dockspace = Dockspace::builder("pointer-focus-groups", layout)
        .style(style)
        .motion_settings(pointer_focus_motion())
        .build()
        .unwrap();
    for _ in 0..3 {
        harness.run(WIDTH, Vec::new());
    }

    let content_point = |harness: &Harness, item| {
        let target = harness.panes.focus_target(item).unwrap();
        harness.context.read_response(target).unwrap().rect.center()
    };
    let after_focus = |harness: &mut Harness, item| {
        (0..6)
            .find_map(|_| {
                let output = harness.run(WIDTH, Vec::new());
                harness.panes.focused_tabs.contains(&item).then_some(output)
            })
            .expect("the clicked pane must acquire observed focus")
    };
    let editor = content_point(&harness, FIRST);
    pointer_click(&mut harness, WIDTH, editor);
    let output = after_focus(&mut harness, FIRST);
    let console = painted_title(&output, "Console").0;

    pointer_click(&mut harness, WIDTH, console);
    let output = after_focus(&mut harness, SECOND);
    let (moving, _) = focus_underline(&output, color);
    let destination = harness.panes.focused_tab_rect.unwrap();
    assert!(
        moving.left() < destination.left(),
        "same-strip pointer focus should travel from the previous tab: {moving:?} / {destination:?}"
    );

    let inspector = content_point(&harness, THIRD);
    pointer_click(&mut harness, WIDTH, inspector);
    let output = after_focus(&mut harness, THIRD);
    let (snapped, _) = focus_underline(&output, color);
    assert!(
        harness
            .panes
            .focused_tab_rect
            .unwrap()
            .contains_rect(snapped)
    );
}
