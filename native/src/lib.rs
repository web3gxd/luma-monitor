//! Shared frame and camera code. The JNI adapter is the only layer that knows about Java.
#[cfg(windows)]
pub mod arw;
#[cfg(feature = "host")]
mod bridge;
pub mod frame;
pub mod ptpip;
#[cfg(all(windows, feature = "host"))]
mod thumbnail;
pub mod usb;
