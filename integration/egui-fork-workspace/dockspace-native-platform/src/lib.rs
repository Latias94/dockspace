//! Platform operations used by the unpublished native host.

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::with_hidden_drawable;
