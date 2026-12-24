// A WebSocket client (RFC 6455) and with it the two ends of Remote: a PC's agent (agentauth.rs' header describes how it
// proves itself) and the page that watches it.
use super::clients::{Http, connect_to};
use super::pw::{hex, mac, unhex};
use super::{Pc, SRV};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

#[derive(Debug, PartialEq, Clone)]
pub enum Msg {
    Text(String),
    Bin(Vec<u8>),
    /// The other side ended it.
    Closed,
}

pub struct Ws {
    s: TcpStream,
    got: Vec<u8>,
}

impl Ws {
    /// Open `path` as `h` would. Err = the HTTP status it was refused with.
    pub fn open(h: &Http, path: &str) -> Result<Ws, u16> {
        let to = h.to.unwrap_or(SRV);
        let mut s = connect_to(to, h.from, 80).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        let cookie = h.cookie.as_ref();
        let cookie = cookie.map_or(String::new(), |c| format!("Cookie: {c}\r\n"));
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {to}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n{cookie}\r\n"
        );
        s.write_all(req.as_bytes()).unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            let mut b = [0];
            if s.read(&mut b).unwrap() == 0 {
                break;
            }
            head.push(b[0]);
        }
        let head = String::from_utf8_lossy(&head).into_owned();
        match head.split(' ').nth(1).unwrap().parse().unwrap() {
            101 => Ok(Ws { s, got: Vec::new() }),
            n => Err(n),
        }
    }

    fn send(&mut self, op: u8, data: &[u8]) {
        let mut f = vec![0x80 | op];
        match data.len() {
            n if n < 126 => f.push(0x80 | n as u8),
            n if n < 1 << 16 => {
                f.push(0x80 | 126);
                f.extend((n as u16).to_be_bytes());
            }
            n => {
                f.push(0x80 | 127);
                f.extend((n as u64).to_be_bytes());
            }
        }
        // The mask: zeros leave the bytes as they are.
        f.extend([0; 4]);
        f.extend(data);
        let _ = self.s.write_all(&f); // a cut connection shows when reading
    }

    pub fn text(&mut self, s: &str) {
        self.send(1, s.as_bytes());
    }

    /// The page is left.
    pub fn close(mut self) {
        self.send(8, &[]);
    }

    pub fn bin(&mut self, b: &[u8]) {
        self.send(2, b);
    }

    /// A whole frame out of what arrived: its kind and its bytes.
    fn frame(&mut self) -> Option<(u8, Vec<u8>)> {
        let g = &self.got;
        let (op, n) = (g.first()? & 15, usize::from(g.get(1)? & 127));
        let (at, n) = match n {
            126 => (
                4,
                usize::from(u16::from_be_bytes(g.get(2..4)?.try_into().unwrap())),
            ),
            127 => (
                10,
                u64::from_be_bytes(g.get(2..10)?.try_into().unwrap()) as usize,
            ),
            n => (2, n),
        };
        let data = g.get(at..at + n)?.to_vec();
        self.got.drain(..at + n);
        Some((op, data))
    }

    /// The next message; None = none within `wait`.
    pub fn next(&mut self, wait: Duration) -> Option<Msg> {
        let end = Instant::now() + wait;
        loop {
            while let Some((op, data)) = self.frame() {
                match op {
                    1 => return Some(Msg::Text(String::from_utf8(data).unwrap())),
                    2 => return Some(Msg::Bin(data)),
                    8 => return Some(Msg::Closed),
                    9 => self.send(10, &data),
                    _ => {}
                }
            }
            let left = end.checked_duration_since(Instant::now())?;
            let left = left.max(Duration::from_millis(1));
            self.s.set_read_timeout(Some(left)).unwrap();
            let mut b = [0; 65536];
            match self.s.read(&mut b) {
                Ok(0) => return Some(Msg::Closed),
                Ok(n) => self.got.extend(&b[..n]),
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                Err(_) => return Some(Msg::Closed),
            }
        }
    }
}

/// The Remote agent of a PC, connected to one server.
pub struct Agent {
    pub ws: Ws,
    session: [u8; 32],
    n: u64,
}

impl Agent {
    /// `key`: the PC's own, 64 hex digits. None = refused.
    pub fn start(pc: &Pc, to: &'static str, key: &str) -> Option<Agent> {
        let h = Http {
            from: Some(pc.ip),
            to: Some(to),
            ..Http::default()
        };
        let mut ws = Ws::open(&h, "/api/vnc/agent").ok()?;
        let key = unhex(key);
        let wait = Duration::from_secs(5);
        let Msg::Text(t) = ws.next(wait)? else {
            return None;
        };
        let ns = t.strip_prefix("auth ").unwrap().to_string();
        let na = "0123456789abcdef0123456789abcdef";
        let proof = hex(&mac(&key, format!("agent:{ns}:{na}").as_bytes()));
        ws.text(&format!("proof {na} {proof}"));
        let ok = hex(&mac(&key, format!("server:{ns}:{na}").as_bytes()));
        match ws.next(wait)? {
            Msg::Text(t) => assert_eq!(t, format!("ok {ok}")),
            _ => return None,
        }
        let session = mac(&key, format!("session:{ns}:{na}").as_bytes());
        Some(Agent { ws, session, n: 0 })
    }

    /// The next command, its signature checked. None = none within `secs`, or the server is gone.
    pub fn command(&mut self, secs: u64) -> Option<serde_json::Value> {
        let Msg::Text(t) = self.ws.next(Duration::from_secs(secs))? else {
            return None;
        };
        let (n, rest) = t.split_once(' ').unwrap();
        let (tag, json) = rest.split_once(' ').unwrap();
        self.n += 1;
        assert_eq!(n, self.n.to_string(), "{t}");
        let want = mac(&self.session, format!("{n} {json}").as_bytes());
        assert_eq!(tag, hex(&want), "{t}");
        Some(serde_json::from_str(json).unwrap())
    }
}
