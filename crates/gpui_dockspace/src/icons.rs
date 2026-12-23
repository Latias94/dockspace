use gpui::{
    AnyElement, Bounds, Hsla, IntoElement as _, LineCap, LineJoin, Path, PathBuilder, PathStyle,
    Pixels, Point, Styled as _, Transform, canvas, point, px,
};

const ICON_SIZE: f32 = 16.0;
const FRAME_STROKE: f32 = 1.0;
const MARK_STROKE: f32 = 1.5;

/// Vector icons for docking controls, status indicators, and drop targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DockIcon {
    /// Close a tab or window.
    Close,
    /// Pin or unpin a tab at the leading edge of its tab bar.
    Pin,
    /// Expand a pane to fill its container.
    Maximize,
    /// Restore an expanded pane to its previous size.
    Minimize,
    /// Open an overflow menu.
    Ellipsis,
    /// Float a pane within the current window.
    Float,
    /// Move a pane to a separate window.
    PopOut,
    /// Return a floating or popped-out pane to its dock.
    DockBack,
    /// Collapse the left edge drawer.
    PanelLeftClose,
    /// Expand the left edge drawer.
    PanelLeftOpen,
    /// Collapse the right edge drawer.
    PanelRightClose,
    /// Expand the right edge drawer.
    PanelRightOpen,
    /// Collapse the top edge drawer.
    PanelTopClose,
    /// Expand the top edge drawer.
    PanelTopOpen,
    /// Collapse the bottom edge drawer.
    PanelBottomClose,
    /// Expand the bottom edge drawer.
    PanelBottomOpen,
    /// Point left.
    ChevronLeft,
    /// Point right.
    ChevronRight,
    /// Point down.
    ChevronDown,
    /// Indicate a selector that can move up or down.
    ChevronsUpDown,
    /// Represent a grid layout.
    LayoutGrid,
    /// Mark a selected or completed item.
    Check,
    /// Create a new split to the right of a pane.
    SplitRight,
    /// Create a new split below a pane.
    SplitDown,
    /// Mark an unavailable action or drop target.
    Ban,
    /// Drop into the center of the target pane.
    GuideCenter,
    /// Split the target pane on its left.
    GuideSplitLeft,
    /// Split the target pane on its right.
    GuideSplitRight,
    /// Split the target pane above.
    GuideSplitTop,
    /// Split the target pane below.
    GuideSplitBottom,
    /// Dock to the outer left edge of the layout.
    GuideOuterLeft,
    /// Dock to the outer right edge of the layout.
    GuideOuterRight,
    /// Dock to the outer top edge of the layout.
    GuideOuterTop,
    /// Dock to the outer bottom edge of the layout.
    GuideOuterBottom,
    /// Mark a tab with unsaved changes.
    DirtyDot,
}

impl DockIcon {
    /// Renders a non-interactive, monochrome icon in the supplied `color`.
    ///
    /// The canvas requests 16 × 16 logical pixels. The artwork stays centered
    /// in its allocation and scales uniformly if either dimension is smaller.
    pub fn render(self, color: Hsla) -> AnyElement {
        self.canvas(Some(color))
    }

    pub(crate) fn inherited(self) -> AnyElement {
        self.canvas(None)
    }

    fn canvas(self, color: Option<Hsla>) -> AnyElement {
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                if let Some(viewport) = IconViewport::fit(bounds) {
                    let color = color.unwrap_or_else(|| window.text_style().color);
                    self.draw(viewport, |path| window.paint_path(path, color));
                }
            },
        )
        .size(px(ICON_SIZE))
        .max_w_full()
        .max_h_full()
        .into_any_element()
    }

    fn draw(self, viewport: IconViewport, paint: impl FnMut(Path)) {
        let mut icon = IconPainter {
            viewport,
            side: Side::Left,
            paint,
        };
        match self {
            Self::Close => icon.stroke(MARK_STROKE, |path| {
                polyline(path, &[(4.5, 4.5), (11.5, 11.5)]);
                polyline(path, &[(11.5, 4.5), (4.5, 11.5)]);
            }),
            Self::Pin => icon.stroke(FRAME_STROKE, |path| {
                polyline(path, &[(9.5, 2.5), (13.5, 6.5)]);
                polyline(path, &[(10.5, 3.5), (6.25, 7.75)]);
                polyline(path, &[(12.5, 5.5), (8.25, 9.75)]);
                polyline(path, &[(5.0, 6.5), (9.5, 11.0)]);
                polyline(path, &[(7.25, 8.75), (3.0, 13.0)]);
            }),
            Self::Maximize => icon.stroke(FRAME_STROKE, |path| zoom_corners(path, 2.5, 6.5)),
            Self::Minimize => icon.stroke(FRAME_STROKE, |path| zoom_corners(path, 6.5, 2.5)),
            Self::Ellipsis => icon.fill(|path| {
                for horizontal in [4.0, 8.0, 12.0] {
                    circle(path, (horizontal, 8.0), 1.1);
                }
            }),
            Self::Float => icon.stroke(FRAME_STROKE, |path| {
                rounded_rect(path, (2.5, 5.5), (11.5, 13.5), 1.0);
                polyline(
                    path,
                    &[
                        (5.5, 3.5),
                        (5.5, 2.5),
                        (13.5, 2.5),
                        (13.5, 10.5),
                        (11.5, 10.5),
                    ],
                );
            }),
            Self::PopOut | Self::DockBack => icon.stroke(FRAME_STROKE, |path| {
                polyline(
                    path,
                    &[
                        (6.5, 3.5),
                        (2.5, 3.5),
                        (2.5, 13.5),
                        (12.5, 13.5),
                        (12.5, 9.5),
                    ],
                );
                polyline(path, &[(7.5, 8.5), (13.5, 2.5)]);
                if self == Self::PopOut {
                    polyline(path, &[(9.5, 2.5), (13.5, 2.5), (13.5, 6.5)]);
                } else {
                    polyline(path, &[(7.5, 4.5), (7.5, 8.5), (11.5, 8.5)]);
                }
            }),
            Self::PanelLeftClose => icon.panel_toggle(false),
            Self::PanelLeftOpen => icon.panel_toggle(true),
            Self::PanelRightClose => icon.facing(Side::Right).panel_toggle(false),
            Self::PanelRightOpen => icon.facing(Side::Right).panel_toggle(true),
            Self::PanelTopClose => icon.facing(Side::Top).panel_toggle(false),
            Self::PanelTopOpen => icon.facing(Side::Top).panel_toggle(true),
            Self::PanelBottomClose => icon.facing(Side::Bottom).panel_toggle(false),
            Self::PanelBottomOpen => icon.facing(Side::Bottom).panel_toggle(true),
            Self::ChevronLeft => icon.chevron(),
            Self::ChevronRight => icon.facing(Side::Right).chevron(),
            Self::ChevronDown => icon.facing(Side::Bottom).chevron(),
            Self::ChevronsUpDown => icon.stroke(MARK_STROKE, |path| {
                polyline(path, &[(5.0, 6.5), (8.0, 3.5), (11.0, 6.5)]);
                polyline(path, &[(5.0, 9.5), (8.0, 12.5), (11.0, 9.5)]);
            }),
            Self::LayoutGrid => icon.stroke(FRAME_STROKE, |path| {
                for left in [2.5, 9.5] {
                    for top in [2.5, 9.5] {
                        rounded_rect(path, (left, top), (left + 4.0, top + 4.0), 0.75);
                    }
                }
            }),
            Self::Check => icon.stroke(MARK_STROKE, |path| {
                polyline(path, &[(3.5, 8.0), (6.5, 11.0), (12.5, 5.0)]);
            }),
            Self::SplitRight => icon.facing(Side::Right).split(),
            Self::SplitDown => icon.facing(Side::Bottom).split(),
            Self::Ban => icon.stroke(FRAME_STROKE, |path| {
                circle(path, (8.0, 8.0), 5.5);
                polyline(path, &[(4.25, 4.25), (11.75, 11.75)]);
            }),
            Self::GuideCenter => {
                icon.stroke(FRAME_STROKE, pane);
                icon.fill(|path| rounded_rect(path, (5.0, 5.0), (11.0, 11.0), 1.0));
            }
            Self::GuideSplitLeft => icon.guide_split(),
            Self::GuideSplitRight => icon.facing(Side::Right).guide_split(),
            Self::GuideSplitTop => icon.facing(Side::Top).guide_split(),
            Self::GuideSplitBottom => icon.facing(Side::Bottom).guide_split(),
            Self::GuideOuterLeft => icon.guide_outer(),
            Self::GuideOuterRight => icon.facing(Side::Right).guide_outer(),
            Self::GuideOuterTop => icon.facing(Side::Top).guide_outer(),
            Self::GuideOuterBottom => icon.facing(Side::Bottom).guide_outer(),
            Self::DirtyDot => icon.fill(|path| circle(path, (8.0, 8.0), 2.0)),
        }
    }
}

#[derive(Clone, Copy)]
struct IconViewport {
    origin: Point<Pixels>,
    scale: f32,
}

impl IconViewport {
    fn fit(bounds: Bounds<Pixels>) -> Option<Self> {
        let extent = f32::from(bounds.size.width)
            .min(f32::from(bounds.size.height))
            .min(ICON_SIZE);
        if extent <= 0.0 {
            return None;
        }
        let half = px(extent * 0.5);
        Some(Self {
            origin: bounds.center() - point(half, half),
            scale: extent / ICON_SIZE,
        })
    }
}

#[derive(Clone, Copy)]
enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    fn left_to_side(self) -> Transform {
        match self {
            Self::Left => Transform::identity(),
            Self::Right => Transform::new(-1.0, 0.0, 0.0, 1.0, ICON_SIZE, 0.0),
            Self::Top => Transform::new(0.0, 1.0, 1.0, 0.0, 0.0, 0.0),
            Self::Bottom => Transform::new(0.0, -1.0, 1.0, 0.0, 0.0, ICON_SIZE),
        }
    }
}

struct IconPainter<Paint> {
    viewport: IconViewport,
    side: Side,
    paint: Paint,
}

impl<Paint: FnMut(Path)> IconPainter<Paint> {
    fn facing(self, side: Side) -> Self {
        Self { side, ..self }
    }

    fn stroke(&mut self, width: f32, draw: impl FnOnce(&mut PathBuilder)) {
        let mut path = PathBuilder::stroke(px(width * self.viewport.scale));
        if let PathStyle::Stroke(options) = &mut path.style {
            options.line_cap = LineCap::Round;
            options.line_join = LineJoin::Round;
        }
        draw(&mut path);
        self.paint(path);
    }

    fn fill(&mut self, draw: impl FnOnce(&mut PathBuilder)) {
        let mut path = PathBuilder::fill();
        draw(&mut path);
        self.paint(path);
    }

    fn paint(&mut self, mut builder: PathBuilder) {
        builder.transform(self.side.left_to_side());
        builder.scale(self.viewport.scale);
        builder.translate(self.viewport.origin);
        if let Ok(path) = builder.build() {
            (self.paint)(path);
        }
    }

    fn chevron(&mut self) {
        self.stroke(MARK_STROKE, |path| {
            polyline(path, &[(9.5, 4.5), (6.0, 8.0), (9.5, 11.5)]);
        });
    }

    fn panel_toggle(&mut self, open: bool) {
        self.stroke(FRAME_STROKE, |path| {
            pane(path);
            polyline(path, &[(5.5, 2.5), (5.5, 13.5)]);
            let (tail, tip) = if open { (8.0, 11.0) } else { (11.0, 8.0) };
            polyline(path, &[(tail, 5.5), (tip, 8.0), (tail, 10.5)]);
        });
    }

    fn split(&mut self) {
        self.stroke(FRAME_STROKE, |path| {
            split_pane(path);
            polyline(path, &[(4.0, 7.5), (7.0, 7.5)]);
            polyline(path, &[(5.5, 6.0), (5.5, 9.0)]);
        });
    }

    fn guide_split(&mut self) {
        self.stroke(FRAME_STROKE, split_pane);
        self.fill(|path| rounded_rect(path, (4.0, 4.0), (7.0, 12.0), 0.75));
    }

    fn guide_outer(&mut self) {
        self.stroke(FRAME_STROKE, |path| {
            polyline(path, &[(3.5, 2.5), (3.5, 13.5)]);
            polyline(path, &[(6.5, 7.5), (12.5, 7.5)]);
            polyline(path, &[(9.5, 4.5), (6.5, 7.5), (9.5, 10.5)]);
        });
    }
}

fn vertex((horizontal, vertical): (f32, f32)) -> Point<Pixels> {
    point(px(horizontal), px(vertical))
}

fn polyline(path: &mut PathBuilder, vertices: &[(f32, f32)]) {
    if let Some((&start, rest)) = vertices.split_first() {
        path.move_to(vertex(start));
        for &next in rest {
            path.line_to(vertex(next));
        }
    }
}

fn rounded_rect(
    path: &mut PathBuilder,
    (left, top): (f32, f32),
    (right, bottom): (f32, f32),
    radius: f32,
) {
    path.move_to(vertex((left + radius, top)));
    path.line_to(vertex((right - radius, top)));
    path.curve_to(vertex((right, top + radius)), vertex((right, top)));
    path.line_to(vertex((right, bottom - radius)));
    path.curve_to(vertex((right - radius, bottom)), vertex((right, bottom)));
    path.line_to(vertex((left + radius, bottom)));
    path.curve_to(vertex((left, bottom - radius)), vertex((left, bottom)));
    path.line_to(vertex((left, top + radius)));
    path.curve_to(vertex((left + radius, top)), vertex((left, top)));
    path.close();
}

fn circle(path: &mut PathBuilder, (horizontal, vertical): (f32, f32), radius: f32) {
    let start = vertex((horizontal - radius, vertical));
    let opposite = vertex((horizontal + radius, vertical));
    let radii = vertex((radius, radius));
    path.move_to(start);
    path.arc_to(radii, px(0.0), false, true, opposite);
    path.arc_to(radii, px(0.0), false, true, start);
    path.close();
}

fn pane(path: &mut PathBuilder) {
    rounded_rect(path, (2.5, 2.5), (13.5, 13.5), 1.5);
}

fn split_pane(path: &mut PathBuilder) {
    pane(path);
    polyline(path, &[(8.5, 2.5), (8.5, 13.5)]);
}

fn zoom_corners(path: &mut PathBuilder, corner: f32, end: f32) {
    let flip = |coordinate, mirrored| {
        if mirrored {
            ICON_SIZE - coordinate
        } else {
            coordinate
        }
    };
    for (mirror_x, mirror_y) in [(false, false), (true, false), (false, true), (true, true)] {
        let at = |horizontal, vertical| (flip(horizontal, mirror_x), flip(vertical, mirror_y));
        polyline(
            path,
            &[at(corner, end), at(corner, corner), at(end, corner)],
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{ContentMask, PaintedPath, black, size};

    #[test]
    fn canvas_centers_and_shrinks_to_the_limiting_dimension() {
        for ((width, height), extent) in
            [((30.0, 22.0), 16.0), ((8.0, 12.0), 8.0), ((12.0, 8.0), 8.0)]
        {
            let bounds = Bounds {
                origin: point(px(4.0), px(6.0)),
                size: size(px(width), px(height)),
            };
            let viewport = IconViewport::fit(bounds).expect("non-empty icon allocation");
            let diameter = px(viewport.scale * ICON_SIZE);
            assert_eq!(diameter, px(extent));
            assert_eq!(
                viewport.origin + point(diameter / 2.0, diameter / 2.0),
                bounds.center()
            );
        }

        assert!(
            IconViewport::fit(Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(0.0), px(16.0)),
            })
            .is_none()
        );
    }

    #[test]
    fn local_guides_add_a_filled_target_and_outer_guides_only_stroke() {
        let bounds = Bounds {
            origin: point(px(10.0), px(20.0)),
            size: size(px(8.0), px(12.0)),
        };
        let viewport = IconViewport::fit(bounds).expect("non-empty icon allocation");
        for (icon, expected_path_count) in [
            (DockIcon::GuideCenter, 2),
            (DockIcon::GuideSplitLeft, 2),
            (DockIcon::GuideSplitRight, 2),
            (DockIcon::GuideSplitTop, 2),
            (DockIcon::GuideSplitBottom, 2),
            (DockIcon::GuideOuterLeft, 1),
            (DockIcon::GuideOuterRight, 1),
            (DockIcon::GuideOuterTop, 1),
            (DockIcon::GuideOuterBottom, 1),
            (DockIcon::Pin, 1),
        ] {
            let mut path_count = 0;
            icon.draw(viewport, |path| {
                let painted = PaintedPath::new(path, 1.0, ContentMask { bounds }, black().into());
                assert!(painted.tile_count() > 0, "{icon:?} produced an empty path");
                path_count += 1;
            });
            assert_eq!(path_count, expected_path_count, "{icon:?}");
        }
    }
}
