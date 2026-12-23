#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

pub mod actions;
#[cfg(feature = "chrome")]
#[cfg_attr(docsrs, doc(cfg(feature = "chrome")))]
pub use dockspace_chrome::a11y;
#[cfg(feature = "chrome")]
#[cfg_attr(docsrs, doc(cfg(feature = "chrome")))]
pub mod chrome_input;
pub mod close;
pub mod drag;
pub mod drop_guard;
pub mod focus;
pub mod gesture;
pub mod menus;
#[cfg(feature = "multiview")]
#[cfg_attr(docsrs, doc(cfg(feature = "multiview")))]
pub mod placement;
pub mod press;
pub mod session;
pub mod timing;
pub mod windows;
