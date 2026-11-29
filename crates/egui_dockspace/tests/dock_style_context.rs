use egui_dockspace::{DockDensity, DockStyle};

#[test]
fn context_style_uses_global_metrics_before_the_first_pass() {
    let context = egui::Context::default();
    context.set_theme(egui::Theme::Light);
    context.global_style_mut(|style| {
        style.override_font_id = Some(egui::FontId::monospace(32.0));
        style.spacing.interact_size.y = 52.0;
        style.visuals.window_stroke.width = 3.0;
    });

    let compact = DockStyle::from_egui_context(&context, DockDensity::Compact)
        .presentation_config()
        .unwrap();
    let comfortable = DockStyle::from_egui_context(&context, DockDensity::Comfortable)
        .presentation_config()
        .unwrap();

    assert_eq!(context.cumulative_pass_nr(), 0);
    assert_eq!(compact.tab_bar_height().to_bits(), 40.0_f64.to_bits());
    assert_eq!(comfortable.tab_bar_height().to_bits(), 52.0_f64.to_bits());
    assert_eq!(comfortable.tab_close_extent().to_bits(), 36.0_f64.to_bits());
    assert_eq!(
        comfortable.floating_border_width().to_bits(),
        3.0_f64.to_bits()
    );
}
