//! Opt-in hardware QA. Timestamps on a private render target. No camera or desktop capture.
use super::*;
use crate::{checks::wait, config::Key, model::Model, paint::fonts, ui};

#[test]
#[ignore = "requires GPU timestamps, set LUMA_GPU_TIMINGS=1"]
fn pass_times() -> Result<()> {
    if std::env::var_os("LUMA_GPU_TIMINGS").is_none() {
        return Ok(());
    }
    let mut gpu = Gpu::request(
        &instance(),
        None,
        Features::TIMESTAMP_QUERY | Features::TIMESTAMP_QUERY_INSIDE_ENCODERS,
    )?;
    let px = [2880, 1920];
    let mut m = Model::new(
        Screen::new(px, 2.25, false, [0.; 4], vec![]),
        Preferences::default(),
    );
    m.size = [1024, 576];
    for (k, v) in [
        (Key::Power, 2),
        (Key::Peak, 1),
        (Key::Log, 1),
        (Key::First, 0),
        (Key::Second, 0),
        (Key::Scopes, 1),
    ] {
        m.prefs.set(k, v);
    }
    let mut f = fonts()?;
    gpu.scene(px, ui::scene(&m, &mut f, false).0);
    let frame = luma_media::decode_image(crate::DEMO)?;
    let mut pixels = Vec::new();
    for row in frame
        .rgba
        .as_chunks::<{ 1280 * 4 }>()
        .0
        .iter()
        .skip(128)
        .take(576)
    {
        pixels.extend_from_slice(&row[128 * 4..(128 + 1024) * 4]);
    }
    gpu.image(false, m.size, &pixels)?;
    let target =
        texture(&gpu.device, px, TextureUsages::RENDER_ATTACHMENT).create_view(&Default::default());
    let req = m.meter();
    assert_eq!(req.modes, [0, 3]);
    gpu.draw(
        &target,
        Draw {
            screen: &m.screen,
            prefs: &m.prefs,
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
    wait(&gpu)?;
    gpu.charts.as_mut().unwrap().poll(&gpu.device);
    const N: u32 = 32;
    const SIZE: u64 = 4 * N as u64 * 8;
    let device = &gpu.device;
    let queue = &gpu.queue;
    let q = device.create_query_set(&QuerySetDescriptor {
        label: None,
        ty: QueryType::Timestamp,
        count: N * 4,
    });
    let buf = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size: SIZE,
            usage,
            mapped_at_creation: false,
        })
    };
    let result = buf(BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC);
    let read = buf(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
    let mut micros: [Vec<f64>; 3] = Default::default();
    let src = gpu.video.as_ref().unwrap();
    for n in 0..7 {
        let mut enc = device.create_command_encoder(&Default::default());
        let charts = gpu.charts.as_mut().unwrap();
        for i in 0..N {
            enc.write_timestamp(&q, i * 4);
            src.monitor
                .draw(&mut enc, &src.processed.as_ref().unwrap().1, None);
            enc.write_timestamp(&q, i * 4 + 1);
            charts.encode(device, queue, &mut enc, &src.monitor, req);
            enc.write_timestamp(&q, i * 4 + 2);
            gpu.ui.draw(&mut enc, &target);
            enc.write_timestamp(&q, i * 4 + 3);
        }
        enc.resolve_query_set(&q, 0..N * 4, &result, 0);
        enc.copy_buffer_to_buffer(&result, 0, &read, 0, SIZE);
        enc.map_buffer_on_submit(&read, MapMode::Read, .., |r| r.unwrap());
        queue.submit([enc.finish()]).ok_or("timing submit")?;
        wait(&gpu)?;
        gpu.charts.as_mut().unwrap().poll(device);
        if n > 0 {
            let bytes = read.get_mapped_range(..)?;
            for chunk in bytemuck::cast_slice::<u8, u64>(&bytes)
                .as_chunks::<4>()
                .0
                .iter()
                .skip(1)
            {
                for j in 0..3 {
                    let dt = chunk[j + 1].wrapping_sub(chunk[j]) as f64;
                    micros[j].push(dt * queue.get_timestamp_period() as f64 / 1000.);
                }
            }
        }
        read.unmap();
    }
    for (mut times, pass) in micros
        .into_iter()
        .zip(["grade+peak", "rgb+wave", "display"])
    {
        times.sort_by(f64::total_cmp);
        let at = |pct| times[times.len() * pct / 100];
        println!(
            "GPU {:?} {pass} p10={:.2} p50={:.2} p95={:.2} us",
            gpu.adapter.get_info().backend,
            at(10usize),
            at(50),
            at(95)
        );
    }
    Ok(())
}
