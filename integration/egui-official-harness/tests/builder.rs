//! Public builders apply configuration at the construction boundary.

#![cfg(any(feature = "motion", feature = "serde"))]

use egui_dockspace::{Dockspace, DockspaceLayout, DockspaceNode, ItemId};

#[cfg(feature = "motion")]
use egui_dockspace::motion::{MotionMode, MotionPreference, MotionSettings};

#[cfg(feature = "motion")]
#[test]
fn layout_builder_applies_motion_configuration() {
    let layout = DockspaceLayout::single(DockspaceNode::pane(ItemId::new(1))).unwrap();
    let settings = MotionSettings {
        mode: MotionMode::Off,
        ..MotionSettings::default()
    };
    let dockspace = Dockspace::builder("builder-motion", layout)
        .motion_settings(settings)
        .motion_preference(MotionPreference::Reduced)
        .build()
        .unwrap();
    assert_eq!(dockspace.motion_settings(), &settings);
    assert_eq!(dockspace.motion_preference(), MotionPreference::Reduced);
}

#[cfg(feature = "serde")]
#[test]
fn json_builder_borrows_its_inputs_and_strictly_restores_at_build() {
    use std::cell::Cell;

    use dockspace::policy::{CloseCapability, DockPolicy};
    use egui_dockspace::{
        DockInputConfig, DockStyle, DockspaceBuilder, DockspaceDocumentBootstrap,
        DockspaceDocumentId, DockspaceErrorKind,
    };

    let document = DockspaceDocumentId::from_bytes(*b"builder-document");
    let mut bootstrap = DockspaceDocumentBootstrap::new(document);
    let active = bootstrap.ensure_item("active").unwrap();
    let historical = bootstrap.ensure_item("historical").unwrap();
    let layout = DockspaceLayout::single(DockspaceNode::pane(active)).unwrap();
    let mut source = Dockspace::builder("persistent-source", layout)
        .persistence(bootstrap)
        .build()
        .unwrap();
    let bytes = source.save_document_json().unwrap();

    let recognized_history = Cell::new(false);
    let input = DockInputConfig {
        middle_click_closes_tab: false,
        ..DockInputConfig::default()
    };
    let style = DockStyle {
        tab_bar_height: 38.0,
        ..DockStyle::default()
    };
    let mut policy = DockPolicy::default();
    policy.set_close_capability(CloseCapability::DeferredAllowed);
    let builder = DockspaceBuilder::from_document_json("restored", &bytes, |id, key| {
        assert_eq!(id, document);
        recognized_history.set(recognized_history.get() || key == "historical");
        matches!(key, "active" | "historical")
    })
    .input(input)
    .style(style.clone())
    .policy(policy);
    #[cfg(feature = "motion")]
    let builder = builder.motion_preference(MotionPreference::Reduced);
    assert!(!recognized_history.get());

    let restored = builder.build().unwrap();
    assert!(recognized_history.get());
    assert_eq!(restored.document_id(), Some(document));
    assert_eq!(
        restored.item_id_for_external_key("historical"),
        Some(historical)
    );
    assert!(restored.view().item(active).is_some());
    assert!(restored.view().item(historical).is_none());
    assert_eq!(restored.input(), input);
    assert_eq!(restored.style(), &style);
    assert_eq!(
        restored.policy().close_capability(),
        CloseCapability::DeferredAllowed
    );
    #[cfg(feature = "motion")]
    assert_eq!(restored.motion_preference(), MotionPreference::Reduced);

    let rejected =
        DockspaceBuilder::from_document_json("rejected", &bytes, |_, key| key == "active").build();
    let Err(error) = rejected else {
        panic!("rejecting a historical key must reject the complete document");
    };
    assert_eq!(error.kind(), DockspaceErrorKind::Persistence);
}
