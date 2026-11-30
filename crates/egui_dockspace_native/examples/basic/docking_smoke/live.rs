//! Real pointer-driven tear-off checks for the editor fixture.

use std::io::{self, BufRead as _};
use std::sync::mpsc::{self, Receiver};

use dockspace::{
    geometry::LogicalRect,
    model::{
        DockspaceAxis, DockspaceContainedLayout, DockspaceLayout, DockspaceNode,
        DockspaceRootLayout, DockspaceSurfaceLayout, SurfaceId,
    },
};

use super::super::{INSPECTOR_FLOATING, INSPECTOR_ROOT, MAIN_ROOT};
use super::*;

const NESTED: &str = "Nested preview";
const BEFORE: &str = "live-before";
const AFTER: &str = "live-after";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum LiveCase {
    Outside,
    Foreign,
    DockBack,
    Warm,
    Escape,
    Deactivate,
    Layout,
    Floating,
}

impl LiveCase {
    pub(in super::super) fn from_env() -> Option<Self> {
        Some(
            match std::env::var("EGUI_DOCKSPACE_DOCKING_CASE").ok()?.as_str() {
                "live-outside" => Self::Outside,
                "live-foreign" => Self::Foreign,
                "live-dock-back" => Self::DockBack,
                "live-warm" => Self::Warm,
                "live-escape" => Self::Escape,
                "live-deactivate" => Self::Deactivate,
                "live-layout" => Self::Layout,
                "live-floating" => Self::Floating,
                _ => return None,
            },
        )
    }

    pub(in super::super) fn layout(self) -> DockspaceLayout {
        let middle = match self {
            Self::Layout => {
                let nested = DockspaceNode::split(
                    DockspaceAxis::Horizontal,
                    [
                        (DockspaceNode::tabs([PREVIEW]), 2.0),
                        (DockspaceNode::tabs([PROFILER]), 1.0),
                    ],
                )
                .unwrap()
                .named(NESTED);
                DockspaceNode::central_composed_tabs([
                    DockspaceNode::pane(EDITOR),
                    DockspaceNode::pane(HISTORY),
                    nested,
                    DockspaceNode::pane(INSPECTOR),
                ])
            }
            Self::Floating => DockspaceNode::central_tabs([EDITOR, HISTORY, PROFILER]),
            _ => DockspaceNode::central_tabs([EDITOR, HISTORY, PREVIEW, PROFILER, INSPECTOR]),
        };
        let main = DockspaceNode::split(
            DockspaceAxis::Horizontal,
            [
                (DockspaceNode::tabs([OUTLINE, ASSETS, CONSOLE]), 1.0),
                (middle, 2.0),
            ],
        )
        .unwrap();
        let mut surface =
            DockspaceSurfaceLayout::new(SURFACE, DockspaceRootLayout::new(MAIN_ROOT, main));
        if self == Self::Floating {
            surface = surface.with_contained(DockspaceContainedLayout::new(
                INSPECTOR_FLOATING,
                DockspaceRootLayout::new(INSPECTOR_ROOT, DockspaceNode::tabs([INSPECTOR, PREVIEW])),
                LogicalRect::new(310.0, 110.0, 330.0, 295.0).unwrap(),
            ));
        }
        DockspaceLayout::new([surface]).unwrap()
    }

    fn items(self) -> &'static [ItemId] {
        match self {
            Self::Layout => &[PREVIEW, PROFILER],
            Self::Floating => &[INSPECTOR, PREVIEW],
            _ => &[EDITOR],
        }
    }

    fn displayed(self) -> &'static [ItemId] {
        if self == Self::Floating {
            &[INSPECTOR]
        } else {
            self.items()
        }
    }
}

pub(super) struct LiveSmoke {
    case: LiveCase,
    started: Instant,
    external: Receiver<String>,
    phase: Phase,
    releases: usize,
    focus_losses: usize,
    guide_sent: bool,
    edit_focus_sent: bool,
    baseline_text: BTreeMap<ItemId, String>,
    passive: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Prepare,
    EditSource,
    Drag,
    EditChild(SurfaceId),
    Observe,
}

impl LiveSmoke {
    pub(super) fn new(case: LiveCase) -> Self {
        let (send, external) = mpsc::channel();
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self {
            case,
            started: Instant::now(),
            external,
            phase: Phase::Prepare,
            releases: 0,
            focus_losses: 0,
            guide_sent: false,
            edit_focus_sent: false,
            baseline_text: BTreeMap::new(),
            passive: false,
        }
    }

    pub(super) fn advance(
        &mut self,
        app: &NativeExampleApp,
        observations: &Mutex<EditorObservations>,
    ) -> bool {
        assert!(app.dockspace.error_kind().is_none());
        assert!(
            self.started.elapsed() < Duration::from_secs(45),
            "live {:?} timed out in {:?}; pending={:?}; tabs={:?}; target={:?}; passive={}",
            self.case,
            self.phase,
            app.dockspace.pending_work(),
            observations
                .lock()
                .unwrap()
                .viewports
                .get(&egui::ViewportId::ROOT)
                .map(|root| root.tabs.clone()),
            target_rect(app),
            self.passive,
        );
        if self.phase == Phase::Observe {
            return self
                .external
                .try_recv()
                .is_ok_and(|line| line == "editor-live-observed");
        }
        let observed = observations.lock().unwrap();
        let Some(root) = observed.viewports.get(&egui::ViewportId::ROOT) else {
            return false;
        };
        let settled = app.dockspace.is_quiescent() && app.all_surfaces_presented();
        let editor_text = || {
            app.dockspace
                .with_panes(|panes| panes.panes[&EDITOR].text.clone())
        };
        if matches!(self.phase, Phase::EditSource | Phase::EditChild(_)) && !self.edit_focus_sent {
            self.edit_focus_sent = app.dockspace.with_panes(|panes| {
                let pane = &panes.panes[&EDITOR];
                if let (Some((viewport, _, true, _)), Some(window)) = (pane.input, pane.window_id)
                    && observed.viewports.get(&viewport).is_some_and(|sample| {
                        sample.window == Some(window) && sample.releases > self.releases
                    })
                {
                    eprintln!("editor-live-focused: {viewport:?} {window}");
                    true
                } else {
                    false
                }
            });
        }
        match self.phase {
            Phase::Prepare if settled && self.case == LiveCase::Outside => {
                if announce_edit(app, egui::ViewportId::ROOT, BEFORE) {
                    self.releases = root.releases;
                    self.phase = Phase::EditSource;
                }
            }
            Phase::Prepare | Phase::EditSource
                if settled
                    && (self.case != LiveCase::Outside || editor_text().ends_with(BEFORE)) =>
            {
                if announce_drag(app, root, self.case) {
                    self.baseline_text = drain::text(app);
                    self.releases = root.releases;
                    self.focus_losses = root.focus_losses;
                    self.phase = Phase::Drag;
                }
            }
            Phase::Drag => self.observe_drag(app, &observed, root, settled),
            Phase::EditChild(child) if settled && editor_text().ends_with(AFTER) => {
                self.baseline_text.get_mut(&EDITOR).unwrap().push_str(AFTER);
                self.complete(app, Some(child));
            }
            _ => {}
        }
        false
    }

    fn observe_drag(
        &mut self,
        app: &NativeExampleApp,
        observed: &EditorObservations,
        root: &ViewportObservations,
        settled: bool,
    ) {
        self.passive |= observed.viewports.iter().any(|(viewport, window)| {
            *viewport != egui::ViewportId::ROOT && window.passive_panes == self.case.displayed()
        });
        if !self.guide_sent
            && self.passive
            && root.primary_down
            && matches!(self.case, LiveCase::DockBack | LiveCase::Warm)
            && let Some(target) = target_rect(app)
            && let Some(guide) = root
                .center_guides
                .iter()
                .find(|guide| target.contains(guide.center()))
            && let Some(id) = root.window
        {
            let point = guide.center() * root.scale;
            eprintln!("editor-live-guide: {id} {:.0} {:.0}", point.x, point.y);
            self.guide_sent = true;
        }
        if !settled || !self.passive {
            return;
        }
        if matches!(self.case, LiveCase::Escape | LiveCase::Deactivate) {
            if root.releases > self.releases
                || (self.case == LiveCase::Deactivate
                    && root.focus_losses > self.focus_losses
                    && root.focused)
            {
                self.complete(app, None);
            }
            return;
        }
        if self.case == LiveCase::DockBack {
            if root.releases > self.releases {
                app.dockspace.with_view(|view| {
                    let tabs = view.item(OUTLINE).unwrap().tabs().unwrap();
                    assert!(tabs.items().any(|item| item == EDITOR));
                    assert_eq!(tabs.visible_selected(), Some(EDITOR.into()));
                });
                self.complete(app, None);
            }
            return;
        }
        let child = app
            .dockspace
            .with_view(|view| view.item(self.case.items()[0]).unwrap().surface());
        if child == SURFACE {
            return;
        }
        let title = app
            .dockspace
            .with_panes(|panes| panes.panes[&self.case.displayed()[0]].title);
        let Some((&viewport, window)) = observed.viewports.iter().find(|(id, sample)| {
            **id != egui::ViewportId::ROOT
                && sample.focused
                && sample.window.is_some()
                && sample.tabs.contains_key(title)
        }) else {
            return;
        };
        assert_eq!(self.baseline_text, drain::text(app));
        eprintln!(
            "editor-live-adopted: {viewport:?} {}",
            window.window.unwrap()
        );
        if self.case == LiveCase::Outside {
            assert!(announce_edit(app, viewport, AFTER));
            self.releases = window.releases;
            self.edit_focus_sent = false;
            self.phase = Phase::EditChild(child);
        } else {
            self.complete(app, Some(child));
        }
    }

    fn complete(&mut self, app: &NativeExampleApp, child: Option<SurfaceId>) {
        assert_eq!(self.baseline_text, drain::text(app));
        app.dockspace.with_view(|view| {
            assert_eq!(view.surfaces().count(), 1 + usize::from(child.is_some()));
            for item in [
                OUTLINE, EDITOR, PREVIEW, INSPECTOR, CONSOLE, HISTORY, PROFILER, ASSETS,
            ] {
                let pane = view.item(item).unwrap();
                let expected = child
                    .filter(|_| self.case.items().contains(&item))
                    .unwrap_or(SURFACE);
                assert_eq!(pane.surface(), expected, "tear-off placement of {item}");
            }
            if let Some(child) = child {
                let node = view
                    .surface(child)
                    .unwrap()
                    .main_root()
                    .unwrap()
                    .content()
                    .unwrap();
                if self.case == LiveCase::Layout {
                    let split = node.split().expect("both nested branches moved together");
                    assert_eq!(split.axis(), DockspaceAxis::Horizontal);
                    assert_eq!(
                        split
                            .children()
                            .flat_map(|child| child.items())
                            .collect::<Vec<_>>(),
                        self.case.items()
                    );
                } else if self.case == LiveCase::Floating {
                    assert!(view.contained(INSPECTOR_FLOATING).is_none());
                    let tabs = node.tabs().unwrap();
                    assert_eq!(tabs.items().collect::<Vec<_>>(), self.case.items());
                    assert_eq!(tabs.visible_selected(), Some(INSPECTOR.into()));
                }
            }
        });
        eprintln!(
            "editor-live-complete: {:?} passive-panes={:?} committed-child={child:?}",
            self.case,
            self.case.displayed()
        );
        self.phase = Phase::Observe;
    }
}

fn announce_drag(app: &NativeExampleApp, root: &ViewportObservations, case: LiveCase) -> bool {
    let source = match case {
        LiveCase::Layout => root.tabs.get(NESTED),
        LiveCase::Floating => root.floating_titles.first(),
        _ => root
            .tabs
            .get(app.dockspace.with_panes(|panes| panes.panes[&EDITOR].title)),
    };
    let (Some(source), Some(target), Some(window)) = (source, target_rect(app), root.window) else {
        return false;
    };
    let source = egui::pos2(source.left() + source.width() * 0.35, source.center().y) * root.scale;
    let target = target.center() * root.scale;
    eprintln!(
        "editor-live-ready: {window} {:.0} {:.0} {:.0} {:.0}",
        source.x, source.y, target.x, target.y
    );
    true
}

fn target_rect(app: &NativeExampleApp) -> Option<egui::Rect> {
    app.dockspace
        .with_panes(|panes| panes.panes[&OUTLINE].content.map(|(rect, _)| rect))
}

fn announce_edit(app: &NativeExampleApp, viewport: egui::ViewportId, text: &str) -> bool {
    let Some((window, point)) = app
        .dockspace
        .with_panes(|panes| {
            let pane = &panes.panes[&EDITOR];
            let (owner, bounds, _, scale) = pane.input?;
            (owner == viewport).then(|| {
                (
                    pane.window_id,
                    (bounds.min + egui::vec2(18.0, 18.0)) * scale,
                )
            })
        })
        .and_then(|(window, point)| Some((window?, point)))
    else {
        return false;
    };
    eprintln!(
        "editor-live-edit: {viewport:?} {window} {:.0} {:.0} {text}",
        point.x, point.y
    );
    true
}
