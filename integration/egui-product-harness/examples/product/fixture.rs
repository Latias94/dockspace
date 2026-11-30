use egui::{Color32, Rect, Sense, Ui, Vec2};
use egui_dockspace::{DockspaceAxis, DockspaceNode, ItemId, SurfaceId};

pub const SURFACE: SurfaceId = SurfaceId::new(1);

pub fn balanced_node(
    first_pane: usize,
    count: usize,
    depth: usize,
) -> Result<DockspaceNode, String> {
    if count == 1 {
        let first = first_pane
            .checked_mul(2)
            .and_then(|index| index.checked_add(1))
            .and_then(|index| u64::try_from(index).ok())
            .ok_or("item identity overflows")?;
        return Ok(DockspaceNode::tabs([
            ItemId::new(first),
            ItemId::new(first.checked_add(1).ok_or("item identity overflows")?),
        ]));
    }
    let half = count / 2;
    DockspaceNode::equal_split(
        if depth % 2 == 0 {
            DockspaceAxis::Horizontal
        } else {
            DockspaceAxis::Vertical
        },
        [
            balanced_node(first_pane, half, depth + 1)?,
            balanced_node(first_pane + half, half, depth + 1)?,
        ],
    )
    .map_err(|error| error.to_string())
}

pub fn draw_content(ui: &mut Ui) -> (Rect, Rect) {
    let label = ui.label("Content").rect;
    let (square, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    ui.painter()
        .rect_filled(square, 0.0, Color32::from_rgb(80, 160, 220));
    (label, square)
}
