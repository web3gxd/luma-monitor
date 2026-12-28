//! Sony USB Live View only. The platform owns the PTP session and bulk endpoints.
use crate::frame::jpeg_range;
use std::io::{self, ErrorKind};
use std::ops::Range;

const GET_OBJECT: u16 = 0x1009;
const HEADER: usize = 12;
const MAX_REPLY: usize = HEADER + 5 * 4;
const LIMIT: usize = 8 << 20;
const TRANSFER: usize = 65536;

/// Keep the camera status distinct from a broken bulk transfer.
#[derive(Debug)]
pub struct PtpError(pub u16);

impl std::fmt::Display for PtpError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "USB PTP 0x{:04x}", self.0)
    }
}

impl std::error::Error for PtpError {}

/// GetObject for Sony's live image handle. Never consume a captured photo.
pub fn request(id: u32) -> [u8; 16] {
    let mut command = [0; 16];
    command[0] = 16;
    command[4] = 1;
    command[6..8].copy_from_slice(&GET_OBJECT.to_le_bytes());
    command[8..12].copy_from_slice(&id.to_le_bytes());
    command[12..].copy_from_slice(&0xffff_c002_u32.to_le_bytes());
    command
}

#[derive(Default)]
pub struct Preview {
    bytes: Vec<u8>,
    pending: Range<usize>,
}

impl Preview {
    /// Hand a coalesced tail back to the control parser when leaving Live View.
    pub fn take_pending(&mut self) -> &[u8] {
        &self.bytes[std::mem::take(&mut self.pending)]
    }

    /// Read one transaction after sending request(id). A framing or transport
    /// error drops the partial packet. The caller handles session recovery.
    pub fn read(
        &mut self,
        id: u32,
        mut receive: impl FnMut(&mut [u8]) -> io::Result<usize>,
    ) -> io::Result<Option<&mut [u8]>> {
        let mut valid = std::mem::take(&mut self.pending);
        let mut data = 0;
        loop {
            self.fill(&mut valid, data + HEADER, &mut receive)?;
            let at = valid.start + data;
            let h = &self.bytes[at..at + HEADER];
            let size = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
            let kind = u16::from_le_bytes([h[4], h[5]]);
            let code = u16::from_le_bytes([h[6], h[7]]);
            if !(HEADER..=LIMIT).contains(&size) || h[8..] != id.to_le_bytes() {
                return Err(ErrorKind::InvalidData.into());
            }
            if kind == 2 && code == GET_OBJECT && data == 0 {
                data = size;
                continue;
            }
            if kind != 3 || size > MAX_REPLY || !size.is_multiple_of(4) {
                return Err(ErrorKind::InvalidData.into());
            }
            self.fill(&mut valid, data + size, &mut receive)?;
            let start = valid.start;
            let consumed = start + data + size;
            if consumed < valid.end {
                self.pending = consumed..valid.end;
            }
            match code {
                0x200f | 0x2019 => return Ok(None),
                0x2001 if data == 0 => return Ok(None),
                0x2001 => {
                    let payload = &mut self.bytes[start + HEADER..start + data];
                    return Ok(jpeg_range(payload).map(|range| &mut payload[range]));
                }
                _ => return Err(io::Error::other(PtpError(code))),
            }
        }
    }

    fn fill(
        &mut self,
        valid: &mut Range<usize>,
        need: usize,
        receive: &mut impl FnMut(&mut [u8]) -> io::Result<usize>,
    ) -> io::Result<()> {
        if valid.len() >= need {
            return Ok(());
        }
        // Only a trailing fragment of the preceding bulk read ever moves.
        // Keep enough space for a full transfer even if just one byte is missing.
        if valid.start != 0 {
            self.bytes.copy_within(valid.clone(), 0);
            *valid = 0..valid.len();
        }
        if self.bytes.len() < need + TRANSFER - 1 {
            let size = (need + TRANSFER - 1)
                .next_multiple_of(TRANSFER)
                .min(LIMIT + MAX_REPLY + TRANSFER);
            self.bytes
                .try_reserve_exact(size - self.bytes.len())
                .map_err(io::Error::other)?;
            self.bytes.resize(size, 0);
        }
        while valid.end < need {
            let dst = &mut self.bytes[valid.end..valid.end + TRANSFER];
            let mut n = receive(dst)?;
            // An exact multiple of the endpoint packet size can end in one ZLP.
            if n == 0 {
                n = receive(dst)?;
            }
            if n == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            if n > TRANSFER {
                return Err(ErrorKind::InvalidData.into());
            }
            valid.end += n;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const JPEG: &[u8] = &[255, 216, 255, 225, 255, 216, 255, 217, 8, 255, 217];

    fn packet(id: u32, kind: u16, code: u16, body: &[u8]) -> Vec<u8> {
        let mut bytes = (HEADER as u32 + body.len() as u32).to_le_bytes().to_vec();
        bytes.extend(kind.to_le_bytes());
        bytes.extend(code.to_le_bytes());
        bytes.extend(id.to_le_bytes());
        bytes.extend(body);
        bytes
    }

    fn chunks<'a>(
        parts: impl IntoIterator<Item = &'a [u8]>,
    ) -> impl FnMut(&mut [u8]) -> io::Result<usize> {
        let mut parts = parts.into_iter();
        move |dst| {
            assert_eq!(dst.len(), TRANSFER);
            let part = parts.next().ok_or(ErrorKind::UnexpectedEof)?;
            dst[..part.len()].copy_from_slice(part);
            Ok(part.len())
        }
    }

    #[test]
    fn sony_wrapper_survives_every_split_and_single_zlp() {
        let id = 0xffab_1234;
        assert_eq!(
            request(id),
            [16, 0, 0, 0, 1, 0, 9, 16, 52, 18, 171, 255, 2, 192, 255, 255]
        );
        let header = [16, 0, 0, 0, JPEG.len() as u8, 0, 0, 0];
        let preamble = [255, 216, 255, 0, 0, 255, 217, 0];
        let data = [header.as_slice(), &preamble, JPEG, JPEG].concat();
        let wire = [
            packet(id, 2, GET_OBJECT, &data),
            packet(id, 3, 0x2001, &[7; 20]),
        ]
        .concat();
        let mut preview = Preview::default();
        for split in 1..wire.len() {
            let receive = chunks([&wire[..split], &[], &wire[split..]]);
            assert_eq!(preview.read(id, receive).unwrap().unwrap(), JPEG);
        }
        assert_eq!(
            preview.read(id, chunks(wire.chunks(1))).unwrap().unwrap(),
            JPEG
        );
    }

    #[test]
    fn coalesced_transactions_keep_the_tail_and_ignore_stale_bytes() {
        let wire = [
            packet(1, 2, GET_OBJECT, JPEG),
            packet(1, 3, 0x2001, &[]),
            packet(2, 2, GET_OBJECT, JPEG),
            packet(2, 3, 0x2019, &[1; 4]),
            packet(3, 3, 0x200f, &[]),
            packet(4, 3, 0x2009, &[]),
            packet(5, 2, GET_OBJECT, &JPEG[..4]),
            packet(5, 3, 0x2001, &[]),
            packet(6, 3, 0x2001, &[]),
            packet(7, 2, GET_OBJECT, JPEG),
            packet(7, 3, 0x2001, &[]),
        ]
        .concat();
        let (first, rest) = wire.split_at(wire.len() - HEADER - 4);
        let mut preview = Preview::default();
        let image = preview.read(1, chunks([first])).unwrap().unwrap();
        assert_eq!(image, JPEG);
        image.fill(42);
        for id in 2..=6 {
            let result = preview.read(id, |_| panic!("already buffered"));
            if id == 4 {
                assert!(result.unwrap_err().to_string().contains("0x2009"));
            } else {
                assert!(result.unwrap().is_none());
            }
        }
        assert_eq!(preview.read(7, chunks([rest])).unwrap().unwrap(), JPEG);
    }

    #[test]
    fn bare_jpeg_reuses_bulk_storage_without_a_second_frame_copy() {
        let mut jpeg = vec![31; 98_304];
        jpeg[..3].copy_from_slice(&JPEG[..3]);
        jpeg[98_302..].copy_from_slice(&[255, 217]);
        let wire = [packet(0, 2, GET_OBJECT, &jpeg), packet(0, 3, 0x2001, &[])].concat();
        let mut preview = Preview::default();
        preview.read(0, chunks(wire.chunks(TRANSFER))).unwrap();
        let base = preview.bytes.as_ptr() as usize;
        for step in [TRANSFER, 4095, 127] {
            let mut cursor = 0;
            let image = preview
                .read(0, |dst| {
                    assert_eq!(dst.len(), TRANSFER);
                    assert_eq!(dst.as_ptr() as usize, base + cursor);
                    let n = step.min(wire.len() - cursor);
                    dst[..n].copy_from_slice(&wire[cursor..cursor + n]);
                    cursor += n;
                    Ok(n)
                })
                .unwrap()
                .unwrap();
            assert_eq!(image.as_ptr() as usize, base + HEADER);
            assert_eq!(image, jpeg.as_slice());
        }
    }

    #[test]
    fn maximum_container_with_one_missing_response_byte() {
        let mut wire = Vec::with_capacity(LIMIT + MAX_REPLY);
        wire.extend(packet(9, 2, GET_OBJECT, &JPEG[..3]));
        wire[..4].copy_from_slice(&(LIMIT as u32).to_le_bytes());
        wire.resize(LIMIT - 2, 0);
        wire.extend([255, 217]);
        wire.extend(packet(9, 3, 0x2001, &[0; 20]));
        let mut preview = Preview::default();
        let (body, last) = wire.split_at(wire.len() - 1);
        let read = chunks(body.chunks(TRANSFER).chain([last]));
        assert_eq!(
            preview.read(9, read).unwrap().unwrap().len(),
            LIMIT - HEADER
        );
        assert!(preview.bytes.len() <= LIMIT + MAX_REPLY + TRANSFER);
    }

    #[test]
    fn rejects_bad_headers_and_never_exposes_unconfirmed_data() {
        let mut preview = Preview::default();
        let data = packet(1, 2, GET_OBJECT, JPEG);
        let mut invalid = |wire: &[u8]| {
            let error = preview.read(1, chunks([wire])).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidData);
        };
        for suspect in [
            packet(1, 2, 0x1008, JPEG),
            packet(1, 4, GET_OBJECT, JPEG),
            packet(2, 2, GET_OBJECT, JPEG),
            packet(1, 3, 0x2001, &[0; 24]),
            packet(1, 3, 0x2001, &[0; 1]),
            [data.clone(), data.clone()].concat(),
            [data.clone(), packet(2, 3, 0x2001, &[])].concat(),
        ] {
            invalid(&suspect);
        }
        for len in [11, LIMIT as u32 + 1, u32::MAX] {
            let mut bad = data.clone();
            bad[..4].copy_from_slice(&len.to_le_bytes());
            invalid(&bad);
        }
        assert_eq!(
            preview.read(1, |_| Ok(TRANSFER + 1)).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
        assert_eq!(
            preview
                .read(1, chunks([data.as_slice(), &[], &[]]))
                .unwrap_err()
                .kind(),
            ErrorKind::UnexpectedEof
        );
        let wire = [data, packet(1, 3, 0x2001, &[0; 4])].concat();
        for n in 0..wire.len() {
            assert!(preview.read(1, chunks([&wire[..n]])).is_err());
        }
        assert_eq!(
            preview.read(1, chunks([wire.as_slice()])).unwrap().unwrap(),
            JPEG
        );
    }
}
