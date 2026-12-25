// dhcpwatch.rs — is there another DHCP server on the PCs' network? Two of them give one address to two PCs, and send
// some PCs to the wrong place. While Broom's own server is on it asks now and then like a PC would, and tells the admin
// who else answers. It takes no address: a question that is not followed by a request ends there.
// - Another Broom answers it too (dhcp.rs `serve`), without writing a lease, and asks itself at once: both say so.
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tokio::sync::Notify;

use crate::SharedState;
use crate::dhcp::{self, Cfg, Packet};

/// The MAC the question comes from: no network card's.
const MAC: [u8; 6] = *b"\x02Broom";
const FIRST: Duration = Duration::from_secs(5);
const EVERY: Duration = Duration::from_secs(600);
/// Another Broom's question makes this one ask, but not more often than this.
const LEAST: Duration = Duration::from_secs(10);
const WAIT: Duration = Duration::from_secs(3);

/// The number of this server's last question. 0 = none yet.
static ASKED: AtomicU32 = AtomicU32::new(0);
static SOMEBODY: Notify = Notify::const_new();

/// What a packet that came to the DHCP server is to this module.
#[derive(Debug, PartialEq)]
pub(crate) enum Of {
    Nobody,
    /// This server's own question.
    Own,
    /// Another Broom's.
    Another,
}

pub(crate) fn of(p: &Packet) -> Of {
    if p.chaddr[..6] != MAC {
        return Of::Nobody;
    }
    if u32::from_be_bytes(p.xid) == ASKED.load(Ordering::Relaxed) {
        return Of::Own;
    }
    if p.opt(REPLY).is_none() {
        SOMEBODY.notify_one();
    }
    Of::Another
}

/// In a question that another Broom's made this server ask (user class): that one does not ask again because of it.
const REPLY: u8 = 77;

fn question(xid: u32) -> Packet {
    let mut chaddr = [0; 16];
    chaddr[..6].copy_from_slice(&MAC);
    Packet {
        op: 1,
        htype: 1,
        hlen: 6,
        xid: xid.to_be_bytes(),
        flags: [0x80, 0], // no address to send the answer to
        ciaddr: Ipv4Addr::UNSPECIFIED,
        yiaddr: Ipv4Addr::UNSPECIFIED,
        siaddr: Ipv4Addr::UNSPECIFIED,
        giaddr: Ipv4Addr::UNSPECIFIED,
        chaddr,
        file: String::new(),
        opts: vec![(53, vec![1])],
    }
}

/// The server that sent `raw` as an answer to question `xid`, when it is not `me`.
fn stranger(raw: &[u8], xid: u32, me: Ipv4Addr) -> Option<Ipv4Addr> {
    let p = dhcp::parse(raw)?;
    let offer = p.op == 2 && p.opt(53) == Some(&[2]) && p.xid == xid.to_be_bytes();
    let from: [u8; 4] = p.opt(54)?.try_into().ok()?;
    let from = Ipv4Addr::from(from);
    (offer && from != me).then_some(from)
}

/// Hears what comes to the port of the DHCP clients (68), also while this server's own client has it: beside the
/// sockets, as those clients do themselves. Whole IP packets.
fn listen() -> std::io::Result<tokio::net::UdpSocket> {
    use socket2::{Domain, Protocol, SockFilter, Socket, Type};
    let ip = i32::from((libc::ETH_P_IP as u16).to_be());
    let s = Socket::new(Domain::PACKET, Type::DGRAM, Some(Protocol::from(ip)))?;
    // Sorted out in the kernel: the PCs' disks are on the same network.
    s.attach_filter(&[
        SockFilter::new(0x30, 0, 0, 9),  // the protocol
        SockFilter::new(0x15, 0, 6, 17), // UDP, else the end
        SockFilter::new(0x28, 0, 0, 6),
        SockFilter::new(0x45, 4, 0, 0x1fff), // not the rest of a longer packet
        SockFilter::new(0xb1, 0, 0, 0),      // the IP header's length
        SockFilter::new(0x48, 0, 0, 2),      // the port it goes to
        SockFilter::new(0x15, 0, 1, 68),
        SockFilter::new(0x06, 0, 0, 0xffff),
        SockFilter::new(0x06, 0, 0, 0),
    ])?;
    s.set_nonblocking(true)?;
    tokio::net::UdpSocket::from_std(s.into())
}

/// What a UDP packet carries, given with its IP header.
fn inside(packet: &[u8]) -> Option<&[u8]> {
    let ip = usize::from(packet.first()? & 0xf) * 4;
    packet.get(ip + 8..)
}

/// Ask once. The other servers that answer.
async fn ask(cfg: &Cfg, reply: bool) -> std::io::Result<Vec<Ipv4Addr>> {
    let from = |port| {
        dhcp::udp(
            SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port),
            &cfg.iface,
            true,
        )
    };
    let heard = listen()?;
    // Taken by this server's own DHCP client: servers answer another port's question too.
    let s = from(68).or_else(|_| from(0))?;
    let r = crate::auth::random32();
    let xid = u32::from_be_bytes([r[0], r[1], r[2], r[3]]).max(1);
    ASKED.store(xid, Ordering::Relaxed);
    let to = SocketAddrV4::new(Ipv4Addr::BROADCAST, 67);
    let mut q = question(xid);
    if reply {
        q.opts.push((REPLY, b"again".to_vec()));
    }
    s.send_to(&dhcp::build(&q), to).await?;
    let mut out = Vec::new();
    let _ = tokio::time::timeout(WAIT, async {
        let mut buf = [0u8; 1500];
        while let Ok(n) = heard.recv(&mut buf).await {
            if let Some(a) = inside(&buf[..n]).and_then(|b| stranger(b, xid, cfg.server))
                && !out.contains(&a)
            {
                out.push(a);
            }
        }
    })
    .await;
    Ok(out)
}

/// `ask`, and of this server's own cluster only those that go on answering: when the primary comes back, two of them do
/// for a moment. One that left it while this server was off is still in the list.
async fn others(cfg: &Cfg, reply: bool) -> std::io::Result<Vec<Ipv4Addr>> {
    let mut l = ask(cfg, reply).await?;
    if l.iter().any(|a| cfg.reserved.contains(a)) {
        tokio::time::sleep(LEAST).await;
        let still = match crate::cluster::answers_dhcp() {
            true => ask(cfg, true).await?,
            false => Vec::new(),
        };
        l.retain(|a| !cfg.reserved.contains(a) || still.contains(a));
    }
    Ok(l)
}

/// For as long as the DHCP server runs.
pub(crate) async fn watch(st: SharedState) {
    let mut said: Vec<Ipv4Addr> = Vec::new();
    let mut reply = false;
    loop {
        tokio::time::sleep(FIRST).await;
        // One of several servers that only waits for the primary's end has nothing to ask for.
        if !crate::cluster::answers_dhcp() {
            continue;
        }
        if let Ok(cfg) = Cfg::load(&*st.db) {
            match others(&cfg, reply).await {
                Ok(l) => {
                    for a in l.iter().filter(|a| !said.contains(a)) {
                        let e = format!(
                            "Another DHCP server answers on the PCs' network: {a}. Two of them give one address to two \
                             PCs: turn one of them off."
                        );
                        crate::notices::warn(&st, &format!("dhcp:other:{a}"), &e);
                    }
                    said = l;
                }
                Err(e) => tracing::warn!("dhcp: cannot look for another DHCP server: {e}"),
            }
        }
        tokio::time::sleep(LEAST).await;
        let woke = tokio::time::timeout(EVERY - LEAST, SOMEBODY.notified()).await;
        reply = woke.is_ok();
    }
}

#[cfg(test)]
#[path = "../tests/unit/dhcpwatch.rs"]
mod tests;
