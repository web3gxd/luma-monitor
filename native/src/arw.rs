//! Locate a camera-produced JPEG. Never scan sensor bytes for JPEG signatures.
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

const MAX_IFDS: usize = 8;
const MAX_ENTRIES: usize = 512;

#[derive(Clone, Copy)]
struct Tiff {
    little: bool,
}

impl Tiff {
    fn header(b: &[u8]) -> Option<(Self, u64)> {
        let t = match &b[..4] {
            b"II*\x00" => Self { little: true },
            b"MM\x00*" => Self { little: false },
            _ => return None,
        };
        Some((t, t.long(&b[4..])))
    }

    fn short(self, b: &[u8]) -> u16 {
        let pair = [b[0], b[1]];
        if self.little {
            u16::from_le_bytes(pair)
        } else {
            u16::from_be_bytes(pair)
        }
    }

    fn long(self, b: &[u8]) -> u64 {
        let bytes = [b[0], b[1], b[2], b[3]];
        if self.little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        }
        .into()
    }

    // Only inline scalar values. Never follow TIFF offsets to raw strips or private maker notes.
    fn value(self, field: &[u8]) -> Option<u64> {
        if self.long(&field[4..]) != 1 {
            return None;
        }
        match self.short(&field[2..]) {
            3 => Some(self.short(&field[8..]).into()),
            4 | 13 => Some(self.long(&field[8..])),
            _ => None,
        }
    }
}

fn read_at(file: &mut (impl Read + Seek), at: u64, buf: &mut [u8]) -> io::Result<()> {
    file.seek(SeekFrom::Start(at))?;
    file.read_exact(buf)
}

// JPEG readers already apply an embedded orientation, even if it differs from IFD0 in the RAW.
fn exif_orientation(b: &[u8]) -> Option<u16> {
    if b.len() < 14 || !b.starts_with(b"Exif\0\0") {
        return None;
    }
    let b = &b[6..];
    let (t, pos) = Tiff::header(b)?;
    if pos < 8 || pos + 2 > b.len() as u64 {
        return None;
    }
    let table = &b[pos as usize..];
    table[2..]
        .as_chunks::<12>()
        .0
        .iter()
        .take(t.short(table) as usize)
        .find_map(|e| {
            if t.short(e) != 0x112 {
                return None;
            }
            t.value(e).filter(|n| (1..=8).contains(n)).map(|n| n as u16)
        })
}

fn jpeg(
    file: &mut (impl Read + Seek),
    span: &Range<u64>,
    check_exif: bool,
) -> io::Result<Option<(u32, Option<u16>)>> {
    let mut orientation = None;
    let mut tag = [0; 2];
    read_at(file, span.start, &mut tag)?;
    if tag != [0xff, 0xd8] {
        return Ok(None);
    }
    read_at(file, span.end - 2, &mut tag)?;
    if tag != [0xff, 0xd9] {
        return Ok(None);
    }
    let mut p = span.start + 2;
    let mut pixels = 0;
    for _ in 0..64 {
        let mut h = [0; 9];
        if p + 9 > span.end {
            break;
        }
        read_at(file, p, &mut h)?;
        let len = u16::from_be_bytes([h[2], h[3]]) as u64;
        if h[0] != 0xff || len < 2 || p + 2 + len > span.end - 2 {
            break;
        }
        match h[1] {
            0xc0..=0xc2 if len >= 11 && h[4] == 8 => {
                let height = u16::from_be_bytes([h[5], h[6]]) as u32;
                let width = u16::from_be_bytes([h[7], h[8]]) as u32;
                pixels = width * height;
            }
            0xe1 if check_exif && orientation.is_none() && h[4..9] == *b"Exif\0" => {
                let mut exif = vec![0; (len - 2) as usize];
                read_at(file, p + 4, &mut exif)?;
                orientation = exif_orientation(&exif);
            }
            0xda if len >= 8 && (1..=100_000_000).contains(&pixels) => {
                return Ok(Some((pixels, orientation)));
            }
            0x00 | 0xd8..=0xda => break,
            _ => (),
        }
        p += 2 + len;
    }
    Ok(None)
}

/// WIC scales the specified slice without applying EXIF rotation itself.
#[cfg(any(feature = "host", test))]
pub(crate) fn thumbnail_orientation(
    file: &mut (impl Read + Seek),
    span: &Range<u64>,
    fallback: u16,
) -> Option<u16> {
    if span.end.checked_sub(span.start)? < 32 || !(1..=8).contains(&fallback) {
        return None;
    }
    let (_, exif) = jpeg(file, span, true).ok()??;
    Some(exif.unwrap_or(fallback))
}

/// Largest valid embedded JPEG by pixel count and the orientation still needed for display.
pub fn inspect<R: Read + Seek>(file: &mut R) -> io::Result<Option<(Range<u64>, u16)>> {
    let size = file.seek(SeekFrom::End(0))?;
    if size < 8 {
        return Ok(None);
    }
    let mut header = [0; 8];
    read_at(file, 0, &mut header)?;
    let Some((t, root)) = Tiff::header(&header) else {
        return Ok(None);
    };
    let mut dirs = vec![(root, 1u16)];
    let mut best = None;
    let mut pixels = 0;
    for i in 0..MAX_IFDS {
        let Some(&(pos, mut orientation)) = dirs.get(i) else {
            break;
        };
        if pos < 8 || pos + 6 > size {
            continue;
        }
        let mut count = [0; 2];
        read_at(file, pos, &mut count)?;
        let n = t.short(&count) as usize;
        if n > MAX_ENTRIES || pos + 6 + n as u64 * 12 > size {
            continue;
        }
        let mut table = vec![0; n * 12 + 4];
        file.read_exact(&mut table)?;
        let (mut offset, mut length, mut sub) = (0, 0, 0);
        for field in table[..12 * n].as_chunks::<12>().0 {
            let Some(value) = t.value(field) else {
                continue;
            };
            match t.short(field) {
                0x112 if (1..=8).contains(&value) => orientation = value as u16,
                0x14a => sub = value,
                0x201 => offset = value,
                0x202 => length = value,
                _ => (),
            }
        }
        for next in [t.long(&table[n * 12..]), sub] {
            if next != 0 && dirs.len() < MAX_IFDS && !dirs.iter().any(|&(p, _)| p == next) {
                dirs.push((next, orientation));
            }
        }
        // Both components come from unsigned 32-bit TIFF fields, summed in 64 bits.
        if offset < 8 || !(32..=64 * 1024 * 1024).contains(&length) || offset + length > size {
            continue;
        }
        let span = offset..offset + length;
        if let Some((area, exif)) = jpeg(file, &span, orientation > 1)?
            && area > pixels
        {
            pixels = area;
            best = Some((span, if exif.is_some() { 1 } else { orientation }));
        }
    }
    Ok(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn image(width: u16) -> Vec<u8> {
        // Header only. Independently decoded JPEGs are exercised by RawPreviewTest.
        let mut b = vec![
            0xff, 0xd8, 0xff, 0xc0, 0, 11, 8, 0, 120, 0, 0, 1, 1, 0x11, 0, 0xff, 0xda, 0, 8, 1, 1,
            0, 0, 63, 0, 1, 2, 3, 4, 5, 0xff, 0xd9,
        ];
        b[9..11].copy_from_slice(&width.to_be_bytes());
        b
    }

    fn tiff(little: bool, primary: &[u8]) -> Vec<u8> {
        let mut b = if little {
            b"II".to_vec()
        } else {
            b"MM".to_vec()
        };
        let h = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let n = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        b.extend(h(42));
        b.extend(n(8));
        b.extend(h(3));
        for (k, v) in [(0x112, 6), (0x201, 50), (0x202, primary.len() as u32)] {
            b.extend(h(k));
            b.extend(h(4));
            b.extend(n(1));
            b.extend(n(v));
        }
        b.extend(n(0));
        b.extend(primary);
        b
    }

    #[test]
    fn endian_orientation_and_bounds() {
        for le in [false, true] {
            let mut raw = tiff(le, &image(180));
            for n in 0..raw.len() {
                assert!(inspect(&mut Cursor::new(&raw[..n])).unwrap().is_none());
            }
            raw.extend(b"sensor bytes");
            assert_eq!(inspect(&mut Cursor::new(raw)).unwrap(), Some((50..82, 6)));
        }
    }

    #[test]
    fn larger_preview_beats_thumbnail_and_cycles_end() {
        let mut raw = tiff(true, &image(160));
        raw[46..50].copy_from_slice(&82u32.to_le_bytes());
        raw.extend(&tiff(true, &image(1920))[8..]);
        raw[104..108].copy_from_slice(&124u32.to_le_bytes());
        raw[120..124].copy_from_slice(&8u32.to_le_bytes());
        assert_eq!(inspect(&mut Cursor::new(raw)).unwrap(), Some((124..156, 6)));
    }

    #[test]
    fn jpeg_orientation_is_applied_once() {
        let mut img = image(240);
        let mut exif = vec![0xff, 0xe1, 0, 34, b'E', b'x', b'i', b'f', 0, 0];
        exif.extend(b"II*\x00\x08\x00\x00\x00\x01\x00\x12\x01\x03\x00\x01\x00\x00\x00\x08\x00\x00\x00\x00\x00\x00\x00");
        img.splice(2..2, exif);
        let mut data = Cursor::new(tiff(true, &img));
        assert_eq!(thumbnail_orientation(&mut data, &(50..118), 6), Some(8));
        assert_eq!(thumbnail_orientation(&mut data, &(50..119), 6), None);
        assert_eq!(
            thumbnail_orientation(&mut data, &Range { start: 70, end: 50 }, 1),
            None
        );
        assert_eq!(
            thumbnail_orientation(&mut Cursor::new(tiff(true, &image(100))), &(50..82), 6),
            Some(6)
        );
        assert_eq!(
            inspect(&mut Cursor::new(tiff(true, &img))).unwrap(),
            Some((50..118, 1))
        );
    }

    #[test]
    fn invalid_pointer_and_sensor_data_are_ignored() {
        for p in [4..8, 8..10, 30..34, 42..46, 55..56, 80..82] {
            let mut raw = tiff(true, &image(160));
            raw[p].fill(0xff);
            assert!(inspect(&mut Cursor::new(raw)).unwrap().is_none());
        }
        let mut raw = tiff(true, &image(160));
        raw[22..24].copy_from_slice(&0x111u16.to_le_bytes());
        raw[34..36].copy_from_slice(&0x117u16.to_le_bytes());
        assert!(inspect(&mut Cursor::new(raw)).unwrap().is_none());
    }
}
