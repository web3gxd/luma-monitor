//! Compare the existing extra RGBA upload with decoding into two recycled staging buffers.
//! Only the benchmark waits after each pair. The monitor shader has no synchronous readback.
use super::{Result, Scene};
#[cfg(target_os = "android")]
use crate::android::Decoder;
use crate::reference::Settings;
#[cfg(windows)]
use crate::wic::Decoder;
use std::{sync::mpsc::sync_channel, time::Instant};
use wgpu::*;

fn median(data: &mut [f64]) -> f64 {
    data.sort_by(f64::total_cmp);
    data[data.len() / 2]
}

pub fn test(scene: &Scene, jpeg: &mut [u8], options: &Settings, iterations: u32) -> Result<()> {
    let lab = scene.lab;
    let (w, h) = (scene.input.width(), scene.input.height());
    let size = scene.source.len() as u64;
    let mut rgba = vec![0u8; size as usize];
    let mut decoder = Decoder::new()?;
    if decoder
        .decode(&mut [0xff, 0xd8], w, h, WriteOnly::from_mut(&mut rgba))
        .is_ok()
    {
        return Err("truncated JPEG accepted".into());
    }
    decoder.decode(jpeg, w, h, WriteOnly::from_mut(&mut rgba))?;
    let error = rgba
        .iter()
        .zip(&scene.source)
        .map(|(&a, &b)| u64::from(a.abs_diff(b)))
        .sum::<u64>();
    let mae = error as f64 / (f64::from(w * h) * 3.);
    println!(
        "decode=jpeg bytes={} reference_rgb_mae={mae:.4}",
        jpeg.len()
    );
    if !rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255) || mae > 3.0 {
        return Err("unexpected JPEG colour channels".into());
    }
    let staging = [0, 1].map(|_| {
        lab.device.create_buffer(&BufferDescriptor {
            label: Some("JPEG staging"),
            size,
            usage: BufferUsages::MAP_WRITE | BufferUsages::COPY_SRC,
            mapped_at_creation: true,
        })
    });
    let (tx, rx) = sync_channel(2);
    let count = iterations.max(2).next_multiple_of(2);
    for direct in [false, true, true, false] {
        let mut decode = Vec::new();
        let mut submit = Vec::new();
        scene.monitor.configure(&lab.queue, options);
        let mut start = Instant::now();
        for i in 0..count + 4 {
            if i == 4 {
                start = Instant::now();
            }
            let t = Instant::now();
            let slot = &staging[(i % 2) as usize];
            if direct {
                let mut mapped = slot.get_mapped_range_mut(..)?;
                decoder.decode(jpeg, w, h, mapped.slice(..))?;
                drop(mapped);
                slot.unmap();
            } else {
                decoder.decode(jpeg, w, h, WriteOnly::from_mut(&mut rgba))?;
            }
            let decoded = Instant::now();
            let mut encoder = lab.device.create_command_encoder(&Default::default());
            if direct {
                encoder.copy_buffer_to_texture(
                    TexelCopyBufferInfo {
                        buffer: slot,
                        layout: scene.layout,
                    },
                    scene.input.as_image_copy(),
                    scene.input.size(),
                );
            } else {
                lab.queue.write_texture(
                    scene.input.as_image_copy(),
                    &rgba,
                    scene.layout,
                    scene.input.size(),
                );
            }
            scene.monitor.draw(&mut encoder, &scene.view, None);
            if i % 6 == 0 {
                scene.monitor.scopes.encode(&mut encoder, true);
            }
            lab.queue.submit([encoder.finish()]);
            if direct {
                let tx = tx.clone();
                slot.map_async(MapMode::Write, .., move |r| {
                    let _ = tx.send(r);
                });
            }
            if i >= 4 {
                decode.push((decoded - t).as_secs_f64() * 1000.);
                submit.push(decoded.elapsed().as_secs_f64() * 1000.);
            }
            if i % 2 == 1 {
                lab.wait()?;
                if direct {
                    rx.try_recv()??;
                    rx.try_recv()??;
                }
            }
        }
        let wall = start.elapsed().as_secs_f64() * 1000. / f64::from(count);
        let dec = median(&mut decode);
        let enqueue = median(&mut submit);
        println!(
            "jpeg_direct={direct} n={count} decode_ms={dec:.4} submit_ms={enqueue:.4} wall_ms={wall:.4}"
        );
        if scene.capture(&Settings::default())? != rgba {
            return Err("JPEG staging changed frame bytes".into());
        }
    }
    Ok(())
}
