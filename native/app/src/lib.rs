//! LUMA Monitor · native application shared between Windows and Android.
#![cfg_attr(feature = "qa", recursion_limit = "256")]
pub mod charts;
#[cfg(any(test, feature = "qa"))]
pub mod checks;
mod compositor;
pub mod config;
pub mod model;
pub mod paint;
pub mod render;
#[cfg(windows)]
pub mod studio;
pub mod ui;
pub mod view;
pub const RESOLVE: &[u8; 33 * 33 * 33 * 3] =
    include_bytes!(concat!(env!("OUT_DIR"), "/resolve.rgb"));
pub(crate) const BUILD_LABEL: &str = concat!(
    "LUMA Native ",
    env!("CARGO_PKG_VERSION"),
    " · ",
    env!("LUMA_BUILD_REVISION")
);
pub const DEMO: &[u8] = include_bytes!("../../../web/teton.jpg");

mod camera;
mod runtime;
#[cfg(windows)]
mod session;
mod system;
mod takes;
mod timing;
#[cfg(feature = "qa")]
pub use runtime::qa;
#[cfg(target_os = "android")]
mod android;
#[cfg(windows)]
pub mod windows_host;
