//! Optional Android display bridge. Lives only on the owning render thread.
//! No Java reference or JPEG address survives a method return.
#![cfg(target_os = "android")]

use jni::{
    Env, EnvUnowned,
    errors::ThrowRuntimeExAndDefault,
    jni_str,
    objects::{JByteArray, JByteBuffer, JClass, JIntArray, JObject, JString},
    strings::JNIString,
    sys::{JNIEnv, jobject},
};
use luma_render::{
    output::{Output, Viewport},
    player::{Player, Status},
    reference::Settings,
};
use std::{cell::RefCell, ffi::c_void, ptr::NonNull};
use wgpu::{
    rwh::{AndroidDisplayHandle, AndroidNdkWindowHandle},
    *,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_fromSurface(env: *mut JNIEnv, surface: jobject) -> *mut c_void;
    fn ANativeWindow_release(window: *mut c_void);
}

struct Window(NonNull<c_void>);
impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: balances exactly one successful ANativeWindow_fromSurface.
        unsafe { ANativeWindow_release(self.0.as_ptr()) };
    }
}

// Drop order is significant. No Output may outlive its ANativeWindow reference.
struct Attached {
    output: Output<'static>,
    _window: Window,
    generation: i64,
}

struct Display {
    attached: Option<Attached>,
    player: Player,
    pixels: Vec<u8>,
    adapter: Adapter,
    instance: Instance,
}

thread_local! {
    static DISPLAY: RefCell<Option<Display>> = const { RefCell::new(None) };
}

fn invoke<'a, T: Default>(
    mut scope: EnvUnowned<'a>,
    work: impl FnOnce(&mut Env<'a>) -> Result<T>,
) -> T {
    scope
        .with_env(|env| -> jni::errors::Result<T> {
            match work(env) {
                Ok(value) => Ok(value),
                Err(error) => {
                    if !env.exception_check() {
                        env.throw_new(
                            jni_str!("java/lang/IllegalStateException"),
                            JNIString::from(error.to_string()),
                        )?;
                    }
                    Ok(T::default())
                }
            }
        })
        .resolve::<ThrowRuntimeExAndDefault>()
}

fn display<T>(f: impl FnOnce(&mut Display) -> Result<T>) -> Result<T> {
    DISPLAY.with_borrow_mut(|state| f(state.as_mut().ok_or("no renderer on this thread")?))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_start<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    width: i32,
    height: i32,
    table: JByteArray<'a>,
) {
    start(scope, width, height, table, None);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_startCube<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    width: i32,
    height: i32,
    table: JByteArray<'a>,
    text: JString<'a>,
) {
    start(scope, width, height, table, Some(text));
}

fn start<'a>(
    scope: EnvUnowned<'a>,
    width: i32,
    height: i32,
    table: JByteArray<'a>,
    text: Option<JString<'a>>,
) {
    invoke(scope, |env| {
        let cube = match text {
            Some(data) => Some(luma_render::cube::Cube::parse(&data.try_to_string(env)?)?),
            None => None,
        };
        if table.len(env)? != 33 * 33 * 33 * 3 || DISPLAY.with_borrow(|d| d.is_some()) {
            return Err("invalid calibration or duplicate start".into());
        }
        let rgb = env.convert_byte_array(&table)?;
        let instance = Instance::new(InstanceDescriptor {
            backends: Backends::VULKAN,
            ..InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::LowPower,
            ..Default::default()
        }))?;
        if adapter.get_info().device_type == DeviceType::Cpu {
            return Err("software adapter".into());
        }
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))?;
        let player = Player::new(
            &device,
            &queue,
            [width.try_into()?, height.try_into()?],
            &rgb,
            cube.as_ref(),
        )?;
        DISPLAY.set(Some(Display {
            attached: None,
            instance,
            adapter,
            player,
            pixels: Vec::new(),
        }));
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_stop(scope: EnvUnowned, _: JClass) {
    invoke(scope, |_| {
        DISPLAY.set(None);
        Ok(())
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_attach<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    generation: i64,
    surface: JObject<'a>,
    width: i32,
    height: i32,
) {
    invoke(scope, |env| {
        display(|d| {
            if generation <= 0
                || surface.is_null()
                || d.attached.is_some()
                || !env.is_instance_of(&surface, jni_str!("android/view/Surface"))?
            {
                return Err("expected a fresh Android Surface".into());
            }
            let size = [u32::try_from(width)?, u32::try_from(height)?];
            // SAFETY: checked the Surface class, JNI reference is live on this thread.
            let ptr = unsafe { ANativeWindow_fromSurface(env.get_raw(), surface.as_raw()) };
            let window = Window(NonNull::new(ptr).ok_or("released Android Surface")?);
            let target = SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: Some(AndroidDisplayHandle::new().into()),
                raw_window_handle: AndroidNdkWindowHandle::new(window.0).into(),
            };
            // SAFETY: the unique native window reference lives inside Attached.
            // On error the temporary surface is destroyed before the local Window.
            let surface = unsafe { d.instance.create_surface_unsafe(target)? };
            let output = d.player.bind(surface, &d.adapter, size, true)?;
            d.attached = Some(Attached {
                output,
                _window: window,
                generation,
            });
            Ok(())
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_detach(
    scope: EnvUnowned,
    _: JClass,
    generation: i64,
) {
    invoke(scope, |_| {
        display(|d| {
            if d.attached
                .as_ref()
                .is_some_and(|a| a.generation == generation)
            {
                d.attached = None;
                d.player.clear_waveform();
            }
            Ok(())
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_resize(
    scope: EnvUnowned,
    _: JClass,
    generation: i64,
    width: i32,
    height: i32,
) {
    invoke(scope, |_| {
        display(|d| {
            if let Some(a) = d.attached.as_mut().filter(|a| a.generation == generation) {
                d.player
                    .resize(&mut a.output, [width.try_into()?, height.try_into()?])?;
            }
            Ok(())
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_configure<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    options: JIntArray<'a>,
) {
    invoke(scope, |env| {
        display(|d| {
            let mut values = [0; 8];
            let mut crop = [0_i32; 3];
            match options.len(env)? {
                8 => (),
                11 => options.get_region(env, 8, &mut crop)?,
                12 => {
                    options.get_region(env, 8, &mut crop)?;
                    let mut amount = [0];
                    options.get_region(env, 11, &mut amount)?;
                    d.player.set_amount(amount[0].try_into()?)?;
                }
                _ => return Err("invalid settings".into()),
            }
            d.player.crop(crop.map(|v| v as u32))?;
            options.get_region(env, 0, &mut values)?;
            if values
                .iter()
                .zip([3, 100, 2, 1, 101, 101, 101, 1])
                .any(|(v, max)| !(0..=max).contains(v))
            {
                return Err("invalid assist parameters".into());
            }
            d.player
                .configure(bytemuck::cast_ref::<[i32; 8], Settings>(&values));
            Ok(())
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_submit<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    generation: i64,
    input: JByteBuffer<'a>,
    count: i32,
) -> i32 {
    invoke(scope, |env| {
        display(|d| {
            let Some(a) = d.attached.as_mut().filter(|a| a.generation == generation) else {
                return Ok(0);
            };
            if !a.output.active() {
                return Ok(0);
            }
            if !(1..=8 * 1024 * 1024).contains(&count)
                || env.get_direct_buffer_capacity(&input)? < count as usize
            {
                return Err("invalid JPEG buffer length".into());
            }
            let ptr = env.get_direct_buffer_address(&input)?;
            // SAFETY: private Java owner provides exclusive, initialized allocateDirect
            // memory. The local ref keeps it live. decode never retains the address.
            let jpeg = unsafe { std::slice::from_raw_parts_mut(ptr, count as usize) };
            let status = d.player.present(&mut a.output, jpeg)?;
            Ok(match status {
                Status::Presented => 1,
                Status::Suspended => 0,
                Status::Busy => 2,
                Status::InvalidJpeg => 3,
                Status::Rebind => {
                    d.attached = None;
                    d.player.clear_waveform();
                    4
                }
            })
        })
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_waveform<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    generation: i64,
    grid: JByteArray<'a>,
    rect: JIntArray<'a>,
    hz: i32,
) {
    invoke(scope, |env| {
        display(|d| {
            let Some(a) = d.attached.as_ref().filter(|a| a.generation == generation) else {
                return Ok(());
            };
            if hz == 0 {
                d.player.clear_waveform();
                return Ok(());
            }
            if rect.len(env)? != 4 || grid.len(env)? != 520 * 210 * 4 {
                return Err("invalid waveform arguments".into());
            }
            let mut area = [0; 4];
            rect.get_region(env, 0, &mut area)?;
            let [x, y, width, height] = area;
            let area = Viewport {
                x: x.try_into()?,
                y: y.try_into()?,
                width: width.try_into()?,
                height: height.try_into()?,
            };
            d.player.waveform(
                &a.output,
                area,
                &env.convert_byte_array(&grid)?,
                hz.try_into()?,
            )?;
            Ok(())
        })
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_updates(
    scope: EnvUnowned,
    _: JClass,
) -> i32 {
    invoke(scope, |_| {
        display(|d| Ok(d.player.waveform_updates() as i32))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_luma_monitor_NativeDisplay_meter<'a>(
    scope: EnvUnowned<'a>,
    _: JClass<'a>,
    request: i32,
    out: JByteArray<'a>,
) -> i32 {
    invoke(scope, |env| {
        display(|d| {
            d.pixels.resize(256 * 144 * 4, 0);
            let kind = d.player.read_meter(request.try_into()?, &mut d.pixels)?;
            let len = match kind {
                1 => d.pixels.len(),
                2 => luma_render::scopes::HIST_BINS * 4,
                _ => return Ok(0),
            };
            out.set_region(env, 0, bytemuck::cast_slice(&d.pixels[..len]))?;
            Ok(i32::from(kind))
        })
    })
}
