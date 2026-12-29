//! USB PTP containers shared by Android USB Host and direct Windows USB.
use crate::{Cancel, Error, Result, Transport, photo::PHOTO};
use luma_core::usb::{Preview, PtpError, request};
use std::io::{self, ErrorKind};
use std::ops::Range;

const TRANSFER: usize = 65536;
const HEADER: usize = 12;
const BAD_PACKET: Error = Error::Malformed("Некорректный ответ PTP по USB");

// Keep diagnostics useful without logging data, settings or device IDs.
// A transfer timeout is terminal: a partial command might already have run.
fn failure(op: u16, id: u32, phase: &str, error: io::Error) -> Error {
    let code = error
        .raw_os_error()
        .map(|n| format!(" {n}"))
        .unwrap_or_default();
    let why = match error.kind() {
        ErrorKind::TimedOut => "Тайм-аут",
        ErrorKind::NotConnected => "Нет связи",
        ErrorKind::WriteZero => "Неполная отправка",
        ErrorKind::InvalidData | ErrorKind::UnexpectedEof => "Неполный ответ",
        _ => "Ошибка",
    };
    let message = format!("{why} USB{code} · {phase} {op:04X} #{id}");
    #[cfg(target_os = "android")]
    crate::android::log_failure(&message);
    Error::Io(io::Error::new(error.kind(), message))
}

pub(crate) trait Bulk {
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
    fn receive(&mut self, data: &mut [u8]) -> io::Result<usize>;
    fn receive_preview(&mut self, _id: u32, data: &mut [u8]) -> io::Result<usize> {
        self.receive(data)
    }
    fn preview_ok(&mut self, _id: u32) {}
}

struct Stream<B> {
    bulk: B,
    cancel: Cancel,
    buffer: Vec<u8>,
    pending: Range<usize>,
}

fn read_transfer(bulk: &mut impl Bulk, data: &mut [u8]) -> io::Result<usize> {
    // One zero-length packet can terminate a transfer aligned to the endpoint packet size.
    let mut n = bulk.receive(data)?;
    if n == 0 {
        n = bulk.receive(data)?;
    }
    match n {
        0 => Err(ErrorKind::UnexpectedEof.into()),
        1..=TRANSFER => Ok(n),
        _ => Err(ErrorKind::InvalidData.into()),
    }
}

impl<B: Bulk> Stream<B> {
    fn preview_chunk(&mut self, id: u32, data: &mut [u8]) -> io::Result<usize> {
        if self.pending.is_empty() {
            return self.bulk.receive_preview(id, data);
        }
        let pending = &self.buffer[std::mem::take(&mut self.pending)];
        data[..pending.len()].copy_from_slice(pending);
        Ok(pending.len())
    }

    fn read(&mut self, mut dst: &mut [u8]) -> Result<()> {
        while !dst.is_empty() {
            if self.pending.is_empty() {
                if dst.len() >= TRANSFER {
                    self.cancel.check()?;
                    let n = read_transfer(&mut self.bulk, &mut dst[..TRANSFER])?;
                    dst = &mut dst[n..];
                    continue;
                }
                self.pending = 0..read_transfer(&mut self.bulk, &mut self.buffer)?;
            }
            let n = self.pending.len().min(dst.len());
            dst[..n].copy_from_slice(&self.buffer[self.pending.start..self.pending.start + n]);
            self.pending.start += n;
            dst = &mut dst[n..];
        }
        Ok(())
    }
}

pub(crate) struct Ptp<B> {
    stream: Stream<B>,
    preview: Preview,
    packet: Vec<u8>,
    next: u32,
}

fn header(kind: u16, op: u16, id: u32, length: usize, target: &mut [u8]) {
    target[..4].copy_from_slice(&(HEADER as u32 + length as u32).to_le_bytes());
    target[4..6].copy_from_slice(&kind.to_le_bytes());
    target[6..8].copy_from_slice(&op.to_le_bytes());
    target[8..12].copy_from_slice(&id.to_le_bytes());
}

impl<B: Bulk> Ptp<B> {
    pub fn new(bulk: B, cancel: Cancel) -> Self {
        Self {
            stream: Stream {
                bulk,
                cancel,
                buffer: vec![0; TRANSFER],
                pending: 0..0,
            },
            preview: Preview::default(),
            packet: Vec::new(),
            next: 0,
        }
    }

    fn next_id(&mut self) -> u32 {
        let id = self.next;
        self.next = id.wrapping_add(1);
        id
    }

    fn transaction(
        &mut self,
        op: u16,
        out: Option<&[u8]>,
        params: &[u32],
        mut photo: Option<&mut [u8]>,
    ) -> Result<()> {
        if params.len() > 5 || out.is_some_and(|s| s.len() > 20) {
            return Err(Error::Rejected("Неверные параметры PTP по USB"));
        }
        if matches!(op, 0x1002 | 0x9210) {
            self.next = 0;
        }
        let id = self.next_id();
        let mut bytes = [0; HEADER + 20];
        let length = 4 * params.len();
        header(1, op, id, length, &mut bytes);
        for (dst, value) in bytes[HEADER..]
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(params)
        {
            dst.copy_from_slice(&value.to_le_bytes());
        }
        self.stream
            .bulk
            .send(&bytes[..HEADER + length])
            .map_err(|e| failure(op, id, "OUT", e))?;
        if let Some(data) = out {
            header(2, op, id, data.len(), &mut bytes);
            bytes[HEADER..HEADER + data.len()].copy_from_slice(data);
            self.stream
                .bulk
                .send(&bytes[..HEADER + data.len()])
                .map_err(|e| failure(op, id, "DATA OUT", e))?;
        }

        // A bulk read may include a subsequent reply. Preserve it across preview/control switches.
        let tail = self.preview.take_pending();
        if !tail.is_empty() {
            if !self.stream.pending.is_empty() || tail.len() > TRANSFER {
                return Err(BAD_PACKET);
            }
            self.stream.buffer[..tail.len()].copy_from_slice(tail);
            self.stream.pending = 0..tail.len();
        }
        self.packet.clear();
        let receive = |phase: &str, e| match e {
            Error::Io(error) => failure(op, id, phase, error),
            other => other,
        };
        let mut received = None;
        loop {
            self.stream
                .read(&mut bytes[..HEADER])
                .map_err(|e| receive(if received.is_some() { "ACK IN" } else { "IN" }, e))?;
            let n = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
            let kind = u16::from_le_bytes([bytes[4], bytes[5]]);
            let code = u16::from_le_bytes([bytes[6], bytes[7]]);
            let payload = n.checked_sub(HEADER).ok_or(BAD_PACKET)?;
            if bytes[8..12] != id.to_le_bytes() {
                return Err(BAD_PACKET);
            }
            match kind {
                2 if code == op && received.is_none() && out.is_none() => {
                    let dst = if let Some(target) = photo.as_deref_mut() {
                        target.get_mut(..payload).ok_or(BAD_PACKET)?
                    } else {
                        if n > 8 << 20 {
                            return Err(BAD_PACKET);
                        }
                        self.packet.try_reserve(payload).map_err(io::Error::other)?;
                        self.packet.resize(payload, 0);
                        &mut self.packet
                    };
                    self.stream.read(dst).map_err(|e| receive("DATA IN", e))?;
                    received = Some(payload);
                }
                3 if payload <= 20 && payload.is_multiple_of(4) => {
                    self.stream
                        .read(&mut bytes[..payload])
                        .map_err(|e| receive("ACK IN", e))?;
                    if code != 0x2001 {
                        return Err(Error::Ptp(code));
                    }
                    if photo.is_some_and(|dst| received != Some(dst.len())) {
                        return Err(Error::Malformed("Размер снимка не совпал с описанием Sony"));
                    }
                    return Ok(());
                }
                _ => return Err(BAD_PACKET),
            }
        }
    }
}

impl<B: Bulk> Transport for Ptp<B> {
    fn call(&mut self, op: u16, out: Option<&[u8]>, params: &[u32]) -> Result<&[u8]> {
        self.transaction(op, out, params, None)?;
        Ok(&self.packet)
    }

    fn preview(&mut self) -> Result<Option<&mut [u8]>> {
        let id = self.next_id();
        self.stream
            .bulk
            .send(&request(id))
            .map_err(|e| failure(0x1009, id, "LIVE OUT", e))?;
        // After OUT, drain this one bounded reply before CloseSession. If
        // cancelled, Camera discards the frame and starts no more requests.
        // Keep the normal I/O timeout for each read, but don't let a trickle
        // of partial packets keep shutdown alive. No clock reads during LIVE.
        let mut drain = None;
        let jpeg = self
            .preview
            .read(id, |bytes| {
                if self.stream.cancel.is_cancelled()
                    && drain.get_or_insert_with(std::time::Instant::now).elapsed()
                        >= std::time::Duration::from_millis(250)
                {
                    return Err(ErrorKind::ConnectionAborted.into());
                }
                self.stream.preview_chunk(id, bytes)
            })
            .map_err(|error| {
                if let Some(code) = error.get_ref().and_then(|e| e.downcast_ref::<PtpError>()) {
                    Error::Ptp(code.0)
                } else {
                    failure(0x1009, id, "LIVE IN", error)
                }
            })?;
        // A short positive read is not proof of recovery. Wait for both the
        // complete JPEG and its matching PTP response before acknowledging it.
        if jpeg.is_some() {
            self.stream.bulk.preview_ok(id);
        }
        Ok(jpeg)
    }

    fn read_photo(&mut self, target: &mut [u8]) -> Result<()> {
        self.transaction(0x1009, None, &[PHOTO], Some(target))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[derive(Default)]
    struct Wire {
        queue: VecDeque<Vec<u8>>,
        sent: Vec<Vec<u8>>,
    }

    impl Bulk for Wire {
        fn send(&mut self, data: &[u8]) -> io::Result<()> {
            self.sent.push(data.to_vec());
            Ok(())
        }
        fn receive(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            assert_eq!(dst.len(), TRANSFER);
            let block = self.queue.pop_front().unwrap();
            dst[..block.len()].copy_from_slice(&block);
            Ok(block.len())
        }
    }

    fn packet(id: u32, kind: u16, code: u16, data: &[u8]) -> Vec<u8> {
        let mut bytes = vec![0; HEADER];
        header(kind, code, id, data.len(), &mut bytes);
        bytes.extend(data);
        bytes
    }

    fn wire(blocks: impl IntoIterator<Item = Vec<u8>>) -> Ptp<Wire> {
        Ptp::new(
            Wire {
                queue: blocks.into_iter().collect(),
                sent: Vec::new(),
            },
            Cancel::default(),
        )
    }

    #[test]
    fn preview_switches_preserve_partial_and_coalesced_replies() {
        let jpeg = [255, 216, 255, 1, 2, 3, 255, 217];
        let body = [[16, 0, 0, 0, 8, 0, 0, 0].as_slice(), &jpeg, &jpeg, &[0; 16]].concat();
        let data = [
            packet(0, 3, 0x2001, &[]),
            packet(1, 2, 0x1009, &body),
            packet(1, 3, 0x2001, &[7; 4]),
            packet(2, 3, 0x2001, &[]),
            packet(3, 3, 0x200f, &[]),
            packet(4, 3, 0x2019, &[]),
            packet(5, 2, 0x1009, &[255, 216, 255, 0]),
            packet(5, 3, 0x2001, &[]),
            packet(6, 3, 0x2001, &[]),
        ]
        .concat();
        for split in 1..data.len() {
            let mut session = wire([data[..split].to_vec(), Vec::new(), data[split..].to_vec()]);
            session.call(0x1002, None, &[1]).unwrap();
            assert_eq!(session.preview().unwrap().unwrap(), jpeg);
            session
                .call(0x9205, Some(&100u32.to_le_bytes()), &[0xd21e])
                .unwrap();
            for _ in 0..3 {
                assert!(session.preview().unwrap().is_none());
            }
            assert!(session.call(0x1003, None, &[]).unwrap().is_empty());
            let sent = &session.stream.bulk.sent;
            assert_eq!(sent[0], [16, 0, 0, 0, 1, 0, 2, 16, 0, 0, 0, 0, 1, 0, 0, 0]);
            assert_eq!(sent[1], request(1));
            assert_eq!(
                sent[2],
                [16, 0, 0, 0, 1, 0, 5, 0x92, 2, 0, 0, 0, 0x1e, 0xd2, 0, 0]
            );
            assert_eq!(
                sent[3],
                [16, 0, 0, 0, 2, 0, 5, 0x92, 2, 0, 0, 0, 100, 0, 0, 0]
            );
        }
    }

    #[test]
    fn photo_error_is_checked_before_size_and_large_files_stream_directly() {
        let file = vec![71; (9 << 20) + 19];
        let raw = [
            packet(0, 2, 0x1009, &[3; 4]),
            packet(0, 3, 0x2019, &[]),
            packet(1, 2, 0x1009, &file),
            packet(1, 3, 0x2001, &[]),
            packet(2, 2, 0x1009, &[0; 7]),
            packet(2, 3, 0x2001, &[]),
        ]
        .concat();
        let mut session = wire(raw.chunks(TRANSFER).map(<[u8]>::to_vec));
        let mut dst = vec![0; file.len()];
        assert!(matches!(
            session.read_photo(&mut dst),
            Err(Error::Ptp(0x2019))
        ));
        session.read_photo(&mut dst).unwrap();
        assert_eq!(dst, file);
        assert!(session.read_photo(&mut dst).unwrap_err().is_terminal());
        assert_eq!(session.stream.bulk.sent.len(), 3);
        assert_eq!(&session.stream.bulk.sent[0][HEADER..], &PHOTO.to_le_bytes());
    }

    #[test]
    fn corrupted_headers_stall_and_stale_tid_are_terminal() {
        for data in [
            vec![0; 12],
            packet(1, 3, 0x2001, &[]),
            packet(0, 3, 0x2001, &[1]),
            packet(0, 2, 0x1001, &[]),
            packet(0, 2, 0x1009, &[]),
        ] {
            let mut session = wire([data]);
            assert!(
                session
                    .call(0x9205, Some(&[1]), &[0xd26a])
                    .unwrap_err()
                    .is_terminal()
            );
        }
        assert!(wire([vec![], vec![]]).preview().unwrap_err().is_terminal());
        let mut session = wire([packet(0, 3, 0x2002, &[])]);
        assert!(matches!(session.preview(), Err(Error::Ptp(0x2002))));
    }

    #[test]
    fn usb_timeouts_report_phase_and_never_repeat_a_write() {
        struct StopAt {
            step: usize,
            calls: usize,
        }
        impl StopAt {
            fn advance(&mut self) -> io::Result<()> {
                self.calls += 1;
                if self.calls == self.step {
                    Err(ErrorKind::TimedOut.into())
                } else {
                    Ok(())
                }
            }
        }
        impl Bulk for StopAt {
            fn send(&mut self, _: &[u8]) -> io::Result<()> {
                self.advance()
            }
            fn receive(&mut self, b: &mut [u8]) -> io::Result<usize> {
                self.advance()?;
                header(2, 0x1001, 0, 4, b);
                Ok(HEADER)
            }
        }
        let device = |step| Ptp::new(StopAt { step, calls: 0 }, Cancel::default());
        for (step, stage) in [(1, "OUT"), (2, "DATA OUT"), (3, "IN")] {
            let mut session = device(step);
            let error = session.call(0x9207, Some(&[1, 0]), &[0xd2c8]).unwrap_err();
            assert!(error.is_terminal() && error.to_string().contains(&format!("{stage} 9207 #0")));
            assert_eq!(session.stream.bulk.calls, step);
        }
        for (step, stage) in [(2, "IN"), (3, "DATA IN")] {
            let mut session = device(step);
            let error = session.call(0x1001, None, &[]).unwrap_err();
            assert!(error.to_string().contains(&format!("{stage} 1001 #0")));
            assert_eq!(session.stream.bulk.calls, step);
        }
        let mut session = device(2);
        let err = session.preview().unwrap_err();
        assert!(err.to_string().contains("LIVE IN 1009 #0"));
        assert_eq!(session.stream.bulk.calls, 2);
        assert!(
            failure(0x1002, 0, "IN", io::Error::from_raw_os_error(110))
                .to_string()
                .contains("USB 110")
        );
    }

    #[test]
    fn cancelling_an_inflight_preview_finishes_the_reply_before_close() {
        // A user disconnect can arrive at any point in a live frame. Closing
        // midway through it leaves Sony sending data on the next connection.
        struct Disconnect {
            token: Cancel,
            wire: Wire,
            at: usize,
        }
        impl Bulk for Disconnect {
            fn send(&mut self, data: &[u8]) -> io::Result<()> {
                self.wire.send(data)
            }
            fn receive(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                if self.wire.queue.len() == self.at {
                    self.token.cancel();
                }
                self.wire.receive(dst)
            }
        }
        for at in 2..=4 {
            let token = Cancel::default();
            let body = packet(1, 2, 0x1009, &[255, 216, 255, 1, 2, 3, 255, 217]);
            let bulk = Disconnect {
                token: token.clone(),
                wire: Wire {
                    queue: [
                        packet(0, 3, 0x2001, &[]),
                        body[..HEADER].to_vec(),
                        body[HEADER..].to_vec(),
                        packet(1, 3, 0x2001, &[]),
                        packet(2, 3, 0x2001, &[]),
                    ]
                    .into(),
                    sent: Vec::new(),
                },
                at,
            };
            let mut session = Ptp::new(bulk, token.clone());
            session.call(0x1002, None, &[1]).unwrap();
            assert!(session.preview().unwrap().is_some());
            assert!(token.is_cancelled());
            session.call(0x1003, None, &[]).unwrap();
            let wire = session.stream.bulk.wire;
            assert!(wire.queue.is_empty());
            assert_eq!(wire.sent.len(), 3);
            assert_eq!(wire.sent[1], request(1));
            assert_eq!(wire.sent[2], packet(2, 1, 0x1003, &[]));
        }
    }

    #[test]
    fn cancellation_stops_large_usb_transfer_at_next_boundary() {
        struct Interrupted(Cancel);
        impl Bulk for Interrupted {
            fn send(&mut self, data: &[u8]) -> io::Result<()> {
                assert_eq!(&data[HEADER..], &PHOTO.to_le_bytes());
                Ok(())
            }
            fn receive(&mut self, dst: &mut [u8]) -> io::Result<usize> {
                assert!(!self.0.is_cancelled(), "read after cancellation");
                header(2, 0x1009, 0, 2 * TRANSFER, dst);
                self.0.cancel();
                Ok(HEADER)
            }
        }
        let token = Cancel::default();
        let mut session = Ptp::new(Interrupted(token.clone()), token);
        assert!(matches!(
            session.read_photo(&mut vec![0; 2 * TRANSFER]),
            Err(Error::Cancelled)
        ));
    }
}
