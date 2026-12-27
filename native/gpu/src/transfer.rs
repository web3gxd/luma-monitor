//! Compare the existing extra RGBA upload with decoding into two recycled staging buffers.
//! The benchmark waits after each pair, or on every frame for latency sampling.
//! The monitor shader has no synchronous readback.
use super::{Monitor, Result, Scene};
use crate::reference::Settings;
use luma_core::ptpip::Session;
use luma_render::live::{Decoder, Upload};
use std::{sync::mpsc::sync_channel, time::Instant};
use wgpu::*;

/// Restricted to the local test fixture. It never sends property or shutter commands.
fn open_fixture(port: &str) -> Result<Session> {
    let mut camera = Session::connect(
        ([127, 0, 0, 1], port.parse::<u16>()?).into(),
        *b"LUMA test camera",
    )?;
    for (op, params) in [
        (0x1001, &[][..]),
        (0x1002, &[1]),
        (0x9201, &[1, 0, 0]),
        (0x9201, &[2, 0, 0]),
        (0x9202, &[300]),
        (0x9201, &[3, 0, 0]),
        (0x1001, &[]),
        (0x9209, &[]),
    ] {
        camera
            .exchange(op, None, params, false)
            .map_err(|e| format!("probe initialization {op:#x}: {e:?}"))?;
    }
    Ok(camera)
}

fn next_preview(camera: &mut Session, index: u32) -> Result<&mut [u8]> {
    let packet = camera
        .preview(true)
        .map_err(|e| format!("preview: {e:?}"))?
        .ok_or("missing JPEG")?;
    check_sequence(packet, index)
}

fn check_sequence(packet: &mut [u8], index: u32) -> Result<&mut [u8]> {
    // Check an in-band JPEG COM marker to catch stale or reordered frames.
    if packet.get(..6) != Some(&[255, 216, 255, 254, 0, 6])
        || packet.get(6..10) != Some(&index.to_be_bytes())
    {
        return Err("unexpected preview sequence".into());
    }
    Ok(packet)
}

fn median(data: &mut [f64]) -> f64 {
    data.sort_by(f64::total_cmp);
    data[data.len() / 2]
}

// Readbacks are outside the timed section. Keep the two buffers distinct for
// the last check: replaying a single JPEG alone cannot detect a stale binding.
fn check_mapped(
    scene: &Scene,
    monitor: &Monitor,
    slots: &[Buffer; 2],
    rgba: &mut [u8],
    options: &Settings,
) -> Result<()> {
    for slot in 0..2 {
        if scene.capture_slot(monitor, slot, &Settings::default())? != rgba {
            return Err("mapped JPEG changed channel values".into());
        }
    }
    let (tx, rx) = sync_channel(1);
    slots[1].map_async(MapMode::Write, .., move |r| {
        let _ = tx.send(r);
    });
    scene.lab.wait()?;
    rx.try_recv()??;
    // Probe both slots against a conventional RGBA texture. The second uses
    // different colours so a wrong image or histogram binding is observable.
    for slot in 0..2 {
        if slot == 1 {
            for p in rgba.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
                p[1] = 255 - p[1];
            }
            slots[1].get_mapped_range_mut(..)?.copy_from_slice(rgba);
            slots[1].unmap();
        }
        scene.lab.queue.write_texture(
            scene.input.as_image_copy(),
            rgba,
            scene.layout,
            scene.input.size(),
        );
        for s in [
            Settings {
                profile: 3,
                ..Default::default()
            },
            *options,
            Settings {
                flip: 1,
                false_color: 1,
                ..Default::default()
            },
        ] {
            let picture = scene.capture_slot(monitor, slot, &s)?;
            if picture != scene.capture(&s)? {
                return Err("mapped overlays differ from texture".into());
            }
            if s.sensitivity == 0 && s.profile == 3 {
                scene.check_scope_slot(monitor, slot, &picture, false)?;
                scene.check_scope_slot(monitor, slot, &picture, true)?;
            }
        }
    }
    println!("mapped=true verified=2 bytes={} mismatch=0", rgba.len());
    Ok(())
}

pub fn test(
    scene: &Scene,
    rgb: &[u8],
    jpeg: &mut [u8],
    options: &Settings,
    iterations: u32,
    replay: Option<&str>,
) -> Result<()> {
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
    let mapped = lab
        .device
        .features()
        .contains(Features::MAPPABLE_PRIMARY_BUFFERS);
    let sync_each = replay.is_some_and(|s| s.starts_with("sync-"));
    let replay = replay.map(|s| s.strip_prefix("sync-").unwrap_or(s));
    let queued = replay.is_some_and(|s| s.starts_with("queued-"));
    let replay = replay.map(|s| s.strip_prefix("queued-").unwrap_or(s));
    if queued && (sync_each || matches!(replay, Some("copy" | "direct"))) {
        return Err("select one upload method and one timing policy".into());
    }
    let mut live = if queued {
        let mut upload = Upload::new(&lab.device, &scene.input)?;
        // Cancel before decode, after decode and on decoder failure. None of
        // these should display an old frame or permanently occupy a slot.
        if upload.try_begin(&lab.device)?.is_none() {
            return Err("no initial upload buffer".into());
        }
        let next = upload
            .try_begin(&lab.device)?
            .ok_or("cancelled slot not available")?;
        if next.decode(&mut decoder, &mut [255, 216]).is_ok() {
            return Err("queued decoder accepted a truncated JPEG".into());
        }
        let _ = upload
            .try_begin(&lab.device)?
            .ok_or("failed decode kept a slot")?
            .decode(&mut decoder, jpeg)?;
        Some(upload)
    } else {
        None
    };
    let staging = (!queued && replay != Some("copy")).then(|| {
        [0, 1].map(|_| {
            lab.device.create_buffer(&BufferDescriptor {
                label: Some("JPEG staging"),
                size,
                usage: BufferUsages::MAP_WRITE
                    | if mapped {
                        BufferUsages::STORAGE
                    } else {
                        BufferUsages::COPY_SRC
                    },
                mapped_at_creation: true,
            })
        })
    });
    let storage = if mapped {
        Some(Monitor::from_mapped(
            &lab.device,
            &lab.queue,
            staging.as_ref().ok_or("missing mapped slots")?,
            w,
            h,
            rgb,
        )?)
    } else {
        None
    };
    let monitor = storage.as_ref().unwrap_or(&scene.monitor);
    let (tx, rx) = sync_channel(2);
    let count = iterations.max(2).next_multiple_of(2);
    let mut usb = match replay {
        Some("usb" | "usb-present" | "usb-fit") => Some(crate::usb_fixture::Fixture::new(jpeg)?),
        _ => None,
    };
    let mode = replay
        .map(|m| m.split_once(':').map_or(m, |(name, _)| name))
        .map(|s| s.strip_prefix("usb-").unwrap_or(s));
    let size = match mode {
        Some("present") => Some([w, h]),
        Some("fit") if cfg!(target_os = "android") => Some([2424, 1080]),
        Some("fit") => Some([2880, 1920]),
        _ => None,
    };
    let sink = size
        .map(|[x, y]| crate::presentation::Sink::new(x, y))
        .transpose()?;
    let mut output = sink
        .as_ref()
        .zip(size)
        .map(|(s, dims)| crate::presentation::connect(scene, s, dims, false))
        .transpose()?;
    if let Some(view) = &output {
        println!("present_size={size:?} direct={}", view.is_direct());
    }
    let mut camera = replay
        .and_then(|m| {
            m.strip_prefix("ptp:")
                .or_else(|| m.strip_prefix("direct:"))
                .or_else(|| m.strip_prefix("present:"))
                .or_else(|| m.strip_prefix("fit:"))
        })
        .map(open_fixture)
        .transpose()?;
    let has_transport = camera.is_some() || usb.is_some();
    let replay = if has_transport || mapped || output.is_some() {
        Some("wave")
    } else {
        replay
    };
    let passes: &[bool] = match replay {
        Some("copy") => &[false],
        Some("clean" | "peak" | "wave") => &[true],
        None => &[false, true, true, false],
        _ => return Err("unknown power test".into()),
    };
    let with_wave = matches!(replay, None | Some("wave" | "copy"));
    for &direct in passes {
        let mut missed = 0u32;
        let mut decode = Vec::with_capacity(count as usize);
        let mut submit = Vec::with_capacity(count as usize);
        let mut transfer = Vec::with_capacity(if has_transport { count as usize } else { 0 });
        let mut acquired = Vec::with_capacity(if output.is_some() { count as usize } else { 0 });
        let mut completed = Vec::with_capacity(count as usize);
        let mut scoped = Vec::with_capacity((count / 6 + 1) as usize);
        monitor.configure(&lab.queue, options);
        let mut start = Instant::now();
        for i in 0..count + 4 {
            if i == 4 {
                if let Some(name) = replay {
                    println!("ready={name} pid={}", std::process::id());
                    std::io::Write::flush(&mut std::io::stdout())?;
                }
                start = Instant::now();
            }
            let destination = if let Some(upload) = &mut live {
                // In the application a busy renderer skips this tick before
                // reading the camera. The test requires every frame.
                Some(
                    upload
                        .try_begin(&lab.device)?
                        .ok_or("both JPEG buffers still in flight")?,
                )
            } else {
                None
            };
            let acquire_start = Instant::now();
            let screen = output
                .as_mut()
                .map(|view| crate::presentation::acquire(view, &lab.device))
                .transpose()?;
            let requested = Instant::now();
            if i >= 4 && screen.is_some() {
                acquired.push((requested - acquire_start).as_secs_f64() * 1000.);
            }
            let frame = if let Some(session) = camera.as_mut() {
                next_preview(session, i)?
            } else if let Some(mock) = usb.as_mut() {
                check_sequence(mock.frame(i)?, i)?
            } else {
                &mut *jpeg
            };
            let t = Instant::now();
            if has_transport && i >= 4 {
                transfer.push((t - requested).as_secs_f64() * 1000.);
            }
            let index = (i % 2) as usize;
            let slot = staging.as_ref().filter(|_| direct).map(|pair| &pair[index]);
            let staged = if let Some(destination) = destination {
                Some(destination.decode(&mut decoder, frame)?)
            } else if let Some(slot) = slot {
                let mut mapped = slot.get_mapped_range_mut(..)?;
                decoder.decode(frame, w, h, mapped.slice(..))?;
                drop(mapped);
                slot.unmap();
                None
            } else {
                decoder.decode(frame, w, h, WriteOnly::from_mut(&mut rgba))?;
                None
            };
            let decoded = Instant::now();
            let mut encoder = lab.device.create_command_encoder(&Default::default());
            if let Some(slot) = slot.filter(|_| !mapped) {
                encoder.copy_buffer_to_texture(
                    TexelCopyBufferInfo {
                        buffer: slot,
                        layout: scene.layout,
                    },
                    scene.input.as_image_copy(),
                    scene.input.size(),
                );
            } else if !direct {
                lab.queue.write_texture(
                    scene.input.as_image_copy(),
                    &rgba,
                    scene.layout,
                    scene.input.size(),
                );
            }
            let wave = with_wave && i % 6 == 0;
            let render = |encoder: &mut CommandEncoder| {
                if let Some(screen) = &screen {
                    screen.draw(encoder, monitor, index);
                } else {
                    monitor.draw_slot(encoder, &scene.view, index, None);
                }
                if wave {
                    monitor.scopes.encode_slot(encoder, true, index, None);
                }
            };
            if let Some(staged) = staged {
                staged.submit(&lab.queue, encoder, render)?;
            } else {
                render(&mut encoder);
                lab.queue.submit([encoder.finish()]);
            }
            if let (Some(screen), Some(sink)) = (screen, &sink) {
                screen.present(&lab.queue);
                sink.consume(false)?;
            }
            // Do not remap an in-flight buffer. Keep the last pair on the GPU
            // until both slots have been checked against the reference.
            let recycle = slot.filter(|_| !mapped || i < count + 2);
            if let Some(slot) = recycle {
                let tx = tx.clone();
                slot.map_async(MapMode::Write, .., move |r| {
                    let _ = tx.send(r);
                });
            }
            if i >= 4 {
                decode.push((decoded - t).as_secs_f64() * 1000.);
                submit.push(decoded.elapsed().as_secs_f64() * 1000.);
            }
            if sync_each || (i % 2 == 1 && (!queued || i < 4)) {
                lab.wait()?;
                if recycle.is_some() {
                    rx.try_recv()??;
                    if !sync_each {
                        rx.try_recv()??;
                    }
                }
                if replay.is_some() && i >= 4 {
                    let elapsed = requested.elapsed().as_secs_f64() * 1000.;
                    completed.push(elapsed);
                    if wave {
                        scoped.push(elapsed);
                    }
                }
            }
            if replay.is_some() && i >= 4 {
                // Use absolute deadlines so timer jitter cannot accumulate.
                let due = std::time::Duration::from_secs_f64(f64::from(i - 3) / 30.0);
                if let Some(rest) = due.checked_sub(start.elapsed()) {
                    std::thread::sleep(rest);
                } else {
                    missed += 1;
                }
            }
        }
        if output.is_some() || queued {
            lab.wait()?;
        }
        if output.is_some() {
            println!("presented={count}");
        }
        let elapsed = start.elapsed().as_secs_f64();
        if replay.is_some() {
            println!("replay_frames={count} late={missed} elapsed_s={elapsed:.4}");
            if queued {
                println!("sample=queued measurements=0 submitted={count}");
            } else {
                let sample = if sync_each { "all" } else { "second" };
                let total = median(&mut completed);
                println!(
                    "sample={sample} measurements={} gpu_done_ms={total:.4} gpu_done_p95_ms={:.4}",
                    completed.len(),
                    completed[completed.len() * 95 / 100]
                );
            }
            if !acquired.is_empty() {
                println!(
                    "acquire_ms={:.4} acquire_p95_ms={:.4}",
                    median(&mut acquired),
                    acquired[acquired.len() * 95 / 100]
                );
            }
            if !scoped.is_empty() {
                println!(
                    "wave_frames={} wave_done_ms={:.4} wave_done_p95_ms={:.4}",
                    scoped.len(),
                    median(&mut scoped),
                    scoped[scoped.len() * 95 / 100]
                );
            }
        }
        let wall = elapsed * 1000. / f64::from(count);
        let dec = median(&mut decode);
        let enqueue = median(&mut submit);
        println!(
            "jpeg_direct={direct} n={count} decode_ms={dec:.4} submit_ms={enqueue:.4} wall_ms={wall:.4}"
        );
        if let Some(session) = camera.as_mut() {
            session
                .exchange(0x1003, None, &[], false)
                .map_err(|e| format!("close: {e:?}"))?;
            println!(
                "ptp_frames={count} transport_ms={:.4}",
                median(&mut transfer)
            );
        } else if usb.is_some() {
            println!(
                "usb_replay_frames={count} transport_ms={:.4}",
                median(&mut transfer)
            );
        }
        if mapped {
            check_mapped(
                scene,
                monitor,
                staging.as_ref().ok_or("missing mapped slots")?,
                &mut rgba,
                options,
            )?;
        } else if scene.capture(&Settings::default())? != rgba {
            return Err("JPEG staging changed frame bytes".into());
        }
    }
    Ok(())
}
