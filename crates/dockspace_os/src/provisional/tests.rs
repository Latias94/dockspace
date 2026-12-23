use super::*;
use ApplyStatus::{Applied, Failed, Skipped, Unknown};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Request {
    Input(bool),
    Frame(PhysicalRect),
    Visible(bool),
}
use Request::{Frame, Input, Visible};

#[derive(Default)]
struct Backend {
    requests: Vec<Request>,
    fail: Option<(Request, ApplyStatus)>,
    generation: u64,
    reset_on: Option<Request>,
}

impl Backend {
    fn record(&mut self, request: Request) -> ApplyStatus {
        self.requests.push(request);
        if self.reset_on == Some(request) {
            self.generation += 1;
        }
        if let Some((target, status)) = self.fail
            && request == target
        {
            return status;
        }
        Applied
    }
}

impl ProvisionalBackend for Backend {
    fn connection_generation(&self) -> u64 {
        self.generation
    }
    fn set_visible(&mut self, visible: bool) -> ApplyStatus {
        self.record(Visible(visible))
    }
    fn set_passthrough(&mut self, enabled: bool) -> ApplyStatus {
        self.record(Input(enabled))
    }
    fn set_placement(&mut self, placement: PhysicalRect) -> ApplyStatus {
        self.record(Frame(placement))
    }
}

fn frame(x: f64) -> PhysicalRect {
    PhysicalRect::new(x, 10.0, 200.0, 100.0).unwrap()
}

fn show() -> ProvisionalWindowDesired {
    ProvisionalWindowDesired {
        visible: Some(true),
        placement: Some(frame(-20.0)),
        passthrough: Some(true),
    }
}

#[test]
fn first_show_orders_styles_and_frame_then_skips_confirmed_values() {
    let mut backend = Backend::default();
    let mut state = ProvisionalWindowState::default();
    assert!(
        apply_provisional_delta_with(
            &mut backend,
            &mut state,
            ProvisionalWindowDesired::default()
        )
        .all_ok()
    );
    assert!(!state.native_configured);
    let report = apply_provisional_delta_with(&mut backend, &mut state, show());
    assert!(report.all_ok());
    assert!(state.native_configured);
    assert_eq!(
        backend.requests,
        [Input(true), Frame(frame(-20.0)), Visible(true)]
    );
    backend.requests.clear();
    let report = apply_provisional_delta_with(&mut backend, &mut state, show());
    assert_eq!(
        report,
        ProvisionalApplyReport {
            placement: Skipped,
            visibility: Skipped,
            passthrough: Skipped
        }
    );
    assert!(!report.needs_retry());
    assert_eq!(backend.requests, []);
}

#[test]
fn failed_or_uncertain_input_setup_blocks_show_and_retries_only_missing_steps() {
    for status in [Failed, Unknown] {
        let mut backend = Backend {
            fail: Some((Input(true), status)),
            ..Default::default()
        };
        let mut state = ProvisionalWindowState::default();
        let report = apply_provisional_delta_with(&mut backend, &mut state, show());
        assert_eq!(
            report,
            ProvisionalApplyReport {
                placement: Applied,
                visibility: Skipped,
                passthrough: status
            }
        );
        assert!(report.needs_retry());
        assert_eq!(state.placement, show().placement);
        assert_eq!(state.passthrough, None);
        assert_eq!(state.visible, None);
        assert!(!state.native_configured);
        assert_eq!(backend.requests, [Input(true), Frame(frame(-20.0))]);
        backend.requests.clear();
        backend.fail = None;
        assert!(apply_provisional_delta_with(&mut backend, &mut state, show()).all_ok());
        assert_eq!(backend.requests, [Input(true), Visible(true)]);
        assert!(state.native_configured);
    }
}

#[test]
fn placement_and_visibility_retry_independently() {
    let mut backend = Backend {
        fail: Some((Frame(frame(-20.0)), Failed)),
        ..Default::default()
    };
    let mut state = ProvisionalWindowState::default();
    let report = apply_provisional_delta_with(&mut backend, &mut state, show());
    assert_eq!(report.placement, Failed);
    assert_eq!(report.visibility, Skipped);
    assert_eq!(state.placement, None);
    assert!(!state.native_configured);
    backend.fail = Some((Visible(true), Failed));
    backend.requests.clear();
    let report = apply_provisional_delta_with(&mut backend, &mut state, show());
    assert_eq!(report.visibility, Failed);
    assert_eq!(backend.requests, [Frame(frame(-20.0)), Visible(true)]);
    assert_eq!(state.visible, None);
    backend.fail = None;
    backend.requests.clear();
    assert!(apply_provisional_delta_with(&mut backend, &mut state, show()).all_ok());
    assert_eq!(backend.requests, [Visible(true)]);
}

#[test]
fn failed_hide_prevents_an_interactive_ghost() {
    let mut backend = Backend::default();
    let mut state = ProvisionalWindowState::default();
    assert!(apply_provisional_delta_with(&mut backend, &mut state, show()).all_ok());
    let hide = ProvisionalWindowDesired {
        visible: Some(false),
        placement: Some(frame(90.0)),
        passthrough: Some(false),
    };
    backend.requests.clear();
    backend.fail = Some((Visible(false), Failed));
    let report = apply_provisional_delta_with(&mut backend, &mut state, hide);
    assert!(report.needs_retry());
    assert_eq!(backend.requests, [Visible(false), Frame(frame(90.0))]);
    assert_eq!(state.visible, Some(true));
    assert_eq!(state.passthrough, Some(true));
    backend.requests.clear();
    backend.fail = None;
    assert!(apply_provisional_delta_with(&mut backend, &mut state, hide).all_ok());
    assert_eq!(backend.requests, [Visible(false), Input(false)]);
    assert!(!state.native_configured);
}

#[test]
fn reset_replays_all_properties_and_mid_update_loss_blocks_show() {
    let mut backend = Backend {
        generation: 2,
        ..Default::default()
    };
    let mut state = ProvisionalWindowState::default();
    assert!(apply_provisional_delta_with(&mut backend, &mut state, show()).all_ok());
    backend.requests.clear();
    backend.generation += 1;
    backend.reset_on = Some(Frame(frame(-20.0)));
    let report = apply_provisional_delta_with(&mut backend, &mut state, show());
    assert_eq!(backend.requests, [Input(true), Frame(frame(-20.0))]);
    assert_eq!(report.passthrough, Unknown);
    assert_eq!(report.visibility, Skipped);
    assert!(report.needs_retry());
    assert_eq!(state.connection_generation, 4);
    assert!(!state.native_configured);
    backend.requests.clear();
    backend.reset_on = None;
    assert!(apply_provisional_delta_with(&mut backend, &mut state, show()).all_ok());
    assert_eq!(
        backend.requests,
        [Input(true), Frame(frame(-20.0)), Visible(true)]
    );
    assert!(state.native_configured);
}
