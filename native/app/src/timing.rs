//! Profiling is opt-in. The normal display path does not poll process counters,
//! request GPU timestamps or collect frame histories.
use crate::render::Cost;
use std::time::{Duration, Instant};
#[cfg(target_os = "android")]
fn cpu() -> Option<f64> {
    #[repr(C)]
    struct Timespec {
        sec: i64,
        nsec: i64,
    }
    unsafe extern "C" {
        fn clock_gettime(id: i32, out: *mut Timespec) -> i32;
    }
    let mut time = Timespec { sec: 0, nsec: 0 };
    // SAFETY: Android arm64 timespec uses two i64s. 2 = CLOCK_PROCESS_CPUTIME_ID.
    (unsafe { clock_gettime(2, &mut time) } == 0)
        .then_some(time.sec as f64 + time.nsec as f64 * 1e-9)
}
#[cfg(windows)]
fn cpu() -> Option<f64> {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: non-owning process pseudo-handle and four writable FILETIMEs.
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut start,
            &mut end,
            &mut kernel,
            &mut user,
        )
    }
    .ok()?;
    let value =
        |t: FILETIME| ((u64::from(t.dwHighDateTime) << 32) + u64::from(t.dwLowDateTime)) as f64;
    Some((value(kernel) + value(user)) * 1e-7)
}
#[derive(Default)]
pub struct Profiler {
    pub started: Option<Instant>,
    prev: Option<Instant>,
    cpu_start: Option<f64>,
    frames: u32,
    charts: u32,
    times: Vec<f64>,
    transfer: Duration,
    decode: Duration,
    submit: Duration,
    meter: Duration,
}
impl Profiler {
    pub fn start(&mut self) {
        *self = Self {
            started: Some(Instant::now()),
            cpu_start: cpu(),
            times: Vec::with_capacity(310),
            ..Default::default()
        };
    }
    pub fn frame(&mut self, now: Instant, transfer: Duration, cost: &Cost) {
        if self.started.is_none() {
            return;
        }
        if let Some(old) = self.prev {
            self.times.push((now - old).as_secs_f64() * 1000.);
        }
        self.prev = Some(now);
        self.frames += 1;
        self.charts += u32::from(cost.graph);
        self.transfer += transfer;
        self.decode += cost.decode;
        self.submit += cost.submit;
        self.meter += cost.charts;
    }
    #[cfg(feature = "qa")]
    pub fn metrics(&mut self) -> serde_json::Value {
        let secs = self
            .started
            .take()
            .map(|t| t.elapsed().as_secs_f64())
            .unwrap_or_default()
            .max(0.001);
        self.times.sort_unstable_by(f64::total_cmp);
        let p = |k| {
            self.times
                .get(self.times.len() * k / 100)
                .copied()
                .unwrap_or_default()
        };
        let cores = self.cpu_start.zip(cpu()).map(|(a, b)| (b - a) / secs);
        let avg = |d: Duration| d.as_secs_f64() * 1000. / self.frames.max(1) as f64;
        serde_json::json!({"frames":self.frames,"seconds":secs,"fps":self.frames as f64/secs,
            "cores":cores,"p50":p(50),"p95":p(95),"p99":p(99),"max":self.times.last(),"gaps":self.times.iter().filter(|&&d|d>=100.).count(),
            "transfer":avg(self.transfer),"decode":avg(self.decode),"submit":avg(self.submit),"meter":avg(self.meter),"charts":self.charts})
    }
    pub fn finish(&mut self, name: &str, size: [u32; 2], api: &str) -> String {
        let Some(start) = self.started.take() else {
            return String::new();
        };
        if self.frames == 0 {
            return "Нет новых кадров. Открой видео или подключи Sony.".into();
        }
        let secs = start.elapsed().as_secs_f64().max(0.001);
        let mut cpu_text = String::new();
        if let (Some(a), Some(b)) = (self.cpu_start, cpu()) {
            cpu_text = format!(" · CPU {:.2} ядра", ((b - a) / secs).max(0.));
        }
        let count = self.frames as f64;
        let avg = |d: Duration| d.as_secs_f64() * 1000. / count;
        self.times.sort_unstable_by(f64::total_cmp);
        let p = |k| {
            self.times
                .get(self.times.len() * k / 100)
                .copied()
                .unwrap_or_default()
        };
        let gaps = self.times.iter().filter(|&&d| d >= 100.).count();
        let mut out = format!(
            "{} · Rust · {api} · {}×{}\n{:.2} fps{cpu_text}\nИнтервал p95 {:.2} мс · p99 {:.2} мс · пауз ≥100 мс  {gaps}\n",
            name,
            size[0],
            size[1],
            count / secs,
            p(95),
            p(99)
        );
        out.push_str(&format!("Получение {:.2} мс · подготовка {:.2} мс\nОтправка на GPU {:.2} мс · скопы {} раз\nКоманды скопов {:.2} мс/с",
            avg(self.transfer),avg(self.decode),avg(self.submit),self.charts,self.meter.as_secs_f64()*1000./secs));
        out
    }
}
