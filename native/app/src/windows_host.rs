//! Windows owns one real Win32 window. The display loop, file I/O, camera
//! transport and codecs each have a separate lifetime from the UI thread.
use crate::{model::Browse, runtime::Event, system::*, view::Screen};
use std::{
    cell::{Cell, OnceCell},
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
};
use windows::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{Com::*, LibraryLoader::GetModuleHandleW},
        UI::{
            HiDpi::*,
            Input::KeyboardAndMouse::*,
            Shell::{Common::COMDLG_FILTERSPEC, *},
            WindowsAndMessaging::*,
        },
    },
    core::{BOOL, GUID, HSTRING, PCWSTR, PWSTR, Result as WinResult, w},
};
const TITLE: PCWSTR = w!("LUMA Monitor 1.0 Native");
const CLASS: PCWSTR = w!("Luma.Monitor.Native");
const SIGNAL: u32 = WM_APP + 10;
const MOUSE_LEAVE: u32 = 0x02a3;
thread_local! {static BRIDGE:OnceCell<Bridge>=const{OnceCell::new()};}
struct Bridge {
    tx: Sender<Event>,
    rx: Receiver<Output>,
    placement: Cell<Option<WINDOWPLACEMENT>>,
    hand: Cell<Option<bool>>,
    tracking: Cell<bool>,
    downloads: Option<PathBuf>,
    #[cfg(feature = "qa")]
    qa: Option<crate::qa::Config>,
}
fn owned_path(wide: PWSTR) -> PathBuf {
    // SAFETY: returned by the shell with task-allocator ownership.
    unsafe {
        let path = PathBuf::from(OsString::from_wide(wide.as_wide()));
        CoTaskMemFree(Some(wide.0.cast()));
        path
    }
}
fn known(folder: &GUID) -> WinResult<PathBuf> {
    // SAFETY: the calling UI thread is a COM apartment.
    Ok(owned_path(unsafe {
        SHGetKnownFolderPath(folder, KF_FLAG_DEFAULT, None)?
    }))
}
// Only requested after Ctrl+V in the focused Sony address field. Bound the
// copy to one IPv4 literal and release the Win32 clipboard before returning.
fn pasted_address(hwnd: HWND) -> Option<String> {
    use windows::Win32::System::{DataExchange::*, Memory::*, Ole::CF_UNICODETEXT};
    // SAFETY: the OS owns the memory until CloseClipboard. The handle is
    // locked while reading at most its actual allocation and never retained.
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let result = (|| {
            let mem = HGLOBAL(GetClipboardData(CF_UNICODETEXT.0.into()).ok()?.0);
            let len = (GlobalSize(mem) / 2).min(32);
            let p = GlobalLock(mem).cast::<u16>();
            if p.is_null() {
                return None;
            }
            let chars = std::slice::from_raw_parts(p, len);
            let text = chars
                .iter()
                .position(|&x| x == 0)
                .and_then(|n| String::from_utf16(&chars[..n]).ok());
            let _ = GlobalUnlock(mem);
            text?
                .trim()
                .parse::<std::net::Ipv4Addr>()
                .ok()
                .map(|ip| ip.to_string())
        })();
        let _ = CloseClipboard();
        result
    }
}
fn browse(hwnd: HWND, kind: Browse) -> WinResult<Vec<PathBuf>> {
    // SAFETY: All shell interfaces and their parent stay on the initialized UI thread.
    unsafe {
        let picker: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut flags = picker.GetOptions()?
            | FOS_NOCHANGEDIR
            | FOS_FORCEFILESYSTEM
            | FOS_FILEMUSTEXIST
            | FOS_PATHMUSTEXIST;
        if kind == Browse::Folder {
            flags |= FOS_PICKFOLDERS;
        }
        if kind == Browse::Selection {
            flags |= FOS_ALLOWMULTISELECT;
        }
        picker.SetOptions(flags)?;
        let (title, mask) = match kind {
            Browse::Folder => (w!("Папка для съёмки или просмотра"), None),
            Browse::Selection => (w!("Фотографии"), Some(w!("*.arw;*.jpeg;*.jpg"))),
            Browse::Media => (
                w!("Медиа"),
                Some(w!(
                    "*.mp4;*.mov;*.m4v;*.webm;*.mkv;*.avi;*.jpg;*.jpeg;*.png;*.heic;*.tiff;*.bmp;*.webp"
                )),
            ),
            Browse::Reference => (
                w!("Референс"),
                Some(w!("*.jpg;*.jpeg;*.png;*.heic;*.tiff;*.bmp;*.webp")),
            ),
            Browse::Cube => (w!("3D LUT"), Some(w!("*.cube"))),
        };
        picker.SetTitle(title)?;
        if let Some(spec) = mask {
            picker.SetFileTypes(&[
                COMDLG_FILTERSPEC {
                    pszName: title,
                    pszSpec: spec,
                },
                COMDLG_FILTERSPEC {
                    pszName: w!("Все файлы"),
                    pszSpec: w!("*.*"),
                },
            ])?;
        }
        if let Err(e) = picker.Show(Some(hwnd)) {
            if e.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(vec![]);
            }
            return Err(e);
        }
        let items = picker.GetResults()?;
        (0..items.GetCount()?)
            .map(|i| {
                Ok(owned_path(
                    items.GetItemAt(i)?.GetDisplayName(SIGDN_FILESYSPATH)?,
                ))
            })
            .collect()
    }
}
fn screen(hwnd: HWND) -> Option<Screen> {
    let mut r = RECT::default();
    // SAFETY: hwnd belongs to this thread and the output rect lives through the call.
    let scale = unsafe {
        GetClientRect(hwnd, &mut r).ok()?;
        GetDpiForWindow(hwnd).max(96) as f32 / 96.
    };
    (r.right > 0 && r.bottom > 0).then(|| {
        Screen::new(
            [r.right as u32, r.bottom as u32],
            scale,
            false,
            [0.; 4],
            vec![],
        )
    })
}
fn dropped(files: HDROP) -> Vec<PathBuf> {
    // SAFETY: WM_DROPFILES transfers ownership. Query each name before DragFinish.
    unsafe {
        let n = DragQueryFileW(files, u32::MAX, None);
        let mut list = Vec::new();
        for i in 0..n {
            let size = DragQueryFileW(files, i, None);
            let mut buf = vec![0; size as usize + 1];
            let got = DragQueryFileW(files, i, Some(&mut buf));
            if got != 0 {
                list.push(OsString::from_wide(&buf[..got as usize]).into());
            }
        }
        DragFinish(files);
        list
    }
}
fn classify(paths: &[PathBuf]) -> Browse {
    if paths.len() != 1 {
        return Browse::Selection;
    }
    let p = &paths[0];
    if p.is_dir() {
        return Browse::Folder;
    }
    match p
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
        .as_str()
    {
        "cube" => Browse::Cube,
        "arw" | "jpg" | "jpeg" => Browse::Selection,
        _ => Browse::Media,
    }
}
impl Bridge {
    fn send(&self, event: Event) {
        let _ = self.tx.send(event);
    }
    fn load(&self, paths: Vec<PathBuf>) {
        if !paths.is_empty() {
            self.send(Event::Browse(0, classify(&paths), Ok(paths)));
        }
    }
    fn update_area(&self, hwnd: HWND, shown: bool) {
        if shown && let Some(s) = screen(hwnd) {
            self.send(Event::Resize(s));
            self.send(Event::Visible(true));
        } else {
            // A restored window may briefly have an empty client area.
            self.send(Event::Visible(false));
        }
    }
    fn fullscreen(&self, hwnd: HWND, on: bool) {
        #[cfg(feature = "qa")]
        if self.qa.is_some() {
            return;
        }
        // SAFETY: Save & restore placement on our top-level window. The monitor
        // may be to the left of the primary screen, so keep signed coordinates.
        unsafe {
            let flags = SWP_NOOWNERZORDER | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE;
            if on {
                let mut info = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if !GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST), &mut info)
                    .as_bool()
                {
                    return;
                }
                // Refitting after a display change must preserve the windowed placement.
                if self.placement.get().is_none() {
                    let mut place = WINDOWPLACEMENT {
                        length: size_of::<WINDOWPLACEMENT>() as u32,
                        ..Default::default()
                    };
                    if GetWindowPlacement(hwnd, &mut place).is_err() {
                        return;
                    }
                    self.placement.set(Some(place));
                    SetWindowLongPtrW(
                        hwnd,
                        GWL_STYLE,
                        (GetWindowLongPtrW(hwnd, GWL_STYLE) & !(WS_OVERLAPPEDWINDOW.0 as isize))
                            | WS_POPUP.0 as isize,
                    );
                }
                let r = info.rcMonitor;
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    flags,
                );
            } else if !on && let Some(place) = self.placement.take() {
                SetWindowLongPtrW(
                    hwnd,
                    GWL_STYLE,
                    (GetWindowLongPtrW(hwnd, GWL_STYLE) & !(WS_POPUP.0 as isize))
                        | WS_OVERLAPPEDWINDOW.0 as isize,
                );
                let _ = SetWindowPlacement(hwnd, &place);
                let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, flags | SWP_NOMOVE | SWP_NOSIZE);
            }
        }
    }
    fn cursor(&self) {
        // SAFETY: use the system shared arrow and pointing-hand cursors.
        unsafe {
            let handle = self
                .hand
                .get()
                .and_then(|hand| LoadCursorW(None, if hand { IDC_HAND } else { IDC_ARROW }).ok());
            SetCursor(handle);
        }
    }
    fn error(&self, hwnd: HWND, text: String) {
        #[cfg(feature = "qa")]
        if let Some(q) = &self.qa {
            q.write(&format!("ERROR {text}"));
            return;
        }
        unsafe {
            let _ = MessageBoxW(
                Some(hwnd),
                &HSTRING::from(text),
                TITLE,
                MB_OK | MB_ICONERROR,
            );
        }
    }
    fn outputs(&self, hwnd: HWND) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Output::Quit => {
                    unsafe {
                        let _ = DestroyWindow(hwnd);
                    }
                    break;
                }
                Output::Error(s) => self.error(hwnd, s),
                Output::Cursor(hand) => {
                    self.hand.set(hand);
                    if self.tracking.get() {
                        self.cursor();
                    }
                }
                Output::Fullscreen(on) => self.fullscreen(hwnd, on),
                Output::PasteIp => {
                    self.send(Event::PasteIp(pasted_address(hwnd).unwrap_or_default()))
                }
                Output::Browse(kind, request) => self.send(Event::Browse(
                    request,
                    kind,
                    browse(hwnd, kind).map_err(|e| e.to_string()),
                )),
                Output::Export(src) => {
                    let Some(dst) = self
                        .downloads
                        .clone()
                        .or_else(|| known(&FOLDERID_Downloads).ok())
                    else {
                        self.send(Event::Exported(Err("Папка загрузок недоступна".into())));
                        return;
                    };
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        let _ = tx.send(Event::Exported(crate::takes::download(&src, &dst)));
                    });
                }
                #[cfg(feature = "qa")]
                Output::Metrics(s) => {
                    if let Some(q) = &self.qa {
                        q.write(&s);
                    }
                }
                _ => {}
            }
        }
    }
}
unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: all pointer parameters below have the layout promised for that
    // specific message by Win32. No parameter is retained beyond this call.
    let response = BRIDGE.try_with(|b| unsafe {
        let app = b.get()?;
        let mut point = POINT {
            x: l.0 as i16 as i32,
            y: (l.0 >> 16) as i16 as i32,
        };
        match msg {
            SIGNAL => app.outputs(hwnd),
            WM_DESTROY => PostQuitMessage(0),
            WM_CLOSE => app.send(Event::Close),
            WM_ERASEBKGND => return Some(LRESULT(1)),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                app.send(Event::Redraw);
            }
            WM_SIZE => app.update_area(hwnd, w.0 != SIZE_MINIMIZED as usize),
            WM_SHOWWINDOW => {
                app.update_area(hwnd, w.0 != 0 && !IsIconic(hwnd).as_bool());
                return None;
            }
            WM_DISPLAYCHANGE => {
                if !IsIconic(hwnd).as_bool() && app.placement.get().is_some() {
                    app.fullscreen(hwnd, true);
                }
                app.send(Event::DisplayChanged);
                app.update_area(
                    hwnd,
                    IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool(),
                );
            }
            WM_DPICHANGED => {
                if app.placement.get().is_none() {
                    let r = *(l.0 as *const RECT);
                    let _ = SetWindowPos(
                        hwnd,
                        None,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                if let Some(s) = screen(hwnd) {
                    app.send(Event::Resize(s));
                }
            }
            WM_GETMINMAXINFO => {
                let info = &mut *(l.0 as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT { x: 880, y: 590 };
            }
            WM_SETCURSOR if l.0 as u16 == HTCLIENT as u16 => {
                app.cursor();
                return Some(LRESULT(1));
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_LBUTTONUP | WM_RBUTTONUP | WM_MOUSEMOVE
            | WM_MOUSEWHEEL => {
                let kind = match msg {
                    WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                        let _ = SetCapture(hwnd);
                        if msg == WM_LBUTTONDBLCLK {
                            Pointer::Double
                        } else {
                            Pointer::Down
                        }
                    }
                    WM_LBUTTONUP => Pointer::Up,
                    WM_RBUTTONUP => Pointer::Right,
                    WM_MOUSEWHEEL => {
                        let _ = ScreenToClient(hwnd, &mut point);
                        Pointer::Wheel((w.0 >> 16) as i16 as f32 / 120.)
                    }
                    _ => {
                        if !app.tracking.get() {
                            let mut tracking = TRACKMOUSEEVENT {
                                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                                dwFlags: TME_LEAVE,
                                hwndTrack: hwnd,
                                dwHoverTime: 0,
                            };
                            app.tracking.set(TrackMouseEvent(&mut tracking).is_ok());
                        }
                        Pointer::Move
                    }
                };
                app.send(Event::Pointer(kind, [point.x as f32, point.y as f32]));
                if msg == WM_LBUTTONUP {
                    let _ = ReleaseCapture();
                }
            }
            MOUSE_LEAVE => {
                app.tracking.set(false);
                app.send(Event::Pointer(Pointer::Leave, [0.; 2]));
            }
            WM_CAPTURECHANGED => app.send(Event::Pointer(Pointer::Cancel, [0.; 2])),
            WM_CANCELMODE => {
                app.send(Event::Pointer(Pointer::Cancel, [0.; 2]));
                return None; // DefWindowProc also releases mouse capture.
            }
            WM_KEYDOWN => app.send(Event::Key(KeyPress {
                code: w.0 as u32,
                ctrl: GetKeyState(VK_CONTROL.0 as i32) < 0,
                repeat: l.0 & (1 << 30) != 0,
            })),
            WM_CHAR => {
                if let Some(c) = char::from_u32(w.0 as u32)
                    && !c.is_control()
                {
                    app.send(Event::Text(c.to_string()));
                }
            }
            WM_DROPFILES => app.load(dropped(HDROP(w.0 as *mut _))),
            _ => return None,
        }
        Some(LRESULT(0))
    });
    response
        .ok()
        .flatten()
        .unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, w, l) })
}
fn run() -> crate::render::Result<()> {
    // SAFETY: top-level Win32 resources are owned and serviced on this thread
    // until the render thread has dropped its surface and sent Quit.
    unsafe {
        let instance = HINSTANCE(GetModuleHandleW(None)?.0);
        let icon =
            LoadIconW(Some(instance), PCWSTR(std::ptr::without_provenance(1))).unwrap_or_default();
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(window_proc),
            style: CS_DBLCLKS,
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: icon,
            hIconSm: icon,
            lpszClassName: CLASS,
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_thread().into());
        }
        #[cfg(feature = "qa")]
        let qa = crate::qa::Config::windows()?;
        #[cfg(feature = "qa")]
        let test = qa.is_some();
        #[cfg(not(feature = "qa"))]
        let test = false;
        let mut size = [1440, 960];
        #[cfg(feature = "qa")]
        if let Some(q) = &qa {
            size = q.size.map(|v| v as i32);
        }
        if !test {
            size[0] = size[0].min(GetSystemMetrics(SM_CXSCREEN) * 9 / 10);
            size[1] = size[1].min(GetSystemMetrics(SM_CYSCREEN) * 9 / 10);
        }
        let hwnd = CreateWindowExW(
            if test {
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
            } else {
                WINDOW_EX_STYLE(0)
            },
            CLASS,
            TITLE,
            if test { WS_POPUP } else { WS_OVERLAPPEDWINDOW },
            if test { 0 } else { CW_USEDEFAULT },
            0,
            size[0],
            size[1],
            None,
            None,
            Some(instance),
            None,
        )?;
        let dark = BOOL(1);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const BOOL).cast(),
            size_of::<BOOL>() as u32,
        );
        DragAcceptFiles(hwnd, true);
        let dir = known(&FOLDERID_LocalAppData)?
            .join("LUMA Monitor")
            .join("Native");
        let downloads = known(&FOLDERID_Downloads).ok();
        #[cfg(feature = "qa")]
        let (dir, downloads) = if let Some(q) = &qa {
            let downloads = q.dir.join("exports");
            std::fs::create_dir_all(&downloads)?;
            (q.dir.clone(), Some(downloads))
        } else {
            (dir, downloads)
        };
        let (output, rx) = mpsc::channel();
        let id = hwnd.0 as usize;
        let host: Host = Arc::new(move |msg| {
            if output.send(msg).is_ok() {
                let _ = PostMessageW(Some(HWND(id as *mut _)), SIGNAL, WPARAM(0), LPARAM(0));
            }
        });
        let guid = CoCreateGuid()?.to_u128().to_le_bytes();
        let tx = start(Init {
            dir,
            host,
            guid,
            #[cfg(feature = "qa")]
            qa: qa.clone(),
        })?;
        let s = screen(hwnd).ok_or("Недоступен размер окна")?;
        attach(&tx, id, s);
        BRIDGE.with(|b| {
            let bridge = b.get_or_init(|| Bridge {
                tx,
                rx,
                placement: Cell::new(None),
                hand: Cell::new(Some(false)),
                tracking: Cell::new(false),
                downloads,
                #[cfg(feature = "qa")]
                qa,
            });
            bridge.load(std::env::args_os().skip(1).map(PathBuf::from).collect());
        });
        if !test {
            let _ = ShowWindow(hwnd, SW_SHOWMAXIMIZED);
        }
        let mut msg = MSG::default();
        loop {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                -1 => return Err(windows::core::Error::from_thread().into()),
                0 => break,
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        Ok(())
    }
}
pub fn launch() {
    // SAFETY: COM is initialized on the main OS thread before creating any HWND.
    let result = unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        match CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok() {
            Ok(()) => {
                let result = run();
                CoUninitialize();
                result
            }
            Err(e) => Err(e.into()),
        }
    };
    if let Err(e) = result {
        #[cfg(feature = "qa")]
        if let Ok(Some(q)) = crate::qa::Config::windows() {
            q.write(&format!("ERROR {e}"));
            return;
        }
        unsafe {
            let _ = MessageBoxW(
                None,
                &HSTRING::from(e.to_string()),
                TITLE,
                MB_OK | MB_ICONERROR,
            );
        }
    }
}
