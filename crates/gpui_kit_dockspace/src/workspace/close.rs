//! Close policy, tab batches, and approval of close requests.

use std::ops::ControlFlow;

use dockspace::{
    CloseDecision, CloseOutcome, CloseResolution, CloseScope, CloseToken, DockError, ItemId,
    LayoutDirection, NodeId, PendingOrigin, RootId, SurfaceId, TabKey, TabSelection,
};
use gpui::{App, Context, Window};

use super::DockWorkspace;
use dockspace_host::{actions::TabCloseCandidates, close::CloseAuthority};

impl DockWorkspace {
    /// Returns whether `key` can be closed by the user, unifying core [`dockspace::ClosePolicy`] with
    /// [`DockPanel::closable`](crate::DockPanel::closable).
    #[must_use]
    pub fn can_close_tab_key(&self, key: TabKey, cx: &App) -> bool {
        self.can_close_scope(key.close_scope(), cx)
    }

    pub(crate) fn can_close_scope(&self, scope: CloseScope, cx: &App) -> bool {
        self.dockspace.can_close_for_shutdown(scope).is_ok()
            && self.panels_allow_close(scope, |item| {
                self.panels
                    .get(&item)
                    .is_none_or(|panel| panel.closable(cx))
            })
    }

    pub(crate) fn can_close_scope_in_chrome(&self, scope: CloseScope, cx: &App) -> bool {
        self.dockspace.can_close_scope(scope).is_ok()
            && self.panels_allow_close(scope, |item| {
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

    fn panels_allow_close(&self, scope: CloseScope, closable: impl FnMut(ItemId) -> bool) -> bool {
        self.dockspace
            .all_in_scope(scope, closable)
            .unwrap_or(false)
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
            let _ = self.request_interactive_close(scope, window, cx);
        }
    }

    pub(crate) const fn has_primary_close(&self) -> bool {
        self.primary_close.is_some()
    }

    fn tab_batch_scopes(
        &self,
        tabs_node: NodeId,
        batch: TabSelection,
        cx: &App,
    ) -> impl Iterator<Item = CloseScope> + use<> {
        let direction =
            if matches!(batch, TabSelection::RightOf(_)) && self.tab_bar_is_rtl(tabs_node, cx) {
                LayoutDirection::Rtl
            } else {
                LayoutDirection::Ltr
            };
        TabCloseCandidates::capture(&self.dockspace, tabs_node, batch, direction)
            .keys
            .into_iter()
            .map(TabKey::close_scope)
    }

    /// Requests closing a tab key (`Item` or nested `Layout` tab), running approval hooks if needed.
    ///
    /// Honors both core [`dockspace::ClosePolicy`] and [`DockPanel::closable`](crate::DockPanel::closable).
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

    /// Defers a close request until the current GPUI entity update has returned.
    ///
    /// A panel can call this through its workspace from its own listener. The request
    /// checks live close policy and is discarded if the document or scope changed.
    pub fn defer_request_close(
        &self,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let weak = cx.weak_entity();
        let session = self.current_session();
        let origin = self.instance_for_window(window.window_handle().window_id());
        let Some(items) = self.close_bindings(scope) else {
            return;
        };
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |ws, cx| {
                if ws.core_is_current()
                    && ws.current_session() == session
                    && origin.is_none_or(|instance| ws.matches_window(instance, window))
                    && ws.close_bindings(scope).as_ref() == Some(&items)
                {
                    let _ = ws.request_close(scope, window, cx);
                }
            });
        });
    }

    fn close_bindings(&self, scope: CloseScope) -> Option<Vec<super::PanelBinding>> {
        let mut items = Vec::new();
        let _ = self
            .dockspace
            .visit_scope_items(scope, |item| {
                items.push(self.panel_binding(item));
                ControlFlow::<()>::Continue(())
            })
            .ok()?;
        Some(items)
    }

    /// Requests closing `scope`, scheduling per-panel `on_close_request` hooks and optional
    /// app-level close handlers outside the [`DockWorkspace`] borrow on the owning window.
    ///
    /// Closeability is read synchronously. Do not hold a mutable GPUI borrow of any
    /// affected panel. Inside a panel listener use [`Self::defer_request_close`].
    pub fn request_close(
        &mut self,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        self.request_with_authority(scope, CloseAuthority::Explicit, window, cx)
    }

    pub(crate) fn request_interactive_close(
        &mut self,
        scope: CloseScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        self.request_with_authority(scope, CloseAuthority::Interactive, window, cx)
    }

    fn request_with_authority(
        &mut self,
        scope: CloseScope,
        authority: CloseAuthority,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<CloseOutcome, DockError> {
        self.ensure_bound_core(cx);
        self.cancel_stale_primary_close();
        let allowed = self.can_close_scope(scope, cx);
        let result = self
            .close
            .request(&mut self.dockspace, scope, authority, allowed)?;
        let outcome = result.outcome;
        if let CloseOutcome::Pending(plan) = &outcome
            && result.pending_origin == Some(PendingOrigin::Created)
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
        let Some(scope) = self.dockspace.scope_for_token(token) else {
            return CloseResolution::Stale;
        };
        let allowed = self.approval_allowed(scope, cx);
        let result = self.resolve_checked(token, decision, allowed, cx);
        self.sync_and_notify(cx);
        result
    }
}
