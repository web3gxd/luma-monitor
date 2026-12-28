//! Sony live view, pinned to the paired camera. No redirects, proxies, DNS or unbounded queue.
use crate::{Cancel, Error, Result};
use luma_core::ptpip;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const LIVE: &str = "/liveviewstream";
const LIMIT: usize = 4 << 20;
const HEADER_LIMIT: usize = 16 << 10;

pub(crate) fn endpoint(ip: Ipv4Addr, url: &str) -> Option<&str> {
    let (host, suffix) = url.strip_prefix("http://")?.split_once(':')?;
    let path = suffix.strip_prefix("60152")?;
    let query = path.strip_prefix(LIVE)?;
    (url.len() <= 2048
        && host.parse::<Ipv4Addr>().ok()? == ip
        && (query.is_empty() || query.starts_with('?'))
        && query.bytes().all(|c| c.is_ascii_graphic() && c != b'#'))
    .then_some(path)
}

fn invalid() -> io::Error {
    io::Error::new(ErrorKind::InvalidData, "Некорректный поток Sony Live View")
}

fn line<'a>(
    input: &mut impl BufRead,
    scratch: &'a mut Vec<u8>,
    limit: usize,
) -> io::Result<&'a str> {
    scratch.clear();
    (&mut *input)
        .take(limit as u64)
        .read_until(b'\n', scratch)?;
    let data = scratch.strip_suffix(b"\r\n").ok_or_else(invalid)?;
    std::str::from_utf8(data).map_err(|_| invalid())
}

// Sony devices can send a close-delimited stream or HTTP/1.1 chunked transfer.
struct Body<R> {
    source: R,
    chunked: bool,
    remaining: u64,
    scratch: Vec<u8>,
}

impl<R: BufRead> Body<R> {
    fn open(mut source: R) -> io::Result<Self> {
        let mut scratch = Vec::new();
        let status = line(&mut source, &mut scratch, HEADER_LIMIT)?;
        let mut fields = status.split_ascii_whitespace();
        if !matches!(fields.next(), Some("HTTP/1.0" | "HTTP/1.1")) || fields.next() != Some("200") {
            return Err(invalid());
        }
        let mut limit = HEADER_LIMIT - scratch.len();
        let mut chunked = false;
        let mut length = None;
        loop {
            let item = line(&mut source, &mut scratch, limit)?;
            if item.is_empty() {
                break;
            }
            let (key, value) = item.split_once(':').ok_or_else(invalid)?;
            if key.eq_ignore_ascii_case("transfer-encoding") {
                if chunked || !value.trim().eq_ignore_ascii_case("chunked") {
                    return Err(invalid());
                }
                chunked = true;
            } else if key.eq_ignore_ascii_case("content-length") {
                if length.is_some() {
                    return Err(invalid());
                }
                length = Some(value.trim().parse::<u64>().map_err(|_| invalid())?);
            } else if key.eq_ignore_ascii_case("content-encoding")
                && !value.trim().eq_ignore_ascii_case("identity")
            {
                return Err(invalid());
            }
            limit -= scratch.len();
        }
        if chunked && length.is_some() {
            return Err(invalid());
        }
        let remaining = if chunked {
            0
        } else {
            length.unwrap_or(u64::MAX)
        };
        Ok(Self {
            source,
            chunked,
            remaining,
            scratch,
        })
    }
}

impl<R: BufRead> Read for Body<R> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.chunked && self.remaining == 0 {
            let size = line(&mut self.source, &mut self.scratch, 512)?;
            let n = size.split(';').next().unwrap_or_default();
            self.remaining = u64::from_str_radix(n, 16).map_err(|_| invalid())?;
            if self.remaining == 0 {
                self.chunked = false;
                return Ok(0);
            }
        }
        let max = self.remaining.min(data.len() as u64) as usize;
        if max == 0 {
            return Ok(0);
        }
        let n = self.source.read(&mut data[..max])?;
        self.remaining -= n as u64;
        if self.chunked && self.remaining == 0 {
            let mut end = [0; 2];
            self.source.read_exact(&mut end)?;
            if end != *b"\r\n" {
                return Err(invalid());
            }
        }
        Ok(n)
    }
}

fn discard(input: &mut impl Read, n: usize) -> io::Result<()> {
    let mut scratch = [0; 4096];
    let mut remaining = n;
    while remaining > 0 {
        let count = scratch.len().min(remaining);
        input.read_exact(&mut scratch[..count])?;
        remaining -= count;
    }
    Ok(())
}

fn read_frame(input: &mut impl Read, output: &mut Vec<u8>) -> io::Result<()> {
    let mut header = [0; 16];
    input.read_exact(&mut header)?;
    let [image, size, focus, focus_size] = std::array::from_fn(|i| {
        u32::from_le_bytes(header[i * 4..i * 4 + 4].try_into().unwrap()) as usize
    });
    if !(16..=LIMIT).contains(&image)
        || !(4..=LIMIT - image).contains(&size)
        || (focus_size > 0 && (!(16..=LIMIT).contains(&focus) || focus_size > LIMIT - focus))
    {
        return Err(invalid());
    }
    discard(input, image - 16)?;
    if output.len() < size {
        output
            .try_reserve(size - output.len())
            .map_err(io::Error::other)?;
    }
    output.resize(size, 0);
    input.read_exact(output)?;
    if focus_size > 0 {
        discard(input, (focus + focus_size).saturating_sub(image + size))?;
    }
    if !output.starts_with(&[0xff, 0xd8]) || !output.ends_with(&[0xff, 0xd9]) {
        return Err(invalid());
    }
    Ok(())
}

#[derive(Default)]
struct Mailbox {
    latest: Vec<u8>,
    at: Option<Instant>,
    spare: Vec<u8>,
    finished: bool,
}

pub(crate) enum Poll {
    Frame,
    Waiting,
    Finished,
}
pub(crate) struct Reader(Arc<Mutex<Mailbox>>);

impl Reader {
    pub fn start(
        ip: Ipv4Addr,
        path: Option<String>,
        cancel: Cancel,
        network: ptpip::Cancel,
        epoch: u64,
    ) -> Result<Self> {
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let stream = Stream {
            ip,
            epoch,
            cancel,
            network,
            mailbox: mailbox.clone(),
        };
        thread::Builder::new()
            .name("Sony Live View".into())
            .spawn(move || {
                let _ = stream.receive(path);
                stream.cancel.clear_http(epoch);
                stream.mailbox.lock().unwrap().finished = true;
            })?;
        Ok(Self(mailbox))
    }

    pub fn poll(&self, output: &mut Vec<u8>) -> Poll {
        let mut state = self.0.lock().unwrap();
        if state
            .at
            .is_some_and(|at| at.elapsed() >= crate::STALE_AFTER)
        {
            state.latest.clear();
            state.at = None;
        }
        if !state.latest.is_empty() {
            state.spare = std::mem::replace(output, std::mem::take(&mut state.latest));
            state.at = None;
            Poll::Frame
        } else if state.finished {
            Poll::Finished
        } else {
            Poll::Waiting
        }
    }
}

struct Stream {
    ip: Ipv4Addr,
    epoch: u64,
    cancel: Cancel,
    network: ptpip::Cancel,
    mailbox: Arc<Mutex<Mailbox>>,
}

// Winsock can leave recv pending after shutdown on a duplicated socket. Keep
// partial headers intact while checking the preview epoch during a stalled read.
struct Incoming<'a> {
    owner: &'a Stream,
    socket: TcpStream,
}

impl Read for Incoming<'_> {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        let started = Instant::now();
        while self.owner.active() {
            match self.socket.read(data) {
                Err(e)
                    if cfg!(windows)
                        && matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
                        && started.elapsed() < crate::STALE_AFTER =>
                {
                    continue;
                }
                response => return response,
            }
        }
        Err(ErrorKind::ConnectionAborted.into())
    }
}

impl Stream {
    fn active(&self) -> bool {
        self.cancel.preview_epoch() == self.epoch
            && !self.cancel.is_cancelled()
            && !self.cancel.hidden()
            && !self.network.is_closed()
    }

    fn get(&self, port: u16, path: &str) -> Result<Body<BufReader<Incoming<'_>>>> {
        if !self.active() {
            return Err(Error::Cancelled);
        }
        let mut stream =
            TcpStream::connect_timeout(&(self.ip, port).into(), Duration::from_millis(1500))?;
        self.cancel.register_http(self.epoch, &stream)?;
        stream.set_read_timeout(Some(if cfg!(windows) {
            Duration::from_millis(200)
        } else {
            crate::STALE_AFTER
        }))?;
        stream.set_write_timeout(Some(Duration::from_secs(4)))?;
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: {}:{port}\r\nConnection: close\r\nAccept-Encoding: identity\r\n\r\n",
            self.ip
        )?;
        Ok(Body::open(BufReader::new(Incoming {
            owner: self,
            socket: stream,
        }))?)
    }

    fn description(&self) -> Option<String> {
        let mut xml = String::new();
        self.get(64321, "/dd.xml")
            .ok()?
            .take(65536)
            .read_to_string(&mut xml)
            .ok()?;
        let (_, text) = xml.split_once("X_ScalarWebAPI_LiveView_URL>")?;
        let url = text
            .trim_start()
            .split(['<', ' ', '\r', '\n', '\t'])
            .next()?
            .replace("&amp;", "&");
        endpoint(self.ip, &url).map(str::to_owned)
    }

    fn receive(&self, path: Option<String>) -> Result<()> {
        let path = path.or_else(|| self.description());
        let mut body = self.get(60152, path.as_deref().unwrap_or(LIVE))?;
        let mut buffer = Vec::new();
        while self.active() {
            // Count time spent receiving a split JPEG as part of its age.
            let started = Instant::now();
            read_frame(&mut body, &mut buffer)?;
            let mut state = self.mailbox.lock().unwrap();
            std::mem::swap(&mut state.latest, &mut buffer);
            state.at = Some(started);
            if buffer.is_empty() {
                buffer = std::mem::take(&mut state.spare);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn no_stale_http_image_after_a_stalled_control() {
        let reader = Reader(Arc::new(Mutex::new(Mailbox {
            latest: vec![1, 2, 3],
            at: Some(Instant::now() - crate::STALE_AFTER),
            ..Mailbox::default()
        })));
        let mut frame = vec![9];
        assert!(matches!(reader.poll(&mut frame), Poll::Waiting));
        assert_eq!(frame, [9]);
    }

    #[test]
    fn only_paired_host_and_sony_endpoint_are_allowed() {
        let ip = Ipv4Addr::new(192, 168, 122, 1);
        assert_eq!(
            endpoint(ip, "http://192.168.122.1:60152/liveviewstream?%21"),
            Some("/liveviewstream?%21")
        );
        for url in [
            "https://192.168.122.1:60152/liveviewstream",
            "http://192.168.122.1:60153/liveviewstream",
            "http://192.168.122.2:60152/liveviewstream",
            "http://192.168.122.1:60152/liveviewstream/other",
            "http://192.168.122.1:60152/liveviewstream?\r\nInjected: true",
            "http://user@192.168.122.1:60152/liveviewstream",
            "http://192.168.122.1:60152/other",
        ] {
            assert!(endpoint(ip, url).is_none());
        }
    }

    fn header(values: [u32; 4]) -> Vec<u8> {
        values.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    #[test]
    fn focus_before_and_after_jpeg_across_http_chunks() {
        let jpeg = [255, 216, 255, 1, 255, 217];
        let mut frames = header([22, 6, 16, 6]);
        frames.extend([1; 6]);
        frames.extend(jpeg);
        frames.extend(header([16, 6, 22, 10]));
        frames.extend(jpeg);
        frames.extend([2; 10]);
        let mut wire = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
        for part in frames.chunks(7) {
            write!(wire, "{:x};extension\r\n", part.len()).unwrap();
            wire.extend(part);
            wire.extend(b"\r\n");
        }
        wire.extend(b"0\r\n\r\n");
        let mut stream = Body::open(Cursor::new(wire)).unwrap();
        let mut output = Vec::new();
        for _ in 0..2 {
            read_frame(&mut stream, &mut output).unwrap();
            assert_eq!(output, jpeg);
        }
        assert_eq!(stream.read(&mut [0]).unwrap(), 0);
    }

    #[test]
    fn reject_redirects_overflow_and_partial_frames() {
        for wire in [
            "HTTP/1.1 302 Found\r\nLocation: http://localhost\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 500\r\nTransfer-Encoding: chunked\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: -10\r\n\r\n",
            "HTTP/1.1 200 OK\r\n\r",
        ] {
            assert!(Body::open(wire.as_bytes()).is_err());
        }
        for packet in [
            [16, u32::MAX, 0, 0],
            [0, 6, 0, 0],
            [16, 6, u32::MAX, 1],
            [16, 6, 0, 0],
        ] {
            let frame = header(packet);
            assert!(read_frame(&mut frame.as_slice(), &mut Vec::new()).is_err());
        }
    }
}
