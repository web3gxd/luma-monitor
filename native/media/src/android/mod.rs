//! The Java surface owner is isolated behind one application-class-loader ref.
//! Pixel transfer and the media session lifecycle are owned by Rust.
mod bitmap;
mod surface;
use crate::{
    Frame, InputDevice, Result,
    capture::Format,
    playback::{Conversion, Tick},
    yuv::Planes,
};
pub(super) use bitmap::{decode, jpeg};
use jni::{
    Env, JValue, JavaVM,
    errors::{Error, Result as JniResult},
    jni_sig, jni_str,
    objects::{Global, JByteBuffer, JClass, JObject, JObjectArray, JString},
    sys::{JNIEnv, jobject},
};
use std::{
    ffi::c_void,
    os::fd::{AsRawFd, BorrowedFd},
    path::Path,
    sync::OnceLock,
    time::{Duration, Instant},
};

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut JNIEnv, surface: jobject) -> *mut c_void;
}

struct Runtime {
    vm: JavaVM,
    class: Global<JClass<'static>>,
}
static RUNTIME: OnceLock<Runtime> = OnceLock::new();

fn message(e: Error) -> String {
    match e {
        Error::CaughtJavaException { name, msg, .. } => format!("{name} · {msg}"),
        e => e.to_string(),
    }
}

/// Run once from a Java native method, so FindClass uses the app class loader.
pub fn init_android(env: &mut Env<'_>) -> Result<()> {
    if RUNTIME.get().is_none() {
        let class = env
            .find_class(jni_str!("dev/luma/monitor/NativeMedia"))
            .map_err(message)?;
        let _ = RUNTIME.set(Runtime {
            vm: env.get_java_vm().map_err(message)?,
            class: env.new_global_ref(&class).map_err(message)?,
        });
    }
    Ok(())
}

fn java<T>(f: impl FnOnce(&mut Env<'_>, &JClass<'static>) -> JniResult<T>) -> Result<T> {
    let runtime = RUNTIME.get().ok_or("Не инициализирован медиамодуль")?;
    // Each call gets a fresh JNI local frame. Worker threads remain attached
    // until exit, including through the release of their last platform handle.
    runtime
        .vm
        .attach_current_thread(|env| f(env, &runtime.class))
        .map_err(message)
}

struct Native(Global<JObject<'static>>);

pub(crate) fn cache_dir() -> Result<std::path::PathBuf> {
    java(|env, class| {
        let path = env
            .call_static_method(
                class,
                jni_str!("cacheDir"),
                jni_sig!("()Ljava/lang/String;"),
                &[],
            )?
            .l()?;
        Ok(std::path::PathBuf::from(
            env.cast_local::<JString>(path)?.try_to_string(env)?,
        ))
    })
}

impl Drop for Native {
    fn drop(&mut self) {
        let _ = java(|env, _| {
            env.call_method(&self.0, jni_str!("close"), jni_sig!("()V"), &[])?
                .v()
        });
    }
}

impl Native {
    fn take(
        &self,
        timeout_ms: i32,
        conversion: &mut Conversion,
        force: bool,
    ) -> Result<Option<Frame>> {
        java(|env, _| {
            let pts = env
                .call_method(
                    &self.0,
                    jni_str!("acquire"),
                    jni_sig!("(I)J"),
                    &[JValue::Int(timeout_ms)],
                )?
                .j()?;
            if pts == -1 {
                return Ok(Ok(None));
            }
            // -2 marks a final frame. Skip mapping planes entirely for frames
            // that won't be shown; always release the acquired decoder slot.
            let result = if conversion.accept(pts.max(0) as u64, force || pts == -2) {
                env.call_method(&self.0, jni_str!("mapFrame"), jni_sig!("()V"), &[])?;
                self.read_frame(env)?.map(Some)
            } else {
                Ok(None)
            };
            env.call_method(&self.0, jni_str!("releaseFrame"), jni_sig!("()V"), &[])?;
            Ok(result)
        })?
    }

    fn read_frame(&self, env: &mut Env<'_>) -> JniResult<Result<Frame>> {
        macro_rules! field {
            ($name:literal) => {
                env.get_field(&self.0, jni_str!($name), jni_sig!("I"))?
                    .i()?
            };
        }
        macro_rules! plane {
            ($name:literal) => {{
                let obj = env
                    .get_field(&self.0, jni_str!($name), jni_sig!("Ljava/nio/ByteBuffer;"))?
                    .l()?;
                let buffer = env.cast_local::<JByteBuffer>(obj)?;
                let data = env.get_direct_buffer_address(&buffer)?;
                let capacity = env.get_direct_buffer_capacity(&buffer)?;
                // SAFETY: ImageReader exposes direct read-only buffers. NativeMedia
                // holds the acquired image until releaseFrame, after rgba() returns.
                // Chroma views can overlap but these Rust borrows are all shared.
                unsafe { std::slice::from_raw_parts(data, capacity) }
            }};
        }
        Ok(Planes {
            width: field!("width") as u32,
            height: field!("height") as u32,
            y: plane!("y"),
            u: plane!("u"),
            v: plane!("v"),
            y_stride: field!("yStride") as usize,
            uv_stride: field!("uvStride") as usize,
            uv_step: field!("uvStep") as usize,
            rotation: field!("rotation"),
            data_space: field!("dataSpace"),
        }
        .rgba())
    }
}

pub(crate) struct Encoder {
    surface: surface::Surface,
    recorder: Native,
}

impl Encoder {
    pub fn new(path: &Path, fmt: Format) -> Result<Self> {
        let recorder = java(|env, class| {
            let name = env.new_string(path.to_string_lossy())?;
            let object = env
                .call_static_method(
                    class,
                    jni_str!("record"),
                    jni_sig!("(Ljava/lang/String;IIIZ)Ldev/luma/monitor/NativeMedia;"),
                    &[
                        JValue::Object(&name),
                        JValue::Int(fmt.width as i32),
                        JValue::Int(fmt.height as i32),
                        JValue::Int(fmt.fps as i32),
                        JValue::Bool(fmt.mic),
                    ],
                )?
                .l()?;
            Ok(Native(env.new_global_ref(&object)?))
        })?;
        let window = java(|env, _| {
            let target = env
                .get_field(
                    &recorder.0,
                    jni_str!("encoderSurface"),
                    jni_sig!("Landroid/view/Surface;"),
                )?
                .l()?;
            // SAFETY: Java owns this surface until Native::drop. Surface::new
            // takes responsibility for the acquired native reference.
            Ok(unsafe { ANativeWindow_fromSurface(env.get_raw(), target.as_raw()) })
        })?;
        let mut surface = surface::Surface::new(window, fmt)?;
        java(|env, _| {
            env.call_method(&recorder.0, jni_str!("start"), jni_sig!("()V"), &[])?
                .v()
        })?;
        surface.begin()?;
        Ok(Self { surface, recorder })
    }

    pub fn write(&mut self, rgba: &[u8], pts_us: u64) -> Result<()> {
        self.surface.draw(rgba, pts_us)
    }

    pub fn pump(&mut self) -> Result<()> {
        java(|env, _| {
            env.call_method(&self.recorder.0, jni_str!("check"), jni_sig!("()V"), &[])?
                .v()
        })
    }

    pub fn finish(self) -> Result<()> {
        java(|env, _| {
            env.call_method(&self.recorder.0, jni_str!("finish"), jni_sig!("()V"), &[])?
                .v()
        })
    }
}

pub(crate) struct Camera(Native);

impl Camera {
    pub fn list() -> Result<Vec<InputDevice>> {
        java(|env, class| {
            let data = env
                .call_static_method(
                    class,
                    jni_str!("devices"),
                    jni_sig!("()[Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            let rows = env.cast_local::<JObjectArray<JString>>(data)?;
            let mut devices = Vec::new();
            for i in 0..rows.len(env)? / 2 {
                let id = rows.get_element(env, 2 * i)?.try_to_string(env)?;
                let name = rows.get_element(env, 2 * i + 1)?.try_to_string(env)?;
                devices.push(InputDevice { id, name });
            }
            Ok(devices)
        })
    }

    pub fn open(id: &str) -> Result<Self> {
        java(|env, class| {
            let name = env.new_string(id)?;
            let object = env
                .call_static_method(
                    class,
                    jni_str!("camera"),
                    jni_sig!("(Ljava/lang/String;)Ldev/luma/monitor/NativeMedia;"),
                    &[JValue::Object(&name)],
                )?
                .l()?;
            Ok(Self(Native(env.new_global_ref(&object)?)))
        })
    }

    pub fn frame(&mut self, conversion: &mut Conversion) -> Result<Option<Frame>> {
        self.0.take(100, conversion, false)
    }
}

pub(crate) struct Playback {
    player: Native,
    duration: f64,
    playing: bool,
    last_position: f64,
    waiting: Option<Instant>,
}

impl Playback {
    pub fn open(path: &Path) -> Result<Self> {
        let player = java(|env, class| {
            let name = env.new_string(path.to_string_lossy())?;
            let object = env
                .call_static_method(
                    class,
                    jni_str!("player"),
                    jni_sig!("(Ljava/lang/String;)Ldev/luma/monitor/NativeMedia;"),
                    &[JValue::Object(&name)],
                )?
                .l()?;
            Ok(Native(env.new_global_ref(&object)?))
        })?;
        Self::from_player(player)
    }

    pub fn open_fd(fd: BorrowedFd<'_>) -> Result<Self> {
        let player = java(|env, class| {
            let object = env
                .call_static_method(
                    class,
                    jni_str!("playerFd"),
                    jni_sig!("(I)Ldev/luma/monitor/NativeMedia;"),
                    &[JValue::Int(fd.as_raw_fd())],
                )?
                .l()?;
            Ok(Native(env.new_global_ref(&object)?))
        })?;
        Self::from_player(player)
    }

    fn from_player(player: Native) -> Result<Self> {
        let ms = java(|env, _| {
            env.call_method(&player.0, jni_str!("duration"), jni_sig!("()I"), &[])?
                .i()
        })?;
        Ok(Self {
            player,
            duration: ms as f64 / 1000.,
            playing: false,
            last_position: 0.,
            waiting: Some(Instant::now()),
        })
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    pub fn seek(&mut self, seconds: f64) -> Result<()> {
        let ms = (seconds * 1000.) as i64;
        java(|env, _| {
            env.call_method(
                &self.player.0,
                jni_str!("seek"),
                jni_sig!("(J)V"),
                &[JValue::Long(ms)],
            )?
            .v()
        })?;
        self.waiting = Some(Instant::now());
        Ok(())
    }

    pub fn set_playing(&mut self, playing: bool) -> Result<()> {
        java(|env, _| {
            env.call_method(
                &self.player.0,
                jni_str!("play"),
                jni_sig!("(Z)V"),
                &[JValue::Bool(playing)],
            )?
            .v()
        })?;
        self.playing = playing;
        Ok(())
    }

    pub fn tick(&mut self, conversion: &mut Conversion) -> Result<Tick> {
        // MediaPlayer may signal EOF after its last ImageReader buffer.
        let tail = self.duration > 0. && self.last_position + 0.125 >= self.duration;
        let frame = self.player.take(
            32,
            conversion,
            !self.playing || self.waiting.is_some() || tail,
        )?;
        if frame.is_some() {
            self.waiting = None;
        } else if self
            .waiting
            .is_some_and(|start| start.elapsed() > Duration::from_secs(3))
        {
            return Err("Плеер не выдал видеокадр".into());
        }
        let (position, ended) = java(|env, _| {
            let ms = env
                .call_method(&self.player.0, jni_str!("position"), jni_sig!("()I"), &[])?
                .i()?;
            let ended = env
                .get_field(&self.player.0, jni_str!("ended"), jni_sig!("Z"))?
                .z()?;
            Ok((ms as f64 / 1000., ended))
        })?;
        if ended {
            self.playing = false;
        }
        self.last_position = position;
        let delay = (!ended && (self.playing || self.waiting.is_some())).then_some(Duration::ZERO);
        Ok(Tick {
            frame,
            position,
            ended,
            delay,
        })
    }
}
