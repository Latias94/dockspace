//! X11/XTest scenario driver for the physical docking smoke.

#[path = "driver/scenario.rs"]
mod scenario;
#[path = "driver/x11.rs"]
mod x11;

pub(super) use scenario::{Mode, RedockTarget, run};
