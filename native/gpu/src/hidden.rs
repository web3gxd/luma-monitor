//! A test-only HWND, never shown, activated or attached to the user's windows.
use crate::Result;
use std::num::NonZeroIsize;
use wgpu::rwh::{Win32WindowHandle, WindowsDisplayHandle};
use windows::{
    Win32::{
        Foundation::{HINSTANCE, HWND},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::*,
    },
    core::w,
};

pub struct Sink {
    window: HWND,
    instance: HINSTANCE,
}

impl Sink {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        // SAFETY: STATIC is a predefined class. Neither style includes
        // WS_VISIBLE. All handles are used on this thread only.
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let window = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("LUMA surface test"),
                WS_POPUP | WS_DISABLED,
                0,
                0,
                width.try_into()?,
                height.try_into()?,
                None,
                None,
                Some(instance),
                None,
            )?;
            Ok(Self { window, instance })
        }
    }

    pub fn surface(&self, instance: &wgpu::Instance) -> Result<wgpu::Surface<'_>> {
        let mut handle = Win32WindowHandle::new(
            NonZeroIsize::new(self.window.0 as isize).ok_or("null test window")?,
        );
        handle.hinstance = NonZeroIsize::new(self.instance.0 as isize);
        let target = wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: Some(WindowsDisplayHandle::new().into()),
            raw_window_handle: handle.into(),
        };
        // SAFETY: the returned surface borrows the owner of the valid HWND.
        // DestroyWindow only runs once this surface has been released.
        Ok(unsafe { instance.create_surface_unsafe(target)? })
    }

    pub fn consume(&self, _sample: bool) -> Result<Option<Vec<u8>>> {
        let mut message = MSG::default();
        // SAFETY: pump messages for our hidden window on its creating thread.
        // Presentation readback on Windows is done before the swap-chain flip.
        unsafe {
            while PeekMessageW(&mut message, Some(self.window), 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&message);
            }
        }
        Ok(None)
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        // SAFETY: this object exclusively owns the non-Send HWND and outlives its surface.
        unsafe {
            let _ = DestroyWindow(self.window);
        }
    }
}
