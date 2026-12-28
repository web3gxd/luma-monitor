//! Desktop clean feed. No browser, Java runtime or socket in this process.
//! The parent supplies calibration and a single length-prefixed JPEG per request.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    if let Err(e) = desktop::run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}

#[cfg(windows)]
mod desktop {
    use luma_render::{
        player::{Player, Status},
        reference::Settings,
    };
    use std::{
        io::{self, Read, Write},
        num::NonZeroIsize,
        sync::mpsc,
        time::{Duration, Instant},
    };
    use wgpu::{
        rwh::{Win32WindowHandle, WindowsDisplayHandle},
        *,
    };
    use windows::{
        Win32::{
            Foundation::{HINSTANCE, HWND},
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::*,
        },
        core::w,
    };
    type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

    struct Window(HWND);
    impl Drop for Window {
        fn drop(&mut self) {
            // SAFETY: this thread owns the HWND and the surface was dropped first.
            unsafe {
                let _ = DestroyWindow(self.0);
            }
        }
    }

    impl Window {
        fn new(size: [u32; 2]) -> Result<Self> {
            // SAFETY: use an initially hidden Win32 predefined class on its creating thread.
            unsafe {
                Ok(Self(CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("LUMA Monitor"),
                    WS_POPUP | WS_CLIPSIBLINGS,
                    0,
                    0,
                    size[0] as i32,
                    size[1] as i32,
                    None,
                    None,
                    Some(HINSTANCE(GetModuleHandleW(None)?.0)),
                    None,
                )?))
            }
        }
        fn surface(&self, instance: &Instance) -> Result<Surface<'_>> {
            let mut handle =
                Win32WindowHandle::new(NonZeroIsize::new(self.0.0 as isize).ok_or("window")?);
            // The same module was passed to CreateWindowExW. Vulkan needs both handles.
            handle.hinstance = NonZeroIsize::new(unsafe { GetModuleHandleW(None)? }.0 as isize);
            // SAFETY: the borrow holds the HWND until Output has been destroyed.
            Ok(unsafe {
                instance.create_surface_unsafe(SurfaceTargetUnsafe::RawHandle {
                    raw_display_handle: Some(WindowsDisplayHandle::new().into()),
                    raw_window_handle: handle.into(),
                })?
            })
        }
        fn active(&self, owner: Option<HWND>) -> bool {
            // Intercept close before DefWindowProc can destroy an active swap chain.
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, Some(self.0), 0, 0, PM_REMOVE).as_bool() {
                    match msg.message {
                        WM_CLOSE | WM_QUIT | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_DISPLAYCHANGE => {
                            return false;
                        }
                        WM_KEYDOWN if matches!(msg.wParam.0, 27 | 9 | 32) => return false,
                        WM_SYSCOMMAND if msg.wParam.0 & 0xfff0 == SC_CLOSE as usize => {
                            return false;
                        }
                        _ => {
                            DispatchMessageW(&msg);
                        }
                    }
                }
                owner.is_none_or(|host| GetForegroundWindow() == host)
            }
        }
    }

    fn reply(byte: u8) -> io::Result<()> {
        let mut out = io::stdout().lock();
        out.write_all(&[byte])?;
        out.flush()
    }

    pub fn run() -> Result<()> {
        let mut args = std::env::args().skip(1);
        let mode = args.next().ok_or("backend")?;
        let hidden = mode.starts_with("test-");
        let backends = match mode.as_str() {
            "test-vk" => Backends::VULKAN,
            "test-dx" => Backends::DX12,
            "live" => Backends::DX12 | Backends::VULKAN,
            _ => return Err("backend".into()),
        };
        let [w, h, profile, flip, fps]: [u32; 5] = args
            .map(|v| v.parse())
            .collect::<std::result::Result<Vec<_>, _>>()?
            .try_into()
            .map_err(|_| "options")?;
        if !(64..=4096).contains(&w)
            || w % 64 != 0
            || !(1..=4096).contains(&h)
            || profile > 3
            || flip > 1
            || !matches!(fps, 18 | 25 | 30)
        {
            return Err("unsupported frame".into());
        }
        let mut table = vec![0; 33 * 33 * 33 * 3];
        io::stdin().read_exact(&mut table)?;
        let instance = Instance::new(InstanceDescriptor {
            backends,
            ..InstanceDescriptor::new_without_display_handle()
        });
        // Use physical display pixels for the swap chain even under desktop scaling.
        unsafe {
            let _ = SetProcessDPIAware();
        }
        let size = if hidden {
            [w, h]
        } else {
            unsafe {
                [
                    GetSystemMetrics(SM_CXSCREEN) as u32,
                    GetSystemMetrics(SM_CYSCREEN) as u32,
                ]
            }
        };
        let window = Window::new(size)?;
        let surface = window.surface(&instance)?;
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            compatible_surface: Some(&surface),
            power_preference: PowerPreference::LowPower,
            ..Default::default()
        }))?;
        if adapter.get_info().device_type == DeviceType::Cpu {
            return Err("software".into());
        }
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))?;
        let mut player = Player::new(&device, &queue, [w, h], &table, None)?;
        player.configure(&Settings {
            profile,
            flip,
            ..Default::default()
        });
        let mut output = player.bind(surface, &adapter, size, false)?;
        let (send, frames) = mpsc::sync_channel(1);
        let (recycle, buffers) = mpsc::sync_channel::<Vec<u8>>(1);
        // Keep the window responsive during a slow or disconnected camera read.
        std::thread::spawn(move || {
            let mut input = io::stdin().lock();
            while let Ok(mut jpeg) = buffers.recv() {
                let mut header = [0; 4];
                if input.read_exact(&mut header).is_err() {
                    break;
                }
                let n = u32::from_le_bytes(header) as usize;
                if !(5..=8 * 1024 * 1024).contains(&n) {
                    break;
                }
                jpeg.resize(n, 0);
                if input.read_exact(&mut jpeg).is_err() || send.send(jpeg).is_err() {
                    break;
                }
            }
        });
        // Preserve the host's keyboard focus. A switch of foreground app
        // dismisses the overlay, including while the camera is unresponsive.
        let owner = (!hidden).then(|| unsafe { GetForegroundWindow() });
        let mut shown = false;
        let mut last = Instant::now();
        let mut next = last;
        let period = Duration::from_secs_f64(1.0 / fps as f64);
        recycle.send(Vec::new())?;
        reply(b'R')?;
        loop {
            if !window.active(owner) {
                return reply(b'X').map_err(Into::into);
            }
            if last.elapsed() > Duration::from_secs(4) {
                return Err("signal timeout".into());
            }
            let mut jpeg = match frames.recv_timeout(Duration::from_millis(32)) {
                Ok(data) => data,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Ok(()),
            };
            let status = player.present(&mut output, &mut jpeg)?;
            if status == Status::Presented {
                last = Instant::now();
                if !shown && !hidden {
                    unsafe {
                        SetWindowPos(
                            window.0,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                        )?;
                    }
                    shown = true;
                }
            } else if status == Status::Rebind {
                return Err("surface lost".into());
            }
            recycle.send(jpeg)?;
            next = (next + period).max(Instant::now());
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
            reply(if status == Status::Presented {
                b'P'
            } else {
                b'B'
            })?;
        }
    }
}
