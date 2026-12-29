//! The platform owns windows, permission prompts, file selection and public
//! export. No camera data or drawing commands traverse the Android UI thread.
use crate::{config::Endpoint, model::Browse, runtime::Event, view::Screen};
use std::{
    path::PathBuf,
    sync::{Arc, mpsc::Sender},
};
use wgpu::{Instance, Surface, SurfaceTargetUnsafe};
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Microphone,
    VideoInputs,
}

#[allow(dead_code)] // Some system capabilities are platform-specific.
pub enum Output {
    Quit,
    Error(String),
    Background,
    Cursor(Option<bool>),
    Fullscreen(bool),
    Brightness(bool),
    Awake(bool),
    Rate(bool),
    PasteIp,
    Browse(Browse, u64),
    #[cfg(target_os = "android")]
    CancelBrowse,
    Export(PathBuf),
    Prepare(u64, Endpoint, bool),
    Released(u64),
    #[cfg(target_os = "android")]
    UsbStatus(u64),
    #[cfg(target_os = "android")]
    Permission(Access, u16),
    #[cfg(feature = "qa")]
    Metrics(String),
}
pub type Host = Arc<dyn Fn(Output) + Send + Sync>;
pub struct Init {
    pub dir: PathBuf,
    pub guid: [u8; 16],
    pub host: Host,
    #[cfg(feature = "qa")]
    pub qa: Option<crate::qa::Config>,
}
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // Desktop pointer and mobile gesture variants share one protocol.
pub enum Pointer {
    Down,
    Move,
    Up,
    Cancel,
    Leave,
    Double,
    Right,
    Wheel(f32),
    Magnify(f32),
}
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyPress {
    pub code: u32,
    pub ctrl: bool,
    pub repeat: bool,
}
pub struct Window {
    pub handle: usize,
}
#[cfg(target_os = "android")]
impl Drop for Window {
    fn drop(&mut self) {
        #[link(name = "android")]
        unsafe extern "C" {
            fn ANativeWindow_release(window: *mut std::ffi::c_void);
        }
        // SAFETY: the Java callback handed off one acquired ANativeWindow and
        // Attached drops its surface before this reference.
        unsafe { ANativeWindow_release(self.handle as *mut _) };
    }
}
impl Window {
    pub fn surface(&self, instance: &Instance) -> crate::render::Result<Surface<'static>> {
        #[cfg(windows)]
        let target = {
            use wgpu::rwh::{Win32WindowHandle, WindowsDisplayHandle};
            let id =
                std::num::NonZeroIsize::new(self.handle as isize).ok_or("Window unavailable")?;
            // SAFETY: this window class is registered by the executable. Its
            // module stays loaded throughout the Vulkan/DX12 surface lifetime.
            let module = unsafe { windows::Win32::System::LibraryLoader::GetModuleHandleW(None)? };
            let mut handle = Win32WindowHandle::new(id);
            handle.hinstance = std::num::NonZeroIsize::new(module.0 as isize);
            SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(WindowsDisplayHandle::new().into()),
                raw_window_handle: handle.into(),
            }
        };
        #[cfg(target_os = "android")]
        let target = {
            use wgpu::rwh::{AndroidDisplayHandle, AndroidNdkWindowHandle};
            let ptr = std::ptr::NonNull::new(self.handle as *mut _).ok_or("Surface unavailable")?;
            SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(AndroidDisplayHandle::new().into()),
                raw_window_handle: AndroidNdkWindowHandle::new(ptr).into(),
            }
        };
        // SAFETY: moved into Attached, which keeps the backing window valid
        // through presentation. Detach is acknowledged only after dropping it.
        Ok(unsafe { instance.create_surface_unsafe(target)? })
    }
}
pub struct Attached {
    pub display: crate::render::Display,
    pub window: Window,
}
pub fn start(init: Init) -> std::io::Result<Sender<Event>> {
    let (tx, rx) = std::sync::mpsc::channel();
    let control = tx.clone();
    std::thread::Builder::new()
        .name("LUMA Display".into())
        .spawn(move || {
            let host = init.host.clone();
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::runtime::run(init, control, rx)
            }));
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(e)) => host(Output::Error(e.to_string())),
                Err(_) => host(Output::Error(
                    "Не удалось продолжить вывод. Перезапусти LUMA Monitor.".into(),
                )),
            }
            host(Output::Quit);
        })?;
    Ok(tx)
}
pub fn attach(tx: &Sender<Event>, handle: usize, screen: Screen) {
    let _ = tx.send(Event::Attach(Window { handle }, screen));
}
