//! Sony PTP/IP. Discovery, HTTP live view and selection of the network stay in the host.
use std::io::{self, ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::Duration;

const LIMIT: usize = 4 << 20;
const PHOTO_LIMIT: usize = 64 << 20;
const TIMEOUT: Duration = Duration::from_secs(5);
const GRACE: Duration = Duration::from_secs(2);
const SLICE: Duration = Duration::from_millis(200);
const PONG: &[u8] = &[8, 0, 0, 0, 14, 0, 0, 0];

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Ptp(u16),
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "Некорректный ответ PTP/IP")
}

fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

fn header(reader: &mut impl Read) -> io::Result<(u32, usize)> {
    let mut h = [0; 8];
    reader.read_exact(&mut h)?;
    Ok((
        word(&h[4..]),
        word(&h).checked_sub(8).ok_or_else(invalid)? as usize,
    ))
}

fn packet(mut socket: impl Read, body: &mut [u8]) -> io::Result<(u32, usize)> {
    let (kind, n) = header(&mut socket)?;
    socket.read_exact(body.get_mut(..n).ok_or_else(invalid)?)?;
    Ok((kind, n))
}

fn start(tx: &mut Vec<u8>, kind: u32, length: usize) {
    tx.extend((8 + length as u32).to_le_bytes());
    tx.extend(kind.to_le_bytes());
}

struct Channels {
    command: TcpStream,
    events: TcpStream,
    closed: AtomicBool,
}

impl Channels {
    fn close(&self) {
        if !self.closed.swap(true, Ordering::AcqRel) {
            let _ = self.command.shutdown(Shutdown::Both);
            let _ = self.events.shutdown(Shutdown::Both);
        }
    }

    fn listen(&self) -> io::Result<()> {
        let mut buf = [0; 4088];
        let mut events = Replies {
            channels: self,
            events: true,
            grace: false,
        };
        loop {
            if packet(&mut events, &mut buf)?.0 == 13 {
                (&self.events).write_all(PONG)?;
            }
        }
    }
}

/// The UI can interrupt a blocked transfer without locking or retaining the session.
#[derive(Clone)]
pub struct Cancel(Weak<Channels>);

impl Cancel {
    pub fn close(&self) {
        if let Some(channels) = self.0.upgrade() {
            channels.close();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.0
            .upgrade()
            .is_none_or(|c| c.closed.load(Ordering::Acquire))
    }
}

// Keep read_exact's partial progress, even in a split packet header. Never retry a write.
struct Replies<'a> {
    channels: &'a Channels,
    events: bool,
    grace: bool,
}

impl Read for Replies<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let mut socket = if self.events {
            &self.channels.events
        } else {
            &self.channels.command
        };
        // On Winsock shutdown can leave recv pending until the peer sends data.
        // Limit that wait only on Windows. Android sleeps until data or shutdown.
        #[cfg(windows)]
        let (mut since, mut limit) = (None, TIMEOUT);
        while !self.channels.closed.load(Ordering::Acquire) {
            let err = match socket.read(dst) {
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => e,
                result => return result,
            };
            #[cfg(windows)]
            if self.events
                || since.get_or_insert_with(std::time::Instant::now).elapsed() < limit - SLICE
            {
                continue;
            }
            if !self.grace {
                return Err(err);
            }
            self.grace = false;
            #[cfg(windows)]
            {
                since = None;
                limit = GRACE;
            }
            #[cfg(not(windows))]
            {
                socket.set_read_timeout(Some(GRACE))?;
                let result = socket.read(dst);
                socket.set_read_timeout(Some(TIMEOUT))?;
                return result;
            }
        }
        Err(ErrorKind::ConnectionAborted.into())
    }
}

struct Handshake<'a> {
    socket: &'a TcpStream,
    cancelled: &'a dyn Fn() -> bool,
    deadline: std::time::Instant,
}

impl Read for Handshake<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        while !(self.cancelled)() {
            if std::time::Instant::now() >= self.deadline {
                return Err(ErrorKind::TimedOut.into());
            }
            match self.socket.read(dst) {
                Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    continue;
                }
                result => return result,
            }
        }
        Err(ErrorKind::ConnectionAborted.into())
    }
}

pub struct Session {
    channels: Arc<Channels>,
    sequence: u32,
    tx: Vec<u8>,
    data: Vec<u8>,
}

impl Session {
    /// GUID is already in Sony wire order. The first reply can wait for manual pairing.
    pub fn connect(addr: SocketAddr, guid: [u8; 16]) -> io::Result<Self> {
        Self::connect_inner(addr, guid, None)
    }

    /// Interrupt a pairing wait without retrying InitCommand or losing a partial ACK.
    pub fn connect_cancellable(
        addr: SocketAddr,
        guid: [u8; 16],
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Self> {
        Self::connect_inner(addr, guid, Some(&cancelled))
    }

    fn connect_inner(
        addr: SocketAddr,
        guid: [u8; 16],
        cancelled: Option<&dyn Fn() -> bool>,
    ) -> io::Result<Self> {
        let check = || {
            if cancelled.is_some_and(|stop| stop()) {
                Err(io::Error::from(ErrorKind::ConnectionAborted))
            } else {
                Ok(())
            }
        };
        let open = |timeout| {
            check()?;
            let socket = TcpStream::connect_timeout(&addr, Duration::from_millis(3500))?;
            check()?;
            socket.set_nodelay(true)?;
            socket.set_write_timeout(Some(TIMEOUT))?;
            socket.set_read_timeout(Some(if cancelled.is_some() { SLICE } else { timeout }))?;
            Ok::<_, io::Error>(socket)
        };
        let ack = |socket: &TcpStream, body: &mut [u8], timeout: Duration| {
            let Some(cancelled) = cancelled else {
                return packet(socket, body);
            };
            let deadline = std::time::Instant::now() + timeout;
            packet(
                Handshake {
                    socket,
                    cancelled,
                    deadline,
                },
                body,
            )
        };
        let pairing = Duration::from_secs(60);
        let mut command = open(pairing)?;
        let mut tx = Vec::with_capacity(96);
        let name = "LUMA Monitor\0";
        start(&mut tx, 1, 20 + 2 * name.len());
        tx.extend(guid);
        tx.extend(name.encode_utf16().flat_map(u16::to_le_bytes));
        tx.extend(0x10000u32.to_le_bytes());
        command.write_all(&tx)?;
        let mut buf = [0; 4088];
        let (kind, n) = ack(&command, &mut buf, pairing)?;
        if kind != 2 || n < 4 {
            return Err(io::Error::new(
                ErrorKind::ConnectionRefused,
                "Sony отклонила подключение. Проверь Pairing",
            ));
        }
        command.set_read_timeout(Some(TIMEOUT))?;
        let mut events = open(TIMEOUT)?;
        tx.clear();
        start(&mut tx, 3, 4);
        tx.extend_from_slice(&buf[..4]);
        events.write_all(&tx)?;
        if ack(&events, &mut buf, TIMEOUT)?.0 != 4 {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "Нет канала событий Sony",
            ));
        }
        #[cfg(windows)]
        {
            command.set_read_timeout(Some(SLICE))?;
            events.set_read_timeout(Some(SLICE))?;
        }
        #[cfg(not(windows))]
        events.set_read_timeout(None)?;
        let channels = Arc::new(Channels {
            command,
            events,
            closed: AtomicBool::new(false),
        });
        let reader = channels.clone();
        // The last UI reference may be dropped on the caller's thread. Shutdown
        // wakes the reader, which owns both sockets until it exits. No blocking join.
        thread::Builder::new()
            .name("Sony events".into())
            .spawn(move || {
                let _ = reader.listen();
                reader.close();
            })?;
        Ok(Self {
            channels,
            sequence: 0,
            tx,
            data: Vec::new(),
        })
    }

    pub fn cancel_handle(&self) -> io::Result<Cancel> {
        Ok(Cancel(Arc::downgrade(&self.channels)))
    }

    pub fn exchange(
        &mut self,
        op: u16,
        out: Option<&[u8]>,
        params: &[u32],
        allow_grace: bool,
    ) -> Result<&[u8], Error> {
        let n = self.transact(op, out, params, None, allow_grace)?;
        Ok(&self.data[..n])
    }

    /// Borrow the JPEG until the next request. WIC accepts a mutable input
    /// region even for a decoder that only reads it. No trailing focus data
    /// or bytes from an earlier, longer response are part of this borrow.
    pub fn preview(&mut self, allow_grace: bool) -> Result<Option<&mut [u8]>, Error> {
        let n = self.transact(0x1009, None, &[0xffffc002], None, allow_grace)?;
        Ok(crate::frame::jpeg_range(&self.data[..n]).map(|range| &mut self.data[range]))
    }

    /// The caller owns the destination and must discard it if the final response fails.
    pub fn read_photo(&mut self, destination: &mut [u8]) -> Result<(), Error> {
        if !(1..=PHOTO_LIMIT).contains(&destination.len()) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "Размер фото PTP/IP").into());
        }
        self.transact(0x1009, None, &[0xffffc001], Some(destination), false)?;
        Ok(())
    }

    fn transact(
        &mut self,
        op: u16,
        out: Option<&[u8]>,
        params: &[u32],
        photo: Option<&mut [u8]>,
        allow_grace: bool,
    ) -> Result<usize, Error> {
        if params.len() > 5 || out.is_some_and(|s| s.len() > LIMIT) {
            return Err(io::Error::new(ErrorKind::InvalidInput, "Параметры PTP/IP").into());
        }
        if self.channels.closed.load(Ordering::Acquire) {
            return Err(
                io::Error::new(ErrorKind::NotConnected, "Соединение с Sony закрыто").into(),
            );
        }
        if op == 0x1002 || op == 0x9210 {
            self.sequence = 0;
        }
        let tid = self.sequence;
        self.sequence = tid.wrapping_add(1);
        let grace = allow_grace
            && photo.is_none()
            && out.is_none()
            && (op == 0x9209 || (op == 0x1009 && params == [0xffffc002]));
        let result = self
            .send(op, out, params, tid)
            .map_err(Error::Io)
            .and_then(|()| self.receive(tid, photo, grace));
        if matches!(result, Err(Error::Io(_))) {
            self.channels.close();
        }
        result
    }

    fn send(&mut self, op: u16, out: Option<&[u8]>, params: &[u32], tid: u32) -> io::Result<()> {
        let tx = &mut self.tx;
        tx.clear();
        start(tx, 6, 10 + params.len() * 4);
        tx.extend(if out.is_some() { 2u32 } else { 1u32 }.to_le_bytes());
        tx.extend(op.to_le_bytes());
        tx.extend(tid.to_le_bytes());
        for param in params {
            tx.extend(param.to_le_bytes());
        }
        let mut socket = &self.channels.command;
        if let Some(payload) = out {
            start(tx, 9, 12);
            tx.extend(tid.to_le_bytes());
            tx.extend((payload.len() as u64).to_le_bytes());
            start(tx, 12, 4 + payload.len());
            tx.extend(tid.to_le_bytes());
            if payload.len() > tx.capacity() - tx.len() {
                socket.write_all(tx)?;
                return socket.write_all(payload);
            }
            tx.extend_from_slice(payload);
        }
        socket.write_all(tx)
    }

    fn receive(
        &mut self,
        tid: u32,
        mut photo: Option<&mut [u8]>,
        grace: bool,
    ) -> Result<usize, Error> {
        let limit = photo.as_ref().map_or(LIMIT, |p| p.len());
        let mut replies = Replies {
            channels: &self.channels,
            events: false,
            grace,
        };
        let mut buf = [0; 4096];
        let mut used = 0;
        let mut total = None;
        let mut ended = false;
        for _ in 0..if photo.is_none() { 4096 } else { 65536 } {
            let (kind, n) = header(&mut replies)?;
            if matches!(kind, 8 | 13 | 14) {
                replies.read_exact(buf.get_mut(..n).ok_or_else(invalid)?)?;
                if kind == 13 {
                    (&self.channels.command).write_all(PONG)?;
                }
                continue;
            }
            let prefix = match kind {
                7 if (6..=26).contains(&n) => n,
                9 if n == 12 && total.is_none() => 12,
                10 | 12 if n >= 4 && total.is_some() && !ended => 4,
                _ => return Err(invalid().into()),
            };
            replies.read_exact(&mut buf[..prefix])?;
            if word(&buf[if kind == 7 { 2 } else { 0 }..]) != tid {
                return Err(invalid().into());
            }
            if kind == 7 {
                let code = u16::from_le_bytes([buf[0], buf[1]]);
                if code != 0x2001 {
                    return Err(Error::Ptp(code));
                }
                if total.is_some_and(|t| !ended || (t != u64::MAX && t != used as u64))
                    || (photo.is_some() && used != limit)
                {
                    return Err(invalid().into());
                }
                return Ok(used);
            }
            if kind == 9 {
                let t = u64::from_le_bytes(buf[4..12].try_into().unwrap());
                // An empty or short transaction may end with DeviceBusy. Require
                // the exact image size only when the camera confirms success.
                if t != u64::MAX && t > limit as u64 {
                    return Err(invalid().into());
                }
                total = Some(t);
                continue;
            }
            let count = n - 4;
            if count > limit - used || total.is_some_and(|t| (used + count) as u64 > t) {
                return Err(invalid().into());
            }
            let end = used + count;
            if let Some(target) = photo.as_deref_mut() {
                // Both the announced object and every fragment must fit the
                // exact destination. It belongs exclusively to this transaction.
                replies.read_exact(&mut target[used..end])?;
            } else {
                let need = total
                    .filter(|&t| t != u64::MAX)
                    .map_or(end, |t| t as usize)
                    .next_power_of_two();
                if need > self.data.len() {
                    self.data
                        .try_reserve_exact(need - self.data.len())
                        .map_err(io::Error::other)?;
                    self.data.resize(need, 0);
                }
                replies.read_exact(&mut self.data[used..end])?;
            }
            used = end;
            ended = kind == 12;
        }
        Err(invalid().into())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.channels.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Instant;

    fn send(mut s: &TcpStream, ty: u32, body: &[u8]) {
        let mut msg = Vec::new();
        start(&mut msg, ty, body.len());
        msg.extend_from_slice(body);
        s.write_all(&msg).unwrap();
    }

    fn expect(s: &TcpStream, ty: u32, body: &[u8]) {
        let mut b = [0; 128];
        assert_eq!(packet(s, &mut b).unwrap(), (ty, body.len()));
        assert_eq!(&b[..body.len()], body);
    }

    fn pair() -> (Session, TcpStream, TcpStream) {
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = server.local_addr().unwrap();
        let guid = *b"0123456789abcdef";
        let camera = thread::spawn(move || {
            let accept = || {
                let s = server.accept().unwrap().0;
                s.set_nodelay(true).unwrap();
                s.set_read_timeout(Some(TIMEOUT)).unwrap();
                s.set_write_timeout(Some(TIMEOUT)).unwrap();
                s
            };
            let c = accept();
            let mut hello = guid.to_vec();
            hello.extend(b"LUMA Monitor\0".iter().flat_map(|b| [*b, 0]));
            hello.extend([0, 0, 1, 0]);
            expect(&c, 1, &hello);
            send(&c, 2, &[65, 77, 99, 123, 0, 0]);
            let e = accept();
            expect(&e, 3, &[65, 77, 99, 123]);
            send(&e, 4, &[]);
            (c, e)
        });
        let session = Session::connect(addr, guid).unwrap();
        let (c, e) = camera.join().unwrap();
        (session, c, e)
    }

    #[test]
    fn pairing_heartbeat_fragmentation_and_busy() {
        let (mut session, c, e) = pair();
        send(&e, 13, &[]);
        expect(&e, 14, &[]);
        send(&c, 9, &[0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255]);
        send(&c, 10, &[0, 0, 0, 0, 7]);
        send(&c, 13, &[]);
        send(&c, 8, &[1, 2, 3]);
        send(&c, 12, &[0, 0, 0, 0, 8]);
        send(&c, 7, &[1, 32, 0, 0, 0, 0]);
        assert_eq!(session.exchange(0x9209, None, &[], true).unwrap(), &[7, 8]);
        expect(&c, 6, &[1, 0, 0, 0, 9, 0x92, 0, 0, 0, 0]);
        expect(&c, 14, &[]);
        send(&c, 7, &[25, 32, 1, 0, 0, 0]);
        assert!(matches!(
            session.exchange(0x9205, Some(&[1, 0]), &[0xd26a], false),
            Err(Error::Ptp(0x2019))
        ));
        expect(&c, 6, &[2, 0, 0, 0, 5, 0x92, 1, 0, 0, 0, 0x6a, 0xd2, 0, 0]);
        expect(&c, 9, &[1, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
        expect(&c, 12, &[1, 0, 0, 0, 1, 0]);
        for op in [0x1002u16, 0x9210] {
            send(&c, 7, &[1, 32, 0, 0, 0, 0]);
            assert!(session.exchange(op, None, &[], false).unwrap().is_empty());
            let [lo, hi] = op.to_le_bytes();
            expect(&c, 6, &[1, 0, 0, 0, lo, hi, 0, 0, 0, 0]);
        }
    }

    #[test]
    fn grace_keeps_partial_header_without_replaying_request() {
        let (mut session, mut c, _e) = pair();
        let camera = thread::spawn(move || {
            expect(&c, 6, &[1, 0, 0, 0, 9, 0x92, 0, 0, 0, 0]);
            c.write_all(&[14, 0, 0]).unwrap();
            thread::sleep(Duration::from_millis(5400));
            c.write_all(&[0, 7, 0, 0, 0, 1, 32, 0, 0, 0, 0]).unwrap();
            expect(&c, 6, &[1, 0, 0, 0, 3, 0x10, 1, 0, 0, 0]);
            send(&c, 7, &[1, 32, 1, 0, 0, 0]);
        });
        session.exchange(0x9209, None, &[], true).unwrap();
        #[cfg(not(windows))]
        assert_eq!(
            session.channels.command.read_timeout().unwrap(),
            Some(TIMEOUT)
        );
        session.exchange(0x1003, None, &[], false).unwrap();
        camera.join().unwrap();
    }

    #[test]
    fn cancel_interrupts_blocked_read_and_event_loss_closes_command() {
        for lose_events in [false, true] {
            let (mut session, c, e) = pair();
            let cancel = session.cancel_handle().unwrap();
            let worker = thread::spawn(move || session.exchange(0x9209, None, &[], true).is_err());
            expect(&c, 6, &[1, 0, 0, 0, 9, 0x92, 0, 0, 0, 0]);
            let start = Instant::now();
            if lose_events {
                drop(e);
            } else {
                cancel.close();
            }
            assert!(worker.join().unwrap());
            while cancel.0.strong_count() != 0 && start.elapsed() < Duration::from_secs(2) {
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(
                cancel.0.strong_count(),
                0,
                "event reader still owns sockets"
            );
            assert!(start.elapsed() < Duration::from_secs(2));
            assert!(cancel.is_closed());
            cancel.close();
        }
    }

    #[test]
    fn no_grace_or_duplicate_for_control() {
        let (mut session, mut c, _e) = pair();
        let cancel = session.cancel_handle().unwrap();
        let camera = thread::spawn(move || {
            expect(&c, 6, &[2, 0, 0, 0, 7, 0x92, 0, 0, 0, 0, 0xc8, 0xd2, 0, 0]);
            expect(&c, 9, &[0, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0]);
            expect(&c, 12, &[0, 0, 0, 0, 2, 0]);
            c.set_read_timeout(Some(Duration::from_millis(6500)))
                .unwrap();
            assert_eq!(c.read(&mut [0]).unwrap(), 0);
        });
        assert!(matches!(
            session.exchange(0x9207, Some(&[2, 0]), &[0xd2c8], true),
            Err(Error::Io(_))
        ));
        assert!(cancel.is_closed());
        camera.join().unwrap();
    }

    #[test]
    fn malformed_transaction_is_terminal() {
        for (ty, payload) in [
            (7, &[1, 32, 1, 0, 0, 0][..]),
            (9, &[0, 0, 0, 0, 1, 0, 64, 0, 0, 0, 0, 0]),
            (12, &[0, 0, 0, 0, 1]),
            (7, &[1]),
        ] {
            let (mut session, c, _e) = pair();
            let cancel = session.cancel_handle().unwrap();
            send(&c, ty, payload);
            assert!(matches!(
                session.exchange(0x9209, None, &[], true),
                Err(Error::Io(_))
            ));
            assert!(cancel.is_closed());
        }
    }

    #[test]
    fn decoder_borrows_only_the_current_jpeg() {
        let (mut session, c, _e) = pair();
        let image = [0xff, 0xd8, 0xff, 0xe0, 0xff, 0xd9];
        let wrapper = [8, 0, 0, 0, image.len() as u8, 0, 0, 0];
        let packet = [&wrapper[..], &image, &image].concat();
        for (i, data) in [packet.as_slice(), &image[..3], &image]
            .into_iter()
            .enumerate()
        {
            let tid = (i as u32).to_le_bytes();
            send(
                &c,
                9,
                &[&tid[..], &(data.len() as u64).to_le_bytes()].concat(),
            );
            send(&c, 12, &[&tid[..], data].concat());
            send(&c, 7, &[&[1, 32][..], &tid].concat());
            let frame = session.preview(true).unwrap();
            let expected = if i == 1 { None } else { Some(&image[..]) };
            assert_eq!(frame.as_deref(), expected);
            if let Some(frame) = frame {
                let ptr = frame.as_ptr();
                assert_eq!(ptr, session.data[if i == 0 { 8 } else { 0 }..].as_ptr());
            }
            expect(
                &c,
                6,
                &[1, 0, 0, 0, 9, 16, i as u8, 0, 0, 0, 2, 192, 255, 255],
            );
        }
    }

    #[test]
    fn reuse_preview_and_stream_large_photo() {
        let (mut session, c, _e) = pair();
        const PHOTO: usize = LIMIT + 77;
        const N: u32 = 128;
        let camera = thread::spawn(move || {
            let mut payload = vec![37; 4 + 96 * 1024];
            for id in 0..=N {
                let mut req = [0; 14];
                assert_eq!(packet(&c, &mut req).unwrap(), (6, 14));
                assert_eq!(word(&req[6..]), id);
                if id == N {
                    payload.resize(4 + PHOTO, 37);
                }
                payload[..4].copy_from_slice(&id.to_le_bytes());
                let mut begin = [0; 12];
                begin[..4].copy_from_slice(&id.to_le_bytes());
                begin[4..].copy_from_slice(&((payload.len() - 4) as u64).to_le_bytes());
                send(&c, 9, &begin);
                send(&c, 12, &payload);
                send(&c, 7, &[1, 32, id as u8, 0, 0, 0]);
            }
        });
        let start = Instant::now();
        let mut base = std::ptr::null();
        for id in 0..N {
            let image = session.exchange(0x1009, None, &[0xffffc002], true).unwrap();
            if id == 0 {
                base = image.as_ptr();
            }
            assert_eq!(image.as_ptr(), base);
            assert_eq!((image.len(), image.last()), (96 * 1024, Some(&37)));
        }
        eprintln!(
            "{N} x 96 KiB loopback: {:?}, one backing buffer",
            start.elapsed()
        );
        let capacity = session.data.capacity();
        let mut target = vec![0; PHOTO + 2];
        session.read_photo(&mut target[1..=PHOTO]).unwrap();
        assert_eq!((target[0], target[PHOTO + 1]), (0, 0));
        assert!(target[1..=PHOTO].iter().all(|&b| b == 37));
        assert_eq!(session.data.capacity(), capacity);
        camera.join().unwrap();
    }

    #[test]
    fn short_or_oversized_photo_closes_the_session() {
        for case in 0..3 {
            let (mut session, c, _e) = pair();
            let cancel = session.cancel_handle().unwrap();
            let mut begin = [0; 12];
            begin[4..].copy_from_slice(&[4u64, u64::MAX, 3][case].to_le_bytes());
            send(&c, 9, &begin);
            let payload = [0, 0, 0, 0, 1, 2, 3, 4, 5];
            send(&c, 12, &payload[..[7, 9, 7][case]]);
            send(&c, 7, &[1, 32, 0, 0, 0, 0]);
            let mut target = [87; 6];
            let result = session.read_photo(&mut target[1..5]);
            assert!(matches!(result, Err(Error::Io(_))));
            assert_eq!((target[0], target[5]), (87, 87));
            assert!(cancel.is_closed());
        }
    }

    #[test]
    fn photo_error_discards_bytes_but_leaves_the_next_command_usable() {
        let (mut session, c, _e) = pair();
        let cancel = session.cancel_handle().unwrap();
        send(&c, 9, &[0, 0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255]);
        send(&c, 10, &[0, 0, 0, 0, 45, 50]);
        send(&c, 12, &[0, 0, 0, 0, 12, 21]);
        send(&c, 7, &[25, 32, 0, 0, 0, 0]);
        let mut target = [0; 4];
        let result = session.read_photo(&mut target);
        assert!(matches!(result, Err(Error::Ptp(0x2019))));
        assert_eq!(target, [45, 50, 12, 21]); // The caller must not publish the data after Busy.
        assert!(!cancel.is_closed());
        send(&c, 7, &[1, 32, 1, 0, 0, 0]);
        assert_eq!(session.exchange(0x9209, None, &[], true).unwrap(), &[]);
    }

    #[test]
    fn busy_after_empty_photo_keeps_session_alive() {
        let (mut session, c, _e) = pair();
        send(&c, 9, &[0; 12]);
        send(&c, 12, &[0; 4]);
        send(&c, 7, &[25, 32, 0, 0, 0, 0]);
        let mut target = [90; 4];
        let result = session.read_photo(&mut target);
        assert_eq!(target, [90; 4]);
        assert!(matches!(result, Err(Error::Ptp(0x2019))));
        send(&c, 7, &[1, 32, 1, 0, 0, 0]);
        assert_eq!(session.exchange(0x9209, None, &[], true).unwrap(), &[]);
    }
}
