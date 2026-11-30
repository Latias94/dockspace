//! Observe the first physical keystroke after History docks from Child into Root.

use super::*;

const KEY_TEXT: &str = "z";

#[derive(Default)]
pub(super) struct PartialRedockFocus {
    root_presses: usize,
    started: Option<Instant>,
    verified: bool,
}

impl PartialRedockFocus {
    pub(super) fn before_drag(&mut self, root: &ViewportObservations) {
        self.root_presses = root.primary_presses;
    }

    pub(super) fn request_typing(&mut self) {
        self.started = Some(Instant::now());
        // The driver sends the first printable key on this marker without a
        // focus wait, activation, or a second pointer press.
        eprintln!("editor-native-focus-type: {KEY_TEXT}");
    }

    pub(super) fn advance(
        &mut self,
        app: &NativeExampleApp,
        observed: &EditorObservations,
        child: (egui::ViewportId, u64, SurfaceId),
        original: &BTreeMap<ItemId, String>,
        external: &Receiver<String>,
    ) -> bool {
        let root = observed.root();
        assert_eq!(
            root.primary_presses, self.root_presses,
            "the native release must be followed by keyboard input without a Root click",
        );
        let (child_viewport, child_window, child_surface) = child;
        assert_eq!(
            observed.viewports[&child_viewport].window,
            Some(child_window)
        );
        app.dockspace.with_view(|view| {
            assert_eq!(view.surfaces().count(), 2);
            let history = view.item(HISTORY).expect("History remains open");
            assert_eq!(history.surface(), SURFACE);
            assert_eq!(history.root(), MAIN_ROOT);
            assert!(history.is_active());
            let inspector = view.item(INSPECTOR).expect("Inspector remains open");
            let preview = view.item(PREVIEW).expect("Preview remains open");
            assert!(
                [inspector, preview].iter().all(|sibling| {
                    sibling.surface() == child_surface && sibling.root() == INSPECTOR_ROOT
                }),
                "both original siblings must remain in the same Child",
            );
            assert!(
                inspector.tabs().unwrap().items().eq([PREVIEW, INSPECTOR]),
                "the original Child group must retain its exact tab order",
            );
        });

        if self.verified {
            return match external.try_recv() {
                Ok(line) => {
                    assert_eq!(line, "native-focus-windows-observed");
                    true
                }
                Err(mpsc::TryRecvError::Empty) => false,
                Err(error) => panic!("the external focus observer disconnected: {error}"),
            };
        }
        let changed = app.dockspace.with_panes(|panes| {
            for (&item, before) in original.iter().filter(|(item, _)| **item != HISTORY) {
                assert_eq!(
                    &panes.panes[&item].text, before,
                    "unexpected edit in {item}"
                );
            }
            let history = &panes.panes[&HISTORY];
            let before = &original[&HISTORY];
            if &history.text == before {
                return false;
            }
            assert!(!before.contains(KEY_TEXT));
            let (prefix, suffix) = history
                .text
                .split_once(KEY_TEXT)
                .expect("the first key should insert the probe text in History");
            assert_eq!(&format!("{prefix}{suffix}"), before);
            assert!(root.window.is_some());
            assert_eq!(history.window_id, root.window);
            assert!(history.input.is_some_and(|(viewport, _, focused, _)| {
                viewport == egui::ViewportId::ROOT && focused
            }));
            true
        });
        assert!(
            changed || self.started.unwrap().elapsed() < Duration::from_secs(5),
            "the first keyboard input after the partial redock never reached History in Root; root_focused={}",
            root.focused,
        );
        if changed && app.dockspace.is_quiescent() && app.all_surfaces_presented() {
            self.verified = true;
            eprintln!("editor-native-focus-verified: History in Root received the first key");
        }
        false
    }
}
