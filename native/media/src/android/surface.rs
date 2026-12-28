//! Feed the system video encoder directly through its input Surface. GL uses
//! a worker-owned context and a persistent texture. No Bitmap or CPU readback.
use crate::{Result, capture::Format};
use std::{
    ffi::{c_char, c_void},
    ptr::{null, null_mut},
};

type Handle = *mut c_void;

#[link(name = "android")]
unsafe extern "C" {
    fn ANativeWindow_release(window: Handle);
}

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetDisplay(native: Handle) -> Handle;
    fn eglInitialize(display: Handle, major: *mut i32, minor: *mut i32) -> u32;
    fn eglChooseConfig(
        display: Handle,
        attrs: *const i32,
        config: *mut Handle,
        size: i32,
        count: *mut i32,
    ) -> u32;
    fn eglCreateContext(
        display: Handle,
        config: Handle,
        share: Handle,
        attrs: *const i32,
    ) -> Handle;
    fn eglCreateWindowSurface(
        display: Handle,
        config: Handle,
        window: Handle,
        attrs: *const i32,
    ) -> Handle;
    fn eglMakeCurrent(display: Handle, draw: Handle, read: Handle, context: Handle) -> u32;
    fn eglPresentationTimeANDROID(display: Handle, surface: Handle, ns: i64) -> u32;
    fn eglSwapBuffers(display: Handle, surface: Handle) -> u32;
    fn eglDestroySurface(display: Handle, surface: Handle) -> u32;
    fn eglDestroyContext(display: Handle, context: Handle) -> u32;
    fn eglTerminate(display: Handle) -> u32;
    fn eglReleaseThread() -> u32;
    fn eglGetError() -> i32;
}

#[link(name = "GLESv2")]
unsafe extern "C" {
    fn glCreateShader(ty: u32) -> u32;
    fn glShaderSource(id: u32, count: i32, source: *const *const c_char, lengths: *const i32);
    fn glCompileShader(id: u32);
    fn glCreateProgram() -> u32;
    fn glAttachShader(program: u32, id: u32);
    fn glBindAttribLocation(program: u32, index: u32, name: *const c_char);
    fn glLinkProgram(program: u32);
    fn glGetProgramiv(program: u32, param: u32, value: *mut i32);
    fn glUseProgram(program: u32);
    fn glEnableVertexAttribArray(index: u32);
    fn glVertexAttribPointer(
        index: u32,
        size: i32,
        ty: u32,
        normalized: u8,
        stride: i32,
        data: *const f32,
    );
    fn glGenTextures(count: i32, names: *mut u32);
    fn glBindTexture(target: u32, name: u32);
    fn glTexParameteri(target: u32, param: u32, value: i32);
    fn glTexImage2D(
        target: u32,
        level: i32,
        internal: i32,
        w: i32,
        h: i32,
        border: i32,
        format: u32,
        ty: u32,
        data: *const u8,
    );
    fn glTexSubImage2D(
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        format: u32,
        ty: u32,
        data: *const u8,
    );
    fn glDrawArrays(mode: u32, first: i32, count: i32);
    fn glGetError() -> u32;
}

#[repr(C)]
#[derive(Default)]
struct Timespec {
    seconds: i64,
    ns: i64,
}

unsafe extern "C" {
    fn clock_gettime(clock: i32, time: *mut Timespec) -> i32;
}

const TEX: u32 = 0x0de1;
const RGBA: u32 = 0x1908;
const UBYTE: u32 = 0x1401;

pub(super) struct Surface {
    native: Handle,
    display: Handle,
    context: Handle,
    target: Handle,
    width: i32,
    height: i32,
    epoch_ns: i64,
}

impl Surface {
    pub fn new(native: Handle, fmt: Format) -> Result<Self> {
        if native.is_null() {
            return Err("Нет поверхности записи".into());
        }
        let mut this = Self {
            native,
            display: null_mut(),
            context: null_mut(),
            target: null_mut(),
            width: fmt.width as i32,
            height: fmt.height as i32,
            epoch_ns: 0,
        };
        // SAFETY: owner is the dedicated recording worker. No GL calls touch
        // the UI's Vulkan resources. Drop unwinds every completed EGL step.
        unsafe {
            let display = eglGetDisplay(null_mut());
            if display.is_null() || eglInitialize(display, null_mut(), null_mut()) == 0 {
                return Err("Нет EGL для записи".into());
            }
            this.display = display;
            let attrs = [
                0x3024, 8, 0x3023, 8, 0x3022, 8, // RGB888
                0x3033, 4, 0x3040, 4, // window, ES 2
                0x3142, 1, 0x3038, // EGL_RECORDABLE_ANDROID, EGL_NONE
            ];
            let (mut config, mut count) = (null_mut(), 0);
            if eglChooseConfig(display, attrs.as_ptr(), &mut config, 1, &mut count) == 0
                || count == 0
            {
                return Err("Нет конфигурации для видеокодера".into());
            }
            this.context =
                eglCreateContext(display, config, null_mut(), [0x3098, 2, 0x3038].as_ptr());
            this.target = eglCreateWindowSurface(display, config, native, null());
            if this.context.is_null()
                || this.target.is_null()
                || eglMakeCurrent(display, this.target, this.target, this.context) == 0
            {
                return Err(format!("Поверхность записи · EGL {:x}", eglGetError()));
            }
            // Source scanline 0 goes to the top of the output video.
            let program = glCreateProgram();
            for (ty, source) in [
                (0x8b31, c"attribute vec2 p; varying vec2 uv; void main(){ uv=vec2(0.5+0.5*p.x,0.5-0.5*p.y); gl_Position=vec4(p,0.,1.); }"),
                (0x8b30, c"precision highp float; varying vec2 uv; uniform sampler2D tex; void main(){ gl_FragColor=texture2D(tex,uv); }"),
            ] {
                let shader = glCreateShader(ty);
                glShaderSource(shader, 1, &source.as_ptr(), null());
                glCompileShader(shader);
                glAttachShader(program, shader);
            }
            glBindAttribLocation(program, 0, c"p".as_ptr());
            glLinkProgram(program);
            let mut linked = 0;
            glGetProgramiv(program, 0x8b82, &mut linked);
            if linked == 0 {
                return Err("Ошибка шейдера записи".into());
            }
            glUseProgram(program);
            static QUAD: [f32; 8] = [-1., -1., 1., -1., -1., 1., 1., 1.];
            glEnableVertexAttribArray(0);
            glVertexAttribPointer(0, 2, 0x1406, 0, 0, QUAD.as_ptr());
            let mut texture = 0;
            glGenTextures(1, &mut texture);
            glBindTexture(TEX, texture);
            glTexParameteri(TEX, 0x2800, 0x2600); // nearest
            glTexParameteri(TEX, 0x2801, 0x2600);
            glTexParameteri(TEX, 0x2802, 0x812f); // clamp to edge
            glTexParameteri(TEX, 0x2803, 0x812f);
            glTexImage2D(
                TEX,
                0,
                RGBA as i32,
                this.width,
                this.height,
                0,
                RGBA,
                UBYTE,
                null(),
            );
            if glGetError() != 0 {
                return Err("Не удалось создать текстуру записи".into());
            }
        }
        Ok(this)
    }

    pub fn begin(&mut self) -> Result<()> {
        let mut t = Timespec::default();
        // SAFETY: CLOCK_MONOTONIC, Android LP64 timespec. Use the same timebase
        // as MediaRecorder audio and the Rust Instant supplied by Recorder.
        if unsafe { clock_gettime(1, &mut t) } != 0 {
            return Err("Нет таймера записи".into());
        }
        self.epoch_ns = t.seconds * 1_000_000_000 + t.ns;
        Ok(())
    }

    pub fn draw(&self, rgba: &[u8], pts_us: u64) -> Result<()> {
        if rgba.len() != (self.width * self.height * 4) as usize {
            return Err("Неполный кадр RGBA".into());
        }
        // SAFETY: context is always current on this worker. TexSubImage reads
        // exactly the validated tightly packed source and doesn't retain it.
        unsafe {
            glTexSubImage2D(
                TEX,
                0,
                0,
                0,
                self.width,
                self.height,
                RGBA,
                UBYTE,
                rgba.as_ptr(),
            );
            glDrawArrays(5, 0, 4);
            if glGetError() != 0
                || eglPresentationTimeANDROID(
                    self.display,
                    self.target,
                    self.epoch_ns + pts_us as i64 * 1000,
                ) == 0
                || eglSwapBuffers(self.display, self.target) == 0
            {
                return Err("Видеокодер остановился".into());
            }
        }
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: release the worker's context, which owns all GL resources,
        // then balance the single ANativeWindow_fromSurface in Encoder::new.
        unsafe {
            if !self.display.is_null() {
                eglMakeCurrent(self.display, null_mut(), null_mut(), null_mut());
                if !self.target.is_null() {
                    eglDestroySurface(self.display, self.target);
                }
                if !self.context.is_null() {
                    eglDestroyContext(self.display, self.context);
                }
                eglTerminate(self.display);
                eglReleaseThread();
            }
            ANativeWindow_release(self.native);
        }
    }
}
