//! Small complete-output editor using the optional winit/WGPU runner.

use egui_dockspace::{
    Dockspace, DockspaceLayout, DockspaceNode, DockspaceOutput, ItemId, PaneResponse, PaneView,
    egui, pane_text_edit,
    policy::{CloseCapability, DockPolicy},
    winit::{AppResult, NativeOptions, WinitApp, run_native},
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let layout = DockspaceLayout::single(DockspaceNode::central_tabs([
        ItemId::new(1),
        ItemId::new(2),
    ]))?;
    let mut policy = DockPolicy::default();
    policy.set_close_capability(CloseCapability::Disabled);
    let mut editor = Editor {
        dockspace: Dockspace::builder("editor", layout)
            .policy(policy)
            .build()?,
        documents: Documents([
            "Edit this document. Drag its tab to split or move it.".into(),
            "Hold Shift while dragging to float this tab inside the window.".into(),
        ]),
    };
    run_native(
        NativeOptions::default(),
        egui::Context::default(),
        &mut editor,
    )?;
    Ok(())
}

struct Editor {
    dockspace: Dockspace,
    documents: Documents,
}

impl WinitApp for Editor {
    fn update(
        &mut self,
        context: &egui::Context,
        input: egui::RawInput,
    ) -> AppResult<DockspaceOutput> {
        let (output, _) = self.dockspace.run(context, input, &mut self.documents)?;
        Ok(output)
    }
}

struct Documents([String; 2]);

impl PaneView for Documents {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        match item.get() {
            1 => Some("Document".into()),
            2 => Some("Notes".into()),
            _ => None,
        }
    }

    fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> PaneResponse {
        let index = usize::from(item.get() == 2);
        PaneResponse::capture(ui, |ui| {
            let editor = egui::TextEdit::multiline(&mut self.0[index])
                .frame(egui::Frame::NONE)
                .min_size(ui.available_size());
            pane_text_edit(ui, document_focus(item), editor);
        })
    }

    fn focus_target(&self, item: ItemId) -> Option<egui::Id> {
        Some(document_focus(item))
    }

    fn accepts_deferred_keyboard_input(&self, _: ItemId) -> bool {
        true
    }
}

fn document_focus(item: ItemId) -> egui::Id {
    egui::Id::unique(("editor-document", item))
}
