use super::*;

use crate::geometry::LogicalRect;
use crate::graph::command::{ContainedPosition, ContainedRosterSource};
use crate::model::{DockAnchor, DockEdge, DockFraction, DockPlacement};

struct ProductContainedSource {
    root: RootId,
    surface: SurfaceId,
    floating: FloatingPresentationId,
    rect: LogicalRect,
    source: NodeSource,
    roster: ContainedRosterSource,
}

impl ProductContainedSource {
    fn update_rect(&self, rect: LogicalRect) -> ProductActionPlan {
        ProductActionPlan::Command {
            command: WorkspaceCommand::UpdateContainedRect {
                surface: self.surface,
                root: self.root,
                floating: self.floating,
                expected_rect: self.rect,
                rect,
            },
            context: ProductCommandContext::SetContainedRect {
                root: self.root,
                surface: self.surface,
                floating: self.floating,
            },
        }
    }
}

enum ProductFloatSource {
    Item(ItemId),
    Tabs {
        tab: Option<TabKey>,
        source_root: RootId,
        items: Vec<ItemId>,
    },
}

enum ProductFloatOperation {
    Create,
    Rehome,
    Update,
}

impl ProductFloatSource {
    fn context(
        self,
        operation: ProductFloatOperation,
        root: RootId,
        surface: SurfaceId,
        floating: FloatingPresentationId,
    ) -> ProductCommandContext {
        match self {
            Self::Tabs {
                tab,
                source_root,
                items,
            } => ProductCommandContext::FloatTabs {
                tab,
                source_root,
                root,
                surface,
                floating,
                items,
            },
            Self::Item(item) => match operation {
                ProductFloatOperation::Create => ProductCommandContext::FloatCreate {
                    item,
                    root,
                    surface,
                    floating,
                },
                ProductFloatOperation::Rehome => ProductCommandContext::FloatRehome {
                    item,
                    root,
                    surface,
                    floating,
                },
                ProductFloatOperation::Update => ProductCommandContext::FloatUpdate {
                    item,
                    root,
                    surface,
                    floating,
                },
            },
        }
    }
}

impl DockEngine {
    pub(in crate::engine) fn derive_product_root_float_rect(
        &self,
        root: RootId,
        surface: SurfaceId,
    ) -> Result<LogicalRect, DockspaceActionRejection> {
        self.require_product_surface(surface)?;
        let target = self
            .scene()
            .surface(surface)
            .and_then(crate::presentation::scene::SurfaceScene::ready)
            .ok_or(DockspaceActionRejection::PresentationUnavailable { surface })?;
        let bounds = target.plan().bounds();
        let source = match self
            .workspace
            .presentation_for_root(root)
            .ok_or(DockspaceActionRejection::RootUnavailable { root })?
        {
            crate::graph::workspace::RootPresentationOwner::Contained { floating, .. } => self
                .workspace
                .contained_floating(floating)
                .map(|contained| contained.rect)
                .ok_or(DockspaceActionRejection::Conflict)?,
            crate::graph::workspace::RootPresentationOwner::Main {
                surface: source_surface,
            } => self
                .scene()
                .surface(source_surface)
                .and_then(crate::presentation::scene::SurfaceScene::ready)
                .and_then(|scene| scene.plan().layout_facts())
                .and_then(|facts| facts.root(root))
                .map(|facts| facts.bounds())
                .ok_or(DockspaceActionRejection::PresentationUnavailable {
                    surface: source_surface,
                })?,
        };
        self.derive_product_root_float_rect_from_bounds(surface, bounds, source)
    }

    pub(in crate::engine) fn derive_product_root_float_rect_from_plan(
        &self,
        root: RootId,
        surface: SurfaceId,
        plan: &crate::presentation::scene::PresentationPlan,
    ) -> Result<LogicalRect, DockspaceActionRejection> {
        self.require_product_surface(surface)?;
        let source = match self
            .workspace
            .presentation_for_root(root)
            .ok_or(DockspaceActionRejection::RootUnavailable { root })?
        {
            crate::graph::workspace::RootPresentationOwner::Contained {
                surface: owner_surface,
                floating,
            } if owner_surface == surface => plan
                .contained_record(floating)
                .filter(|record| record.root() == root)
                .map(crate::presentation::scene::ContainedRecord::outer_bounds)
                .ok_or(DockspaceActionRejection::PresentationUnavailable { surface })?,
            crate::graph::workspace::RootPresentationOwner::Main {
                surface: owner_surface,
            } if owner_surface == surface => plan
                .layout_facts()
                .and_then(|facts| facts.root(root))
                .map(|facts| facts.bounds())
                .ok_or(DockspaceActionRejection::PresentationUnavailable { surface })?,
            crate::graph::workspace::RootPresentationOwner::Main {
                surface: owner_surface,
            }
            | crate::graph::workspace::RootPresentationOwner::Contained {
                surface: owner_surface,
                ..
            } => {
                return Err(DockspaceActionRejection::PresentationUnavailable {
                    surface: owner_surface,
                });
            }
        };
        self.derive_product_root_float_rect_from_bounds(surface, plan.bounds(), source)
    }

    fn derive_product_root_float_rect_from_bounds(
        &self,
        surface: SurfaceId,
        bounds: LogicalRect,
        source: LogicalRect,
    ) -> Result<LogicalRect, DockspaceActionRejection> {
        let minimum = self.presentation_config().minimum_floating_size();
        let width = source
            .width()
            .min(bounds.width() * 0.72)
            .max(minimum.width())
            .min(bounds.width());
        let height = source
            .height()
            .min(bounds.height() * 0.72)
            .max(minimum.height())
            .min(bounds.height());
        let requested = LogicalRect::new(
            bounds.x() + (bounds.width() - width) * 0.5,
            bounds.y() + (bounds.height() - height) * 0.5,
            width,
            height,
        )
        .map_err(|_| DockspaceActionRejection::Conflict)?;
        clamp_contained_rect(surface, bounds, requested, minimum)
            .map_err(|_| DockspaceActionRejection::Conflict)
    }

    pub(in crate::engine) fn compile_product_dock_back(
        &self,
        root: RootId,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        let crate::graph::workspace::RootPresentationOwner::Contained { surface, .. } = self
            .workspace
            .presentation_for_root(root)
            .ok_or(DockspaceActionRejection::RootUnavailable { root })?
        else {
            return Err(DockspaceActionRejection::DockBackUnavailable { root });
        };
        let placement = self.derive_product_dock_back_placement(root, surface)?;
        self.compile_product_root_move(root, placement, crate::model::TabGroupDockMode::MergeTabs)
    }

    fn derive_product_dock_back_placement(
        &self,
        root: RootId,
        surface: SurfaceId,
    ) -> Result<DockPlacement, DockspaceActionRejection> {
        let presentation = self
            .workspace
            .surface(surface)
            .ok_or(DockspaceActionRejection::DockBackUnavailable { root })?;
        match presentation.main_root {
            None => Ok(DockPlacement::Main(surface)),
            Some(target_root) => {
                let source = self
                    .workspace
                    .root(root)
                    .and_then(|record| self.workspace.node(record.node))
                    .ok_or(DockspaceActionRejection::DockBackUnavailable { root })?;
                if matches!(source, Node::Split { .. }) {
                    let fraction = DockFraction::new(self.presentation_config().dock_fraction())
                        .map_err(|_| DockspaceActionRejection::DockBackUnavailable { root })?;
                    return Ok(DockPlacement::OuterEdge {
                        root: target_root,
                        edge: DockEdge::Right,
                        fraction,
                    });
                }
                self.product_center_placement(root, target_root)
            }
        }
    }

    pub(in crate::engine) fn derive_product_directional_dock_placement(
        &self,
        root: RootId,
        edge: Option<DockEdge>,
    ) -> Result<DockPlacement, DockspaceActionRejection> {
        let target_surface = match self
            .workspace
            .presentation_for_root(root)
            .ok_or(DockspaceActionRejection::RootUnavailable { root })?
        {
            crate::graph::workspace::RootPresentationOwner::Contained { surface, .. } => surface,
            crate::graph::workspace::RootPresentationOwner::Main { .. } => self
                .native_main_dock_back_target(root)?
                .ok_or(DockspaceActionRejection::DockBackUnavailable { root })?,
        };
        let target_root = self
            .workspace
            .surface(target_surface)
            .ok_or(DockspaceActionRejection::SurfaceUnavailable {
                surface: target_surface,
            })?
            .main_root;

        match (edge, target_root) {
            (None, None) => Ok(DockPlacement::Main(target_surface)),
            (Some(_), None) => Err(DockspaceActionRejection::MainSurfaceUnavailable {
                surface: target_surface,
            }),
            (None, Some(target_root)) => self.product_center_placement(root, target_root),
            (Some(edge), Some(target_root)) => {
                if target_root == root {
                    return Err(DockspaceActionRejection::DockBackUnavailable { root });
                }
                let fraction = DockFraction::new(self.presentation_config().dock_fraction())
                    .map_err(|_| DockspaceActionRejection::DockBackUnavailable { root })?;
                Ok(DockPlacement::OuterEdge {
                    root: target_root,
                    edge,
                    fraction,
                })
            }
        }
    }

    fn product_center_placement(
        &self,
        source_root: RootId,
        target_root: RootId,
    ) -> Result<DockPlacement, DockspaceActionRejection> {
        if source_root == target_root {
            return Err(DockspaceActionRejection::DockBackUnavailable { root: source_root });
        }
        let target = self
            .workspace
            .root(target_root)
            .ok_or(DockspaceActionRejection::DockBackUnavailable { root: source_root })?;
        if target
            .central
            .is_some_and(|node| self.workspace.node_has_visible_content(node))
        {
            return Ok(DockPlacement::Center(DockAnchor::Central(target_root)));
        }
        let items = self.workspace.collect_items_in_subtree(target.node);
        if let Some(item) = items
            .iter()
            .copied()
            .find(|item| !self.workspace.item_is_hidden(*item))
        {
            return Ok(DockPlacement::Center(DockAnchor::Item(item)));
        }
        // A completely hidden destination still owns its layout slots. An
        // explicit center command can make one useful again with arriving content.
        if target.central.is_some() {
            return Ok(DockPlacement::Center(DockAnchor::Central(target_root)));
        }
        items
            .first()
            .copied()
            .map(|item| DockPlacement::Center(DockAnchor::Item(item)))
            .ok_or(DockspaceActionRejection::DockBackUnavailable { root: source_root })
    }

    pub(in crate::engine) fn compile_product_root_float(
        &self,
        root: RootId,
        surface: SurfaceId,
        rect: LogicalRect,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        self.require_product_surface(surface)?;
        let (source, payload, items) = self.capture_product_root_payload(root)?;
        let complete = self
            .capture_complete_root_payload(&payload)?
            .filter(|complete| complete == &source)
            .ok_or(DockspaceActionRejection::Conflict)?;
        let floating = match self
            .workspace
            .presentation_for_root(root)
            .ok_or(DockspaceActionRejection::Conflict)?
        {
            crate::graph::workspace::RootPresentationOwner::Contained {
                surface: current_surface,
                ..
            } if current_surface == surface => return Err(DockspaceActionRejection::Conflict),
            crate::graph::workspace::RootPresentationOwner::Contained { floating, .. } => floating,
            crate::graph::workspace::RootPresentationOwner::Main { .. } => {
                self.next_product_floating()?
            }
        };
        Ok(ProductActionPlan::Command {
            command: WorkspaceCommand::RehomeRoot {
                source: complete,
                target: RootPresentationTarget::Contained {
                    surface,
                    floating,
                    rect,
                    position: ContainedPosition::Front,
                },
            },
            context: ProductCommandContext::FloatRootRehome {
                root,
                surface,
                floating,
                items,
            },
        })
    }

    pub(super) fn compile_product_float(
        &self,
        item: ItemId,
        surface: SurfaceId,
        rect: LogicalRect,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        let item_source = self.capture_product_item(item)?;
        self.compile_product_float_payload(
            MovePayload::Item(item_source),
            ProductFloatSource::Item(item),
            surface,
            rect,
        )
    }

    pub(super) fn compile_product_tabs_float(
        &self,
        group: &PreparedTabsGroup,
        surface: SurfaceId,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        let (source, items) = self.capture_product_tabs(group)?;
        let source_root = source.root();
        let rect = self.derive_product_root_float_rect(source_root, surface)?;
        self.compile_product_float_payload(
            MovePayload::Tabs(source),
            ProductFloatSource::Tabs {
                tab: None,
                source_root,
                items,
            },
            surface,
            rect,
        )
    }

    pub(super) fn compile_product_tab_float(
        &self,
        tab: &PreparedTab,
        surface: SurfaceId,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        let (payload, items) = self.capture_product_tab(tab)?;
        let source_root = tab.source.root();
        let rect = self.derive_product_root_float_rect(source_root, surface)?;
        self.compile_product_float_payload(
            payload,
            ProductFloatSource::Tabs {
                tab: Some(tab.key()),
                source_root,
                items,
            },
            surface,
            rect,
        )
    }

    fn compile_product_float_payload(
        &self,
        payload: MovePayload,
        source: ProductFloatSource,
        surface: SurfaceId,
        rect: LogicalRect,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        self.require_product_surface(surface)?;
        let source_root = match &payload {
            MovePayload::Item(source) => source.root(),
            MovePayload::Tabs(source) | MovePayload::Subtree(source) => source.root(),
        };
        let Some(root_source) = self.capture_complete_root_payload(&payload)? else {
            let root = self.next_product_root()?;
            let floating = self.next_product_floating()?;
            return Ok(ProductActionPlan::Command {
                command: WorkspaceCommand::CreateContainedRoot {
                    surface,
                    root,
                    floating,
                    rect,
                    position: ContainedPosition::Front,
                    content: RootContent::Move(payload),
                },
                context: source.context(ProductFloatOperation::Create, root, surface, floating),
            });
        };

        let owner = self
            .workspace
            .presentation_for_root(source_root)
            .ok_or(DockspaceActionRejection::Conflict)?;
        match owner {
            crate::graph::workspace::RootPresentationOwner::Contained {
                surface: current_surface,
                floating,
            } if current_surface == surface => {
                let contained = self.capture_product_contained_root(source_root)?;
                Ok(ProductActionPlan::Command {
                    command: WorkspaceCommand::UpdateContainedPresentation {
                        source: contained.source,
                        floating,
                        expected_rect: contained.rect,
                        expected_roster: contained.roster,
                        rect,
                        position: ContainedPosition::Front,
                    },
                    context: source.context(
                        ProductFloatOperation::Update,
                        source_root,
                        surface,
                        floating,
                    ),
                })
            }
            crate::graph::workspace::RootPresentationOwner::Contained { floating, .. } => {
                Ok(ProductActionPlan::Command {
                    command: WorkspaceCommand::RehomeRoot {
                        source: root_source,
                        target: RootPresentationTarget::Contained {
                            surface,
                            floating,
                            rect,
                            position: ContainedPosition::Front,
                        },
                    },
                    context: source.context(
                        ProductFloatOperation::Rehome,
                        source_root,
                        surface,
                        floating,
                    ),
                })
            }
            crate::graph::workspace::RootPresentationOwner::Main { .. } => {
                let floating = self.next_product_floating()?;
                Ok(ProductActionPlan::Command {
                    command: WorkspaceCommand::RehomeRoot {
                        source: root_source,
                        target: RootPresentationTarget::Contained {
                            surface,
                            floating,
                            rect,
                            position: ContainedPosition::Front,
                        },
                    },
                    context: source.context(
                        ProductFloatOperation::Rehome,
                        source_root,
                        surface,
                        floating,
                    ),
                })
            }
        }
    }

    pub(super) fn compile_product_contained_raise(
        &self,
        item: ItemId,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        let contained = self.capture_product_contained(item)?;
        Ok(ProductActionPlan::Command {
            command: WorkspaceCommand::RaiseContained {
                source: contained.source,
                floating: contained.floating,
                expected_roster: contained.roster,
            },
            context: ProductCommandContext::RaiseContained {
                root: contained.root,
                surface: contained.surface,
                floating: contained.floating,
            },
        })
    }

    pub(super) fn compile_product_contained_bring_into_view(
        &self,
        item: ItemId,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        let contained = self.capture_product_contained(item)?;
        let ready = self
            .scene()
            .surface(contained.surface)
            .and_then(crate::presentation::scene::SurfaceScene::ready)
            .filter(|ready| ready.stamp().requirement().workspace_epoch() == self.version().epoch())
            .ok_or(DockspaceActionRejection::PresentationUnavailable {
                surface: contained.surface,
            })?;
        let minimum = ready
            .plan()
            .contained_minimums()
            .iter()
            .find(|minimum| minimum.floating() == contained.floating)
            .map(|minimum| minimum.minimum_size())
            .ok_or(DockspaceActionRejection::Conflict)?;
        let rect = clamp_contained_rect(
            contained.surface,
            ready.plan().bounds(),
            contained.rect,
            minimum,
        )
        .map_err(|_| DockspaceActionRejection::Conflict)?;
        Ok(contained.update_rect(rect))
    }

    pub(super) fn compile_product_contained_fit(
        &self,
        root: RootId,
        surface: SurfaceId,
        bounds: LogicalRect,
    ) -> Result<ProductActionPlan, DockspaceActionRejection> {
        self.require_product_surface(surface)?;
        let contained = self.capture_product_contained_root(root)?;
        if contained.surface != surface {
            return Err(DockspaceActionRejection::Conflict);
        }
        let rect = contained.rect;
        if bounds.contains(rect.min())
            && rect.max().x() <= bounds.max().x()
            && rect.max().y() <= bounds.max().y()
        {
            return Ok(contained.update_rect(rect));
        }

        // Use the chrome alone so fitting also works before fresh pane measurements.
        let config = self.presentation_config();
        let borders = 2.0 * config.floating_border_width();
        let resize_sides = 2.0 * config.floating_resize_extent();
        let controls = 2.0 * config.tab_close_extent();
        let gaps = 3.0 * config.tab_horizontal_padding();
        let grip = config.tab_close_extent().max(1.0);
        let minimum = LogicalSize::new(
            borders + resize_sides + controls + gaps + grip,
            borders + config.floating_title_height(),
        )
        .map_err(|_| DockspaceActionRejection::Conflict)?;
        let rect = clamp_contained_rect(surface, bounds, rect, minimum)
            .map_err(|_| DockspaceActionRejection::Conflict)?;
        Ok(contained.update_rect(rect))
    }

    fn capture_product_contained(
        &self,
        item: ItemId,
    ) -> Result<ProductContainedSource, DockspaceActionRejection> {
        let item_source = self.capture_product_item(item)?;
        self.capture_product_contained_root(item_source.root())
            .map_err(|_| DockspaceActionRejection::ItemNotContained { item })
    }

    fn capture_product_contained_root(
        &self,
        root: RootId,
    ) -> Result<ProductContainedSource, DockspaceActionRejection> {
        let crate::graph::workspace::RootPresentationOwner::Contained { surface, floating } = self
            .workspace
            .presentation_for_root(root)
            .ok_or(DockspaceActionRejection::Conflict)?
        else {
            return Err(DockspaceActionRejection::Conflict);
        };
        let root_record = self
            .workspace
            .root(root)
            .ok_or(DockspaceActionRejection::Conflict)?;
        let source = self
            .workspace
            .capture_node_source(root, root_record.node)
            .map_err(|_| DockspaceActionRejection::Conflict)?;
        let rect = self
            .workspace
            .contained_floating(floating)
            .filter(|contained| contained.root == root)
            .map(|contained| contained.rect)
            .ok_or(DockspaceActionRejection::Conflict)?;
        let roster = self
            .workspace
            .capture_contained_roster(surface)
            .map_err(|_| DockspaceActionRejection::Conflict)?;
        Ok(ProductContainedSource {
            root,
            surface,
            floating,
            rect,
            source,
            roster,
        })
    }

    fn require_product_surface(&self, surface: SurfaceId) -> Result<(), DockspaceActionRejection> {
        self.workspace
            .surface(surface)
            .map(|_| ())
            .ok_or(DockspaceActionRejection::SurfaceUnavailable { surface })
    }

    fn next_product_floating(&self) -> Result<FloatingPresentationId, DockspaceActionRejection> {
        self.prepare_presentation_floating_identity()
            .ok_or(DockspaceActionRejection::IdentityExhausted)
    }
}
