use super::*;
use crate::graph::{Axis, Node, RootRecord, SurfacePresentation, Workspace};
use crate::presentation::scene::{SplitterJunctionId, SplitterSceneId};
use crate::runtime::paint::{SurfacePaintDisposition, paint_disposition};

#[test]
fn deep_split_source_gap_preserves_adjacent_pane() {
    const ROOT: RootId = RootId::new(1);
    const SURFACE: SurfaceId = SurfaceId::new(1);
    const INSIDE: ItemId = ItemId::new(1);
    const OUTSIDE: ItemId = ItemId::new(2);

    let mut builder = Workspace::builder();
    let deepest = builder.insert_node(Node::tabs([INSIDE]));
    let first_side = builder.insert_node(Node::pane(ItemId::new(3)));
    let first_split =
        builder.insert_node(Node::equal_split(Axis::Horizontal, [deepest, first_side]).unwrap());
    let mut source = first_split;
    for depth in 1..5_000 {
        let side = builder.insert_node(Node::pane(ItemId::new(depth + 3)));
        let axis = if depth % 2 == 0 {
            Axis::Horizontal
        } else {
            Axis::Vertical
        };
        source = builder.insert_node(Node::equal_split(axis, [source, side]).unwrap());
    }
    let outside = builder.insert_node(Node::pane(OUTSIDE));
    let root = builder.insert_node(Node::equal_split(Axis::Horizontal, [source, outside]).unwrap());
    builder.set_root(ROOT, RootRecord::new(root));
    builder.set_surface(SURFACE, SurfacePresentation::with_main(ROOT));
    let workspace = builder.build().unwrap();
    let fingerprint = workspace.root_fingerprint(ROOT).unwrap();

    // Give paint filtering a deterministic stack budget after building the fixture.
    std::thread::Builder::new()
        .name("drag-source-gap".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let decoration = DockspaceDragDecoration {
                source_surface: SURFACE,
                kind: DockspaceDragSourceKind::Subtree,
                source_visual: DragSourceVisual::Subtree {
                    root: ROOT,
                    node: source,
                },
                source_bounds: LogicalRect::new(0.0, 0.0, 100.0, 100.0).unwrap(),
                projected_root_bounds: None,
                source_is_projected: false,
                item: None,
                label: crate::graph::TabLabel::Layout { title: "Split" },
                label_key: TabKey::for_layout(source),
                source: DragDecorationSource::Subtree {
                    root: ROOT,
                    node: source,
                    fingerprint: &fingerprint,
                    complete_root: false,
                },
            };
            let drag_paint = decoration.paint_filter();
            let junction = |other| {
                let through = SplitterSceneId::split(ROOT, source, 0);
                DockspaceVisualId(VisualIdentity::SplitterJunction(SplitterJunctionId::new(
                    Some(through),
                    Some(other),
                    Some(through),
                    None,
                )))
            };

            for (visual, expected) in [
                (
                    DockspaceVisualId(VisualIdentity::Pane(PaneSceneId {
                        root: ROOT,
                        item: INSIDE,
                    })),
                    SurfacePaintDisposition::SourceGap,
                ),
                (
                    DockspaceVisualId(VisualIdentity::TabBar(TabBarSceneId {
                        root: ROOT,
                        tabs: deepest,
                    })),
                    SurfacePaintDisposition::SourceGap,
                ),
                (
                    DockspaceVisualId(VisualIdentity::Pane(PaneSceneId {
                        root: ROOT,
                        item: OUTSIDE,
                    })),
                    SurfacePaintDisposition::Visible,
                ),
                (
                    junction(SplitterSceneId::split(ROOT, first_split, 0)),
                    SurfacePaintDisposition::SourceGap,
                ),
                (
                    junction(SplitterSceneId::split(ROOT, root, 0)),
                    SurfacePaintDisposition::Visible,
                ),
            ] {
                assert_eq!(paint_disposition(drag_paint.as_ref(), visual), expected);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}
