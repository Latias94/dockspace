//! Close policy, tab batches, and approval of close requests.

use std::ops::ControlFlow;

use dockspace::{
    CloseDecision, CloseOutcome, ClosePolicy, CloseResolution, CloseScope, CloseToken, DockError,
    ItemId, LayoutDirection, NodeId, RootId, SurfaceId, TabKey, TabSelection,
};
use gpui::{App, Context, Window};

use super::DockWorkspace;

impl DockWorkspace {
    /// Returns whether `key` can be closed by the user, unifying core [`ClosePolicy`] with
    /// [`DockPanel::closable`](crate::DockPanel::closable).
    #[must_use]
    pub fn can_close_tab_key(&self, key: TabKey, cx: &App) -> bool {
        self.can_close_scope(key.close_scope(), cx)
    }

    pub(crate) fn can_close_scope(&self, scope: CloseScope, cx: &App) -> bool {
        self.can_close_scope_with(scope, |item| {
            self.panels
                .get(&item)
                .is_none_or(|panel| panel.closable(cx))
        })
    }

    pub(crate) fn can_close_scope_in_chrome(&self, scope: CloseScope, cx: &App) -> bool {
        self.can_close_scope_with(scope, |item| {
            self.detached_panel(item).map_or_else(
                || {
                    self.panels
                        .get(&item)
                        .is_none_or(|panel| panel.closable(cx))
                },
                |detached| detached.closable,
            )
        })
    }

    fn can_close_scope_with(&self, scope: CloseScope, closable: impl Fn(ItemId) -> bool) -> bool {
        if let CloseScope::Item(item) = scope {
            return self.dockspace.can_close_item(item).is_ok() && closable(item);
        }
        // Explicit primary close requests close the contents of persistent containers.
        // Core's interactive preflight excludes these scopes, including during shutdown.
        let primary = self.dockspace.primary_surface();
        let persistent = scope == CloseScope::Surface(primary)
            || matches!(scope, CloseScope::Root(root) if self.dockspace.main_root(primary) == Some(root));
        if !persistent && self.dockspace.can_close_scope(scope).is_err() {
            return false;
        }
        let policy = self.dockspace.policy();
        !policy.locked
            && matches!(
                self.dockspace.visit_scope_items(scope, |item| {
                    if (persistent && policy.effective_close(item) == ClosePolicy::Disabled)
                        || !closable(item)
                    {
                        ControlFlow::Break(())
                    } else {
                        ControlFlow::Continue(())
                    }
                }),
                Ok(ControlFlow::Continue(()))
            )
    }

    pub(crate) fn tab_is_dirty(&self, key: TabKey, cx: &App) -> bool {
        let dirty = |item| {
            self.detached_panel(item).map_or_else(
                || {
                    self.panels
                        .get(&item)
                        .is_some_and(|panel| panel.is_dirty(cx))
                },
                |detached| detached.dirty,
            )
        };
        matches!(
            self.dockspace.visit_scope_items(key.close_scope(), |item| {
                if dirty(item) {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            }),
            Ok(ControlFlow::Break(()))
        )
    }

    /// Requests closing every visible closable tab in `tabs_node` except `keep`.
    pub fn close_other_tabs(
        &mut self,
        tabs_node: NodeId,
        keep: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab_batch(tabs_node, TabSelection::Others(keep), window, cx);
    }

    /// Requests closing every visible closable tab physically to the right of `anchor`.
    pub fn close_tabs_to_right(
        &mut self,
        tabs_node: NodeId,
        anchor: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab_batch(tabs_node, TabSelection::RightOf(anchor), window, cx);
    }

    /// Requests closing every visible closable tab in `tabs_node`.
    pub fn close_all_tabs(
        &mut self,
        tabs_node: NodeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_tab_batch(tabs_node, TabSelection::All, window, cx);
    }

    fn close_tab_batch(
        &mut self,
        tabs_node: NodeId,
        batch: TabSelection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ensure_bound_core(cx);
        for scope in self.tab_batch_scopes(tabs_node, batch, cx) {
            let _ = self.request_close(scope, window, cx);
        }
    }

    pub(crate) fn can_close_tab_batch(
        &self,
        tabs_node: NodeId,
        batch: TabSelection,
        cx: &App,
    ) -> bool {
        self.primary_close.is_none()
            && self
                .tab_batch_scopes(tabs_node, batch, cx)
                .into_iter()
                .any(|scope| self.can_close_scope_in_chrome(scope, cx))
    }

    fn tab_batch_scopes(
        &self,
        tabs_node: NodeId,
        batch: TabSelection,
        cx: &App,
    ) -> Vec<CloseScope> {
        let Some(members) = self.dockspace.tabs_members(tabs_node) else {
            return Vec::new();
        };
        let direction =
            if matches!(batch, TabSelection::RightOf(_)) && self.tab_bar_is_rtl(tabs_node, cx) {
                LayoutDirection::Rtl
            } else {
                LayoutDirection::Ltr
            };
        dockspace::select_tab_keys(&members, batch, direction)
            .into_iter()
            .map(TabKey::close_scope)
            .collect()
    }

    /// Requests closing a tab key (`Item` or nested `Layout` tab), running approval hooks if needed.
    ///
    /// Honors both core [`ClosePolicy`] and [`DockPanel::closable`](crate::DockPanel::closable).
    pub fn request_close_tab_key(
        &mut self,
        key: TabKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.request_close(key.close_scope(), window, cx);
    }

    /// Requests closing an entire docking root (e.g. a contained floating frame).
    pub fn request_close_root(
        &mut self,
        root: RootId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = self.request_close(CloseScope::Root(root), window, cx);
    }

    /// Requests closing an entire pop-out surface (invoked from `on_window_should_close`).
    ///
    /// Returns `true` for immediate close and `false` when vetoed or awaiting approval.
    pub fn request_close_surface(
        &mut self,
        surface: SurfaceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.request_close(CloseScope::Surface(surface), window, cx) {
            Ok(CloseOutcome::Closed { .. }) => true,
            Ok(CloseOutcome::Pending(_) | CloseOutcome::Vetoed) | Err(_) => false,
        }
    }

    /// Requests closing `scope`, scheduling per-panel `on_close_request` hooks and optional
    /// app-level close handlers outside the [`DockWorkspace`] borrow on the owning window.
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        self.ensure_bound_core(cx);
        if self.primary_close.is_some() || !self.can_close_scope(scope, cx) {
            return Ok(CloseOutcome::Vetoed);
        }
        let already_pending = self
            .dockspace
            .pending_close_plans()
            .iter()
            .any(|plan| plan.scope == scope);
        let outcome = self.dockspace.request_close(scope)?;
        if let CloseOutcome::Pending(plan) = &outcome
            && !already_pending
        {
            self.dispatch_close_plan(plan.clone(), window, cx);
        }
        self.sync_and_notify(cx);
        Ok(outcome)
    }

    /// Resolves a pending [`CloseToken`] (e.g. from an async confirmation `Dialog`).
    pub fn resolve_close(
        &mut self,
        token: CloseToken,
        decision: CloseDecision,
        cx: &mut Context<Self>,
    ) -> CloseResolution {
        self.ensure_bound_core(cx);
        if let Some(resolution) = self.resolve_primary_close(token, decision, cx) {
            return resolution;
        }
        if !self.dockspace.is_close_token_valid(token) {
            return CloseResolution::Stale;
        }
        let decision = if decision == CloseDecision::Approve {
            let scope = self
                .dockspace
                .pending_close_plans()
                .into_iter()
                .find(|plan| {
                    plan.pending_items
                        .iter()
                        .any(|approval| approval.token == token)
                })
                .map(|plan| plan.scope);
            let Some(scope) = scope else {
                return CloseResolution::Stale;
            };
            if self.can_close_scope(scope, cx) {
                decision
            } else {
                CloseDecision::Veto
            }
        } else {
            decision
        };
        let res = self.dockspace.resolve_close(token, decision);
        self.sync_and_notify(cx);
        res
    }
}
