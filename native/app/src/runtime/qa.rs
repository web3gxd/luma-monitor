//! Compiled only into isolated test packages. Reads one local JSON script at
//! launch. No server, no runtime debug port, no screen capture outside the app.
use super::*;
use serde_json::{Value, json};
#[cfg(windows)]
use std::io::Write;
use std::{collections::VecDeque, fs, path::Path};

#[derive(Default)]
pub(crate) struct Replay {
    data: Vec<u8>,
    preview: luma_core::usb::Preview,
    transaction: u32,
}
impl Replay {
    pub(crate) fn read(
        &mut self,
        cam: &mut luma_sony::Camera,
    ) -> luma_sony::Result<Option<&mut [u8]>> {
        if self.data.is_empty() {
            let Some(jpeg) = cam.preview()? else {
                return Ok(None);
            };
            // Identical framing and transfer delay to tests/fixtures/UsbReplay.java.
            let n = jpeg.len() as u32;
            let end = 12 + 128 + n + 256;
            self.data.extend(
                [end, 0x10090002, 0, 128, n, 128 + n, 256]
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
            );
            self.data.resize(140, 0);
            self.data.extend_from_slice(jpeg);
            self.data.resize(end as usize, 0);
            self.data.extend(
                [12u32, 0x20010003, 0]
                    .into_iter()
                    .flat_map(u32::to_le_bytes),
            );
        }
        let id = self.transaction;
        self.transaction = id.wrapping_add(1);
        let req = luma_core::usb::request(id);
        let end = self.data.len();
        self.data[8..12].copy_from_slice(&req[8..12]);
        self.data[end - 4..].copy_from_slice(&req[8..12]);
        thread::sleep(Duration::from_millis(8));
        let mut data = self.data.as_slice();
        Ok(self
            .preview
            .read(id, |buf| std::io::Read::read(&mut data, buf))?)
    }
}
#[derive(Clone, serde::Deserialize)]
pub struct Config {
    #[serde(skip)]
    pub dir: PathBuf,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub usb: bool,
    #[serde(default = "size")]
    pub size: [u32; 2],
    steps: VecDeque<Value>,
}
fn size() -> [u32; 2] {
    [1440, 960]
}
impl Config {
    pub(crate) fn load(dir: &Path) -> Result<Self> {
        let mut data: Self = serde_json::from_slice(&fs::read(dir.join("probe.json"))?)?;
        data.dir = dir.canonicalize()?;
        if data.usb && data.port.is_none() {
            return Err("replay needs the loopback camera".into());
        }
        Ok(data)
    }
    #[cfg(windows)]
    pub(crate) fn windows() -> Result<Option<Self>> {
        std::env::var_os("LUMA_QA")
            .map(|p| Self::load(Path::new(&p)))
            .transpose()
    }
    #[cfg(windows)]
    pub(crate) fn write(&self, line: &str) {
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("trace.jsonl"))
        {
            let _ = writeln!(f, "{line}");
        }
    }
}
#[derive(Default)]
pub struct State {
    pub(super) next: Option<Instant>,
    since: Option<Instant>,
    waiting: Option<Instant>,
    meter: Profiler,
    conversions: (u64, u64),
    presents: u64,
    pub(super) composes: u64,
    #[cfg(windows)]
    pub(super) thumb_requests: u64,
    #[cfg(windows)]
    pub(super) analyses: u64,
}
impl State {
    pub(super) fn presented(&mut self, new: bool, transfer: Duration, cost: &render::Cost) {
        self.presents += 1;
        if new {
            self.meter.frame(Instant::now(), transfer, cost);
        }
    }
}
impl App {
    pub(super) fn trace(&self, mut value: Value) {
        value["ms"] = json!(self.qa.since.map(|t| t.elapsed().as_millis()));
        self.host(Output::Metrics(value.to_string()));
    }
    pub(super) fn qa_start(&mut self) {
        if self.init.qa.is_none() {
            return;
        }
        self.qa.since = Some(Instant::now());
        self.qa.next = Some(Instant::now() + Duration::from_millis(50));
        let info = self.gpu.adapter.get_info();
        self.trace(json!({"event":"start","adapter":info.name,"backend":format!("{:?}",info.backend),"window":self.m.screen.px}));
    }
    fn qa_capture(&mut self, name: &str) -> Result<()> {
        if !name
            .chars()
            .all(|v| v.is_ascii_alphanumeric() || v == '-' || v == '_')
        {
            return Err("invalid capture name".into());
        }
        if self.dirty {
            self.compose();
        }
        use wgpu::*;
        let [w, h] = self.m.screen.px;
        let output = self.gpu.device.create_texture(&TextureDescriptor {
            label: Some("QA frame"),
            size: Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: self.gpu.format,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            texture_binding_view_dimension: None,
            view_formats: &[],
        });
        let meter = self.m.meter();
        self.gpu
            .draw(
                &output.create_view(&Default::default()),
                Draw {
                    screen: &self.m.screen,
                    prefs: &self.m.prefs,
                    photo: self.m.photo(),
                    review: self.m.review(),
                    clean: self.m.clean,
                    blink: self.blink,
                    meter,
                    measure: true,
                    jpeg: None,
                },
            )?
            .ok_or("QA frame missing")?;
        let mut rgba = crate::checks::read(&self.gpu, &output)?;
        if self.gpu.format == TextureFormat::Bgra8Unorm {
            for pixel in rgba.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
        }
        let path = self
            .init
            .qa
            .as_ref()
            .unwrap()
            .dir
            .join(format!("{name}.jpg"));
        luma_media::save_jpeg(&path, w, h, &rgba)?;
        self.trace(json!({"event":"capture","name":name,"size":[w,h]}));
        Ok(())
    }
    fn qa_state(&self, label: &str) {
        let m = &self.m;
        let controls: Vec<_> = self
            .hits
            .controls
            .iter()
            .filter(|h| h.action != A::Ignore)
            .map(|h| {
                let r = h.rect;
                json!([
                    format!("{:?}", h.action),
                    r.left(),
                    r.top(),
                    r.right(),
                    r.bottom()
                ])
            })
            .collect();
        #[cfg(windows)]
        let photo = {
            let s = &m.studio;
            json!({"active":m.photo(),"current":s.selected,"raw":s.current().is_some_and(|it|it.raw),"file":s.current().map(|it|it.name.clone()),
                "count":s.data.items.len(),"filtered":s.filtered.len(),"thumbs":s.thumbs.len(),"opening":s.opening.is_some(),
                "queued":s.queued,"conflicts":s.conflicts().len(),"subset":s.data.subset,"rev":s.current().map(|it|it.image_rev),
                "shown":self.photo_visible(),"unread":s.data.unread_stars,"thumb_requests":self.qa.thumb_requests,"analyses":self.qa.analyses,
                "folder":s.data.folder.file_name().map(|name|name.to_string_lossy()),"texture":self.photos.decoded,"changing":s.changing,"shutter":self.m.shutter_check().is_ok(),
                "edits":s.edits.len(),"saving":s.saving,"tether":s.tether(),"offline":s.offline,"blocked":s.blocked,"full":s.full,"timer":s.automatic.is_some(),
                "mark":s.current().map(|it|{let v=s.mark(it);[v.stars,v.pick]})})
        };
        #[cfg(not(windows))]
        let photo = Value::Null;
        let v = m.layout();
        let s = &m.screen;
        let status = &m.camera.status;
        let settings: std::collections::BTreeMap<_, _> = status
            .settings
            .iter()
            .map(|(key, value)| (key, value.value))
            .collect();
        let sony = json!({"dest":status.dest,"photos":status.photos,"rec":status.rec,"stale":m.camera.status_stale,"pending":m.camera.rec_pending.is_some(),
            "serial":self.camera.serial,"tries":self.camera.tries,"settings":settings,"focus":m.focus.map(|(p,_)|[p.x,p.y])});
        self.trace(json!({"event":"state","name":label,"sony":sony,"source":format!("{:?}",m.source),"size":m.dimensions(),"bounds":s.px,"scale":s.scale,
            "radii":s.radius,"cuts":format!("{:?}",s.cuts),"clean":m.clean,"full":m.fullscreen,"page":format!("{:?}",m.page),"select":format!("{:?}",m.selector),
            "view":[v.image.left(),v.image.top(),v.image.width(),v.image.height()],"pixel_scale":v.pixel_scale,"uv_center":[v.uv.center().x,v.uv.center().y],"zoom":m.framing.zoom,"scroll":m.scroll,
            "camera":m.camera.online,"waiting":m.camera.waiting,"busy":m.camera.busy,"fps":m.fps,"rec":m.camera.recording(),
            "address":m.camera.ip,"hint":m.camera.hint,"frozen":m.frozen,"plays":m.media.playing,"duration":m.media.duration,"position":m.media.position,
            "recording":m.media.recording,"changing":m.media.changing,"takes":m.media.takes.len(),"saving":m.media.saving,
            "warning":m.warning,"message":m.toast.as_ref().map(|t|&t.0),"metrics":m.metrics,"prefs":m.prefs,
            "graded":m.prefs.effects(m.photo(),m.clean).profile,"overlay":m.has_reference,"cube":m.has_lut,
            "clipped":[m.reading.low,m.reading.high],"pixel":m.reading.pixel,
            "controls":controls,"photo":photo,"present":self.qa.presents,"compose":self.qa.composes}));
    }
    fn qa_ready(&self, what: &str) -> bool {
        let m = &self.m;
        match what {
            "frame" => self.qa.presents > 0,
            "camera" => m.camera.online && !m.camera.waiting && !m.camera.busy,
            "idle" => m.camera.online && !m.camera.busy && m.camera.rec_pending.is_none(),
            "disconnected" => {
                !m.camera.online
                    && !m.camera.connecting
                    && self.camera.reconnect.is_none()
                    && self.camera.desired.is_none()
            }
            "cube" => m.has_lut,
            "ref" => m.has_reference,
            "still" => m.source == Source::Still && m.has_frame(),
            "pixel" => m.reading.pixel[3] != 0,
            _ if what.starts_with("serial:") => {
                what[7..]
                    .parse::<u64>()
                    .is_ok_and(|n| self.camera.serial >= n)
                    && m.camera.online
                    && !m.camera.waiting
            }
            _ if what.starts_with("file:") => self.fixture(&what[5..]).is_ok_and(|p| p.is_file()),
            "offline" => !m.camera.online && !m.camera.connecting,
            "rec" => m.camera.recording() && !m.camera.busy,
            "saved" => {
                !m.media.takes.is_empty()
                    && !m.media.saving
                    && !m.media.changing
                    && !m.media.recording
            }
            "recording" => m.media.recording,
            "movie" => m.media.playing && m.media.position > 0.,
            "stopped" => !m.media.playing && m.media.position > 0.,
            "visible" => self.foreground(),
            "detached" => !self.foreground() && self.display.is_none(),
            #[cfg(windows)]
            "photo" | "shown" => self.photo_visible(),
            #[cfg(windows)]
            "indexed" => !m.studio.data.unread_stars && m.studio.ready(),
            #[cfg(windows)]
            "tether" => m.studio.tether(),
            #[cfg(windows)]
            "blocked" => m.studio.blocked || m.studio.offline,
            #[cfg(windows)]
            _ if what.starts_with("shown:") || what.starts_with("photo:") => {
                self.photo_visible() && m.studio.current().is_some_and(|it| it.name == what[6..])
            }
            #[cfg(windows)]
            "full" => self.photo_visible() && m.studio.full,
            #[cfg(windows)]
            "xmp" => m.studio.edits.is_empty() && !m.studio.saving && m.studio.opening.is_none(),
            #[cfg(windows)]
            "folder" => m.studio.ready(),
            #[cfg(windows)]
            _ if what.starts_with("folder:") => {
                m.studio.tether()
                    && m.studio.data.folder.file_name() == Some(std::ffi::OsStr::new(&what[7..]))
            }
            _ if what.starts_with("saved:") => {
                self.qa_ready("saved")
                    && what[6..]
                        .parse::<usize>()
                        .is_ok_and(|n| m.media.takes.len() >= n)
            }
            _ if what.starts_with("at:") => what[3..].parse::<f64>().is_ok_and(|t| {
                (m.media.position - t).abs() < 0.25 && self.media.position_due.is_none()
            }),
            #[cfg(windows)]
            "thumbs" => !m.studio.thumbs.is_empty(),
            #[cfg(windows)]
            "live" => m.studio.active && !m.review() && m.studio.opening.is_none(),
            #[cfg(windows)]
            "video" => !m.photo(),
            _ => false,
        }
    }
    fn fixture(&self, path: &str) -> Result<PathBuf> {
        let dir = &self.init.qa.as_ref().unwrap().dir;
        if path.is_empty()
            || Path::new(path)
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err("only a relative fixture path is supported".into());
        }
        let path = dir.join(path).canonicalize()?;
        if !path.starts_with(dir) {
            return Err("fixture must stay in QA directory".into());
        }
        Ok(path)
    }
    fn conversions(&self) -> (u64, u64) {
        self.media
            .player
            .as_ref()
            .map(Player::conversion_counts)
            .or_else(|| self.media.input.as_ref().map(VideoInput::conversion_counts))
            .unwrap_or_default()
    }
    fn qa_step(&mut self, step: &Value) -> Result<u64> {
        if let Some(ms) = step.as_u64() {
            return Ok(ms);
        }
        let arg = step[1].as_str().unwrap_or("");
        let f = |i: usize| step[i].as_f64().unwrap_or_default() as f32;
        let name = step[0].as_str().unwrap_or("");
        match name {
            "connect" => {
                if self.init.qa.as_ref().unwrap().port.is_none() {
                    return Err("only loopback is supported".into());
                }
                self.connect(Endpoint::Wifi(String::new()));
            }
            "key" => {
                let key = KeyPress {
                    code: f(1) as u32,
                    ctrl: step[2].as_bool() == Some(true),
                    repeat: step[3].as_bool() == Some(true),
                };
                self.trace(
                    json!({"event":"key","code":key.code,"repeat":key.repeat,"ctrl":key.ctrl}),
                );
                self.key(key);
            }
            "text" => self.text(arg),
            "keys" => {
                for k in step[1].as_array().ok_or("keys must be an array")? {
                    self.key(KeyPress {
                        code: k.as_u64().unwrap_or_default() as u32,
                        ..Default::default()
                    });
                }
            }
            "set" => self.set(serde_json::from_value(step[1].clone())?, f(2) as u8),
            "click" => {
                if self.dirty {
                    self.compose();
                }
                let hit = self
                    .hits
                    .controls
                    .iter()
                    .rev()
                    .find(|h| format!("{:?}", h.action) == arg)
                    .ok_or_else(|| format!("missing control {arg}"))?;
                let at = hit.rect.center();
                if self.hits.over(at).as_ref() != Some(&hit.action) {
                    return Err(format!("blocked {arg} at {at:?}").into());
                }
                self.pointer(Pointer::Down, at);
                self.pointer(Pointer::Up, at);
            }
            "pointer" => {
                let kind = match arg {
                    "down" => Pointer::Down,
                    "up" => Pointer::Up,
                    "move" => Pointer::Move,
                    "double" => Pointer::Double,
                    "wheel" => Pointer::Wheel(f(4)),
                    "pinch" => Pointer::Magnify(f(4)),
                    "right" => Pointer::Right,
                    _ => Pointer::Cancel,
                };
                self.pointer(kind, epaint::pos2(f(2), f(3)));
            }
            "back" => self.back(),
            "seek" => self.seek(f(1)),
            "tap_graph" => {
                let at = self.m.layout().scope.center();
                if !at.is_finite() {
                    return Err("missing graph".into());
                }
                self.pointer(Pointer::Down, at);
                self.pointer(Pointer::Up, at);
            }
            #[cfg(target_os = "android")]
            "background" => {
                self.trace(json!({"event":"background","name":arg}));
                self.host(Output::Background);
            }
            "hide" => self.visibility(false),
            "show" => self.visibility(true),
            "conversion" => self.conversion_budget(f(1) as u32),
            #[cfg(target_os = "android")]
            "open_fd" => {
                let fd = fs::File::open(self.fixture(arg)?)?;
                self.open_fd(fd.into());
            }
            "open" => {
                let kind = match arg {
                    "folder" => Browse::Folder,
                    "jpeg" => Browse::Selection,
                    "cube" => Browse::Cube,
                    "ref" => Browse::Reference,
                    _ => Browse::Media,
                };
                let paths = step[2]
                    .as_array()
                    .map_or_else(|| std::slice::from_ref(&step[2]), |v| v.as_slice());
                let files = paths
                    .iter()
                    .map(|v| self.fixture(v.as_str().ok_or("path must be a string")?))
                    .collect::<Result<Vec<_>>>()?;
                self.browse_result(kind, Ok(files));
            }
            "capture" => self.qa_capture(arg)?,
            "state" => self.qa_state(arg),
            #[cfg(target_os = "android")]
            "scratch" => self.gpu.decoder.bench.copy = f(1) > 0.,
            "begin" => {
                #[cfg(target_os = "android")]
                let _ = self.gpu.decoder.bench.take();
                self.trace(json!({"event":"begin","name":arg}));
                self.qa.presents = 0;
                self.qa.composes = 0;
                self.qa.conversions = self.conversions();
                self.qa.meter.start();
            }
            "sample" => {
                let mut val = self.qa.meter.metrics();
                val["event"] = json!("sample");
                val["name"] = json!(arg);
                val["presents"] = json!(self.qa.presents);
                val["composes"] = json!(self.qa.composes);
                let (converted, skipped) = self.conversions();
                val["converted"] = json!(converted.saturating_sub(self.qa.conversions.0));
                val["skipped"] = json!(skipped.saturating_sub(self.qa.conversions.1));
                #[cfg(target_os = "android")]
                {
                    let mut data = self.gpu.decoder.bench.take();
                    if !data.is_empty() {
                        val["scratch"] = json!(self.gpu.decoder.bench.copy);
                        for (i, key) in ["header_us", "jpeg_us", "copy_us"].iter().enumerate() {
                            data.sort_unstable_by_key(|r| r[i]);
                            val[*key] = json!([
                                data[data.len() / 2][i],
                                data[data.len() * 95 / 100][i],
                                data.iter().map(|r| r[i] as u64).sum::<u64>() / data.len() as u64
                            ]);
                        }
                    }
                }
                self.trace(val);
            }
            "quit" => self.close(),
            "terminate" => {
                self.done = true;
            }
            _ => return Err(format!("unsupported test operation {step}").into()),
        }
        Ok(20)
    }
    pub(super) fn qa_tick(&mut self, now: Instant) {
        if self.qa.next.is_none_or(|t| t > now) {
            return;
        }
        self.qa.next = None;
        let Some(step) = self.init.qa.as_mut().and_then(|q| q.steps.pop_front()) else {
            self.trace(json!({"event":"end"}));
            self.close();
            return;
        };
        let res = if step[0] == "wait" {
            let what = step[1].as_str().unwrap_or("");
            if self.qa_ready(what) {
                self.qa.waiting = None;
                Ok(1)
            } else if self.qa.waiting.get_or_insert(now).elapsed().as_millis()
                > step[2].as_u64().unwrap_or(8000) as u128
            {
                Err(format!("timeout waiting for {what}").into())
            } else {
                self.init.qa.as_mut().unwrap().steps.push_front(step);
                Ok(25)
            }
        } else {
            self.qa_step(&step)
        };
        match res {
            Ok(ms) => self.qa.next = Some(Instant::now() + Duration::from_millis(ms)),
            Err(e) => {
                self.trace(json!({"event":"error","message":e.to_string()}));
                self.qa_state("failure");
                self.done = true;
            }
        }
    }
}
