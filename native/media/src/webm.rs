//! Preview 7 Chrome MediaRecorder and FFmpeg -live 1 omit Duration and Cues.
//! MF rejects seeking these streams. Build a disposable indexed copy for
//! recognized layouts, preserving all compressed blocks. No transcoding or full-file
//! allocations. Other videos go directly to the platform demuxer.
use std::{
    fs::{self, File},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};

const SEGMENT: u64 = 0x18538067;
const INFO: u64 = 0x1549a966;
const TRACKS: u64 = 0x1654ae6b;
const CLUSTER: u64 = 0x1f43b675;
const CUES: u64 = 0x1c53bb6b;
const SEEK_HEAD: u64 = 0x114d9b74;

#[cfg(windows)]
pub(crate) struct Indexed {
    path: std::path::PathBuf,
    _delete_on_close: File,
}

#[cfg(target_os = "android")]
pub(crate) struct Indexed(File);

impl Indexed {
    pub fn player(&self) -> crate::Result<crate::platform::Playback> {
        #[cfg(windows)]
        {
            crate::platform::Playback::open(&self.path)
        }
        #[cfg(target_os = "android")]
        {
            use std::os::fd::AsFd;
            crate::platform::Playback::open_fd(self.0.as_fd())
        }
    }
}

struct Cluster {
    // Payload range. Output clusters always have a 12-byte header.
    start: u64,
    end: u64,
    cue: Option<u32>,
}

struct Layout {
    prefix: Vec<u8>,
    info: Vec<u8>,
    tracks: Vec<u8>,
    clusters: Vec<Cluster>,
    video: u8,
    duration: u32,
}

fn bytes<const N: usize>(input: &mut impl Read) -> Option<[u8; N]> {
    let mut out = [0; N];
    input.read_exact(&mut out).ok()?;
    Some(out)
}

// EBML IDs retain the leading marker. Element sizes strip it. Only Chrome's
// eight-byte unknown size is accepted for Segment and Cluster.
fn vint(input: &mut impl Read, id: bool) -> Option<u64> {
    let [first] = bytes(input)?;
    let extra = first.leading_zeros();
    if extra > if id { 3 } else { 7 } {
        return None;
    }
    let mut value = if id { first } else { first & (0x7f >> extra) } as u64;
    for _ in 0..extra {
        value = (value << 8) | bytes::<1>(input)?[0] as u64;
    }
    Some(value)
}

fn header(input: &mut impl Read) -> Option<(u64, u64)> {
    Some((vint(input, true)?, vint(input, false)?))
}

fn payload(input: &mut impl Read, len: u64) -> Option<Vec<u8>> {
    if len > 65536 {
        return None;
    }
    let mut data = vec![0; len as usize];
    input.read_exact(&mut data).ok()?;
    Some(data)
}

fn element<'a>(input: &mut &'a [u8]) -> Option<(u64, &'a [u8])> {
    let (id, len) = header(input)?;
    let (value, rest) = input.split_at_checked(len as usize)?;
    *input = rest;
    Some((id, value))
}

fn video_track(tracks: &mut [u8], lavf: bool) -> Option<u8> {
    let mut rest = &*tracks;
    while let Some((0xae, mut entry)) = element(&mut rest) {
        let end = tracks.len() - rest.len();
        let (mut video, mut number, mut duration) = (false, None, None);
        while !entry.is_empty() {
            let at = end - entry.len();
            match element(&mut entry)? {
                (0xd7, [n]) if (1..=126).contains(n) => number = Some(*n),
                (0x83, [1]) => video = true,
                (0x23e383, value) if cfg!(windows) && lavf && (1..=8).contains(&value.len()) => {
                    duration = Some(at..end - entry.len());
                }
                _ => {}
            }
        }
        if video {
            // MF infers 15 fps from Lavf's 30 fps DefaultDuration and drops
            // every other frame in RGB conversion. Void this optional field
            // in the scratch copy so the decoder follows the original PTS.
            if let Some(range) = duration {
                let field = &mut tracks[range];
                field[0] = 0xec;
                field[1] = 0x80 | (field.len() - 2) as u8;
                field[2..].fill(0);
            }
            return number;
        }
    }
    None
}

fn scan(input: &mut (impl Read + Seek), len: u64) -> Option<Layout> {
    const OPEN: u64 = (1 << 56) - 1;
    if !(50..=crate::TAKE_LIMIT + 16 * 1024 * 1024).contains(&len)
        || bytes::<4>(input)? != [0x1a, 0x45, 0xdf, 0xa3]
    {
        return None;
    }
    let len_header = vint(input, false)?;
    if len_header > 1024 {
        return None;
    }
    let start = input.stream_position().ok()? + len_header;
    input.seek(SeekFrom::Start(0)).ok()?;
    let prefix = payload(input, start)?;
    if header(input)? != (SEGMENT, OPEN) {
        return None;
    }
    let mut next = header(input)?;
    let lavf = next.0 == SEEK_HEAD;
    if lavf {
        // The live muxer's preliminary SeekHead and reserved Void are
        // superseded by our index. Never follow offsets from the input.
        for expected in [SEEK_HEAD, 0xec] {
            if next.0 != expected || next.1 > 65536 {
                return None;
            }
            input.seek_relative(next.1 as i64).ok()?;
            next = header(input)?;
        }
    }
    let (INFO, info_size) = next else {
        return None;
    };
    let info = payload(input, info_size)?;
    let mut fields = info.as_slice();
    let (mut known, mut millis) = (false, false);
    while !fields.is_empty() {
        match element(&mut fields)? {
            (0x4489, _) => return None,
            (0x4d80, b"Chrome") if !lavf => known = true,
            (0x4d80, app) if lavf && app.starts_with(b"Lavf") => known = true,
            (0x2ad7b1, [0x0f, 0x42, 0x40]) => millis = true,
            _ => {}
        }
    }
    if !known || !millis {
        return None;
    }
    let (TRACKS, track_size) = header(input)? else {
        return None;
    };
    let mut tracks = payload(input, track_size)?;
    let video = video_track(&mut tracks, lavf)?;
    if lavf {
        let (0x1254c367, size @ 0..=65536) = header(input)? else {
            return None;
        };
        input.seek_relative(size as i64).ok()?; // Tags
    }
    let mut clusters: Vec<Cluster> = Vec::new();
    let mut timestamp = None;
    let (mut latest, mut step) = (0u32, 33u32);
    // At 30 fps plus 50 Opus packets/s this covers over half an hour.
    for _ in 0..200_000 {
        let offset = input.stream_position().ok()?;
        if offset == len {
            if !clusters.iter().any(|c| c.cue.is_some()) {
                return None;
            }
            return Some(Layout {
                prefix,
                info,
                tracks,
                clusters,
                video,
                duration: latest.checked_add(step)?,
            });
        }
        let (id, size) = header(input)?;
        let start = input.stream_position().ok()?;
        if id == CLUSTER && clusters.len() < 8192 {
            if let Some(last) = clusters.last_mut() {
                if lavf && last.end != offset {
                    return None;
                }
                last.end = offset;
            }
            let end = match (lavf, size) {
                (false, OPEN) => len,
                (true, n) if n <= len.checked_sub(start)? => start + n,
                _ => return None,
            };
            clusters.push(Cluster {
                start,
                end,
                cue: None,
            });
            timestamp = None;
            continue;
        }
        let cluster = clusters.last_mut()?;
        if start.checked_add(size)? > cluster.end {
            return None;
        }
        match id {
            0xe7 if (1..=4).contains(&size) => {
                let mut value = [0; 4];
                input.read_exact(&mut value[4 - size as usize..]).ok()?;
                timestamp = Some(u32::from_be_bytes(value));
            }
            0xa3 if size >= 4 => {
                let [track, hi, lo, flags] = bytes(input)?;
                if track == (video | 0x80) {
                    let pts = timestamp?.checked_add_signed(i16::from_be_bytes([hi, lo]) as i32)?;
                    if flags & 0x80 != 0 && cluster.cue.is_none() {
                        cluster.cue = Some(pts);
                    }
                    if (1..=250).contains(&pts.saturating_sub(latest)) {
                        step = pts - latest;
                    }
                    latest = latest.max(pts);
                }
                input.seek_relative(size as i64 - 4).ok()?;
            }
            // FFmpeg wraps its final Opus packet with DiscardPadding.
            0xa0 if lavf && start + size == len => {
                let group = payload(input, size)?;
                let mut fields = group.as_slice();
                let (0xa1, [track, _, _, _, ..]) = element(&mut fields)? else {
                    return None;
                };
                if *track == (video | 0x80)
                    || element(&mut fields)?.0 != 0x75a2
                    || !fields.is_empty()
                {
                    return None;
                }
            }
            _ => return None,
        }
    }
    None
}

fn render(layout: &Layout, src: &mut (impl Read + Seek), out: &mut impl Write) -> io::Result<()> {
    let mut info = layout.info.clone();
    info.extend_from_slice(&[0x44, 0x89, 0x88]);
    info.extend_from_slice(&(layout.duration as f64).to_be_bytes());
    let cues_size = layout.clusters.iter().filter(|c| c.cue.is_some()).count() * 19;
    // Android's Matroska extractor takes its unindexed seek path when the
    // SeekHead is absent, even if it has already parsed the in-band Cues.
    // Three 17-byte Seek entries and the five-byte SeekHead header.
    let info_pos = 56u32;
    let tracks_pos = info_pos + 8 + info.len() as u32;
    let cues_pos = tracks_pos + 8 + layout.tracks.len() as u32;
    let start = u64::from(cues_pos) + 8 + cues_size as u64;
    let mut position = start;
    let mut cues = Vec::with_capacity(cues_size);
    for cluster in &layout.clusters {
        if let Some(time) = cluster.cue {
            cues.extend_from_slice(&[0xbb, 0x91, 0xb3, 0x84]); // CuePoint, CueTime
            cues.extend_from_slice(&time.to_be_bytes());
            cues.extend_from_slice(&[0xb7, 0x89, 0xf7, 0x81, layout.video, 0xf1, 0x84]); // CueTrack + CueClusterPosition
            cues.extend_from_slice(&(position as u32).to_be_bytes());
        }
        position += 12 + cluster.end - cluster.start;
    }
    out.write_all(&layout.prefix)?;
    out.write_all(&(SEGMENT as u32).to_be_bytes())?;
    out.write_all(&(position | (1 << 56)).to_be_bytes())?;
    out.write_all(&(SEEK_HEAD as u32).to_be_bytes())?;
    out.write_all(&[0xb3])?;
    for (id, offset) in [(INFO, info_pos), (TRACKS, tracks_pos), (CUES, cues_pos)] {
        out.write_all(&[0x4d, 0xbb, 0x8e, 0x53, 0xab, 0x84])?;
        out.write_all(&(id as u32).to_be_bytes())?;
        out.write_all(&[0x53, 0xac, 0x84])?;
        out.write_all(&offset.to_be_bytes())?;
    }
    for (id, data) in [(INFO, &info), (TRACKS, &layout.tracks), (CUES, &cues)] {
        out.write_all(&(id as u32).to_be_bytes())?;
        out.write_all(&((data.len() as u32) | (1 << 28)).to_be_bytes())?;
        out.write_all(data)?;
    }
    for cluster in &layout.clusters {
        let size = cluster.end - cluster.start;
        src.seek(SeekFrom::Start(cluster.start))?;
        out.write_all(&(CLUSTER as u32).to_be_bytes())?;
        out.write_all(&(size | (1 << 56)).to_be_bytes())?;
        if io::copy(&mut src.take(size), out)? != size {
            return Err(io::Error::other("Файл изменился во время чтения"));
        }
    }
    out.flush()
}

pub(crate) fn index(path: &Path) -> Option<Indexed> {
    let file = File::open(path).ok()?;
    index_file(&file, file.metadata().ok()?.len())
}

/// A duplicated document descriptor shares its cursor with the decoder.
/// Reject pipes before any read and rewind after the optional WebM probe.
#[cfg(any(target_os = "android", test))]
pub(crate) fn index_document(file: &mut File) -> io::Result<Option<Indexed>> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() == 0 {
        return Err(io::Error::other(
            "Для видео нужен непустой файл с поддержкой перемотки",
        ));
    }
    file.rewind()?;
    let index = index_file(file, meta.len());
    file.rewind()?;
    Ok(index)
}

fn index_file(file: &File, len: u64) -> Option<Indexed> {
    let mut src = BufReader::new(file);
    let layout = scan(&mut src, len)?;
    #[cfg(windows)]
    let dir = std::env::temp_dir();
    #[cfg(target_os = "android")]
    let dir = crate::platform::cache_dir().ok()?;
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let n = SERIAL.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("luma-take-{}-{n}.webm", std::process::id()));
    let file = File::create_new(&path).ok()?;
    // Let the OS reclaim the scratch file even if the worker or process
    // dies mid-copy. Establish cleanup before writing any private bytes.
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
        // MF opens independent audio/video readers. A guard retaining write
        // access would conflict with their share modes.
        let Ok(owner) = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
            .open(&path)
        else {
            drop(file);
            let _ = fs::remove_file(path);
            return None;
        };
        render(&layout, &mut src, &mut BufWriter::new(file)).ok()?;
        Some(Indexed {
            path,
            _delete_on_close: owner,
        })
    }
    #[cfg(target_os = "android")]
    {
        // Give the platform a read-only descriptor with its own cursor.
        let reader = File::open(&path);
        fs::remove_file(path).ok()?;
        let indexed = Indexed(reader.ok()?);
        render(&layout, &mut src, &mut BufWriter::new(file)).ok()?;
        Some(indexed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn live(lavf: bool) -> Vec<u8> {
        let mut bytes = vec![
            0x1a, 0x45, 0xdf, 0xa3, 0x80, 0x18, 0x53, 0x80, 0x67, 1, 255, 255, 255, 255, 255, 255,
            255,
        ];
        if lavf {
            bytes.extend_from_slice(&[0x11, 0x4d, 0x9b, 0x74, 0x80, 0xec, 0x81, 0]);
        }
        bytes.extend_from_slice(&[
            0x15, 0x49, 0xa9, 0x66, 0x90, 0x2a, 0xd7, 0xb1, 0x83, 0x0f, 0x42, 0x40, 0x4d, 0x80,
            0x86,
        ]);
        bytes.extend_from_slice(if lavf { b"Lavf61" } else { b"Chrome" });
        let extra = if lavf { 8 } else { 0 };
        bytes.extend_from_slice(&[
            0x16,
            0x54,
            0xae,
            0x6b,
            0x90 + extra,
            0xae,
            0x86,
            0xd7,
            0x81,
            1,
            0x83,
            0x81,
            2, // audio
            0xae,
            0x86 + extra,
            0xd7,
            0x81,
            2,
            0x83,
            0x81,
            1, // video
        ]);
        if lavf {
            bytes.extend_from_slice(&[0x23, 0xe3, 0x83, 0x84, 1, 0xfc, 0xa0, 0x55]); // DefaultDuration
            bytes.extend_from_slice(&[0x12, 0x54, 0xc3, 0x67, 0x80]); // Tags
        }
        for ts in [0, 80] {
            let mut body = vec![
                0xe7, 0x81, ts, 0xa3, 0x85, 0x81, 0, 0, 0x80, 42, 0xa3, 0x85, 0x82, 0, 0, 0x80, 43,
                0xa3, 0x85, 0x82, 0, 40, 0, 44,
            ];
            bytes.extend_from_slice(&(CLUSTER as u32).to_be_bytes());
            if !lavf {
                bytes.extend_from_slice(&[1, 255, 255, 255, 255, 255, 255, 255]);
            } else if ts == 0 {
                bytes.push(0x80 | body.len() as u8);
            } else {
                body.extend_from_slice(&[
                    0xa0, 0x8b, 0xa1, 0x85, 0x81, 0, 0, 0, 45, 0x75, 0xa2, 0x81, 1,
                ]);
                bytes.extend_from_slice(&[0x40, body.len() as u8]);
            }
            bytes.extend_from_slice(&body);
        }
        bytes
    }

    #[test]
    fn builds_video_cues_preserving_compressed_blocks() {
        verify_index(&live(false));
    }

    #[test]
    fn lavf_preserves_finite_clusters_and_rejects_bad_boundaries() {
        let mut raw = live(true);
        verify_index(&raw);
        let at = raw
            .windows(4)
            .position(|p| p == (CLUSTER as u32).to_be_bytes())
            .unwrap()
            + 4;
        let size = raw[at];
        for bad in [size - 1, size + 1] {
            raw[at] = bad;
            assert!(scan(&mut Cursor::new(&raw), raw.len() as u64).is_none());
        }
        raw[at] = size;
        let track = raw.len() - 9;
        raw[track] = 0x82; // The ignored tail must never contain a video packet.
        assert!(scan(&mut Cursor::new(&raw), raw.len() as u64).is_none());
    }

    fn verify_index(raw: &[u8]) {
        let mut src = Cursor::new(raw);
        let layout = scan(&mut src, raw.len() as u64).unwrap();
        assert_eq!((layout.video, layout.duration), (2, 160));
        if cfg!(windows) && layout.tracks.len() == 24 {
            assert_eq!(&layout.tracks[16..], &[0xec, 0x86, 0, 0, 0, 0, 0, 0]);
        }
        let mut wrapped = Vec::new();
        render(&layout, &mut src, &mut wrapped).unwrap();
        let mut segment = &wrapped[5..];
        let (id, mut payload) = element(&mut segment).unwrap();
        assert!(segment.is_empty());
        assert_eq!(id, SEGMENT);
        let segment = payload;
        let (SEEK_HEAD, mut head) = element(&mut payload).unwrap() else {
            panic!("no SeekHead");
        };
        for expected in [INFO, TRACKS, CUES] {
            let (0x4dbb, mut entry) = element(&mut head).unwrap() else {
                panic!("no Seek entry");
            };
            assert_eq!(
                element(&mut entry).unwrap().1,
                (expected as u32).to_be_bytes()
            );
            let at = u32::from_be_bytes(element(&mut entry).unwrap().1.try_into().unwrap());
            assert_eq!(element(&mut &segment[at as usize..]).unwrap().0, expected);
            assert!(entry.is_empty());
        }
        assert!(head.is_empty());
        assert_eq!(element(&mut payload).unwrap().0, INFO);
        assert_eq!(element(&mut payload).unwrap().1, layout.tracks);
        let (_, mut cues) = element(&mut payload).unwrap();
        for cluster in &layout.clusters {
            let (0xbb, mut point) = element(&mut cues).unwrap() else {
                panic!("no CuePoint");
            };
            assert_eq!(
                element(&mut point).unwrap().1,
                cluster.cue.unwrap().to_be_bytes()
            );
            let (0xb7, mut positions) = element(&mut point).unwrap() else {
                panic!("no CueTrackPositions");
            };
            assert_eq!(element(&mut positions).unwrap().1, [2]);
            let offset = u32::from_be_bytes(element(&mut positions).unwrap().1.try_into().unwrap());
            assert_eq!(&segment[offset as usize..], payload);
            assert_eq!(
                element(&mut payload).unwrap().1,
                &raw[cluster.start as usize..cluster.end as usize]
            );
        }
        assert!(cues.is_empty() && payload.is_empty());
        assert!(scan(&mut Cursor::new(&wrapped), wrapped.len() as u64).is_none());
    }

    #[test]
    #[cfg(windows)]
    fn document_probe_preserves_source_and_resets_cursor() {
        let source = crate::tests::Fixture::new("source.webm");
        fs::write(&source.0, []).unwrap();
        assert!(index_document(&mut File::open(&source.0).unwrap()).is_err());
        for (contents, expected_index) in [
            (vec![0; 128], false),
            (live(false), true),
            (live(true), true),
        ] {
            fs::write(&source.0, &contents).unwrap();
            let mut file = File::open(&source.0).unwrap();
            let mut duplicate = file.try_clone().unwrap();
            file.seek(SeekFrom::Start(15)).unwrap();
            let indexed = index_document(&mut duplicate).unwrap();
            assert_eq!(indexed.is_some(), expected_index);
            assert_eq!(file.stream_position().unwrap(), 0);
            let mut original = Vec::new();
            file.read_to_end(&mut original).unwrap();
            assert_eq!(original, contents);
            if let Some(copy) = indexed {
                let path = copy.path.clone();
                assert!(path.is_file());
                drop(copy);
                assert!(!path.exists());
            }
        }
    }

    #[test]
    fn rejects_invalid_lengths_without_following_them() {
        let mut raw = live(false);
        let len = raw.len() as u64;
        for i in 0..raw.len() {
            let mut short = Cursor::new(&raw[..i]);
            // End at a complete block is allowed, but never read beyond a partial one.
            if let Some(layout) = scan(&mut short, i as u64) {
                assert!(layout.clusters.last().unwrap().end <= i as u64);
            }
        }
        raw[5] = 0;
        assert!(scan(&mut Cursor::new(&raw), len).is_none());
        assert!(scan(&mut Cursor::new(&raw), u64::MAX).is_none());
    }
}
