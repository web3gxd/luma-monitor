//! Only private, successfully published copies can be purged. The receipt is
//! written on the I/O thread before notifying the window. An Activity or the
//! entire process can disappear at that point. On doubt, keep the recording.
use crate::model::Take;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

/// A monitor still is a copy of the displayed scan. Keep the compressed
/// pixels and their color profile, omit private APP sections, comments,
/// thumbnails and any trailing camera data. Tethered files never come here.
pub fn preview_jpeg(jpeg: &mut Vec<u8>) -> Option<()> {
    if !jpeg.starts_with(&[255, 216]) {
        return None;
    }
    let mut read = 2;
    let mut write = 2;
    let mut saw_scan = false;
    loop {
        let start = read;
        if *jpeg.get(read)? != 255 {
            return None;
        }
        while *jpeg.get(read)? == 255 {
            read += 1;
        }
        let tag = jpeg[read];
        read += 1;
        match tag {
            0xd9 if saw_scan => {
                jpeg.truncate(write);
                jpeg.extend_from_slice(&[255, 217]);
                return Some(());
            }
            0 | 0x01 | 0xd0..=0xd9 => return None,
            _ => {}
        }
        let len = u16::from_be_bytes(jpeg.get(read..read + 2)?.try_into().ok()?) as usize;
        let payload = jpeg.get(read + 2..read + len)?;
        read += len;
        let keep = match tag {
            0xe0 => {
                payload.len() == 14 && payload.starts_with(b"JFIF\0") && payload.ends_with(&[0, 0])
            }
            0xe2 => payload.starts_with(b"ICC_PROFILE\0"),
            0xee => payload.len() == 12 && payload.starts_with(b"Adobe"),
            0xe1 | 0xe3..=0xed | 0xef | 0xfe => false,
            _ => true,
        };
        if tag == 0xda {
            saw_scan = true;
            // FF00 is data. Restart markers belong to the compressed scan.
            loop {
                read += jpeg.get(read..)?.iter().position(|&b| b == 255)?;
                while *jpeg.get(read + 1)? == 255 {
                    read += 1;
                }
                if !matches!(*jpeg.get(read + 1)?, 0 | 0xd0..=0xd7) {
                    break;
                }
                read += 2;
            }
        }
        if keep {
            if write != start {
                jpeg.copy_within(start..read, write);
            }
            write += read - start;
        }
    }
}

fn own_name(p: &Path) -> bool {
    p.parent().is_some_and(|p| p.ends_with("takes"))
        && p.file_stem()
            .and_then(|n| n.to_str())
            .and_then(|s| s.strip_prefix("LUMA-"))
            .and_then(|s| s.split_once('-'))
            .is_some_and(|(a, b)| a.parse::<u128>().is_ok() && b.parse::<u64>().is_ok())
        && matches!(p.extension().and_then(|s| s.to_str()), Some("jpg" | "mp4"))
}
fn receipt(p: &Path) -> PathBuf {
    p.with_added_extension("sent")
}
fn signature(p: &Path) -> io::Result<String> {
    let m = p.symlink_metadata()?;
    if !own_name(p) || !m.is_file() || m.len() == 0 {
        return Err(io::Error::other("Invalid local take"));
    }
    let time = m
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?;
    Ok(format!("{} {}\n", m.len(), time.as_nanos()))
}
pub fn published(p: &Path) -> io::Result<()> {
    let id = signature(p)?;
    let path = receipt(p);
    if acknowledged(p) {
        return Ok(());
    }
    if let Ok(m) = path.symlink_metadata()
        && (!m.is_file() || m.len() > 96)
    {
        return Err(io::Error::other("Unexpected receipt"));
    }
    // A previous run could have stopped mid-receipt. Only replace the tiny
    // private marker, never truncate a pre-existing inode (or a link target).
    let tmp = path.with_added_extension(format!("{}.tmp", std::process::id()));
    let mut dst = fs::File::create_new(&tmp)?;
    let result = dst.write_all(id.as_bytes()).and_then(|_| dst.sync_all());
    drop(dst);
    let result = result.and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
pub fn confirm(p: &Path, name: String) -> String {
    if published(p).is_ok() {
        name
    } else {
        format!("{name} · Копия осталась в приложении")
    }
}
fn acknowledged(p: &Path) -> bool {
    let sent = receipt(p);
    sent.symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() < 96)
        && signature(p).is_ok_and(|id| fs::read_to_string(sent).is_ok_and(|s| s == id))
}
pub fn discard(p: &Path) {
    if acknowledged(p) && fs::remove_file(p).is_ok() {
        let _ = fs::remove_file(receipt(p));
    }
}
pub fn restore(dir: &Path) -> Vec<Take> {
    let mut list = Vec::new();
    if let Ok(files) = fs::read_dir(dir.join("takes")) {
        for entry in files.flatten() {
            let path = entry.path();
            let Ok(m) = entry.metadata() else {
                continue;
            };
            if !own_name(&path) || !m.is_file() || m.len() == 0 {
                continue;
            }
            if acknowledged(&path) {
                discard(&path);
                continue;
            }
            // A killed encoder or another process may still own a partial
            // file. Keep its bytes. Do not silently advertise a broken MP4.
            if !finished(&path, m.len()) {
                continue;
            }
            list.push(Take {
                name: entry.file_name().to_string_lossy().into_owned(),
                path,
                pending: true,
                bytes: m.len(),
            });
        }
        list.sort_by(|a, b| b.name.cmp(&a.name));
    }
    list
}
fn finished(p: &Path, length: u64) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = fs::File::open(p) else {
        return false;
    };
    if p.extension().is_some_and(|x| x == "jpg") {
        let mut marker = [0; 2];
        return length > 4
            && f.read_exact(&mut marker).is_ok()
            && marker == [255, 216]
            && f.seek(SeekFrom::End(-2)).is_ok()
            && f.read_exact(&mut marker).is_ok()
            && marker == [255, 217];
    }
    // Read top-level ISO BMFF headers only, never scan video payloads on launch.
    let mut at = 0u64;
    let mut movie = false;
    let mut data = false;
    for _ in 0..256 {
        let mut atom = [0; 8];
        if f.seek(SeekFrom::Start(at)).is_err() || f.read_exact(&mut atom).is_err() {
            break;
        }
        let size = u32::from_be_bytes(atom[0..4].try_into().unwrap());
        let size = match size {
            0 => length - at,
            1 => {
                let mut wide = [0; 8];
                if f.read_exact(&mut wide).is_err() {
                    break;
                }
                u64::from_be_bytes(wide)
            }
            n => u64::from(n),
        };
        if size < 8 || size > length - at {
            break;
        }
        movie |= &atom[4..] == b"moov" && size > 8;
        data |= &atom[4..] == b"mdat" && size > 8;
        if movie && data {
            return true;
        }
        at += size;
    }
    false
}
/// Keep the in-app player working if another copy of the desktop app
/// starts while this one is still reviewing a published recording.
pub struct LocalCopy {
    pub path: PathBuf,
    #[cfg(windows)]
    _lease: Option<fs::File>,
}
impl LocalCopy {
    pub fn hold(path: PathBuf) -> Self {
        #[cfg(windows)]
        let _lease = {
            use std::os::windows::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .share_mode(3)
                .open(&path)
                .ok()
        };
        Self {
            path,
            #[cfg(windows)]
            _lease,
        }
    }
    pub fn release(self) {
        let path = self.path;
        #[cfg(windows)]
        drop(self._lease);
        discard(&path);
    }
}
pub fn limit(takes: &mut Vec<Take>, session: &mut Vec<LocalCopy>) {
    let mut total = 0u64;
    let mut count = 0usize;
    for take in takes.iter().filter(|t| t.pending) {
        count += 1;
        total = total.saturating_add(take.bytes);
    }
    takes.retain(|t| {
        if t.pending {
            return true;
        }
        if count >= 6 || total.saturating_add(t.bytes) > luma_media::TAKE_LIMIT {
            if let Some(i) = session.iter().position(|other| other.path == t.path) {
                session.swap_remove(i).release();
            }
            false
        } else {
            count += 1;
            total += t.bytes;
            true
        }
    });
}
#[cfg(windows)]
pub fn download(src: &Path, folder: &Path) -> Result<String, String> {
    let stem = src
        .file_stem()
        .ok_or("Недопустимое имя файла")?
        .to_string_lossy();
    let ext = src.extension().ok_or("Нет расширения")?.to_string_lossy();
    for index in 0..10000 {
        let name = if index == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} ({index}).{ext}")
        };
        let destination = folder.join(&name);
        if destination.try_exists().map_err(|e| e.to_string())? {
            continue;
        }
        // copy_take uses create_new, including in the race with a second instance.
        luma_media::copy_take(src, &destination)?;
        return Ok(confirm(src, name));
    }
    Err("Не удалось выбрать свободное имя в «Загрузках»".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preview_removes_metadata_even_between_scans_without_reencoding() {
        let scan = [255, 218, 0, 3, 7, 42, 255, 0, 78, 255, 255, 210, 29];
        let icc = b"\xff\xe2\x00\x10ICC_PROFILE\0\x01\x01";
        let mut bytes = [
            &[255, 216][..],
            b"\xff\xe1\x00\x08Exif\0\0",
            icc,
            &scan,
            b"\xff\xfe\x00\x05gps",
            &scan,
            &[255, 217, 5, 6, 7],
        ]
        .concat();
        for i in 0..bytes.len() - 3 {
            assert!(preview_jpeg(&mut bytes[..i].to_vec()).is_none());
        }
        preview_jpeg(&mut bytes).unwrap();
        assert_eq!(
            bytes,
            [&[255, 216][..], icc, &scan, &scan, &[255, 217]].concat()
        );
        let mut demo = crate::DEMO.to_vec();
        let size = crate::render::jpeg_size(&demo);
        assert!(size.is_some());
        preview_jpeg(&mut demo).unwrap();
        assert_eq!(crate::render::jpeg_size(&demo), size);
        let mut second = demo.clone();
        preview_jpeg(&mut second).unwrap();
        assert_eq!(demo, second);
        for size in [0u8, 1, 255] {
            assert!(preview_jpeg(&mut vec![255, 216, 255, 225, 0, size, 255, 217]).is_none());
        }
    }

    #[test]
    fn only_confirmed_copies_are_purged() {
        let folder = std::env::temp_dir().join(format!(
            "luma-takes-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let local = folder.join("takes");
        let external = folder.join("exports");
        fs::create_dir_all(&local).unwrap();
        fs::create_dir(&external).unwrap();
        let data = [255, 216, 1, 2, 255, 217];
        let shot = |i: u32| local.join(format!("LUMA-1111-{i}.jpg"));
        let mut session = Vec::new();
        let mut list = Vec::new();
        for n in 0..9 {
            let path = shot(n);
            fs::write(&path, data).unwrap();
            if n > 0 {
                published(&path).unwrap();
                session.push(LocalCopy::hold(path.clone()));
            }
            list.insert(
                0,
                Take {
                    bytes: 6,
                    name: String::new(),
                    pending: n == 0,
                    path,
                },
            );
        }
        limit(&mut list, &mut session);
        assert!(shot(0).exists() && !shot(1).exists() && shot(8).exists());
        assert_eq!((list.len(), session.len()), (6, 5));
        fs::write(shot(7), [255, 216, 3, 255, 217]).unwrap();
        let bad = local.join("LUMA-1111-9.mp4");
        fs::write(&bad, b"partial").unwrap();
        #[cfg(windows)]
        {
            let _ = restore(&folder);
            assert!(
                shot(8).exists(),
                "a second window removed an active gallery item"
            );
        }
        // Simulate process death before the owner purges its session.
        drop(session);
        let recovered = restore(&folder);
        assert_eq!(recovered.len(), 2);
        assert!(bad.exists() && shot(0).exists() && shot(7).exists() && !shot(8).exists());
        fs::write(receipt(&shot(7)), b"unfinished").unwrap();
        assert!(!acknowledged(&shot(7)));
        published(&shot(7)).unwrap();
        assert!(acknowledged(&shot(7)));
        assert_eq!(fs::read(shot(7)).unwrap(), [255, 216, 3, 255, 217]);
        #[cfg(windows)]
        {
            let name = download(&shot(0), &external).unwrap();
            let second = download(&shot(0), &external).unwrap();
            assert_ne!(name, second);
            assert_eq!(fs::read(external.join(name)).unwrap(), data);
            discard(&shot(0));
            assert_eq!(fs::read(external.join(second)).unwrap(), data);
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
