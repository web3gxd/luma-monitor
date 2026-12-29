//! Android supplies only windows, capabilities and platform URIs. The UI,
//! camera transport and frame loop have no Java view hierarchy or frame callback.
use crate::{
    config::Endpoint, model::Browse, render::Result, runtime::Event, system::*, view::Screen,
};
use jni::{
    Env, EnvUnowned, JValue,
    errors::ThrowRuntimeExAndDefault,
    jni_sig, jni_str,
    objects::{JClass, JIntArray, JObject, JString},
    strings::JNIString,
    sys::{JNIEnv, jobject},
};
use std::{
    ffi::c_void,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicI64, Ordering},
        mpsc::{self, Sender},
    },
    time::Duration,
};

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut JNIEnv, surface: jobject) -> *mut c_void;
}

fn invoke<'a, T: Default>(
    mut scope: EnvUnowned<'a>,
    run: impl FnOnce(&mut Env<'a>) -> Result<T>,
) -> T {
    scope
        .with_env(|env| -> jni::errors::Result<T> {
            match run(env) {
                Ok(v) => Ok(v),
                Err(e) => {
                    if !env.exception_check() {
                        env.throw_new(
                            jni_str!("java/lang/IllegalStateException"),
                            JNIString::from(e.to_string()),
                        )?;
                    }
                    Ok(T::default())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}
// Own the Android grant from the JNI callback through the last PTP reply.
// This also runs when a queued connection is abandoned or its UI no longer exists.
pub(crate) struct Grant {
    pub usb: Option<luma_sony::AndroidUsb>,
    host: Host,
    session: u64,
}
impl Drop for Grant {
    fn drop(&mut self) {
        drop(self.usb.take());
        (self.host)(Output::Released(self.session));
    }
}
type Session = (i64, Sender<Event>, Host);
// JNI entry points are called by one Activity on Android's main looper.
// The serial avoids delivering a stale result to a replacement Activity.
static CURRENT: Mutex<Option<Session>> = Mutex::new(None);
fn sender(id: i64) -> Option<Sender<Event>> {
    CURRENT
        .lock()
        .ok()?
        .as_ref()
        .filter(|(generation, ..)| *generation == id)
        .map(|(_, tx, _)| tx.clone())
}
fn send(id: i64, e: Event) {
    if let Some(tx) = sender(id) {
        let _ = tx.send(e);
    }
}
fn kind(value: i64) -> Browse {
    match value {
        1 => Browse::Cube,
        2 => Browse::Reference,
        _ => Browse::Media,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_create<'a>(
    scope: EnvUnowned<'a>,
    activity: JObject<'a>,
    path: JString<'a>,
    hi: i64,
    lo: i64,
) -> i64 {
    invoke(scope, |env| {
        static NEXT: AtomicI64 = AtomicI64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(path.try_to_string(env)?);
        #[cfg(feature = "qa")]
        let qa = Some(crate::qa::Config::load(&dir)?);
        luma_media::init_android(env)?;
        let vm = env.get_java_vm()?;
        let owner = env.new_global_ref(&activity)?;
        let host: Host = Arc::new(move |output| {
            let (op, arg, data) = match output {
                Output::Quit => (0, 0, String::new()),
                Output::Error(s) => (1, 0, s),
                Output::Background => (2, 0, String::new()),
                Output::Brightness(on) => (3, i64::from(on), String::new()),
                Output::Awake(on) => (4, i64::from(on), String::new()),
                Output::Rate(on) => (5, i64::from(on), String::new()),
                Output::PasteIp => (15, 0, String::new()),
                Output::CancelBrowse => (14, 0, String::new()),
                Output::Browse(b, request) => (
                    6,
                    ((request as i64) << 2)
                        | match b {
                            Browse::Cube => 1,
                            Browse::Reference => 2,
                            _ => 0,
                        },
                    String::new(),
                ),
                Output::Export(p) => (7, 0, p.to_string_lossy().into_owned()),
                Output::Prepare(session, Endpoint::Usb, recovery) => (
                    if recovery { 17 } else { 8 },
                    session as i64,
                    crate::BUILD_LABEL.to_owned(),
                ),
                Output::Prepare(session, Endpoint::Wifi(_), _) => {
                    (9, session as i64, String::new())
                }
                Output::Released(session) => (10, session as i64, String::new()),
                Output::UsbStatus(session) => (16, session as i64, String::new()),
                Output::Permission(access, request) => (
                    if access == Access::Microphone { 12 } else { 11 },
                    i64::from(request),
                    String::new(),
                ),
                #[cfg(feature = "qa")]
                Output::Metrics(s) => (13, 0, s),
                Output::Cursor(_) | Output::Fullscreen(_) => return,
            };
            let _ = vm.attach_current_thread(|env| -> jni::errors::Result<()> {
                let text = env.new_string(data)?;
                env.call_method(
                    &owner,
                    jni_str!("receive"),
                    jni_sig!("(JIJLjava/lang/String;)V"),
                    &[
                        JValue::Long(id),
                        JValue::Int(op),
                        JValue::Long(arg),
                        JValue::Object(&text),
                    ],
                )?
                .v()
            });
        });
        let mut guid = [0; 16];
        guid[..8].copy_from_slice(&hi.to_be_bytes());
        guid[8..].copy_from_slice(&lo.to_be_bytes());
        let tx = start(Init {
            dir,
            host: host.clone(),
            guid,
            #[cfg(feature = "qa")]
            qa,
        })?;
        if let Some((_, old, _)) = CURRENT
            .lock()
            .map_err(|_| "Session lock")?
            .replace((id, tx, host))
        {
            let _ = old.send(Event::HostGone);
        }
        Ok(id)
    })
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_screen<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    id: i64,
    surface: JObject<'a>,
    density: f32,
    values: JIntArray<'a>,
    started: bool,
) {
    invoke(scope, |env| {
        let Some(tx) = sender(id) else {
            return Ok(());
        };
        let len = values.len(env)?;
        if !(6..=70).contains(&len) || !(len - 6).is_multiple_of(4) {
            return Err("Неверные границы экрана".into());
        }
        let mut v = vec![0i32; len];
        values.get_region(env, 0, &mut v)?;
        if v[0] <= 0 || v[1] <= 0 {
            return Ok(());
        }
        let cuts = v[6..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| {
                epaint::Rect::from_min_max(
                    epaint::pos2(c[0] as f32, c[1] as f32),
                    epaint::pos2(c[2] as f32, c[3] as f32),
                )
            })
            .collect();
        let screen = Screen::new(
            [v[0] as u32, v[1] as u32],
            density,
            true,
            [v[2], v[3], v[4], v[5]].map(|r| r as f32),
            cuts,
        );
        if surface.is_null() {
            let _ = tx.send(Event::Resize(screen));
        } else {
            // SAFETY: local Surface is live for this call. Window::drop releases the acquired native reference.
            let handle = unsafe { ANativeWindow_fromSurface(env.get_raw(), surface.as_raw()) };
            if handle.is_null() {
                return Err("Нет поверхности вывода".into());
            }
            attach(&tx, handle as usize, screen);
            let _ = tx.send(Event::Visible(started));
        }
        Ok(())
    })
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_signal(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    op: i32,
    arg: i32,
) {
    match op {
        0 => send(id, Event::Visible(arg != 0)),
        1 => {
            let (reply, rx) = mpsc::channel();
            send(id, Event::Detach(reply));
            // No Surface is used after a successful acknowledgement. A failed
            // renderer cannot trap the system UI in a blocking JNI call.
            let _ = rx.recv_timeout(Duration::from_secs(2));
        }
        2 => {
            if let Ok(mut slot) = CURRENT.lock()
                && slot.as_ref().is_some_and(|s| s.0 == id)
                && let Some((_, tx, _)) = slot.take()
            {
                let _ = tx.send(Event::HostGone);
            }
        }
        3 => send(id, Event::Back),
        4 | 5 => send(id, Event::Permission(arg as u16, op == 4)),
        6 => send(id, Event::Redraw),
        8 => send(id, Event::Expired),
        9 if arg == 46 || (48..=57).contains(&arg) => {
            send(id, Event::Text((arg as u8 as char).to_string()))
        }
        7 => send(
            id,
            Event::Key(KeyPress {
                code: arg as u32 & 0xffff,
                ctrl: arg & 65536 != 0,
                ..Default::default()
            }),
        ),
        _ => {}
    }
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_touch(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    op: i32,
    x: f32,
    y: f32,
    amount: f32,
) {
    let kind = match op {
        0 => Pointer::Down,
        1 => Pointer::Up,
        2 => Pointer::Move,
        4 => Pointer::Magnify(amount),
        5 => Pointer::Wheel(amount),
        6 => Pointer::Right,
        _ => Pointer::Cancel,
    };
    send(id, Event::Pointer(kind, [x, y]));
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_paste<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    id: i64,
    text: JString<'a>,
) {
    invoke(scope, |env| {
        send(id, Event::PasteIp(text.try_to_string(env)?));
        Ok(())
    });
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_video(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    ticket: i64,
    fd: i32,
) -> jni::sys::jboolean {
    use std::os::fd::BorrowedFd;
    if fd < 0 {
        return false;
    }
    // SAFETY: NativeFiles holds an open AssetFileDescriptor for this entire
    // synchronous call. The event outlives the callback, so duplicate it here.
    let Ok(file) = (unsafe { BorrowedFd::borrow_raw(fd) }).try_clone_to_owned() else {
        return false;
    };
    send(id, Event::VideoDocument((ticket as u64) >> 2, file));
    true
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_document<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    id: i64,
    ticket: i64,
    file: JString<'a>,
    error: JString<'a>,
) {
    invoke(scope, |env| {
        let message = error.try_to_string(env)?;
        if ticket < 0 {
            send(
                id,
                Event::Exported(if message.is_empty() {
                    // Called by the I/O thread even if Android has destroyed
                    // the owning Activity. Publish the receipt before the event.
                    let path = PathBuf::from(file.try_to_string(env)?);
                    let name = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    Ok(crate::takes::confirm(&path, name))
                } else {
                    Err(message)
                }),
            );
        } else {
            let path = file.try_to_string(env)?;
            let result = if !message.is_empty() {
                Err(message)
            } else if path.is_empty() {
                Ok(vec![])
            } else {
                Ok(vec![PathBuf::from(path)])
            };
            send(
                id,
                Event::Browse((ticket as u64) >> 2, kind(ticket & 3), result),
            );
        }
        Ok(())
    })
}
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_detached(
    _: EnvUnowned<'_>,
    _: JClass<'_>,
    id: i64,
    session: i64,
) {
    send(id, Event::UsbDetached(session as u64));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeActivity_prepared<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    id: i64,
    session: i64,
    fd: i32,
    input: i32,
    output: i32,
    error: JString<'a>,
) -> jni::sys::jboolean {
    invoke(scope, |env| {
        let Some((_, tx, host)) = CURRENT
            .lock()
            .ok()
            .and_then(|s| s.as_ref().filter(|s| s.0 == id).cloned())
        else {
            return Ok(false);
        };
        let session = session as u64;
        let error = error.try_to_string(env)?;
        let result = if !error.is_empty() {
            Err(error)
        } else if fd < 0 {
            Ok(None)
        } else {
            luma_sony::AndroidUsb::claim(fd, input as u8, output as u8)
                .map(Some)
                .map_err(|e| e.to_string())
        };
        let retained = result.is_ok();
        let result = result.map(|usb| Some(Grant { usb, host, session }));
        Ok(tx.send(Event::Prepared(session, result, fd == -2)).is_ok() && retained)
    })
}
