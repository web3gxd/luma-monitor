use crate::{Cancel, Error, Link, PreviewKind, Result, Transport, http};
use luma_core::ptpip;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

const SERVICE: &str = "urn:schemas-sony-com:service:DigitalImaging:1";
const NOT_FOUND: Error =
    Error::Rejected("Sony не найдена. Укажи IP вручную, обычно 192.168.122.1 для Wi-Fi Direct");

pub(crate) fn private_ip(text: &str) -> Result<Ipv4Addr> {
    text.parse::<Ipv4Addr>()
        .ok()
        .filter(Ipv4Addr::is_private)
        .ok_or(Error::Rejected(
            "Нужен локальный IPv4 камеры, например 192.168.122.1",
        ))
}

fn advertised(bytes: &[u8], sender: SocketAddr) -> Option<Ipv4Addr> {
    let SocketAddr::V4(sender) = sender else {
        return None;
    };
    let msg = std::str::from_utf8(bytes).ok()?;
    if sender.ip().is_private() && msg.starts_with("HTTP/1.1 200") && msg.contains(SERVICE) {
        Some(*sender.ip())
    } else {
        None
    }
}

fn discover(cancel: &Cancel) -> Result<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    let request = format!(
        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {SERVICE}\r\n\r\n"
    );
    socket.send_to(
        request.as_bytes(),
        (Ipv4Addr::new(239, 255, 255, 250), 1900),
    )?;
    socket.set_read_timeout(Some(Duration::from_millis(180)))?;
    let mut buffer = [0; 4096];
    let deadline = Instant::now() + Duration::from_millis(1800);
    while Instant::now() < deadline {
        cancel.check()?;
        match socket.recv_from(&mut buffer) {
            Ok((n, sender)) => {
                if let Some(ip) = advertised(&buffer[..n], sender) {
                    return Ok(ip);
                }
            }
            Err(e) if matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => (),
            Err(e) => return Err(e.into()),
        }
    }
    Err(NOT_FOUND)
}

pub(crate) struct Wifi {
    ip: Ipv4Addr,
    session: ptpip::Session,
    network: ptpip::Cancel,
    cancel: Cancel,
    path: Option<String>,
    epoch: u64,
    mode: PreviewKind,
    reader: Option<http::Reader>,
    retry: HttpRetry,
    frame: Vec<u8>,
}

// Only a delivered HTTP frame arms recovery. A camera with no HTTP support
// must never be reprobed just because PTP is temporarily busy.
#[derive(Default)]
struct HttpRetry {
    seconds: u8,
    at: Option<Instant>,
}

impl HttpRetry {
    fn lost(&mut self, now: Instant) {
        if self.seconds != 0 {
            self.at = Some(now + Duration::from_secs(self.seconds.into()));
            self.seconds = (self.seconds * 2).min(32);
        }
    }

    fn due(&mut self, now: Instant) -> bool {
        // Once PTP has delivered a frame, tolerate a full stale interval
        // without another one before considering HTTP again.
        now >= *self.at.get_or_insert_with(|| now + crate::STALE_AFTER)
    }
}

impl Wifi {
    pub fn open(text: &str, guid: [u8; 16], cancel: Cancel) -> Result<Self> {
        let ip = if text.is_empty() {
            discover(&cancel)?
        } else {
            private_ip(text)?
        };
        Self::connect(ip, 15740, guid, cancel)
    }

    pub(crate) fn connect(ip: Ipv4Addr, port: u16, guid: [u8; 16], cancel: Cancel) -> Result<Self> {
        let session =
            ptpip::Session::connect_cancellable((ip, port).into(), guid, || cancel.is_cancelled())
                .map_err(|e| {
                    if cancel.is_cancelled() {
                        Error::Cancelled
                    } else {
                        e.into()
                    }
                })?;
        let network = session.cancel_handle()?;
        cancel.register_ptp(network.clone())?;
        let epoch = cancel.preview_epoch();
        Ok(Self {
            ip,
            session,
            network,
            cancel,
            epoch,
            mode: PreviewKind::Pending,
            path: None,
            reader: None,
            retry: HttpRetry::default(),
            frame: Vec::new(),
        })
    }
}

impl Transport for Wifi {
    fn link(&self) -> Link {
        Link::Wifi(self.ip)
    }

    fn call(&mut self, op: u16, out: Option<&[u8]>, params: &[u32]) -> Result<&[u8]> {
        // luma-core restricts grace to one socket read, never to an operation replay.
        let grace = op == 0x9209 && self.mode != PreviewKind::Pending;
        Ok(self.session.exchange(op, out, params, grace)?)
    }

    fn read_photo(&mut self, target: &mut [u8]) -> Result<()> {
        Ok(self.session.read_photo(target)?)
    }

    fn live_view_url(&mut self, url: &str) {
        if let Some(path) = http::endpoint(self.ip, url)
            && self.path.as_deref() != Some(path)
        {
            self.path = Some(path.to_owned());
        }
    }

    fn preview_kind(&self) -> PreviewKind {
        self.mode
    }

    fn pause_preview(&mut self) {
        self.reader = None;
        self.retry = HttpRetry::default();
        self.frame = Vec::new();
        self.mode = PreviewKind::Pending;
        self.epoch = self.cancel.preview_epoch();
    }

    fn preview(&mut self) -> Result<Option<&mut [u8]>> {
        if self.network.is_closed() {
            self.cancel.check()?;
            return Err(
                std::io::Error::new(ErrorKind::NotConnected, "Соединение с Sony прервано").into(),
            );
        }
        if self.epoch != self.cancel.preview_epoch() {
            self.pause_preview();
        }
        if let Some(reader) = self.reader.as_mut() {
            match reader.poll(&mut self.frame) {
                http::Poll::Frame => {
                    self.retry.seconds = 1;
                    return Ok(Some(&mut self.frame));
                }
                http::Poll::Waiting => return Ok(None),
                http::Poll::Finished => {
                    self.reader = None;
                    self.frame = Vec::new();
                    self.mode = PreviewKind::Ptp;
                    self.retry.lost(Instant::now());
                }
            }
        }
        let ptp = self.mode == PreviewKind::Ptp;
        if ptp || self.path.is_none() {
            match self.session.preview(ptp) {
                Ok(Some(frame)) => {
                    self.mode = PreviewKind::Ptp;
                    self.retry.at = None;
                    return Ok(Some(frame));
                }
                Ok(None) | Err(ptpip::Error::Ptp(0x2005 | 0x2009 | 0x200f | 0x2019))
                    if ptp && self.retry.seconds != 0 =>
                {
                    if !self.retry.due(Instant::now()) {
                        return Ok(None);
                    }
                }
                Ok(None) if ptp => return Ok(None),
                Err(e) if ptp || matches!(e, ptpip::Error::Io(_)) => return Err(e.into()),
                _ => (), // No object on the first attempt. Try Sony's HTTP endpoint.
            }
        }
        if self.epoch == self.cancel.preview_epoch() && !self.cancel.hidden() {
            self.reader = Some(http::Reader::start(
                self.ip,
                self.path.clone(),
                self.cancel.clone(),
                self.network.clone(),
                self.epoch,
            )?);
            self.mode = PreviewKind::Http;
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;

    const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
    const WAIT: Duration = Duration::from_secs(3);

    #[test]
    fn http_retry_requires_a_proven_stream_and_backs_off_until_a_frame() {
        let mut retry = HttpRetry::default();
        let start = Instant::now();
        retry.lost(start);
        assert!(retry.at.is_none());
        retry.seconds = 1;
        for seconds in [1, 2, 4, 8, 16, 32, 32] {
            retry.lost(start);
            let due = start + Duration::from_secs(seconds);
            assert!(!retry.due(due - Duration::from_millis(1)));
            assert!(retry.due(due));
        }
        retry.at = None;
        assert!(!retry.due(start));
        assert!(retry.due(start + crate::STALE_AFTER));
    }

    #[test]
    fn discovery_rejects_non_local_or_wrong_service() {
        for ip in ["192.168.122.1", "10.0.0.2", "172.16.0.1", "172.31.0.1"] {
            assert_eq!(private_ip(ip).unwrap().to_string(), ip);
        }
        for ip in [
            "127.0.0.1",
            "172.32.0.1",
            "10.0.0.256",
            "192.168.1.01",
            "10.0.2.1:80",
            "::1",
            "8.8.8.8",
            "localhost",
        ] {
            assert!(private_ip(ip).is_err());
        }
        let response = format!("HTTP/1.1 200 OK\r\nST: {SERVICE}\r\n\r\n");
        let sender = Ipv4Addr::new(192, 168, 122, 1);
        assert_eq!(
            advertised(response.as_bytes(), (sender, 1900).into()),
            Some(sender)
        );
        assert!(advertised(response.as_bytes(), (LOCAL, 1900).into()).is_none());
        assert!(advertised(b"HTTP/1.1 200 OK\r\n", (sender, 1900).into()).is_none());
    }

    fn accept(listener: &TcpListener) -> TcpStream {
        listener.set_nonblocking(true).unwrap();
        let start = Instant::now();
        loop {
            match listener.accept() {
                Ok((s, _)) => {
                    s.set_nonblocking(false).unwrap();
                    s.set_read_timeout(Some(WAIT)).unwrap();
                    s.set_write_timeout(Some(WAIT)).unwrap();
                    s.set_nodelay(true).unwrap();
                    return s;
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock && start.elapsed() < WAIT => {
                    thread::sleep(Duration::from_millis(5));
                }
                Err(e) => panic!("missing test connection: {e}"),
            }
        }
    }

    fn packet(socket: &mut TcpStream, kind: u32) -> Vec<u8> {
        let mut h = [0; 8];
        socket.read_exact(&mut h).unwrap();
        assert_eq!(&h[4..], &kind.to_le_bytes());
        let n = u32::from_le_bytes(h[..4].try_into().unwrap());
        assert!((8..512).contains(&n));
        let mut b = vec![0; n as usize - 8];
        socket.read_exact(&mut b).unwrap();
        b
    }

    fn send(socket: &mut TcpStream, kind: u32, body: &[u8]) {
        socket
            .write_all(&(8 + body.len() as u32).to_le_bytes())
            .unwrap();
        socket.write_all(&kind.to_le_bytes()).unwrap();
        socket.write_all(body).unwrap();
    }

    fn pair(ptp: &TcpListener) -> (TcpStream, TcpStream) {
        let mut command = accept(ptp);
        assert_eq!(&packet(&mut command, 1)[..16], &[77; 16]);
        send(&mut command, 2, &5u32.to_le_bytes());
        let mut events = accept(ptp);
        assert_eq!(packet(&mut events, 3), 5u32.to_le_bytes());
        send(&mut events, 4, &[]);
        send(&mut events, 13, &[]);
        assert!(packet(&mut events, 14).is_empty());
        (command, events)
    }

    fn reply(command: &mut TcpStream, id: u32, status: u16, data: &[u8]) {
        if !data.is_empty() {
            let mut size = id.to_le_bytes().to_vec();
            size.extend((data.len() as u64).to_le_bytes());
            send(command, 9, &size);
            let mut body = id.to_le_bytes().to_vec();
            body.extend(data);
            send(command, 12, &body);
        }
        let mut body = status.to_le_bytes().to_vec();
        body.extend(id.to_le_bytes());
        send(command, 7, &body);
    }

    fn get(listener: &TcpListener, path: &str) -> TcpStream {
        let mut stream = accept(listener);
        let mut lines = BufReader::new(&stream).lines();
        assert_eq!(
            lines.next().unwrap().unwrap(),
            format!("GET {path} HTTP/1.1")
        );
        while !lines.next().unwrap().unwrap().is_empty() {}
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
            .unwrap();
        stream
    }

    fn image(tag: u8) -> [u8; 6] {
        [255, 216, 255, tag, 255, 217]
    }

    fn next(wifi: &mut Wifi, tag: u8) {
        let start = Instant::now();
        loop {
            if let Some(frame) = wifi.preview().unwrap() {
                assert_eq!(frame, image(tag));
                break;
            }
            assert!(start.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn cancel_during_fragmented_pairing_is_prompt_without_init_replay() {
        let ptp = TcpListener::bind((LOCAL, 0)).unwrap();
        let port = ptp.local_addr().unwrap().port();
        let cancel = Cancel::default();
        let worker = cancel.clone();
        let client = thread::spawn(move || {
            assert!(matches!(
                Wifi::connect(LOCAL, port, [77; 16], worker),
                Err(Error::Cancelled)
            ));
        });
        let mut socket = accept(&ptp);
        packet(&mut socket, 1);
        socket.write_all(&[12, 0, 0]).unwrap();
        thread::sleep(Duration::from_millis(40));
        let start = Instant::now();
        cancel.cancel();
        client.join().unwrap();
        assert!(start.elapsed() < Duration::from_millis(1500));
        assert_eq!(socket.read(&mut [0]).unwrap_or_default(), 0);
    }

    #[test]
    fn slow_pairing_keeps_partial_ack_and_event_loss_is_reported() {
        let ptp = TcpListener::bind((LOCAL, 0)).unwrap();
        let port = ptp.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let mut socket = accept(&ptp);
            packet(&mut socket, 1);
            socket.write_all(&[12, 0, 0]).unwrap();
            thread::sleep(Duration::from_millis(310));
            socket.write_all(&[0, 2, 0, 0, 0, 5, 0, 0, 0]).unwrap();
            let mut events = accept(&ptp);
            assert_eq!(packet(&mut events, 3), 5u32.to_le_bytes());
            send(&mut events, 4, &[]);
            drop(events);
            assert_eq!(socket.read(&mut [0]).unwrap(), 0);
        });
        let mut wifi = Wifi::connect(LOCAL, port, [77; 16], Cancel::default()).unwrap();
        let start = Instant::now();
        while !wifi.network.is_closed() {
            assert!(start.elapsed() < WAIT);
            thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(wifi.preview(), Err(Error::Io(_))));
        drop(wifi);
        server.join().unwrap();
    }

    #[test]
    fn loopback_http_pauses_during_status_and_recovers_only_when_ptp_is_stalled() {
        let ptp = TcpListener::bind((LOCAL, 0)).unwrap();
        let port = ptp.local_addr().unwrap().port();
        let http = TcpListener::bind((LOCAL, 60152)).unwrap();
        let description = TcpListener::bind((LOCAL, 64321)).unwrap();
        let (notify, paused) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut cmd, _events) = pair(&ptp);
            for tag in [0u32, 1] {
                let request = packet(&mut cmd, 6);
                assert_eq!(&request[10..], &0xffffc002_u32.to_le_bytes());
                if tag == 0 {
                    reply(&mut cmd, tag, 0x2001, &image(7));
                } else {
                    reply(&mut cmd, tag, 0x2009, &[]);
                }
            }
            let mut xml = get(&description, "/dd.xml");
            xml.write_all(b"<av:X_ScalarWebAPI_LiveView_URL> http://127.0.0.1:60152/liveviewstream?a=1&amp;b=2</av:X_ScalarWebAPI_LiveView_URL>").unwrap();
            drop(xml);
            let mut first = get(&http, "/liveviewstream?a=1&b=2");
            let h = [16, 0, 0, 0, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            first.write_all(&h).unwrap();
            first.write_all(&image(8)).unwrap();
            let status = packet(&mut cmd, 6);
            assert_eq!(&status[4..6], &0x9209_u16.to_le_bytes());
            notify.send(()).unwrap();
            assert_eq!(first.read(&mut [0]).unwrap(), 0);
            reply(&mut cmd, 2, 0x2001, &[3, 4]);
            let mut second = get(&http, "/liveviewstream?fresh");
            second.write_all(&h).unwrap();
            second.write_all(&image(9)).unwrap();
            drop(second);
            let mut preview = |id, status, data: &[u8]| {
                let request = packet(&mut cmd, 6);
                assert_eq!(&request[4..6], &0x1009_u16.to_le_bytes());
                assert_eq!(&request[6..10], &u32::to_le_bytes(id));
                assert_eq!(&request[10..], &0xffffc002_u32.to_le_bytes());
                reply(&mut cmd, id, status, data);
            };
            // The camera is still online, but it no longer offers PTP live view.
            preview(3, 0x2009, &[]);
            preview(4, 0x2019, &[]);
            preview(5, 0x2001, &[]);
            drop(get(&http, "/liveviewstream?fresh"));
            preview(6, 0x200f, &[]);
            preview(7, 0x2005, &[]);
            let mut recovered = get(&http, "/liveviewstream?fresh");
            recovered.write_all(&h).unwrap();
            recovered.write_all(&image(10)).unwrap();
            drop(recovered);
            // A subsequent failure falls back to healthy PTP immediately.
            preview(8, 0x2001, &image(11));
            preview(9, 0x2001, &image(12));
            assert_eq!(cmd.read(&mut [0]).unwrap(), 0);
        });
        let token = Cancel::default();
        let mut wifi = Wifi::connect(LOCAL, port, [77; 16], token.clone()).unwrap();
        next(&mut wifi, 7);
        token.pause_preview();
        next(&mut wifi, 8);
        let ui = token.clone();
        let hide = thread::spawn(move || {
            paused.recv_timeout(WAIT).unwrap();
            ui.visible(false);
        });
        assert_eq!(wifi.call(0x9209, None, &[]).unwrap(), [3, 4]);
        hide.join().unwrap();
        token.visible(true);
        wifi.live_view_url("http://127.0.0.1:60152/liveviewstream?fresh");
        wifi.live_view_url("http://127.0.0.1:60152/untrusted");
        next(&mut wifi, 9);
        let wait_for_ptp = |wifi: &mut Wifi| {
            let start = Instant::now();
            while wifi.preview_kind() == PreviewKind::Http {
                assert!(wifi.preview().unwrap().is_none());
                assert!(start.elapsed() < WAIT);
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(wifi.preview_kind(), PreviewKind::Ptp);
        };
        wait_for_ptp(&mut wifi);
        assert!(wifi.preview().unwrap().is_none());
        assert_eq!(wifi.preview_kind(), PreviewKind::Ptp);
        thread::sleep(
            wifi.retry
                .at
                .unwrap()
                .saturating_duration_since(Instant::now()),
        );
        assert!(wifi.preview().unwrap().is_none());
        assert_eq!(wifi.preview_kind(), PreviewKind::Http);
        let failed = Instant::now();
        wait_for_ptp(&mut wifi);
        assert!(wifi.retry.at.unwrap() >= failed + Duration::from_secs(2));
        wifi.retry.at = Some(Instant::now());
        next(&mut wifi, 10);
        assert_eq!(wifi.preview_kind(), PreviewKind::Http);
        assert_eq!(wifi.retry.seconds, 1);
        next(&mut wifi, 11);
        wifi.retry.at = Some(Instant::now());
        next(&mut wifi, 12);
        assert_eq!(wifi.preview_kind(), PreviewKind::Ptp);
        assert!(wifi.retry.at.is_none());
        token.pause_preview();
        wifi.pause_preview();
        assert_eq!(wifi.retry.seconds, 0);
        drop(wifi);
        server.join().unwrap();
    }
}
