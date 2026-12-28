//! Test-only render target. It reads our own generated frames, never a desktop.
use crate::render::*;
use std::time::Duration;
use wgpu::*;
pub fn wait(g: &Gpu) -> Result<()> {
    g.device.poll(PollType::Wait {
        submission_index: None,
        timeout: Some(Duration::from_secs(10)),
    })?;
    Ok(())
}
pub fn read(g: &Gpu, source: &Texture) -> Result<Vec<u8>> {
    let w = source.width() * 4;
    let stride = w.next_multiple_of(COPY_BYTES_PER_ROW_ALIGNMENT);
    let dst = g.device.create_buffer(&BufferDescriptor {
        label: Some("QA target"),
        size: u64::from(stride) * u64::from(source.height()),
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = g.device.create_command_encoder(&Default::default());
    enc.copy_texture_to_buffer(
        source.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &dst,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        source.size(),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    enc.map_buffer_on_submit(&dst, MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    g.queue.submit([enc.finish()]).ok_or("QA submission")?;
    wait(g)?;
    rx.recv_timeout(Duration::from_secs(1))??;
    let bytes = dst.get_mapped_range(..)?;
    let mut result = Vec::with_capacity(w as usize * source.height() as usize);
    for row in bytes.chunks_exact(stride as usize) {
        result.extend_from_slice(&row[..w as usize]);
    }
    drop(bytes);
    dst.unmap();
    Ok(result)
}

#[test]
#[ignore = "uses the system graphics adapter"]
fn display_and_meter() -> Result<()> {
    use crate::{
        charts::Request,
        config::{Key, Preferences},
        paint::*,
        view::Screen,
    };
    let mut gpu = Gpu::new(&instance(), None)?;
    println!("physical adapter {:?}", gpu.adapter.get_info());
    let size = [256, 144];
    let s = Screen::new(size, 1., false, [0.; 4], vec![]);
    let out = texture(
        &gpu.device,
        size,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    );
    let target = out.create_view(&Default::default());
    let mut f = fonts()?;
    let mut paint = Paint::new(&mut f, &s);
    paint.image(VIDEO, s.bounds(), ALL);
    gpu.scene(size, paint.finish());
    let mut pixels = vec![];
    for y in 0..144u8 {
        for x in 0..=255u8 {
            pixels.extend([x, 255 - x, y, 255]);
        }
    }
    gpu.image(false, size, &pixels)?;
    let table = luma_render::reference::resolve_table(crate::RESOLVE);
    let mut p = Preferences::default();
    for mode in 0..5 {
        p.set(Key::First, mode);
        p.set(Key::Second, mode % 3);
        p.set(Key::Log, u8::from(mode != 0));
        p.set(Key::Peak, u8::from(mode == 3));
        p.set(Key::False, u8::from(mode == 4));
        let req = Request::from(&p, false, false, false, Some([108, 117]));
        gpu.draw(
            &target,
            Draw {
                screen: &s,
                prefs: &p,
                photo: false,
                review: false,
                clean: false,
                blink: false,
                meter: req,
                measure: true,
                jpeg: None,
            },
        )?
        .unwrap();
        let data = read(&gpu, &out)?;
        let charts = gpu.charts.as_mut().unwrap();
        let (meter, _) = charts.poll(&gpu.device).unwrap();
        let graph = charts.texture.clone();
        let chart = read(&gpu, &graph)?;
        for half in chart.as_chunks::<{ 520 * 210 * 4 }>().0 {
            assert!(
                half.as_chunks::<4>()
                    .0
                    .iter()
                    .any(|px| px[1] > 100 || px[0] > 100 || px[2] > 100),
                "empty chart {mode}"
            );
        }
        let settings = p.effects(false, false);
        let mut delta = 0u64;
        for (i, pixel) in data.as_chunks::<4>().0.iter().enumerate() {
            let expected = luma_render::reference::pixel(
                &pixels,
                256,
                144,
                &table,
                &settings,
                (i % 256) as u32,
                (i / 256) as u32,
            );
            delta += expected
                .into_iter()
                .zip(pixel)
                .map(|(a, &b)| a.abs_diff(b) as u64)
                .sum::<u64>();
        }
        let reading = luma_render::reference::pixel(
            &pixels,
            256,
            144,
            &table,
            &p.effects(false, true),
            108,
            117,
        );
        println!("chart {mode}, {}, total difference {delta}", meter.luma());
        assert!(delta < 256 * 144 * 2);
        assert!(
            meter
                .pixel
                .into_iter()
                .zip(reading)
                .all(|(a, b)| a.abs_diff(b) <= 1)
        );
        if mode == 0 {
            assert_eq!(pixels, data);
        }
    }
    let mut jpeg = crate::DEMO.to_vec();
    let meter = Request::from(&p, false, false, true, None);
    for _ in 0..3 {
        gpu.draw(
            &target,
            Draw {
                screen: &s,
                prefs: &p,
                photo: false,
                review: false,
                clean: true,
                blink: false,
                meter,
                measure: false,
                jpeg: Some(&mut jpeg),
            },
        )?
        .unwrap();
        wait(&gpu)?;
    }
    assert!(
        read(&gpu, &out)?
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] > 220)
    );
    Ok(())
}

#[cfg(all(test, windows))]
mod desktop {
    use super::*;
    use crate::{
        config::{Endpoint, Key, Preferences},
        model::*,
        paint::*,
        ui,
        view::Framing,
        view::Screen,
    };
    use epaint::Fonts;
    use luma_photo::{Item, Rating, Snapshot};
    use std::path::Path;
    fn mock(s: Screen) -> Model {
        let mut m = Model::new(s, Preferences::default());
        let mut status = luma_sony::Status::default();
        for (key, n) in [
            ("mode", 32851),
            ("shutter", 65536 + 50),
            ("aperture", 400),
            ("iso", 800),
            ("ev", 300),
            ("wb", 4),
            ("focus", 32772),
        ] {
            let mut field = luma_sony::Setting::default();
            field.value = n;
            field.choices = vec![n];
            status.settings.insert(key.into(), field);
        }
        status.battery = 79;
        status.rec = 1;
        status.dest = 17;
        status.photos = 234;
        m.camera.status = status;
        m.camera.online = true;
        m.source = Source::Sony(Endpoint::Wifi("".into()));
        m.prefs.set(Key::First, 3);
        m
    }
    fn capture(g: &mut Gpu, m: &mut Model, f: &mut Fonts, name: &str) -> Result<()> {
        let size = m.screen.px;
        let output = texture(
            &g.device,
            size,
            TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        );
        let mut map = None;
        for i in 0..2 {
            let (scene, hit) = ui::scene(m, f, false);
            map = Some(hit);
            g.scene(size, scene);
            let request = m.meter();
            let frame = Draw {
                screen: &m.screen,
                prefs: &m.prefs,
                photo: m.photo(),
                review: m.review(),
                clean: m.clean,
                blink: false,
                meter: request,
                measure: i == 0,
                jpeg: None,
            };
            g.draw(&output.create_view(&Default::default()), frame)?
                .unwrap();
            wait(g)?;
            if let Some((r, _)) = g.charts.as_mut().and_then(|c| c.poll(&g.device)) {
                m.reading = r;
            }
        }
        let bytes = read(g, &output)?;
        let dir = Path::new("../../build/one-screen");
        std::fs::create_dir_all(dir)?;
        let path = dir.join(format!("{name}.jpg"));
        if path.exists() {
            std::fs::remove_file(&path)?;
        }
        luma_media::save_jpeg(&path, size[0], size[1], &bytes)?;
        println!("{name}: {} controls", map.unwrap().controls.len());
        Ok(())
    }
    #[test]
    fn phone_targets() {
        let mut f = fonts().unwrap();
        for [w, h] in [[2424, 1080], [1920, 1080], [1080, 2424], [2340, 1080]] {
            for side in [0., 1.] {
                let cut = if w > h {
                    crate::view::rect(side * (w - 157) as f32, 495., 157., 90.)
                } else {
                    crate::view::rect(495., 0., 90., 157.)
                };
                let mut m = mock(Screen::new([w, h], 2.625, true, [132.; 4], vec![cut]));
                for layout in 0..3 {
                    m.prefs.set(Key::Layout, layout);
                    let (_, map) = ui::scene(&m, &mut f, false);
                    assert!(map.controls.len() >= 17);
                    for hit in &map.controls {
                        assert!(
                            m.screen.cuts.iter().all(|c| !c.intersects(hit.rect)),
                            "{w} {side} {layout} {hit:?}"
                        );
                        let r = hit.rect;
                        assert!(
                            r.width() >= 31.5 && r.height() >= 31.5
                                || matches!(hit.action, Action::Select(_)),
                            "{w} {side} {layout} {hit:?}"
                        );
                        assert_eq!(
                            map.over(r.center()),
                            Some(hit.action.clone()),
                            "{w} {side} {layout} {hit:?}"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn movie_controls_clear_scopes_and_lens() {
        let mut f = fonts().unwrap();
        for [w, h] in [[2424, 1080], [1920, 1080], [1080, 2424], [2340, 1080]] {
            for side in [0., 1.] {
                let cut = if w > h {
                    crate::view::rect(side * (w - 173) as f32, 485., 173., 110.)
                } else {
                    crate::view::rect(485., 0., 110., 173.)
                };
                let mut m = Model::new(
                    Screen::new([w, h], 2.625, true, [132.; 4], vec![cut]),
                    Preferences::default(),
                );
                m.source = Source::Movie;
                for size in [
                    [202, 334],
                    [720, 1280],
                    [640, 640],
                    [1920, 1080],
                    [2048, 720],
                    [480, 1920],
                ] {
                    m.size = size;
                    for layout in 0..3 {
                        m.prefs.set(Key::Layout, layout);
                        let (_, map) = ui::scene(&m, &mut f, false);
                        for a in [
                            Action::Play,
                            Action::Seek,
                            Action::Select(Selector::Choice(Key::First)),
                        ] {
                            let desc = format!("{w} {side} {size:?} {layout} {a:?}");
                            let r = map.slider(&a).unwrap_or_else(|| panic!("missing {desc}"));
                            assert!(
                                m.screen.bounds().contains_rect(r)
                                    && !m.screen.cuts[0].intersects(r),
                                "{desc} {r:?}"
                            );
                            for p in [r.center(), r.left_center(), r.right_center()] {
                                assert_eq!(map.over(p).as_ref(), Some(&a), "{desc} at {p:?}");
                            }
                            if a == Action::Seek {
                                assert!(r.width() >= 55., "{desc} {r:?}");
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    #[ignore = "offscreen native screenshots"]
    fn screens() -> Result<()> {
        let mut gpu = Gpu::new(&instance(), None)?;
        let mut fonts = fonts()?;
        let img = luma_media::decode_image(crate::DEMO)?;
        gpu.image(false, [1280, 720], &img.rgba[1280 * 4 * 66..1280 * 4 * 786])?;
        let cut = crate::view::rect(2267., 495., 157., 90.);
        let mut m = mock(Screen::new([2424, 1080], 2.625, true, [132.; 4], vec![cut]));
        for (i, key) in ["panel", "studio", "edges"].into_iter().enumerate() {
            m.prefs.set(Key::Layout, i as u8);
            capture(&mut gpu, &mut m, &mut fonts, key)?;
        }
        m.prefs.set(Key::Layout, 0);
        m.screen = Screen::new(
            [1080, 2424],
            2.625,
            true,
            [132.; 4],
            vec![crate::view::rect(495., 0., 90., 157.)],
        );
        capture(&mut gpu, &mut m, &mut fonts, "portrait")?;
        m.screen = Screen::new([2424, 1080], 2.625, true, [132.; 4], vec![cut]);
        m.open(Some(Page::Tools(Tab::Light)));
        capture(&mut gpu, &mut m, &mut fonts, "tools")?;
        let mut m = Model::new(
            Screen::new([1440, 960], 1., false, [0.; 4], vec![]),
            Preferences::default(),
        );
        capture(&mut gpu, &mut m, &mut fonts, "desktop")?;
        m.open(Some(Page::Sources));
        capture(&mut gpu, &mut m, &mut fonts, "connect")?;
        let mut m = mock(Screen::new([1280, 853], 1., false, [0.; 4], vec![]));
        m.camera.status.rec = 0;
        m.studio.active = true;
        m.studio.original = [6000, 4000];
        m.studio.selected = Some(2);
        m.framing = Framing::photo();
        m.prefs.set(Key::Duration, 6);
        m.studio.update(
            Snapshot {
                items: (1..=7)
                    .map(|id| Item {
                        id,
                        name: format!("DSC{id:05}.JPG"),
                        raw: true,
                        embedded: false,
                        image_rev: 1,
                        rating: Rating {
                            stars: if id == 2 {
                                5
                            } else if id == 1 {
                                2
                            } else {
                                0
                            },
                            pick: if id == 2 { 1 } else { 0 },
                        },
                    })
                    .collect(),
                folder: "Grand Teton".into(),
                ..Default::default()
            },
            &m.prefs,
        );
        gpu.image(true, [1280, 853], &img.rgba)?;
        for id in 1..=7 {
            gpu.thumbnail(THUMB + id, [1280, 853], &img.rgba)?;
            m.studio.thumbs.insert(id, (1, [1280, 853]));
        }
        capture(&mut gpu, &mut m, &mut fonts, "photo")?;
        Ok(())
    }
}

#[cfg(test)]
fn chart_counters(g: &Gpu) -> Result<Vec<u32>> {
    let bins = &g.charts.as_ref().unwrap().bins;
    let size = bins.size();
    let dst = g.device.create_buffer(&BufferDescriptor {
        label: None,
        size,
        usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut enc = g.device.create_command_encoder(&Default::default());
    let (tx, rx) = std::sync::mpsc::channel();
    enc.copy_buffer_to_buffer(bins, 0, &dst, 0, size);
    enc.map_buffer_on_submit(&dst, MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    g.queue.submit([enc.finish()]).ok_or("QA bins")?;
    wait(g)?;
    rx.recv_timeout(Duration::from_secs(2))??;
    let words = dst
        .get_mapped_range(..)?
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u32::from_le_bytes(*p))
        .collect();
    dst.unmap();
    Ok(words)
}
#[cfg(test)]
// Independently evaluate the final plot, including interpolation across tile
// boundaries. Matching counters alone would miss gaps and stale workgroup data.
fn check_histogram(plot: &[u8], bins: &[u32], luma: bool) {
    let colors = [
        [255., 93., 112.],
        [100., 237., 155.],
        [98., 155., 255.],
        [198., 212., 216.],
    ];
    let channels = if luma { 3..4 } else { 0..3 };
    let peak = *bins[256 * channels.start..256 * channels.end]
        .iter()
        .max()
        .unwrap() as f32;
    let height = |k: usize, x: usize| {
        let u = x as f32 * (255.0 / 519.0);
        let i = (u as usize).min(254);
        let sample = |j| (bins[256 * k + j] as f32 / peak).sqrt();
        210. - 200. * (sample(i) + (sample(i + 1) - sample(i)) * (u - i as f32))
    };
    for x in 0usize..520 {
        for y in 0usize..210 {
            let at = (520 * y + x) * 4;
            let grid = (y as i32 - 7).rem_euclid(49) == 0
                || (x as f32 - (x as f32 * 6. / 520.).round() * 520. / 6.).abs() < 0.7;
            let mut ink = if grid {
                [41., 46., 50.]
            } else {
                [12., 14., 16.]
            };
            for k in channels.clone() {
                let h = height(k, x);
                let last = height(k, x.saturating_sub(1));
                let fy = y as f32;
                let coverage = (fy + 1. - h.min(last) + 0.72)
                    .min(h.max(last) + 0.72 - fy)
                    .clamp(0., 1.);
                let alpha = coverage * 0.81 + if fy >= h { 0.37 } else { 0. };
                for (ch, color) in ink.iter_mut().zip(colors[k]) {
                    *ch += color * alpha;
                }
            }
            for (p, expected) in plot[at..at + 3].iter().zip(ink) {
                assert!(
                    p.abs_diff(expected.round() as u8) <= 1,
                    "plot at {x},{y}: {p} vs {expected}"
                );
            }
            assert_eq!(plot[at + 3], 255);
        }
    }
}

/// Floating point reference based on the pixel positions in Preview 7's
/// web/image.js. The drawing pass clamps density to 255.
#[cfg(test)]
fn expected_density(raw: &[u8], mode: u32) -> Vec<u32> {
    let mut counts = vec![0; 520 * 210];
    for (i, p) in raw.as_chunks::<4>().0.iter().enumerate() {
        let [r, g, b, _] = p.map(f64::from);
        let y = ((13933. * r + 46871. * g + 4732. * b) / 65536.).round();
        let x = (i % 256) as f64;
        let mut line = |start: f64, v: f64, wave: bool| {
            let u = start * 480. / if wave { 256. } else { 768. };
            let f = (u.fract() * 32.).round() as u32;
            let at = u as usize + (7. + (1. - v / 255.) * 196.).round() as usize * 520;
            counts[at] += 32 - f;
            if wave {
                counts[at + 1] += 32;
            }
            counts[at + 1 + wave as usize] += f;
        };
        match mode {
            2 => {
                let x = (260. + (b - y) * 94.5 * 0.8 / 236.).round() as usize;
                let v = (105. + (y - r) * 94.5 * 0.8 / 201.).round() as usize;
                counts[x + v * 520] += 1;
            }
            3 => line(x, y, true),
            4 => {
                line(x, r, false);
                line(x + 256., g, false);
                line(x + 512., b, false);
            }
            _ => unreachable!(),
        }
    }
    counts
}

#[test]
#[ignore = "uses the system graphics adapter"]
fn native_scope_values_and_spot() -> Result<()> {
    use crate::{
        charts::{OFF, Request},
        config::Preferences,
        paint::*,
        view::Screen,
    };
    let mut gpu = Gpu::new(&instance(), None)?;
    let size = [256, 144];
    let s = Screen::new(size, 1., false, [0.; 4], vec![]);
    let out = texture(
        &gpu.device,
        size,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    );
    let target = out.create_view(&Default::default());
    let mut f = fonts()?;
    let mut paint = Paint::new(&mut f, &s);
    paint.image(VIDEO, s.bounds(), ALL);
    gpu.scene(size, paint.finish());
    let raw: Vec<u8> = (0..256 * 144u32)
        .flat_map(|i| [i as u8, (i / 144) as u8, ((i * 7 + 41) % 197) as u8, 255])
        .collect();
    gpu.image(false, size, &raw)?;
    let p = Preferences::default();
    let hist = luma_render::scopes::reference(&raw, 256, 144, &[], &Default::default());
    let frame = |modes, point| Draw {
        screen: &s,
        prefs: &p,
        photo: false,
        review: false,
        clean: false,
        blink: false,
        meter: Request {
            modes,
            point,
            low: 3,
            high: 98,
        },
        measure: true,
        jpeg: None,
    };
    for mode in [2, 3, 4] {
        let kinds = [if mode == 2 { 1 } else { 0 }, mode];
        gpu.draw(&target, frame(kinds, None))?.unwrap();
        let counts = chart_counters(&gpu)?;
        let (r, _) = gpu.charts.as_mut().unwrap().poll(&gpu.device).unwrap();
        if mode == 2 {
            assert_eq!(counts[768..1024], hist[768..1024]);
            assert_eq!(counts[1025], *hist[768..1024].iter().max().unwrap());
        } else {
            assert_eq!(counts[..768], hist[..768]);
            assert_eq!(counts[1024], *hist[..768].iter().max().unwrap());
        }
        assert_eq!(r.low, hist[768..776].iter().sum::<u32>());
        assert_eq!(r.high, hist[1018..1024].iter().sum::<u32>());
        let start = 1028 + 520 * 210;
        let expected = expected_density(&raw, mode);
        let differs = counts[start..]
            .iter()
            .zip(&expected)
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(differs, 0, "density plane {mode}");
        let pixels = read(&gpu, &gpu.charts.as_ref().unwrap().texture)?;
        check_histogram(&pixels, &hist, mode == 2);
    }
    let chart = gpu.charts.as_ref().unwrap().texture.clone();
    let before = read(&gpu, &chart)?;
    for pt in [[0, 0], [153, 39], [255, 143]] {
        let cost = gpu.draw(&target, frame([OFF; 2], Some(pt)))?.unwrap();
        assert!(cost.measured && !cost.graph);
        wait(&gpu)?;
        let (r, _) = gpu.charts.as_mut().unwrap().poll(&gpu.device).unwrap();
        let i = (pt[0] as usize + 256 * pt[1] as usize) * 4;
        assert_eq!(r.pixel, raw[i..i + 4]);
    }
    assert_eq!(read(&gpu, &chart)?, before);
    Ok(())
}

#[test]
#[ignore = "uses the system graphics adapter"]
fn clipping_chroma_and_lut_rebinding() -> Result<()> {
    use crate::{
        charts::Request,
        config::{Key, Preferences},
        paint::*,
        view::Screen,
    };
    let mut gpu = Gpu::new(&instance(), None)?;
    let size = [256, 144];
    let screen = Screen::new(size, 1., false, [0.; 4], vec![]);
    let out = texture(
        &gpu.device,
        size,
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
    );
    let target = out.create_view(&Default::default());
    let mut f = fonts()?;
    let mut paint = Paint::new(&mut f, &screen);
    paint.image(VIDEO, screen.bounds(), ALL);
    gpu.scene(size, paint.finish());
    let show = |g: &mut Gpu, prefs: &Preferences, review, clean| -> Result<Vec<u8>> {
        let meter = Request::from(prefs, false, review, clean, None);
        g.draw(
            &target,
            Draw {
                screen: &screen,
                prefs,
                photo: review,
                review,
                clean,
                blink: true,
                meter,
                measure: false,
                jpeg: None,
            },
        )?
        .unwrap();
        read(g, &out)
    };
    let mut prefs = Preferences::default();
    for k in [Key::PhotoClip, Key::Log, Key::Peak, Key::Chroma, Key::False] {
        prefs.set(k, 1);
    }
    let raw = [
        0, 0, 0, 255, 0, 0, 6, 255, 255, 255, 249, 255, 255, 255, 255, 255,
    ]
    .repeat(256 * 144 / 4);
    gpu.image(true, size, &raw)?;
    let data = show(&mut gpu, &prefs, true, false)?;
    assert_eq!(&data[0..4], [0, 91, 255, 255]);
    assert_eq!(&data[4..12], &raw[4..12]);
    assert_eq!(&data[12..16], [255, 27, 36, 255]);
    assert_eq!(show(&mut gpu, &prefs, true, true)?, raw);
    prefs.set(Key::Log, 0);
    prefs.set(Key::Tint, 1);
    prefs.set(Key::Sensitivity, 100);
    let any = [
        0, 0, 0, 255, 0, 255, 0, 255, 255, 255, 255, 255, 32, 32, 32, 255,
    ]
    .repeat(256 * 144 / 4);
    gpu.image(false, size, &any)?;
    let bg = [125, 18, 3, 255];
    gpu.reference([1, 1], &bg)?;
    let data = show(&mut gpu, &prefs, false, false)?;
    assert_eq!(
        &data[..4],
        [86, 255, 86, 255],
        "peaking must not turn into a green-screen hole"
    );
    assert_eq!(
        &data[4..8],
        bg,
        "real green survives the false-color/peaking overlay as a matte"
    );
    prefs = Preferences::default();
    prefs.set(Key::Log, 1);
    let expected = show(&mut gpu, &prefs, false, false)?;
    let identity = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1";
    gpu.cube(luma_render::cube::Cube::parse(identity)?);
    prefs.set(Key::Lut, 1);
    prefs.set(Key::Amount, 100);
    for extent in [size, [64, 36], size] {
        gpu.image(false, extent, &any[..(extent[0] * extent[1] * 4) as usize])?;
        let actual = show(&mut gpu, &prefs, false, false)?;
        if extent == size {
            assert!(
                actual
                    .iter()
                    .zip(&expected)
                    .all(|(&a, &b)| a.abs_diff(b) <= 1)
            );
        }
    }
    Ok(())
}

#[test]
#[ignore = "uses the system graphics adapter"]
fn padded_jpeg_rows_round_trip() -> Result<()> {
    use luma_render::live::{Decoder, Upload};
    let mut gpu = Gpu::new(&instance(), None)?;
    let mut reference = Decoder::new()?;
    for [w, h] in [[321, 179], [852, 480], [1024, 576]] {
        let path = std::env::temp_dir().join(format!(
            "luma-rows-{}-{w}-{}.jpg",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let mut pixels = vec![255; (w * h * 4) as usize];
        for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[0] = i as u8;
            p[1] = (i / w as usize) as u8;
            p[2] = (i / 1637) as u8;
        }
        luma_media::save_jpeg(&path, w, h, &pixels)?;
        let mut jpeg = std::fs::read(&path)?;
        std::fs::remove_file(path)?;
        assert_eq!(jpeg_size(&jpeg), Some([w, h]));
        reference.decode(&mut jpeg, w, h, WriteOnly::from_mut(&mut pixels))?;
        let source = texture(
            &gpu.device,
            [w, h],
            TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
        );
        let mut upload = Upload::new(&gpu.device, &source)?;
        for _ in 0..3 {
            let frame = upload
                .try_begin(&gpu.device)?
                .unwrap()
                .decode(&mut gpu.decoder, &mut jpeg)?;
            frame.submit(
                &gpu.queue,
                gpu.device.create_command_encoder(&Default::default()),
                |_| {},
            )?;
            let result = read(&gpu, &source)?;
            assert!(pixels == result, "corrupt padded JPEG row for {w}x{h}");
        }
    }
    Ok(())
}
