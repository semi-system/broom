// cluster.rs — several Broom servers in one room (the Servers page). They join with a one-time code, keep one list of
// who is in the cluster, and tell each other every second that they are alive.
//   cluster/state.rs  the list, and which edits of it are allowed
//   cluster/join.rs   the one-time code
//   cluster/beat.rs   the heartbeat packet, and who is live
//   cluster/link.rs   TLS requests between the servers
// This file connects them to the sockets, the database and the web API.
// - One server is the primary: it answers DHCP and its list is the one that counts. The others are secondaries; their
//   DHCP server stays off (dhcp::start asks `secondary`), whatever the setting says.
// - What is NOT here yet: copying data, booting a PC from another server, a new primary. A secondary only watches.
// - A server in no cluster opens no port and sends nothing.
use axum::{
    Json, Router,
    extract::State as Extract,
    http::StatusCode,
    routing::{get, post},
};
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::HashSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, UdpSocket};

mod beat;
mod join;
mod link;
mod state;

use crate::SharedState;
use crate::api::{ApiError, bad, ise, ok};
use beat::{Beat, Link, Packet, Peers, State};
use join::{Invite, Side};
use link::{Answer, Ask, Identity};
use state::{Cluster, Followed, Member, Role};

/// UDP: heartbeats. TCP: requests.
const PORT: u16 = 7790;
const KEY: &str = "cluster";
const NOT_IN: &str = "this server is not in a cluster";
/// How often a secondary asks a primary it does not hear whether it is still a member.
const ASK_AGAIN: Duration = Duration::from_secs(10);

/// The cluster this server is in, while it runs.
struct Live {
    cluster: Cluster,
    /// None = its files could not be read: no traffic with the others.
    identity: Option<Arc<Identity>>,
    peers: Peers,
    invite: Option<Invite>,
}

static LIVE: Mutex<Option<Live>> = Mutex::new(None);
/// Held from reading the cluster to saving it. LIVE itself is only held for moments: the heartbeat needs it, and must
/// not wait for a disk.
static EDIT: Mutex<()> = Mutex::new(());
/// Joining, leaving and starting: one at a time.
static BUSY: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static TASKS: Mutex<Vec<tokio::task::JoinHandle<()>>> = Mutex::new(Vec::new());
/// Why the port could not be opened, for the page.
static TROUBLE: Mutex<Option<String>> = Mutex::new(None);
/// PCs this server serves, counted by `watch`.
static PCS: AtomicU32 = AtomicU32::new(0);
/// This server's boot interface and address, read by `watch`.
static HERE: Mutex<(String, Option<Ipv4Addr>)> = Mutex::new((String::new(), None));

/// This server is in a cluster and another one is its primary.
pub(crate) fn secondary() -> bool {
    LIVE.lock()
        .as_ref()
        .is_some_and(|l| l.cluster.role() == Role::Secondary)
}

/// The primary of a cluster with other servers in it: they count on its DHCP.
pub(crate) fn leads_others() -> bool {
    LIVE.lock()
        .as_ref()
        .is_some_and(|l| l.cluster.role() == Role::Primary && l.cluster.members.len() > 1)
}

/// The addresses of Broom's servers — this one, and the others of its cluster: never a PC's.
pub(crate) fn addresses(db: &dyn crate::db::Db) -> Vec<Ipv4Addr> {
    let own = db.get_config("dhcp_server_ip", "").trim().parse().ok();
    let others: Vec<Ipv4Addr> = LIVE
        .lock()
        .as_ref()
        .map_or_else(Vec::new, |l| l.cluster.others().map(|m| m.addr).collect());
    own.into_iter().chain(others).collect()
}

fn dir() -> PathBuf {
    crate::home().join("cluster")
}

fn own_addr(st: &SharedState) -> Option<Ipv4Addr> {
    st.db.get_config("dhcp_server_ip", "").trim().parse().ok()
}

fn own_name() -> String {
    clean_name(&std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default())
}

fn clean_name(s: &str) -> String {
    let n: String = s
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.".contains(*c))
        .take(63)
        .collect();
    if n.is_empty() { "server".into() } else { n }
}

fn save(st: &SharedState, c: &Cluster) -> Result<(), String> {
    let json = serde_json::to_string(c).map_err(|e| e.to_string())?;
    st.db.set_config(KEY, &json).map_err(|e| e.to_string())
}

/// Change the cluster and save it. An error changes nothing.
fn edit<R>(
    st: &SharedState,
    f: impl FnOnce(&mut Cluster) -> Result<R, String>,
) -> Result<R, String> {
    let _one = EDIT.lock();
    let mut c = LIVE
        .lock()
        .as_ref()
        .map(|l| l.cluster.clone())
        .ok_or(NOT_IN)?;
    let before = c.clone();
    let r = f(&mut c)?;
    if c != before {
        save(st, &c)?;
        if let Some(l) = LIVE.lock().as_mut() {
            l.cluster = c;
        }
    }
    Ok(r)
}

// ---------- start and end ----------

/// At start, before DHCP: which cluster this server is in, and as whom.
pub fn load(st: &SharedState) {
    let saved = st.db.get_config(KEY, "");
    if saved.is_empty() {
        return;
    }
    let mut c: Cluster = match serde_json::from_str(&saved) {
        Ok(c) => c,
        Err(e) => {
            // A secondary's dhcp_mode is off (joining set it), so this server does not become a second DHCP server.
            let e = format!(
                "Servers: the cluster settings cannot be read ({e}): this server is on its own"
            );
            return crate::notices::warn(st, "cluster", &e);
        }
    };
    c.next_start(crate::now_secs());
    if let Err(e) = save(st, &c) {
        tracing::error!("cluster: {e}");
    }
    let identity = Identity::load(&dir())
        .inspect_err(|e| *TROUBLE.lock() = Some(e.clone()))
        .ok()
        .map(Arc::new);
    *LIVE.lock() = Some(Live {
        cluster: c,
        identity,
        peers: Peers::default(),
        invite: None,
    });
}

/// At start, once the rest runs: talk to the others.
pub fn run(st: &SharedState) {
    if LIVE.lock().is_none() {
        return;
    }
    let st = st.clone();
    tokio::spawn(async move {
        let mut told = false;
        loop {
            let e = {
                let _one = BUSY.lock().await;
                let Some(me) = LIVE.lock().as_ref().map(|l| l.identity.clone()) else {
                    return; // left meanwhile
                };
                let r = match me {
                    Some(me) => sockets().await.and_then(|s| begin(&st, s, &me)),
                    None => Err(TROUBLE.lock().clone().unwrap_or_default()),
                };
                match r {
                    Ok(()) => return,
                    Err(e) => e,
                }
            };
            *TROUBLE.lock() = Some(e.clone());
            if !told {
                told = true;
                let e = format!("Servers: this server cannot talk to the others: {e}");
                crate::notices::warn(&st, "cluster", &e);
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
}

async fn sockets() -> Result<(UdpSocket, TcpListener), String> {
    let e = |e: std::io::Error| format!("port {PORT}: {e}");
    let at = (Ipv4Addr::UNSPECIFIED, PORT);
    Ok((
        UdpSocket::bind(at).await.map_err(e)?,
        TcpListener::bind(at).await.map_err(e)?,
    ))
}

/// The running parts, for the cluster in LIVE.
fn begin(
    st: &SharedState,
    (udp, tcp): (UdpSocket, TcpListener),
    me: &Arc<Identity>,
) -> Result<(), String> {
    let c = LIVE
        .lock()
        .as_ref()
        .map(|l| l.cluster.clone())
        .ok_or(NOT_IN)?;
    let key = crate::tls::parse_fingerprint(&c.key).ok_or("the cluster key is damaged")?;
    let st2 = st.clone();
    let served = link::serve(tcp, me, move |who, ask| answer(&st2, who, ask))?;
    let udp = Arc::new(udp);
    let mut t = TASKS.lock();
    t.push(tokio::spawn(served));
    t.push(tokio::spawn(speak(udp.clone(), key, c.start)));
    t.push(tokio::spawn(listen(udp, key, c.id)));
    t.push(tokio::spawn(watch(st.clone())));
    t.push(tokio::spawn(follow(st.clone(), me.clone())));
    *TROUBLE.lock() = None;
    Ok(())
}

/// Become a member of `c`: saved, then running. BUSY is held.
fn enter(
    st: &SharedState,
    mut c: Cluster,
    me: Identity,
    s: (UdpSocket, TcpListener),
) -> Result<(), String> {
    c.next_start(crate::now_secs());
    me.save(&dir())?;
    let me = Arc::new(me);
    {
        let _one = EDIT.lock();
        save(st, &c)?;
        *LIVE.lock() = Some(Live {
            cluster: c,
            identity: Some(me.clone()),
            peers: Peers::default(),
            invite: None,
        });
    }
    begin(st, s, &me)
}

/// Out of the cluster, on its own again. A secondary's DHCP server stays off: the cluster it left still has one. BUSY
/// is held, and this does not run in one of TASKS.
async fn exit(st: &SharedState) -> Result<(), String> {
    let tasks = std::mem::take(&mut *TASKS.lock());
    for t in tasks {
        t.abort();
        let _ = t.await;
    }
    {
        let _one = EDIT.lock();
        let set = |k: &str, v: &str| st.db.set_config(k, v).map_err(|e| e.to_string());
        if secondary() {
            set("dhcp_mode", "off")?;
        }
        set(KEY, "")?;
        *LIVE.lock() = None;
    }
    *TROUBLE.lock() = None;
    for f in ["key.pem", "cert.pem"] {
        let _ = std::fs::remove_file(dir().join(f));
    }
    let _ = std::fs::remove_dir(dir());
    restart_net(st).await;
    Ok(())
}

async fn restart_net(st: &SharedState) {
    match crate::dhcp::start(st).await {
        Ok(s) => tracing::info!("{s}"),
        Err(e) => tracing::error!("DHCP/TFTP: {e}"),
    }
}

// ---------- the running parts ----------

/// The network card to the PCs has a link. Unknown (no card named) = yes.
fn lan_up(iface: &str) -> bool {
    iface.is_empty()
        // Reading it fails while the card is switched off, or gone.
        || std::fs::read_to_string(format!("/sys/class/net/{iface}/carrier"))
            .is_ok_and(|s| s.trim() == "1")
}

/// A heartbeat to every other server, each second, over the LAN and the direct cable.
async fn speak(udp: Arc<UdpSocket>, key: [u8; 32], start: u64) {
    let mut every = tokio::time::interval(Duration::from_secs(1));
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut seq = 0;
    loop {
        every.tick().await;
        seq += 1;
        let (iface, addr) = HERE.lock().clone();
        let Some((b, to)) = ({
            let g = LIVE.lock();
            g.as_ref().and_then(|l| {
                let c = &l.cluster;
                let me = c.member(&c.me)?;
                let b = Beat {
                    proto: beat::PROTO,
                    cluster: c.id.clone(),
                    id: c.me.clone(),
                    start,
                    seq,
                    link: Link::Lan,
                    term: c.term,
                    primary: c.role() == Role::Primary,
                    weight: me.weight,
                    rev: c.rev,
                    addr: addr.unwrap_or(me.addr),
                    lan: lan_up(&iface),
                    pcs: PCS.load(Ordering::Relaxed),
                    version: crate::VERSION.into(),
                };
                let mut to = Vec::new();
                for m in c.others() {
                    to.push((Link::Lan, m.addr));
                    if me.link.is_some() {
                        to.extend(m.link.map(|a| (Link::Direct, a)));
                    }
                }
                Some((b, to))
            })
        }) else {
            continue;
        };
        let lan = beat::seal(&key, &b);
        let direct = beat::seal(
            &key,
            &Beat {
                link: Link::Direct,
                ..b
            },
        );
        for (link, a) in to {
            let raw = if link == Link::Lan { &lan } else { &direct };
            // An error (no route, cable out) is the other side's silence: it is seen there.
            let _ = udp.send_to(raw, (a, PORT)).await;
        }
    }
}

async fn listen(udp: Arc<UdpSocket>, key: [u8; 32], cluster: String) {
    let mut buf = [0u8; 2048];
    loop {
        let Ok((n, _)) = udp.recv_from(&mut buf).await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Some(p) = beat::open(&key, &cluster, &buf[..n]) else {
            continue;
        };
        let id = match &p {
            Packet::Beat(b) => &b.id,
            Packet::Newer { id, .. } => id,
        };
        if let Some(l) = LIVE.lock().as_mut()
            && *id != l.cluster.me
            && l.cluster.member(id).is_some()
        {
            l.peers.hear(p, Instant::now());
        }
    }
}

/// What needs the database or may take a while, away from the heartbeat: this server's address and PCs, news of the
/// others, and on the primary the list following a server's new address.
async fn watch(st: SharedState) {
    let mut said = String::new();
    loop {
        let st = st.clone();
        let mut e = std::mem::take(&mut said);
        said = tokio::task::spawn_blocking(move || {
            look(&st, &mut e);
            e
        })
        .await
        .unwrap_or_default();
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn look(st: &SharedState, said: &mut String) {
    let iface = st.db.get_config("dhcp_iface", "");
    let iface = crate::sysmon::boot_link(&iface).map_or(iface, |(i, _)| i);
    let own = own_addr(st);
    *HERE.lock() = (iface, own);
    PCS.store(pcs(st, own), Ordering::Relaxed);

    let now = Instant::now();
    let (news, moved) = {
        let mut g = LIVE.lock();
        let Some(l) = g.as_mut() else {
            return;
        };
        let ids: Vec<String> = l.cluster.others().map(|m| m.id.clone()).collect();
        let news: Vec<_> = l
            .peers
            .changes(&ids, now)
            .into_iter()
            .filter_map(|(id, was, is)| Some((l.cluster.member(&id)?.clone(), was, is)))
            .collect();
        let mut moved: Vec<(String, Ipv4Addr)> = Vec::new();
        if l.cluster.role() == Role::Primary {
            moved.extend(own.map(|a| (l.cluster.me.clone(), a)));
            for id in ids {
                if matches!(l.peers.state(&id, now), State::Live | State::LanDown)
                    && let Some(b) = l.peers.last(&id)
                {
                    moved.push((id, b.addr));
                }
            }
            moved.retain(|(id, a)| l.cluster.member(id).is_some_and(|m| m.addr != *a));
        }
        (news, moved)
    };
    for (m, was, is) in news {
        let who = format!("Server {} ({})", m.name, m.addr);
        let text = match is {
            State::Silent => {
                format!("{who} is not answering: it is switched off, or the network to it is cut")
            }
            State::LanDown => format!("{who}: its network cable to the PCs is out"),
            State::Newer => format!("{who} runs a later version of Broom: update this server"),
            State::Live if was != State::Never => {
                tracing::info!("{who} is back");
                continue;
            }
            _ => continue,
        };
        crate::notices::warn(st, &format!("cluster:{}", m.id), &text);
    }
    let mut wrong = String::new();
    for (id, a) in moved {
        match edit(st, |c| c.moved(&id, a)) {
            Ok(_) => tracing::info!("cluster: server {id} is at {a} now"),
            Err(e) => wrong = format!("Servers: a server's new address cannot be used: {e}"),
        }
    }
    if wrong != *said && !wrong.is_empty() {
        crate::notices::warn(st, "cluster:moved", &wrong);
    }
    *said = wrong;
}

/// PCs connected to this server: a disk of it in use, or their agent connected.
fn pcs(st: &SharedState, own: Option<Ipv4Addr>) -> u32 {
    let mut who: HashSet<String> = crate::iscsi::stats()
        .map(|s| s.peers)
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.connected)
        .map(|p| p.ip)
        // This server itself: the maintenance VM.
        .filter(|ip| {
            ip.parse::<Ipv4Addr>()
                .is_ok_and(|a| !a.is_loopback() && Some(a) != own)
        })
        .collect();
    let agents = crate::vnc::macs();
    if !agents.is_empty() {
        let mut ip = std::collections::HashMap::new();
        for l in st.db.leases().unwrap_or_default() {
            ip.insert(l.mac.to_lowercase(), l.ip);
        }
        for m in st.db.machines().unwrap_or_default() {
            if m.ip.is_some() {
                ip.insert(m.mac.to_lowercase(), m.ip);
            }
        }
        who.extend(
            agents
                .into_iter()
                .map(|m| ip.get(&m).cloned().flatten().unwrap_or(m)),
        );
    }
    who.len() as u32
}

/// A secondary keeps the primary's list: asked for when a heartbeat shows another number, and every ASK_AGAIN while the
/// primary is not heard (it does not send to a server it removed).
async fn follow(st: SharedState, me: Arc<Identity>) {
    let mut asked: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let Some((pin, to)) = to_ask(asked) else {
            continue;
        };
        asked = Some(Instant::now());
        for a in to {
            let l = match link::call(&me, SocketAddr::from((a, PORT)), Some(pin), |_| Ask::List)
                .await
            {
                Ok((Answer::List(l), _)) => Some(l),
                Ok((Answer::NotMember, _)) => None,
                Ok((a, _)) => {
                    tracing::warn!("cluster: the primary's answer makes no sense: {a:?}");
                    continue;
                }
                Err(e) => {
                    tracing::debug!("cluster: {e}");
                    continue;
                }
            };
            let st2 = st.clone();
            let r = match l {
                Some(l) => tokio::task::spawn_blocking(move || edit(&st2, |c| Ok(c.follow(&l))))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string())),
                None => Ok(Followed::Gone),
            };
            match r {
                Ok(Followed::Gone) => {
                    // Not in this task: leaving ends it.
                    tokio::spawn(removed(st));
                    return;
                }
                Ok(Followed::Changed) => tracing::info!("cluster: new list of servers"),
                Ok(Followed::Same) => {}
                Err(e) => tracing::error!("cluster: {e}"),
            }
            break;
        }
    }
}

/// The primary's certificate and the addresses to ask it at, when there is something to ask.
fn to_ask(asked: Option<Instant>) -> Option<([u8; 32], Vec<Ipv4Addr>)> {
    let g = LIVE.lock();
    let l = g.as_ref()?;
    let c = &l.cluster;
    if c.role() == Role::Primary {
        return None;
    }
    let p = c.member(&c.primary)?;
    let now = Instant::now();
    let heard = matches!(l.peers.state(&p.id, now), State::Live | State::LanDown);
    let last = l.peers.last(&p.id);
    let due = if heard {
        last.is_some_and(|b| (b.term, b.rev) != (c.term, c.rev))
    } else {
        asked.is_none_or(|t| now.saturating_duration_since(t) >= ASK_AGAIN)
    };
    if !due {
        return None;
    }
    // Where its packets say it is, where the list says it is, and over the direct cable.
    let mut to = Vec::new();
    let direct = p
        .link
        .filter(|_| c.member(&c.me).is_some_and(|m| m.link.is_some()));
    for a in [last.map(|b| b.addr), Some(p.addr), direct]
        .into_iter()
        .flatten()
    {
        if !to.contains(&a) {
            to.push(a);
        }
    }
    Some((crate::tls::parse_fingerprint(&p.cert)?, to))
}

/// The primary removed this server.
async fn removed(st: SharedState) {
    let _one = BUSY.lock().await;
    if !secondary() {
        return;
    }
    match exit(&st).await {
        Ok(()) => crate::notices::warn(
            &st,
            "cluster",
            "This server was removed from its cluster and is on its own again. Its DHCP server is off.",
        ),
        Err(e) => tracing::error!("cluster: leaving: {e}"),
    }
}

/// A request of another server, whose certificate has SHA-256 `who`.
fn answer(st: &SharedState, who: [u8; 32], ask: Ask) -> Answer {
    let no = |why: String| Answer::No { why };
    let Some(c) = LIVE.lock().as_ref().map(|l| l.cluster.clone()) else {
        return no(NOT_IN.into());
    };
    let cert = crate::pwproof::hex(&who);
    let caller = c.members.iter().find(|m| m.cert == cert);
    match ask {
        Ask::Join {
            proto,
            proof,
            name,
            addr,
        } => admit(st, &c, who, proto, &proof, &name, addr).unwrap_or_else(|why| {
            tracing::warn!("cluster: {addr} was not let in: {why}");
            no(why)
        }),
        Ask::List if caller.is_some() => Answer::List(c.list()),
        Ask::Leave if caller.is_some() && c.role() == Role::Primary => {
            let m = caller.expect("checked");
            match edit(st, |c| c.remove(&m.id)) {
                Ok(m) => {
                    tracing::info!("cluster: {} ({}) left", m.name, m.addr);
                    Answer::Ok
                }
                Err(e) => no(e),
            }
        }
        _ if c.role() == Role::Primary => Answer::NotMember,
        _ => no("this server is not the primary".into()),
    }
}

fn admit(
    st: &SharedState,
    c: &Cluster,
    who: [u8; 32],
    proto: u32,
    proof: &str,
    name: &str,
    addr: Ipv4Addr,
) -> Result<Answer, String> {
    if c.role() == Role::Secondary {
        let p = c
            .member(&c.primary)
            .map_or("?".into(), |p| p.addr.to_string());
        return Err(format!(
            "that server is not the primary — use the primary's address, {p}"
        ));
    }
    if proto != beat::PROTO {
        return Err("the two servers run different versions of Broom — update both first".into());
    }
    let own = c.member(&c.me).ok_or(NOT_IN)?;
    let mine = crate::tls::parse_fingerprint(&own.cert).ok_or("certificate fingerprint")?;
    let proof = (0..proof.len())
        .step_by(2)
        .filter_map(|i| u8::from_str_radix(proof.get(i..i + 2)?, 16).ok())
        .collect::<Vec<u8>>();
    // Taken out before anything else: one code, one server.
    let invite = {
        let mut g = LIVE.lock();
        let slot = &mut g.as_mut().ok_or(NOT_IN)?.invite;
        let i = slot
            .as_ref()
            .ok_or("no code is waiting there — press Add a server on the primary")?;
        match i.check(Instant::now(), &proof, &who, &mine) {
            Ok(()) => slot.take().expect("just read"),
            Err(join::Refused::Wrong) => return Err("the code is not right".into()),
            Err(join::Refused::Expired) => {
                return Err("the code has expired — make a new one on the primary".into());
            }
        }
    };
    let cert = crate::pwproof::hex(&who);
    let m = Member {
        id: cert[..16].to_string(),
        name: clean_name(name),
        addr,
        link: None,
        weight: 0,
        cert,
    };
    let done = (|| {
        if !crate::tls::on_subnet_of(&own.addr.to_string(), &addr.to_string()) {
            return Err(format!(
                "{addr} is not on the primary's network ({})",
                own.addr
            ));
        }
        let pcs = st.db.machines().map_err(|e| e.to_string())?;
        if let Some(pc) = pcs
            .iter()
            .find(|p| p.ip.as_deref() == Some(&*addr.to_string()))
        {
            return Err(format!(
                "{addr} is the fixed address of {} — change it on the primary's Devices page first",
                pc.hostname.as_deref().unwrap_or(&pc.mac)
            ));
        }
        edit(st, |c| {
            c.admit(m.clone())?;
            Ok(c.list())
        })
    })();
    match done {
        Ok(list) => {
            tracing::info!("cluster: {} ({addr}) joined", m.name);
            Ok(Answer::Joined {
                proof: crate::pwproof::hex(&invite.answer(&who, &mine)),
                cluster: c.id.clone(),
                key: c.key.clone(),
                list,
            })
        }
        Err(e) => {
            // Nobody came in with it.
            if let Some(l) = LIVE.lock().as_mut() {
                l.invite.get_or_insert(invite);
            }
            Err(e)
        }
    }
}

// ---------- the Servers page ----------

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/api/cluster", get(status))
        .route("/api/cluster/invite", post(invite))
        .route("/api/cluster/join", post(join_web))
        .route("/api/cluster/server", post(edit_web))
        .route("/api/cluster/remove", post(remove_web))
        .route("/api/cluster/leave", post(leave_web))
}

/// Why no server can be added here now. None = it can.
fn not_ready(st: &SharedState) -> Option<&'static str> {
    if own_addr(st).is_none() {
        Some("this server has no address yet — set it on the Network page first")
    } else if st.db.get_config("dhcp_mode", "off") != "full" {
        Some(
            "Broom's own DHCP server is off — turn it on on the Network page first: it is what will send each PC to a \
             server that works",
        )
    } else {
        None
    }
}

/// GET /api/cluster (owner) — this server, its cluster and what it hears of each member.
#[utoipa::path(get, path = "/api/cluster", tag = "Servers", responses((status = 200, body = serde_json::Value)))]
async fn status(Extract(st): Extract<SharedState>) -> Json<serde_json::Value> {
    let now = Instant::now();
    let mut out = serde_json::json!({
        "in": false,
        "name": own_name(),
        "addr": own_addr(&st),
        "port": PORT,
        "not_ready": not_ready(&st),
        "trouble": *TROUBLE.lock(),
        "machines": st.db.machines().map_or(0, |m| m.len()),
        "images": st.db.images().map_or(0, |i| i.len()) + crate::diskless::goldens(&st).len(),
    });
    let g = LIVE.lock();
    let Some(l) = g.as_ref() else {
        return Json(out);
    };
    let c = &l.cluster;
    let s = |link, id: &str| l.peers.ago(id, link, now).map(|d| d.as_secs());
    let servers: Vec<_> = c
        .members
        .iter()
        .map(|m| {
            let me = m.id == c.me;
            let last = l.peers.last(&m.id);
            serde_json::json!({
                "id": m.id,
                "name": m.name,
                "addr": m.addr,
                "link": m.link,
                "weight": m.weight,
                "primary": m.id == c.primary,
                "me": me,
                "state": match me {
                    true if !lan_up(&HERE.lock().0) => State::LanDown,
                    true => State::Live,
                    false => l.peers.state(&m.id, now),
                },
                // Seconds since it was heard, per link; null = never.
                "lan_ago": s(Link::Lan, &m.id),
                "link_ago": s(Link::Direct, &m.id),
                "pcs": if me { Some(PCS.load(Ordering::Relaxed)) } else { last.map(|b| b.pcs) },
                "version": if me { Some(crate::VERSION) } else { last.map(|b| b.version.as_str()) },
            })
        })
        .collect();
    out["in"] = true.into();
    out["me"] = c.me.clone().into();
    out["role"] = serde_json::json!(c.role());
    out["term"] = c.term.into();
    out["code_left"] = l.invite.as_ref().map_or(0, |i| i.left(now)).into();
    out["servers"] = servers.into();
    Json(out)
}

/// POST /api/cluster/invite (owner) — a one-time code for one more server; the first one makes this server the primary
/// of a new cluster. A new code ends the one before.
#[utoipa::path(post, path = "/api/cluster/invite", tag = "Servers", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn invite(Extract(st): Extract<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    let _one = BUSY.lock().await;
    if secondary() {
        return Err(bad("only the primary can add a server"));
    }
    if let Some(why) = not_ready(&st) {
        return Err(bad(why));
    }
    if LIVE.lock().is_none() {
        let s = sockets().await.map_err(bad)?;
        let name = own_name();
        let me = Identity::make(&name).map_err(ise)?;
        let cert = crate::pwproof::hex(&me.sha);
        let hex = |n: usize| crate::pwproof::hex(&crate::auth::random32()[..n]);
        let c = Cluster::new(
            hex(16),
            hex(32),
            Member {
                id: cert[..16].to_string(),
                name,
                addr: own_addr(&st).ok_or_else(|| bad("this server has no address"))?,
                link: None,
                weight: 0,
                cert,
            },
        );
        enter(&st, c, me, s).map_err(ise)?;
        tracing::info!("cluster: made, this server is its primary");
    } else if let Some(e) = TROUBLE.lock().clone() {
        return Err(bad(e));
    }
    let code = join::new_code();
    let normal = join::normal(&code).ok_or_else(|| ise("code"))?;
    if let Some(l) = LIVE.lock().as_mut() {
        l.invite = Some(Invite::new(normal, Instant::now()));
    }
    Ok(Json(
        serde_json::json!({"code": code, "seconds": join::VALID_S}),
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = ClusterJoinBody)]
struct JoinBody {
    /// The primary's address.
    addr: String,
    code: String,
    /// This server's own machines and images may be given up.
    #[serde(default)]
    replace: bool,
}

/// POST /api/cluster/join (owner) — join the cluster of the primary at `addr`. 409: this server has machines or images
/// of its own; ask, then send `replace`.
#[utoipa::path(post, path = "/api/cluster/join", tag = "Servers", request_body = JoinBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain"), (status = 409, description = "This server has data of its own", body = String, content_type = "text/plain")))]
async fn join_web(
    Extract(st): Extract<SharedState>,
    Json(b): Json<JoinBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let _one = BUSY.lock().await;
    if LIVE.lock().is_some() {
        return Err(bad("this server is already in a cluster — leave it first"));
    }
    let to: Ipv4Addr = b
        .addr
        .trim()
        .parse()
        .map_err(|_| bad(format!("{:?} is not an IPv4 address", b.addr.trim())))?;
    let code = join::normal(&b.code).ok_or_else(|| bad("the code has 16 characters"))?;
    let own = own_addr(&st)
        .ok_or_else(|| bad("this server has no address yet — set it on the Network page first"))?;
    if to == own {
        return Err(bad(format!("{to} is this server's own address")));
    }
    if !crate::tls::on_subnet_of(&own.to_string(), &to.to_string()) {
        return Err(bad(format!("{to} is not on this server's network ({own})")));
    }
    let (machines, images) = (
        st.db.machines().map_err(ise)?.len(),
        st.db.images().map_err(ise)?.len() + crate::diskless::goldens(&st).len(),
    );
    if machines + images > 0 && !b.replace {
        return Err((
            StatusCode::CONFLICT,
            format!("this server has {machines} machine(s) and {images} image(s) of its own"),
        ));
    }
    // Before the code is used up: a port that is taken is found here.
    let s = sockets().await.map_err(bad)?;
    let name = own_name();
    let me = Identity::make(&name).map_err(ise)?;
    let mine = me.sha;
    let ask = |theirs| Ask::Join {
        proto: beat::PROTO,
        proof: crate::pwproof::hex(&join::proof(&code, Side::Joiner, &mine, &theirs)),
        name,
        addr: own,
    };
    let (a, theirs) = link::call(&me, SocketAddr::from((to, PORT)), None, ask)
        .await
        .map_err(|e| {
            bad(format!(
                "no primary answers there ({e}) — is the address right, and is a code shown on it?"
            ))
        })?;
    let c = match a {
        Answer::Joined {
            proof,
            cluster,
            key,
            list,
        } => {
            let id = crate::pwproof::hex(&mine)[..16].to_string();
            let known = |id: &str, sha: &[u8; 32]| {
                list.members
                    .iter()
                    .any(|m| m.id == id && m.cert == crate::pwproof::hex(sha))
            };
            let proof = crate::tls::parse_fingerprint(&proof).unwrap_or_default();
            if !join::proves(&code, Side::Primary, &proof, &mine, &theirs)
                || !known(&id, &mine)
                || !known(&list.primary, &theirs)
            {
                return Err(bad(
                    "the server that answered does not know the code: it is not the primary the code is from",
                ));
            }
            Cluster {
                id: cluster,
                key,
                me: id,
                primary: list.primary,
                term: list.term,
                rev: list.rev,
                start: 0,
                members: list.members,
            }
        }
        Answer::No { why } => return Err(bad(why)),
        _ => return Err(bad("the server that answered is not a primary")),
    };
    enter(&st, c, me, s).map_err(ise)?;
    st.db.set_config("dhcp_mode", "off").map_err(ise)?;
    restart_net(&st).await; // its DHCP server, if it had one, ends here
    tracing::info!("cluster: joined the one of {to}");
    Ok(ok())
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = ClusterServerBody)]
struct EditBody {
    id: String,
    /// 1-254, no two servers the same.
    weight: u8,
    /// Its address on the direct cable between the servers; null or "" = none.
    #[serde(default)]
    link: Option<String>,
}

/// On the primary: change the list.
fn as_primary<R>(
    st: &SharedState,
    f: impl FnOnce(&mut Cluster) -> Result<R, String>,
) -> Result<R, ApiError> {
    edit(st, |c| match c.role() {
        Role::Primary => f(c),
        Role::Secondary => Err("only the primary can change this".into()),
    })
    .map_err(bad)
}

/// POST /api/cluster/server (owner, on the primary) — a server's weight and direct link.
#[utoipa::path(post, path = "/api/cluster/server", tag = "Servers", request_body = EditBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn edit_web(
    Extract(st): Extract<SharedState>,
    Json(b): Json<EditBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let link = b.link.as_deref().map(str::trim).filter(|l| !l.is_empty());
    let link: Option<Ipv4Addr> = link
        .map(|l| {
            l.parse()
                .map_err(|_| bad(format!("{l:?} is not an IPv4 address")))
        })
        .transpose()?;
    as_primary(&st, |c| {
        let own = c.member(&c.me).ok_or(NOT_IN)?.addr.to_string();
        if let Some(a) = link
            && b.id == c.me
            && std::net::UdpSocket::bind((a, 0)).is_err()
        {
            return Err(format!("{a} is not an address of this server"));
        }
        c.edit(&b.id, b.weight, link, |a| {
            crate::tls::on_subnet_of(&own, &a.to_string())
        })
    })?;
    Ok(ok())
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = ClusterRemoveBody)]
struct RemoveBody {
    id: String,
}

/// POST /api/cluster/remove (owner, on the primary) — take a server out. It leaves by itself when it learns of it.
#[utoipa::path(post, path = "/api/cluster/remove", tag = "Servers", request_body = RemoveBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn remove_web(
    Extract(st): Extract<SharedState>,
    Json(b): Json<RemoveBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let m = as_primary(&st, |c| c.remove(&b.id))?;
    tracing::info!("cluster: {} ({}) removed", m.name, m.addr);
    Ok(ok())
}

/// POST /api/cluster/leave (owner) — this server goes on alone. A secondary tells its primary when it can (`told`:
/// false = it could not: remove it there). A primary can only end a cluster that has no other server.
#[utoipa::path(post, path = "/api/cluster/leave", tag = "Servers", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn leave_web(Extract(st): Extract<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    let _one = BUSY.lock().await;
    if leads_others() {
        return Err(bad("remove the other servers first"));
    }
    let (primary, me) = {
        let g = LIVE.lock();
        let l = g.as_ref().ok_or_else(|| bad(NOT_IN))?;
        let p = l.cluster.member(&l.cluster.primary).cloned();
        (p.filter(|p| p.id != l.cluster.me), l.identity.clone())
    };
    let mut told = true;
    if let Some(p) = primary {
        told = false;
        if let (Some(me), Some(pin)) = (me, crate::tls::parse_fingerprint(&p.cert)) {
            let to = SocketAddr::from((p.addr, PORT));
            match link::call(&me, to, Some(pin), |_| Ask::Leave).await {
                Ok((Answer::Ok | Answer::NotMember, _)) => told = true,
                Ok((a, _)) => tracing::warn!("cluster: leaving: {a:?}"),
                Err(e) => tracing::warn!("cluster: leaving: {e}"),
            }
        }
    }
    exit(&st).await.map_err(ise)?;
    tracing::info!("cluster: left");
    Ok(Json(serde_json::json!({"ok": true, "told": told})))
}

/// This module's routes for the OpenAPI document (openapi.rs).
#[derive(utoipa::OpenApi)]
#[openapi(paths(status, invite, join_web, edit_web, remove_web, leave_web))]
struct Api;

pub(crate) fn openapi() -> utoipa::openapi::OpenApi {
    <Api as utoipa::OpenApi>::openapi()
}
