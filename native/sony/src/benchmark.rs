//! Opt-in release-mode comparator. The Python fixture owns the loopback socket.
use super::*;
use std::io::{BufRead, Write};
use std::time::Instant;

fn barrier(name: &str) {
    println!("SYNC {name}");
    io::stdout().flush().unwrap();
    let mut go = String::new();
    io::stdin().lock().read_line(&mut go).unwrap();
    assert_eq!(go.trim(), "go");
}

fn frame(camera: &mut Camera) {
    let image = camera.preview().unwrap().unwrap();
    assert_eq!(image.len(), 98304);
    assert_eq!(&image[..2], &[0xff, 0xd8]);
    assert_eq!(&image[image.len() - 2..], &[0xff, 0xd9]);
}

fn time(name: &str, count: usize, mut run: impl FnMut()) {
    let mut elapsed = Vec::with_capacity(count);
    for _ in 0..count {
        let start = Instant::now();
        run();
        elapsed.push(start.elapsed().as_nanos());
    }
    elapsed.sort_unstable();
    println!(
        "TIME {name} {} {}",
        elapsed[count / 2],
        elapsed[count * 95 / 100]
    );
}

struct Replay {
    packet: Vec<u8>,
    offset: usize,
}

impl usb::Bulk for Replay {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        let n = self.packet.len();
        self.packet[8..12].copy_from_slice(&data[8..12]);
        self.packet[n - 4..].copy_from_slice(&data[8..12]);
        self.offset = 0;
        Ok(())
    }

    fn receive(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let n = dst.len().min(self.packet.len() - self.offset);
        dst[..n].copy_from_slice(&self.packet[self.offset..self.offset + n]);
        self.offset += n;
        Ok(n)
    }
}

fn replay(name: &str, jpg: &[u8]) {
    let packet = std::fs::read(format!("build/sony-compare/{name}.bin")).unwrap();
    let mut device = usb::Ptp::new(Replay { packet, offset: 0 }, Cancel::default());
    assert_eq!(device.preview().unwrap().unwrap(), jpg);
    let mut frame = || {
        let image = std::hint::black_box(device.preview().unwrap().unwrap());
        assert_eq!(image.len(), jpg.len());
        assert_eq!(&image[..2], &[0xff, 0xd8]);
        assert_eq!(&image[image.len() - 2..], &[0xff, 0xd9]);
    };
    for _ in 0..500 {
        frame();
    }
    time(name, 3000, frame);
}

#[test]
#[ignore = "run python -B native/sony/tests/compare.py"]
fn compare_preview7() {
    let port = std::env::var("LUMA_SONY_PORT").unwrap().parse().unwrap();
    let cancel = Cancel::default();
    let mut camera = Camera::loopback(port, cancel.clone()).unwrap();
    for _ in 0..100 {
        frame(&mut camera);
    }
    for _ in 0..20 {
        camera.refresh().unwrap();
    }
    barrier("ready");
    time("frame", 1000, || frame(&mut camera));
    time("status", 200, || {
        assert_eq!(camera.refresh().unwrap().battery, 84);
    });
    barrier("preview");
    for action in [
        "set:iso:100",
        "tap:639:479",
        "cancel",
        "start",
        "stop",
        "photo",
    ] {
        camera
            .command(cancel.queue(action.parse().unwrap()))
            .unwrap();
    }
    let status = camera.refresh().unwrap();
    assert_eq!(status.settings["iso"].value, 100);
    assert_eq!((status.rec, status.photos, status.tracking), (0, 741, 0));
    let before = Instant::now();
    let file = camera.take_photo_file().unwrap().unwrap();
    println!("TIME raw {} 0", before.elapsed().as_nanos());
    assert_eq!(file.name, "DSC01234.ARW");
    assert_eq!(file.bytes.len(), 24 << 20);
    assert_eq!(&file.bytes[..4], b"II*\x00");
    assert!(file.bytes[4..].iter().all(|&b| b == 0x5a));
    drop(file);
    let file = camera.take_photo_file().unwrap().unwrap();
    assert_eq!(file.name, "DSC01234.JPG");
    assert_eq!(file.bytes.as_ref(), std::fs::read("web/teton.jpg").unwrap());
    drop(file);
    assert!(camera.take_photo_file().unwrap().is_none());
    barrier("done");
    drop(camera);
    let jpg = std::fs::read("web/teton.jpg").unwrap();
    replay("usb", &jpg);
    replay("bare", &jpg);
}
