use super::*;
use dockspace::{
    Axis, DefaultMetrics, DockLayout, DockNode, DockPolicy, DockRoot, DockSide, DockSurface,
    Dockspace, EdgeDockMode, EdgeDockSpec, FloatingId, FloatingSpec, LayoutDirection, MAIN_ROOT,
    MAIN_SURFACE, RootId,
};
use dockspace_chrome::a11y::{
    A11yActionOwner, A11yIdentity, A11yLabelHint, A11yRole, A11yTree, StripControlKind,
};
use dockspace_chrome::theme::{PaletteSeeds, SemanticThemeTokens};

fn pinned_member(id: u64, selected: bool, pinned: bool) -> TabMemberInfo {
    let item = ItemId::try_from(id).unwrap();
    TabMemberInfo {
        key: TabKey::Item(item),
        item: Some(item),
        visible: true,
        selected,
        pinned,
        layout_title: None,
    }
}

#[test]
fn color_hex_hsla_and_contrast_helpers_satisfy_contracts() {
    assert_eq!(parse_css_hex("#abc"), Ok(Srgba8::rgb(0xaa, 0xbb, 0xcc)));
    assert_eq!(
        parse_css_hex("#AbCd"),
        Ok(Srgba8::rgba(0xaa, 0xbb, 0xcc, 0xdd))
    );
    assert_eq!(parse_css_hex("#123456"), Ok(Srgba8::rgb(0x12, 0x34, 0x56)));
    assert_eq!(
        parse_css_hex("#12345678"),
        Ok(Srgba8::rgba(0x12, 0x34, 0x56, 0x78))
    );

    assert_eq!(parse_css_hex("123456"), Err(HexColorError::MissingHash));
    assert_eq!(parse_css_hex(" #123456"), Err(HexColorError::MissingHash));
    assert_eq!(parse_css_hex("#12"), Err(HexColorError::InvalidLength));
    assert_eq!(parse_css_hex("#12345"), Err(HexColorError::InvalidLength));
    assert_eq!(parse_css_hex("#1234567"), Err(HexColorError::InvalidLength));
    assert_eq!(
        parse_css_hex("#123456789"),
        Err(HexColorError::InvalidLength)
    );
    assert_eq!(parse_css_hex("#ggg"), Err(HexColorError::InvalidDigit));
    assert_eq!(parse_css_hex("#12345z"), Err(HexColorError::InvalidDigit));
    assert_eq!(parse_css_hex("#123 "), Err(HexColorError::InvalidDigit));
    assert_ne!(HexColorError::MissingHash.to_string(), "");

    let opaque = Srgba8::rgb(0x0a, 0xbc, 0xff);
    assert_eq!(format_css_hex(opaque), "#0abcff");
    assert_eq!(format_css_hex_rgba(opaque), "#0abcffff");
    assert_eq!(parse_css_hex(&format_css_hex(opaque)), Ok(opaque));

    let translucent = opaque.with_alpha(0x80);
    assert_eq!(format_css_hex(translucent), "#0abcff80");
    assert_eq!(format_css_hex_rgba(translucent), "#0abcff80");
    assert_eq!(parse_css_hex(&format_css_hex(translucent)), Ok(translucent));
    assert_eq!(translucent.to_array(), [0x0a, 0xbc, 0xff, 0x80]);
    assert_eq!(translucent.rgb_array(), [0x0a, 0xbc, 0xff]);

    // Roundtrip sRGBA8 -> HSLA -> sRGBA8 across primaries, grays, and palette seeds.
    let samples = [
        Srgba8::BLACK,
        Srgba8::WHITE,
        Srgba8::TRANSPARENT,
        Srgba8::rgb(255, 0, 0),
        Srgba8::rgb(0, 255, 0),
        Srgba8::rgb(0, 0, 255),
        Srgba8::rgb(255, 255, 0),
        Srgba8::rgb(0, 255, 255),
        Srgba8::rgb(255, 0, 255),
        Srgba8::rgb(128, 128, 128),
        Srgba8::rgba(0x18, 0x27, 0x41, 0xcc),
        Srgba8::rgba(0xf2, 0xbe, 0x73, 0x33),
        Srgba8::rgba(0x80, 0xc6, 0xff, 0xff),
    ];
    for sample in samples {
        let hsla = srgba8_to_hsla(sample);
        assert!(
            hsla.iter()
                .all(|c| c.is_finite() && (0.0..=1.0).contains(c))
        );
        assert_eq!(hsla_to_srgba8(hsla), sample);
    }
    // Hue wraparound and non-finite sanitization.
    assert_eq!(
        hsla_to_srgba8([-0.25, 1.0, 0.5, 1.0]),
        hsla_to_srgba8([0.75, 1.0, 0.5, 1.0])
    );
    assert_eq!(
        hsla_to_srgba8([f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::NAN]),
        Srgba8::TRANSPARENT
    );

    // Luma and contrast helpers.
    assert!(is_dark_srgb(0, 0, 0));
    assert!(!is_dark_srgb(255, 255, 255));
    assert!(is_dark_srgb(127, 127, 127)); // 127_000 < 128_000
    assert!(!is_dark_srgb(128, 128, 128)); // 128_000 >= 128_000
    assert!(is_dark_hsla(0.49));
    assert!(!is_dark_hsla(0.5));
    assert!(!is_dark_hsla(f32::NAN));

    assert!(prefer_dark_ink_over(Srgba8::WHITE, [0, 0, 0]));
    assert!(!prefer_dark_ink_over(Srgba8::BLACK, [255, 255, 255]));
    let faint_white = Srgba8::rgba(255, 255, 255, 32);
    assert_eq!(
        faint_white.blend_over([0, 0, 0]),
        composite_srgb_over(faint_white.to_array(), [0, 0, 0])
    );
    assert!(!prefer_dark_ink_over(faint_white, [0, 0, 0]));
    assert!(prefer_dark_ink_over(
        Srgba8::rgba(0, 0, 0, 32),
        [255, 255, 255]
    ));
}

#[test]
fn theme_enums_sanitizers_and_palette_tokens_work_deterministically() {
    assert_eq!(TabIndicatorPlacement::default(), TabIndicatorPlacement::Top);
    assert_eq!(TabIndicatorScope::default(), TabIndicatorScope::TabBar);
    assert_eq!(TabShape::default(), TabShape::Flat);

    assert_eq!(sanitize_bounded_f32(5.0, 2.0, 0.0, 10.0), 5.0);
    assert_eq!(sanitize_bounded_f32(-3.0, 2.0, 0.0, 10.0), 0.0);
    assert_eq!(sanitize_bounded_f32(25.0, 2.0, 0.0, 10.0), 10.0);
    assert_eq!(sanitize_bounded_f32(f32::NAN, 2.0, 0.0, 10.0), 2.0);
    assert_eq!(sanitize_bounded_f32(f32::INFINITY, 2.0, 0.0, 10.0), 2.0);
    assert_eq!(sanitize_bounded_f32(5.0, 2.0, 10.0, 0.0), 5.0);

    assert_eq!(sanitize_bounded_f64(12.0, 4.0, 1.0, 10.0), 10.0);
    assert_eq!(sanitize_bounded_f64(f64::NAN, 4.0, 1.0, 10.0), 4.0);
    assert_eq!(sanitize_non_negative_or_default_f32(-1.0, 30.0, 96.0), 30.0);
    assert_eq!(sanitize_non_negative_or_default_f32(0.0, 30.0, 96.0), 0.0);
    assert_eq!(
        sanitize_non_negative_or_default_f32(120.0, 30.0, 96.0),
        96.0
    );
    assert_eq!(
        sanitize_non_negative_or_default_f32(f32::NAN, 30.0, 96.0),
        30.0
    );
    // Out-of-range finite fallback and non-finite fallback clamp safely into bounds.
    assert_eq!(sanitize_bounded_f32(f32::NAN, 50.0, 1.0, 10.0), 10.0);
    assert_eq!(sanitize_bounded_f32(f32::INFINITY, -5.0, 1.0, 10.0), 1.0);
    assert_eq!(sanitize_bounded_f32(f32::NAN, f32::NAN, 2.0, 10.0), 2.0);
    assert_eq!(sanitize_bounded_f64(f64::NAN, 50.0, 1.0, 10.0), 10.0);
    assert_eq!(
        sanitize_bounded_f64(f64::NEG_INFINITY, f64::INFINITY, 3.0, 10.0),
        3.0
    );
    assert_eq!(
        sanitize_non_negative_or_default_f32(f32::NAN, 200.0, 96.0),
        96.0
    );
    assert_eq!(sanitize_non_negative_or_default_f32(-1.0, -5.0, 96.0), 0.0);
    assert_eq!(
        sanitize_non_negative_or_default_f32(f32::NAN, f32::NAN, 96.0),
        0.0
    );

    let defaults = TabStripConfig::default();
    let dirty = TabStripConfig {
        min_tab_width: -10.0,
        max_tab_width: 40.0,
        pinned_min_tab_width: Some(80.0),
        pinned_max_tab_width: Some(30.0),
        tab_horizontal_padding: f64::NAN,
        close_button_extent: 999.0,
        reserve_close_slot: false,
        overflow_button_extent: -5.0,
        spacing: f64::INFINITY,
        action_spacing: 12.0,
        leading_slot_spacing: 500.0,
        status_slot_spacing: 3.0,
    };
    let clean = dirty.sanitized(defaults, 4096.0, 256.0, 1.0);
    assert_eq!(clean.min_tab_width, 1.0);
    assert_eq!(clean.max_tab_width, 40.0);
    assert_eq!(clean.pinned_min_tab_width, Some(80.0));
    assert_eq!(clean.pinned_max_tab_width, Some(80.0));
    assert_eq!(
        clean.tab_horizontal_padding,
        defaults.tab_horizontal_padding
    );
    assert_eq!(clean.close_button_extent, 256.0);
    assert_eq!(clean.overflow_button_extent, 0.0);
    assert_eq!(clean.spacing, defaults.spacing);
    assert_eq!(clean.action_spacing, 12.0);
    assert_eq!(clean.leading_slot_spacing, 256.0);
    assert_eq!(clean.status_slot_spacing, 3.0);

    let inverted_min = TabStripConfig {
        min_tab_width: 200.0,
        max_tab_width: 100.0,
        pinned_min_tab_width: Some(f64::NAN),
        pinned_max_tab_width: Some(f64::INFINITY),
        ..defaults
    }
    .sanitized(defaults, 4096.0, 256.0, 0.0);
    assert_eq!(inverted_min.min_tab_width, 200.0);
    assert_eq!(inverted_min.max_tab_width, 200.0);
    assert_eq!(inverted_min.pinned_min_tab_width, Some(200.0));
    assert_eq!(inverted_min.pinned_max_tab_width, Some(200.0));

    // All 7 spacing/extent fields stay clamped inside [0.0, max_spacing] even when inputs are
    // non-finite and defaults exceed max_spacing or are non-finite.
    let huge_defaults = TabStripConfig {
        tab_horizontal_padding: 80.0,
        close_button_extent: 80.0,
        overflow_button_extent: 80.0,
        spacing: f64::NAN,
        action_spacing: -10.0,
        leading_slot_spacing: f64::INFINITY,
        status_slot_spacing: 50.0,
        ..defaults
    };
    let non_finite_spacings = TabStripConfig {
        tab_horizontal_padding: f64::NAN,
        close_button_extent: f64::INFINITY,
        overflow_button_extent: f64::NEG_INFINITY,
        spacing: f64::NAN,
        action_spacing: f64::NAN,
        leading_slot_spacing: f64::INFINITY,
        status_slot_spacing: f64::NEG_INFINITY,
        ..defaults
    }
    .sanitized(huge_defaults, 4096.0, 10.0, 1.0);
    assert_eq!(non_finite_spacings.tab_horizontal_padding, 10.0);
    assert_eq!(non_finite_spacings.close_button_extent, 10.0);
    assert_eq!(non_finite_spacings.overflow_button_extent, 10.0);
    assert_eq!(non_finite_spacings.spacing, 0.0);
    assert_eq!(non_finite_spacings.action_spacing, 0.0);
    assert_eq!(non_finite_spacings.leading_slot_spacing, 0.0);
    assert_eq!(non_finite_spacings.status_slot_spacing, 10.0);

    let dark = PaletteSeeds::dark();
    let light = PaletteSeeds::light();
    assert!(dark.is_dark());
    assert!(!light.is_dark());
    let dark_tokens = dark.derive_tokens();
    let light_tokens = light.derive_tokens();
    assert!(dark_tokens.is_dark());
    assert!(!light_tokens.is_dark());
    assert_eq!(dark_tokens, SemanticThemeTokens::dark());
    assert_eq!(light_tokens, SemanticThemeTokens::light());
    assert_eq!(dark_tokens.surfaces.pane, dark.surface);
    assert_eq!(light_tokens.tabs.active_bg, light.selected);
    assert!(dark_tokens.overlays.drop_preview_fill.a < 255);
}

#[cfg(feature = "serde")]
#[test]
fn color_theme_and_pinned_strip_config_serde_roundtrip() {
    let tokens = SemanticThemeTokens::light();
    let encoded = serde_json::to_string(&tokens).unwrap();
    let decoded: SemanticThemeTokens = serde_json::from_str(&encoded).unwrap();
    assert_eq!(decoded, tokens);

    let mut cfg = TabStripConfig::default();
    let default_json = serde_json::to_string(&cfg).unwrap();
    assert!(!default_json.contains("pinned_min_tab_width"));
    assert!(!default_json.contains("pinned_max_tab_width"));

    let patch: TabStripConfigPatch =
        serde_json::from_str(r#"{"pinned_min_tab_width":32.0,"pinned_max_tab_width":56.0}"#)
            .unwrap();
    cfg.apply_patch(&patch);
    assert_eq!(cfg.pinned_min_tab_width, Some(32.0));
    assert_eq!(cfg.pinned_max_tab_width, Some(56.0));
    let roundtrip: TabStripConfig =
        serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
    assert_eq!(roundtrip, cfg);

    let enums = (
        TabIndicatorPlacement::Bottom,
        TabIndicatorScope::ActiveTab,
        TabShape::Pill,
    );
    let roundtrip_enums: (TabIndicatorPlacement, TabIndicatorScope, TabShape) =
        serde_json::from_str(&serde_json::to_string(&enums).unwrap()).unwrap();
    assert_eq!(roundtrip_enums, enums);
}

#[test]
fn pinned_tabs_disable_close_skip_global_reserve_and_use_pinned_width_bounds() {
    let members = [
        pinned_member(1, true, true),
        pinned_member(2, false, true),
        pinned_member(3, false, false),
    ];
    let config = TabStripConfig {
        min_tab_width: 80.0,
        max_tab_width: 220.0,
        pinned_min_tab_width: Some(32.0),
        pinned_max_tab_width: Some(52.0),
        tab_horizontal_padding: 12.0,
        close_button_extent: 18.0,
        reserve_close_slot: true,
        ..TabStripConfig::default()
    };
    let header = rect(0.0, 0.0, 500.0, 28.0);
    for direction in [Ltr, Rtl] {
        let strip = TabStripRequest::new(header, &members)
            .direction(direction)
            .config(config)
            .solve(|m| {
                // Deliberately request closable=true for all tabs to prove pinned overrides it.
                let mut meas = TabMeasurement::new(24.0).with_closable(true);
                if m.key == members[1].key {
                    meas = meas.with_reserve_trailing_slot(true);
                }
                meas
            });
        assert_eq!(strip.tabs.len(), 3);

        // First pinned tab: no close button, no global reserve_close_slot -> 24 + 12 = 36 (within 32..=52).
        let p0 = &strip.tabs[0];
        assert!(p0.pinned);
        assert!(!p0.closable);
        assert_eq!(p0.close_bounds(), None);
        assert_eq!(p0.trailing_slot_bounds(), None);
        assert!((p0.full_bounds.width() - 36.0).abs() < 1e-9);
        assert_eq!(
            strip.hit_test(p0.full_bounds.center()),
            Some(TabStripHit::TabBody(p0.key))
        );

        // Second pinned tab: explicit per-tab reserve_trailing_slot=true keeps trailing space, still not closable.
        // 24 + 12 + 18 = 54, clamped to pinned_max_tab_width = 52.
        let p1 = &strip.tabs[1];
        assert!(p1.pinned);
        assert!(!p1.closable);
        assert_eq!(p1.close_bounds(), None);
        assert!(p1.trailing_slot_bounds().is_some());
        assert!((p1.full_bounds.width() - 52.0).abs() < 1e-9);
        let trailing_center = p1.trailing_slot_bounds().unwrap().center();
        assert_eq!(
            strip.hit_test(trailing_center),
            Some(TabStripHit::TabBody(p1.key))
        );

        // Third unpinned tab: normal min/max (80..=220) and closable.
        let u2 = &strip.tabs[2];
        assert!(!u2.pinned);
        assert!(u2.closable);
        assert!(u2.close_bounds().is_some());
        assert!((u2.full_bounds.width() - 80.0).abs() < 1e-9);
        assert_eq!(
            strip.hit_test(u2.close_bounds().unwrap().center()),
            Some(TabStripHit::TabClose(u2.key))
        );
    }

    // Popup rows carry `pinned` and suppress interactive close on pinned tabs.
    let plane = rect(0.0, 0.0, 400.0, 300.0);
    let popup =
        PopupMenuRequest::new(rect(10.0, 10.0, 24.0, 24.0), plane, &members).solve_with(|_| {
            PopupRowMeasurement {
                trailing_extent: 20.0,
                closable: true,
                ..Default::default()
            }
        });
    assert!(popup.rows[0].pinned && !popup.rows[0].closable);
    assert_eq!(popup.rows[0].close_bounds(), None);
    assert_eq!(
        popup.hit_test(popup.rows[0].bounds.center()),
        Some(PopupMenuHit::RowBody(members[0].key))
    );
    assert!(!popup.rows[2].pinned && popup.rows[2].closable);
    assert_eq!(
        popup.hit_test(popup.rows[2].close_bounds().unwrap().center()),
        Some(PopupMenuHit::RowClose(members[2].key))
    );

    let labels = DockLabels::default();
    assert_eq!(labels.pin_tab, "Pin Tab");
    assert_eq!(labels.unpin_tab, "Unpin Tab");
}

#[test]
fn a11y_tree_projects_regions_tabs_popups_actions_with_stable_ids_and_zero_growth() {
    let item = |i| ItemId::try_new(i).unwrap();
    let left_root = RootId::const_new::<10>();
    let right_root = RootId::const_new::<11>();
    let fl_id = FloatingId::const_new::<20>();
    let fl_root = RootId::const_new::<21>();

    let main_tabs = DockNode::tabs([item(1), item(2), item(3), item(4)]).with_pinned_count(1);
    let main_split = DockNode::split(
        Axis::Horizontal,
        [(main_tabs, 1.0), (DockNode::pane(item(5)), 1.0)],
    )
    .unwrap();
    let surface = DockSurface::new(MAIN_SURFACE, DockRoot::new(MAIN_ROOT, main_split))
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Left,
                DockRoot::new(left_root, DockNode::tabs([item(6)])),
                180.0,
            )
            .with_open(true),
        )
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Right,
                DockRoot::new(right_root, DockNode::tabs([item(7)])),
                160.0,
            )
            .with_open(false)
            .with_collapsed_strip(16.0)
            .with_mode(EdgeDockMode::Island),
        )
        .with_floating(FloatingSpec::new(
            fl_id,
            DockRoot::new(fl_root, DockNode::tabs([item(8)])).with_title("Inspector"),
            rect(500.0, 220.0, 260.0, 200.0),
        ));
    let ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::new()).unwrap();
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 960.0, 640.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();

    let main_tabs_solved = &solved.main.as_ref().unwrap().tabs[0];
    let main_tabs_node = main_tabs_solved.node;
    let header = main_tabs_solved.header_bounds.unwrap();

    // Populate ChromeSurfaceState with an overflowing strip, open popup, and floating/edge actions.
    let mut chrome = ChromeSurfaceState::default();
    let strip = TabStripRequest::new(header, &main_tabs_solved.members)
        .trailing_actions(&[HeaderActionSlot::new(HeaderActionId::PaneMenu, 24.0, 10)])
        .solve(|m| TabMeasurement::new(100.0).with_closable(!m.pinned));
    assert!(strip.overflow_menu.is_some());
    let overflow_anchor = strip.overflow_menu.unwrap();
    chrome.set_strip(MAIN_SURFACE, main_tabs_node, strip);

    let popup_menu =
        PopupMenuRequest::new(overflow_anchor, solved.bounds, &main_tabs_solved.members)
            .solve_with(|m| PopupRowMeasurement {
                trailing_extent: 18.0,
                closable: !m.pinned,
                ..Default::default()
            });
    chrome.open_popup(OverflowPopup {
        node: main_tabs_node,
        frame: popup_menu.bounds,
        menu: popup_menu,
    });
    let highlighted_key = TabKey::Item(item(2));
    chrome
        .navigation_mut()
        .unwrap()
        .highlight(Some(highlighted_key));

    let fl_action = SolvedHeaderAction {
        id: HeaderActionId::Close,
        bounds: rect(736.0, 224.0, 20.0, 20.0),
    };
    let dock_action = SolvedHeaderAction {
        id: HeaderActionId::CollapseDrawer,
        bounds: rect(150.0, 4.0, 20.0, 20.0),
    };
    chrome.register_floating_action(fl_id, fl_action);
    chrome.register_edge_dock_action(left_root, dock_action);
    assert_eq!(
        chrome.floating_actions(fl_id),
        &[(HeaderActionId::Close, fl_action.bounds)]
    );
    assert_eq!(
        chrome.edge_dock_actions(left_root),
        &[(HeaderActionId::CollapseDrawer, dock_action.bounds)]
    );

    let mut tree = A11yTree::new();
    tree.project_into(&ds, &solved, Some(&chrome));
    assert_eq!(tree.root, Some(0));
    assert_eq!(tree.get(0).unwrap().id, A11yIdentity::Surface(MAIN_SURFACE));
    assert_eq!(tree.get(0).unwrap().role, A11yRole::Surface);

    // Every child's parent pointer must match its parent.
    for (parent_idx, _) in tree.nodes.iter().enumerate() {
        for child_idx in tree.children(parent_idx) {
            assert_eq!(tree.nodes[child_idx].parent, Some(parent_idx));
        }
    }

    // Verify TabList, pinned Tab (no close button), TabPanel <-> selected Tab links.
    let tablist_idx = tree.find(A11yIdentity::TabList(main_tabs_node)).unwrap();
    let tabpanel_idx = tree.find(A11yIdentity::TabPanel(main_tabs_node)).unwrap();
    let pinned_tab_idx = tree
        .find(A11yIdentity::Tab(main_tabs_node, TabKey::Item(item(1))))
        .unwrap();
    assert!(tree.nodes[pinned_tab_idx].state.pinned);
    assert!(tree.nodes[pinned_tab_idx].state.selected);
    assert_eq!(tree.nodes[pinned_tab_idx].position, Some((1, 4)));
    assert_eq!(tree.nodes[pinned_tab_idx].controls, Some(tabpanel_idx));
    assert_eq!(tree.nodes[tabpanel_idx].labelled_by, Some(pinned_tab_idx));
    assert_eq!(
        tree.nodes[tablist_idx].active_descendant,
        Some(pinned_tab_idx)
    );
    assert_eq!(
        tree.find(A11yIdentity::TabCloseButton(
            main_tabs_node,
            TabKey::Item(item(1))
        )),
        None
    );

    // Unpinned visible tab has a close button child.
    let unpinned_tab_idx = tree
        .find(A11yIdentity::Tab(main_tabs_node, TabKey::Item(item(2))))
        .unwrap();
    assert!(!tree.nodes[unpinned_tab_idx].state.pinned);
    let close_idx = tree
        .find(A11yIdentity::TabCloseButton(
            main_tabs_node,
            TabKey::Item(item(2)),
        ))
        .unwrap();
    assert_eq!(tree.nodes[close_idx].parent, Some(unpinned_tab_idx));

    // Bare pane and splitter in main region.
    let bare_pane_idx = tree.find(A11yIdentity::Pane(item(5))).unwrap();
    assert_eq!(tree.nodes[bare_pane_idx].role, A11yRole::Pane);
    let splitter = &solved.main.as_ref().unwrap().splitters[0];
    let splitter_idx = tree.find(A11yIdentity::Splitter(splitter.id)).unwrap();
    assert_eq!(tree.nodes[splitter_idx].orientation, Some(Axis::Horizontal));
    assert_eq!(tree.nodes[splitter_idx].state.disabled, !splitter.operable);

    // Edge docks: open left dock with action + handle, collapsed right dock with strip.
    assert!(
        tree.find(A11yIdentity::HeaderAction(
            A11yActionOwner::EdgeDock(DockSide::Left),
            HeaderActionId::CollapseDrawer
        ))
        .is_some()
    );
    assert!(
        tree.find(A11yIdentity::EdgeDockHandle(DockSide::Left))
            .is_some()
    );
    let collapsed_idx = tree
        .find(A11yIdentity::EdgeDockCollapsedStrip(DockSide::Right))
        .unwrap();
    assert_eq!(tree.nodes[collapsed_idx].state.expanded, Some(false));

    // Floating title bar + registered close action.
    let title_idx = tree.find(A11yIdentity::FloatingTitleBar(fl_id)).unwrap();
    let fl_action_idx = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::Floating(fl_id),
            HeaderActionId::Close,
        ))
        .unwrap();
    assert_eq!(tree.nodes[fl_action_idx].parent, Some(title_idx));

    // Overflow trigger controls PopupMenu; PopupMenu tracks active_descendant -> highlighted row.
    let trigger_idx = tree
        .find(A11yIdentity::StripControl(
            main_tabs_node,
            StripControlKind::OverflowMenu,
        ))
        .unwrap();
    let popup_idx = tree.find(A11yIdentity::PopupMenu(main_tabs_node)).unwrap();
    let highlighted_idx = tree
        .find(A11yIdentity::PopupRow(main_tabs_node, highlighted_key))
        .unwrap();
    assert_eq!(tree.nodes[trigger_idx].controls, Some(popup_idx));
    assert_eq!(tree.nodes[trigger_idx].state.expanded, Some(true));
    assert_eq!(tree.nodes[popup_idx].labelled_by, Some(trigger_idx));
    assert_eq!(
        tree.nodes[popup_idx].active_descendant,
        Some(highlighted_idx)
    );
    assert_eq!(
        tree.nodes[popup_idx].label_hint,
        A11yLabelHint::TabListPopup(main_tabs_node)
    );
    assert!(
        tree.find(A11yIdentity::PopupRowClose(main_tabs_node, highlighted_key))
            .is_some()
    );
    assert!(
        tree.find(A11yIdentity::PopupRowClose(
            main_tabs_node,
            TabKey::Item(item(1))
        ))
        .is_none()
    );

    // Every projected node has a distinct deterministic stable_u64 ID.
    let ids: std::collections::BTreeSet<u64> =
        tree.nodes.iter().map(|node| node.id.stable_u64()).collect();
    assert_eq!(ids.len(), tree.len());
    for node in &tree.nodes {
        assert_eq!(node.id.stable_u64(), node.id.stable_u64());
    }

    // Zero capacity growth across repeated steady-state projections.
    let cap_before = tree.nodes.capacity();
    let snapshot = tree.clone();
    for _ in 0..32 {
        tree.project_into(&ds, &solved, Some(&chrome));
        assert_eq!(tree.nodes.capacity(), cap_before);
    }
    assert_eq!(tree, snapshot);

    // Fallback without ChromeSurfaceState still projects regions, tabs, and panes cleanly.
    tree.project_into(&ds, &solved, None);
    assert!(
        tree.find(A11yIdentity::Tab(main_tabs_node, TabKey::Item(item(4))))
            .is_some()
    );
    assert!(tree.find(A11yIdentity::PopupMenu(main_tabs_node)).is_none());

    // Action clearing removes registrations after clear_actions.
    chrome.clear_actions();
    assert_eq!(chrome.floating_actions(fl_id), []);
    assert_eq!(chrome.edge_dock_actions(left_root), []);
}

#[test]
fn a11y_tablist_children_compute_per_element_occlusion_and_edge_dock_handle_respects_resizing() {
    let item = |i| ItemId::try_new(i).unwrap();
    let left_root = RootId::const_new::<30>();
    let right_root = RootId::const_new::<31>();
    let fl_id = FloatingId::const_new::<40>();
    let fl_root = RootId::const_new::<41>();

    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1), item(2), item(3)])),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(left_root, DockNode::tabs([item(4)])),
            160.0,
        )
        .with_open(true),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Right,
            DockRoot::new(right_root, DockNode::tabs([item(5)])),
            160.0,
        )
        .with_open(false)
        .with_collapsed_strip(16.0),
    )
    .with_floating(FloatingSpec::new(
        fl_id,
        DockRoot::new(fl_root, DockNode::tabs([item(6)])),
        // Covers the right half of the main tab header (x in 460..944, y in 0..60),
        // leaving leading action, tab 1, and edge-dock handles uncovered while covering tab 3 and trailing action.
        rect(460.0, 0.0, 484.0, 60.0),
    ));

    let mut policy = DockPolicy::new();
    policy.locked = true;
    policy.allow_resizing = true;
    let mut ds = Dockspace::from_layout(DockLayout::new([surface]).unwrap(), policy).unwrap();
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 960.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();

    let main_tabs = &solved.main.as_ref().unwrap().tabs[0];
    let main_node = main_tabs.node;
    let header = main_tabs.header_bounds.unwrap();
    let mut chrome = ChromeSurfaceState::default();
    let strip = TabStripRequest::new(header, &main_tabs.members)
        .leading_actions(&[HeaderActionSlot::new(HeaderActionId::Pin, 24.0, 10)])
        .trailing_actions(&[HeaderActionSlot::new(HeaderActionId::PaneMenu, 24.0, 10)])
        .config(TabStripConfig {
            min_tab_width: 140.0,
            max_tab_width: 140.0,
            ..TabStripConfig::default()
        })
        .solve(|_| TabMeasurement::new(100.0).with_closable(true));
    assert_eq!(strip.tabs.len(), 3);
    // Confirm test geometry: tab 1 is strictly left of x=460, tab 3 & trailing action are strictly inside [460, 780].
    assert!(strip.tabs[0].visible_bounds.max().x() < 460.0);
    assert!(strip.tabs[2].visible_bounds.x() >= 460.0);
    assert!(strip.trailing_actions[0].bounds.x() >= 460.0);
    chrome.set_strip(MAIN_SURFACE, main_node, strip);

    let mut tree = A11yTree::new();
    tree.project_into(&ds, &solved, Some(&chrome));

    // Per-element occlusion inside TabList: leading action & tab 1 uncovered; tab 3, its close button, & trailing action occluded.
    let leading_idx = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::TabStrip(main_node),
            HeaderActionId::Pin,
        ))
        .unwrap();
    let tab1_idx = tree
        .find(A11yIdentity::Tab(main_node, TabKey::Item(item(1))))
        .unwrap();
    let tab3_idx = tree
        .find(A11yIdentity::Tab(main_node, TabKey::Item(item(3))))
        .unwrap();
    let tab3_close_idx = tree
        .find(A11yIdentity::TabCloseButton(
            main_node,
            TabKey::Item(item(3)),
        ))
        .unwrap();
    let trailing_idx = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::TabStrip(main_node),
            HeaderActionId::PaneMenu,
        ))
        .unwrap();
    assert!(!tree.nodes[leading_idx].state.occluded);
    assert!(tree.nodes[leading_idx].state.focusable);
    assert!(!tree.nodes[tab1_idx].state.occluded);
    assert!(tree.nodes[tab1_idx].state.focusable);
    assert!(tree.nodes[tab3_idx].state.occluded);
    assert!(!tree.nodes[tab3_idx].state.focusable);
    assert!(tree.nodes[tab3_close_idx].state.occluded);
    assert!(!tree.nodes[tab3_close_idx].state.focusable);
    assert!(tree.nodes[trailing_idx].state.occluded);
    assert!(!tree.nodes[trailing_idx].state.focusable);

    // EdgeDockHandle with policy.locked = true and allow_resizing = true:
    // open left drawer AND collapsed expandable right drawer handles remain enabled!
    let left_handle = tree
        .find(A11yIdentity::EdgeDockHandle(DockSide::Left))
        .unwrap();
    assert!(!tree.nodes[left_handle].state.disabled);
    assert!(tree.nodes[left_handle].state.focusable);

    let right_handle = tree
        .find(A11yIdentity::EdgeDockHandle(DockSide::Right))
        .unwrap();
    assert!(!tree.nodes[right_handle].state.disabled);
    assert!(tree.nodes[right_handle].state.focusable);

    // Disabling allow_resizing disables EdgeDockHandle when projecting against a frame with handles.
    ds.policy_mut().allow_resizing = false;
    tree.project_into(&ds, &solved, Some(&chrome));
    let left_handle = tree
        .find(A11yIdentity::EdgeDockHandle(DockSide::Left))
        .unwrap();
    assert!(tree.nodes[left_handle].state.disabled);
    assert!(!tree.nodes[left_handle].state.focusable);

    // Collapsed non-expandable drawer (allow_edge_dock_toggle = false) disables its handle.
    ds.policy_mut().allow_resizing = true;
    ds.policy_mut().allow_edge_dock_toggle = false;
    let solved_no_toggle = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 960.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    tree.project_into(&ds, &solved_no_toggle, Some(&chrome));
    let right_handle = tree
        .find(A11yIdentity::EdgeDockHandle(DockSide::Right))
        .unwrap();
    assert!(tree.nodes[right_handle].state.disabled);
    assert!(!tree.nodes[right_handle].state.focusable);
}

#[test]
fn a11y_round2_floating_action_clip_stale_popup_and_non_collapsible_edge_handle() {
    let item = |i| ItemId::try_new(i).unwrap();
    let lower_fl = FloatingId::const_new::<1>();
    let upper_fl = FloatingId::const_new::<2>();
    let right_root = RootId::const_new::<10>();
    let lower_root = RootId::const_new::<20>();
    let upper_root = RootId::const_new::<21>();

    // 1. Closed non-collapsible edge drawer + lower floating clipped past surface right edge,
    //    plus upper floating covering lower's visible title bar portion.
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item(1), item(2)])),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Right,
            DockRoot::new(right_root, DockNode::tabs([item(3)])),
            160.0,
        )
        .with_open(false)
        .with_collapsible(false)
        .with_collapsed_strip(16.0),
    )
    .with_floating(FloatingSpec::new(
        lower_fl,
        DockRoot::new(lower_root, DockNode::pane(item(4))),
        rect(760.0, 100.0, 300.0, 260.0),
    ))
    .with_floating(FloatingSpec::new(
        upper_fl,
        DockRoot::new(upper_root, DockNode::pane(item(5))),
        rect(740.0, 80.0, 220.0, 200.0),
    ));
    let mut ds =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let solved = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 960.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();

    let mut chrome = ChromeSurfaceState::default();
    let lower_frame = solved.floating(lower_fl).unwrap();
    let title = lower_frame.visible_title_bounds().unwrap();
    // Register one action strictly offscreen past right edge (1035..1059) and one partially
    // clipped (948..972) whose visible slice (948..960) is covered by upper floating (740..960).
    chrome.register_floating_action(
        lower_fl,
        SolvedHeaderAction {
            id: HeaderActionId::Close,
            bounds: rect(1035.0, title.y(), 24.0, title.height()),
        },
    );
    chrome.register_floating_action(
        lower_fl,
        SolvedHeaderAction {
            id: HeaderActionId::PaneMenu,
            bounds: rect(948.0, title.y(), 24.0, title.height()),
        },
    );

    // Open a popup on the main tabs node, then zoom pane(4) so main tabs is absent from layout
    // while `chrome.popup()` still holds the stale popup!
    let main_tabs_node = ds.item_location(item(1)).unwrap().node;
    let main_tabs = solved.tabs(main_tabs_node).unwrap();
    let popup_menu = PopupMenuRequest::new(
        rect(10.0, 10.0, 28.0, 28.0),
        rect(0.0, 0.0, 960.0, 600.0),
        &main_tabs.members,
    )
    .solve();
    chrome.open_popup(OverflowPopup {
        node: main_tabs_node,
        frame: popup_menu.bounds,
        menu: popup_menu,
    });

    let mut tree = A11yTree::new();
    tree.project_into(&ds, &solved, Some(&chrome));

    // Closed non-collapsible drawer handle must be disabled & unfocusable (matches apply_edge_dock_resize).
    let right_handle = tree
        .find(A11yIdentity::EdgeDockHandle(DockSide::Right))
        .unwrap();
    assert!(tree.nodes[right_handle].state.disabled);
    assert!(!tree.nodes[right_handle].state.focusable);

    // Both off-screen and upper-layer-covered floating title actions must be occluded & unfocusable.
    let offscreen_action = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::Floating(lower_fl),
            HeaderActionId::Close,
        ))
        .unwrap();
    let covered_action = tree
        .find(A11yIdentity::HeaderAction(
            A11yActionOwner::Floating(lower_fl),
            HeaderActionId::PaneMenu,
        ))
        .unwrap();
    assert!(tree.nodes[offscreen_action].state.occluded);
    assert!(!tree.nodes[offscreen_action].state.focusable);
    assert!(tree.nodes[covered_action].state.occluded);
    assert!(!tree.nodes[covered_action].state.focusable);

    // Popup IS projected while `main_tabs_node` is present in `solved`.
    assert!(tree.find(A11yIdentity::PopupMenu(main_tabs_node)).is_some());

    // Now zoom item(4) so `main_tabs_node` is absent from layout without clearing `chrome.popup()`.
    ds.zoom(MAIN_SURFACE, dockspace::ZoomTarget::Item(item(4)))
        .unwrap();
    let zoomed = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 960.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    assert!(zoomed.tabs(main_tabs_node).is_none());
    tree.project_into(&ds, &zoomed, Some(&chrome));
    assert!(
        tree.find(A11yIdentity::PopupMenu(main_tabs_node)).is_none(),
        "stale popup whose Tabs node is absent from layout must not be projected"
    );

    // Live allow_edge_dock_toggle = false disables a collapsible closed drawer handle even against
    // an older solved snapshot where dock.allow_toggle was true.
    let mut ds2 = Dockspace::from_layout(
        DockLayout::new([DockSurface::new(
            MAIN_SURFACE,
            DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item(1)])),
        )
        .with_edge_dock(
            EdgeDockSpec::new(
                DockSide::Right,
                DockRoot::new(right_root, DockNode::tabs([item(3)])),
                160.0,
            )
            .with_open(false)
            .with_collapsible(true)
            .with_collapsed_strip(16.0),
        )])
        .unwrap(),
        DockPolicy::default(),
    )
    .unwrap();
    let before_policy_flip = ds2
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 960.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    ds2.policy_mut().allow_edge_dock_toggle = false;
    tree.project_into(&ds2, &before_policy_flip, None);
    let h = tree
        .find(A11yIdentity::EdgeDockHandle(DockSide::Right))
        .unwrap();
    assert!(tree.nodes[h].state.disabled);
    assert!(!tree.nodes[h].state.focusable);
    let strip = tree
        .find(A11yIdentity::EdgeDockCollapsedStrip(DockSide::Right))
        .unwrap();
    assert!(tree.nodes[strip].state.disabled);
    assert!(!tree.nodes[strip].state.focusable);

    // Off-surface, overhanging-covered, and zero-width edge dock actions are marked occluded,
    // and zero-strip closed drawers do not project registered edge_dock_actions at all.
    let left_root = RootId::const_new::<30>();
    let fl_cover = FloatingId::const_new::<31>();
    let fl_cover_root = RootId::const_new::<32>();
    let surface3 = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::central_tabs([item(1)])),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Right,
            DockRoot::new(right_root, DockNode::tabs([item(2)])),
            160.0,
        )
        .with_open(true),
    )
    .with_edge_dock(
        EdgeDockSpec::new(
            DockSide::Left,
            DockRoot::new(left_root, DockNode::tabs([item(3)])),
            160.0,
        )
        .with_open(false)
        .with_collapsed_strip(0.0),
    )
    .with_floating(FloatingSpec::new(
        fl_cover,
        DockRoot::new(fl_cover_root, DockNode::pane(item(4))),
        rect(780.0, 0.0, 180.0, 600.0),
    ));
    let ds3 = Dockspace::from_layout(DockLayout::new([surface3]).unwrap(), DockPolicy::default())
        .unwrap();
    let solved3 = ds3
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 960.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let mut chrome3 = ChromeSurfaceState::default();
    chrome3.register_edge_dock_action(
        right_root,
        SolvedHeaderAction {
            id: HeaderActionId::Pin,
            bounds: rect(970.0, 10.0, 24.0, 24.0),
        },
    );
    chrome3.register_edge_dock_action(
        right_root,
        SolvedHeaderAction {
            id: HeaderActionId::Zoom,
            bounds: rect(948.0, 10.0, 24.0, 24.0),
        },
    );
    chrome3.register_edge_dock_action(
        right_root,
        SolvedHeaderAction {
            id: HeaderActionId::Close,
            bounds: rect(850.0, 10.0, 0.0, 24.0),
        },
    );
    chrome3.register_edge_dock_action(
        left_root,
        SolvedHeaderAction {
            id: HeaderActionId::Pin,
            bounds: rect(4.0, 10.0, 24.0, 24.0),
        },
    );
    tree.project_into(&ds3, &solved3, Some(&chrome3));
    for action_id in [
        HeaderActionId::Pin,
        HeaderActionId::Zoom,
        HeaderActionId::Close,
    ] {
        let idx = tree
            .find(A11yIdentity::HeaderAction(
                A11yActionOwner::EdgeDock(DockSide::Right),
                action_id,
            ))
            .unwrap();
        assert!(tree.nodes[idx].state.occluded);
        assert!(!tree.nodes[idx].state.focusable);
    }
    assert!(
        tree.find(A11yIdentity::HeaderAction(
            A11yActionOwner::EdgeDock(DockSide::Left),
            HeaderActionId::Pin,
        ))
        .is_none(),
        "zero-strip closed drawer must not project edge_dock_actions"
    );
}

#[test]
fn deep_audit_fallback_hit_a11y_clip_and_popup_update_guards() {
    let item = |i| ItemId::try_new(i).unwrap();
    let fl_id = FloatingId::const_new::<70>();
    let fl_root = RootId::const_new::<71>();

    // 1. P1-4 & P1-5: surface_unzoom_fallback_bounds blocks main-layer pane clicks and exposes
    //    hit_surface_unzoom_fallback + A11yTree::surface_unzoom_fallback.
    let mut ds = Dockspace::from_layout(
        DockLayout::single(DockNode::pane(item(1))),
        DockPolicy::default(),
    )
    .unwrap();
    ds.zoom(MAIN_SURFACE, dockspace::ZoomTarget::Item(item(1)))
        .unwrap();
    let mut zoomed = ds
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 800.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let fallback_rect = zoomed
        .surface_unzoom_fallback_rect(24.0, 24.0, 6.0)
        .expect("fallback rect");
    zoomed.set_surface_unzoom_fallback_bounds(Some(fallback_rect));

    let chrome = ChromeSurfaceState::default();
    let hit = chrome.hit_test(
        &zoomed,
        fallback_rect.center(),
        dockspace_chrome::SurfaceHitOptions::default(),
    );
    assert_eq!(hit.kind, dockspace_chrome::SurfaceHitKind::Blocked);
    assert_eq!(hit.owner, Some(dockspace::SurfaceHitOwner::Main));
    assert!(chrome.hit_surface_unzoom_fallback(
        &zoomed,
        fallback_rect.center(),
        dockspace_chrome::SurfaceHitOptions::default(),
    ));
    assert!(!chrome.hit_surface_unzoom_fallback(
        &zoomed,
        fallback_rect.center(),
        dockspace_chrome::SurfaceHitOptions {
            modal_blocked: true,
            ..dockspace_chrome::SurfaceHitOptions::default()
        },
    ));
    let a11y_fallback = A11yTree::surface_unzoom_fallback(&zoomed).expect("a11y fallback");
    assert_eq!(a11y_fallback.bounds, fallback_rect);
    assert!(!a11y_fallback.occluded);
    assert!(a11y_fallback.focusable);

    // 2. P1-6: Offscreen floating splitter is clipped to region_clip and marked occluded.
    let fl_split = DockNode::equal_split(
        Axis::Horizontal,
        [DockNode::pane(item(2)), DockNode::pane(item(3))],
    )
    .unwrap();
    let surface = DockSurface::new(
        MAIN_SURFACE,
        DockRoot::new(MAIN_ROOT, DockNode::tabs([item(1)])),
    )
    .with_floating(FloatingSpec::new(
        fl_id,
        DockRoot::new(fl_root, fl_split),
        // Floating frame pushed so its right half + center splitter sit past x = 800.
        rect(680.0, 100.0, 400.0, 240.0),
    ));
    let ds2 =
        Dockspace::from_layout(DockLayout::new([surface]).unwrap(), DockPolicy::default()).unwrap();
    let solved2 = ds2
        .solve(
            MAIN_SURFACE,
            rect(0.0, 0.0, 800.0, 600.0),
            LayoutDirection::Ltr,
            &DefaultMetrics,
        )
        .unwrap();
    let fl_splitter = solved2
        .floating(fl_id)
        .unwrap()
        .tree
        .splitters
        .first()
        .expect("floating splitter");
    assert!(fl_splitter.hit_bounds.x() >= 800.0);
    let mut tree = A11yTree::new();
    tree.project_into(&ds2, &solved2, None);
    let splitter_idx = tree.find(A11yIdentity::Splitter(fl_splitter.id)).unwrap();
    assert!(tree.nodes[splitter_idx].state.occluded);
    assert!(!tree.nodes[splitter_idx].state.focusable);

    // 3. P2: update_popup closes popup on empty rows.
    let main_tabs = solved2.all_tabs().next().unwrap();
    let popup_menu = PopupMenuRequest::new(
        rect(10.0, 10.0, 24.0, 24.0),
        rect(0.0, 0.0, 800.0, 600.0),
        &main_tabs.members,
    )
    .solve();
    let mut chrome2 = ChromeSurfaceState::default();
    chrome2.open_popup(OverflowPopup {
        node: main_tabs.node,
        frame: popup_menu.bounds,
        menu: popup_menu,
    });
    assert!(chrome2.popup().is_some());
    let empty_menu = PopupMenuRequest::new(
        rect(10.0, 10.0, 24.0, 24.0),
        rect(0.0, 0.0, 800.0, 600.0),
        &[],
    )
    .solve();
    chrome2.update_popup(empty_menu.bounds, empty_menu);
    assert!(chrome2.popup().is_none());
    assert!(!chrome2.navigation().is_open());
}
