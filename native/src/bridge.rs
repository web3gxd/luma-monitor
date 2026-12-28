//! Sockets and receive buffers live in Rust. Never pin an array while waiting on the camera.
//! Handles are monotonically allocated numbers, not addresses. Closing from the UI can
//! interrupt a read without waiting on the worker or freeing memory it is still using.
use crate::{
    frame,
    ptpip::{Cancel, Error, Session},
};
use jni::{
    Env, EnvUnowned,
    errors::{Result, ThrowRuntimeExAndDefault},
    jni_sig, jni_str,
    objects::{JByteArray, JByteBuffer, JClass, JIntArray, JLongArray, JString},
};
use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, SocketAddr},
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicI64, Ordering},
    },
};

struct Link {
    command: Mutex<Session>,
    cancel: Cancel,
}

static LINKS: LazyLock<Mutex<HashMap<i64, Arc<Link>>>> = LazyLock::new(Default::default);
static NEXT: AtomicI64 = AtomicI64::new(1);

fn link(id: i64) -> Option<Arc<Link>> {
    LINKS.lock().ok()?.get(&id).cloned()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeCore_version(_: EnvUnowned, _: JClass) -> i32 {
    2
}

#[cfg(windows)]
fn open_image(path: &str, stable: bool) -> Option<std::fs::File> {
    use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
    // OPEN_REPARSE_POINT also protects the gap between the directory scan and open.
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(0x0020_0000);
    // WIC must keep the same bytes throughout decoding.
    if stable {
        options.share_mode(1);
    }
    let file = options.open(path).ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

#[cfg(windows)]
fn embedded(path: String) -> Option<[i64; 3]> {
    use std::io::BufReader;
    let file = open_image(&path, false)?;
    let (range, orientation) =
        crate::arw::inspect(&mut BufReader::with_capacity(4096, file)).ok()??;
    Some([
        range.start as i64,
        (range.end - range.start) as i64,
        i64::from(orientation),
    ])
}

#[cfg(not(windows))]
fn embedded(_: String) -> Option<[i64; 3]> {
    None
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeCore_inspect<'a>(
    mut scope: EnvUnowned<'a>,
    _: JClass<'a>,
    path: JString<'a>,
) -> JLongArray<'a> {
    scope
        .with_env(|env| -> Result<_> {
            let Some(info) = embedded(path.try_to_string(env)?) else {
                return Ok(JLongArray::null());
            };
            let out = JLongArray::new(env, info.len())?;
            out.set_region(env, 0, &info)?;
            Ok(out)
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[cfg(windows)]
fn thumbnail(path: &str, offset: i64, len: i64, orientation: i32) -> Option<Vec<u8>> {
    let file = open_image(path, true)?;
    let size = file.metadata().ok()?.len();
    let start = u64::try_from(offset).ok()?;
    let len = if offset == 0 && len == 0 {
        size
    } else {
        u64::try_from(len).ok()?
    };
    let end = start.checked_add(len)?;
    if !(32..=128 << 20).contains(&len) || end > size || (start == 0 && end != size) {
        return None;
    }
    let orientation = crate::arw::thumbnail_orientation(
        &mut std::io::BufReader::with_capacity(4096, &file),
        &(start..end),
        u16::try_from(orientation).ok()?,
    )?;
    crate::thumbnail::thumbnail(&file, start, len, orientation)
}

#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_Thumbnail_render<'a>(
    mut scope: EnvUnowned<'a>,
    _: JClass<'a>,
    path: JString<'a>,
    offset: i64,
    len: i64,
    orientation: i32,
) -> JByteArray<'a> {
    scope
        .with_env(|env| -> Result<_> {
            let path = path.try_to_string(env)?;
            match thumbnail(&path, offset, len, orientation) {
                Some(data) => env.byte_array_from_slice(&data),
                None => Ok(JByteArray::null()),
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

fn connect(host: &str, port: i32, hi: i64, lo: i64) -> io::Result<i64> {
    let ip: Ipv4Addr = host.parse().map_err(|_| io::ErrorKind::InvalidInput)?;
    if !(ip.is_private() || ip.is_loopback()) || !(1..=65535).contains(&port) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut guid = [0; 16];
    guid[..8].copy_from_slice(&hi.to_le_bytes());
    guid[8..].copy_from_slice(&lo.to_le_bytes());
    let session = Session::connect(SocketAddr::new(ip.into(), port as u16), guid)?;
    let link = Arc::new(Link {
        cancel: session.cancel_handle()?,
        command: Mutex::new(session),
    });
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    LINKS
        .lock()
        .map_err(|_| io::ErrorKind::BrokenPipe)?
        .insert(id, link);
    Ok(id)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeCore_open<'a>(
    mut scope: EnvUnowned<'a>,
    _: JClass<'a>,
    host: JString<'a>,
    port: i32,
    hi: i64,
    lo: i64,
) -> i64 {
    scope
        .with_env(|env| -> Result<_> {
            match connect(&host.try_to_string(env)?, port, hi, lo) {
                Ok(id) => Ok(id),
                Err(_) => {
                    env.throw_new(
                        jni_str!("java/io/IOException"),
                        jni_str!("Нет подключения к Sony. Проверь PC Remote и Pairing"),
                    )?;
                    Ok(0)
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeCore_close(
    mut scope: EnvUnowned,
    _: JClass,
    id: i64,
) {
    scope
        .with_env(|_| -> Result<_> {
            let removing = LINKS.lock().ok().and_then(|mut links| links.remove(&id));
            if let Some(link) = removing {
                link.cancel.close();
            }
            Ok(())
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeCore_closed(
    mut scope: EnvUnowned,
    _: JClass,
    id: i64,
) -> i32 {
    scope
        .with_env(|_| -> Result<_> {
            Ok(i32::from(
                link(id).is_none_or(|active| active.cancel.is_closed()),
            ))
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}
fn io_failure<'a>(env: &mut Env<'a>) -> Result<JByteArray<'a>> {
    env.throw_new(
        jni_str!("java/io/IOException"),
        jni_str!("Соединение с Sony прервано или ответ PTP/IP повреждён"),
    )?;
    Ok(JByteArray::null())
}

fn send_to_java<'a>(
    env: &mut Env<'a>,
    bytes: &[u8],
    reuse: JByteArray<'a>,
    status: &JIntArray<'a>,
) -> Result<JByteArray<'a>> {
    if reuse.is_null() {
        status.set_region(env, 0, &[bytes.len() as i32])?;
        return env.byte_array_from_slice(bytes);
    }
    let image = frame::jpeg(bytes).unwrap_or_default();
    let data = if reuse.len(env)? >= image.len() {
        reuse
    } else {
        JByteArray::new(env, image.len().next_multiple_of(16 * 1024))?
    };
    if !image.is_empty() {
        data.set_region(env, 0, bytemuck::cast_slice(image))?;
    }
    status.set_region(env, 0, &[image.len() as i32])?;
    Ok(data)
}

// The host lends the direct buffer for this synchronous call only. Error codes
// are returned separately so a Busy response cannot publish a partial object.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeCore_receivePhoto<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    id: i64,
    target: JByteBuffer<'a>,
) -> i32 {
    receive_direct(scope, id, target, false)
}

// For the preview, return its exact size. A larger value than capacity requests
// a bigger staging slot next time without replaying the transaction.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeCore_receivePreview<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    id: i64,
    target: JByteBuffer<'a>,
) -> i32 {
    receive_direct(scope, id, target, true)
}

fn receive_direct<'a>(
    mut scope: EnvUnowned<'a>,
    id: i64,
    target: JByteBuffer<'a>,
    preview: bool,
) -> i32 {
    scope
        .with_env(|env| -> Result<_> {
            let Some(link) = link(id) else {
                return Ok(-1);
            };
            let Ok(size) = env.get_direct_buffer_capacity(&target) else {
                return Ok(-1);
            };
            if !(1..=64 * 1024 * 1024).contains(&size)
                || env
                    .call_method(&target, jni_str!("isReadOnly"), jni_sig!("()Z"), &[])?
                    .z()?
            {
                return Ok(-1);
            }
            let Ok(ptr) = env.get_direct_buffer_address(&target) else {
                return Ok(-1);
            };
            let Ok(mut session) = link.command.lock() else {
                return Ok(-1);
            };
            // SAFETY: DirectPhotos and the preview worker lend a writable slice of
            // allocateDirect memory. It is initialized, exclusive and retained
            // by the JNI local reference for the entire call. Neither Session
            // nor its cancellation path retains the slice or its address.
            let destination = unsafe { std::slice::from_raw_parts_mut(ptr, size) };
            if preview {
                return Ok(match session.preview(true) {
                    Ok(Some(jpeg)) => {
                        if jpeg.len() <= size {
                            destination[..jpeg.len()].copy_from_slice(jpeg);
                        }
                        jpeg.len() as i32
                    }
                    Ok(None) => 0,
                    Err(Error::Ptp(code)) => -1 - i32::from(code),
                    Err(Error::Io(_)) => -1,
                });
            }
            Ok(match session.read_photo(destination) {
                Ok(()) => 0,
                Err(Error::Ptp(code)) => i32::from(code) + 1,
                Err(Error::Io(_)) => -1,
            })
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

// status[0] is the number of valid bytes or -(PTP response code + 1).
// Only previews may reuse an array.
#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeCore_exchange<'a>(
    mut scope: EnvUnowned<'a>,
    _: JClass<'a>,
    id: i64,
    opcode: i32,
    output: JByteArray<'a>,
    params: JIntArray<'a>,
    grace: i32,
    reuse: JByteArray<'a>,
    status: JIntArray<'a>,
) -> JByteArray<'a> {
    scope
        .with_env(|env| -> Result<_> {
            let Some(link) = link(id) else {
                return io_failure(env);
            };
            let n = params.len(env)?;
            if n > 5
                || status.len(env)? != 1
                || !(0..=u16::MAX as i32).contains(&opcode)
                || (!output.is_null() && output.len(env)? > 4 * 1024 * 1024)
            {
                return io_failure(env);
            }
            let mut args = [0i32; 5];
            if n > 0 {
                params.get_region(env, 0, &mut args[..n])?;
            }
            let payload = if output.is_null() {
                None
            } else {
                Some(env.convert_byte_array(&output)?)
            };
            let Ok(mut session) = link.command.lock() else {
                return io_failure(env);
            };
            let params: &[u32] = bytemuck::cast_slice(&args[..n]);
            let error =
                match session.exchange(opcode as u16, payload.as_deref(), params, grace != 0) {
                    Ok(bytes) => return send_to_java(env, bytes, reuse, &status),
                    Err(error) => error,
                };
            match error {
                Error::Ptp(code) => {
                    status.set_region(env, 0, &[-1 - i32::from(code)])?;
                    Ok(JByteArray::null())
                }
                Error::Io(_) if env.exception_check() => Ok(JByteArray::null()),
                Error::Io(_) => io_failure(env),
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}
