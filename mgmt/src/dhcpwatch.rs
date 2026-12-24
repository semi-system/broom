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

/// Ask once. The other servers that answer.
async fn ask(cfg: &Cfg, reply: bool) -> std::io::Result<Vec<Ipv4Addr>> {
    let s = dhcp::udp(
        SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 68),
        &cfg.iface,
        true,
    )?;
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
        while let Ok((n, _)) = s.recv_from(&mut buf).await {
            if let Some(a) = stranger(&buf[..n], xid, cfg.server)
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
                // This server's own network card gets its address by DHCP: the port is its client's.
                Err(e) => tracing::debug!("dhcp: is there another server: {e}"),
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
