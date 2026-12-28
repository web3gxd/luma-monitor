#![windows_subsystem = "windows"]
#[cfg(windows)]
fn main() {
    luma_monitor::windows_host::launch();
}
#[cfg(not(windows))]
fn main() {}
