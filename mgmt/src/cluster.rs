// cluster.rs — several Broom servers in one room (the Servers page). They join with a one-time code, keep one list of
// who is in the cluster, and tell each other every second that they are alive.
//   cluster/state.rs  the list, and which edits of it are allowed
//   cluster/join.rs   the one-time code
//   cluster/beat.rs   the heartbeat packet, and who is live
//   cluster/link.rs   TLS requests between the servers
//   cluster/data.rs   the shared data: every server has it
//   cluster/files.rs  the disks and images: every server has them (copy.rs one file, disk.rs a disk with versions)
// This file connects them to the sockets, the database and the web API.
//   cluster/route.rs  who answers DHCP, which PC belongs to which server, in what order a PC tries them
//   cluster/tell.rs   what servers tell each other for that; cluster/bases.rs  a PC's own set-up on two servers
//   cluster/lead.rs   which server is the primary: the decision; cluster/role.rs  what a change of it takes
//   cluster/update.rs a new release of Broom on all servers, one after the other
// - One server is the primary: it answers DHCP and its list is the one that counts. The others are secondaries: they
//   listen for DHCP too, and one of them answers while no PC can count on the primary. When it stays away, one of them
//   becomes the primary.
// - A server in no cluster opens no port and sends nothing.
use axum::{
    Json, Router,
    extract::State as Extract,
    http::StatusCode,
    routing::{get, post},
};
use parking_lot::Mutex;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use tokio::net::TcpListener;

mod bases;
mod beat;
mod copy;
mod data;
mod disk;
pub(crate) mod files;
mod join;
mod lead;
mod link;
pub(crate) mod pcs;
mod role;
mod route;
mod seal;
mod state;
mod tell;
pub(crate) mod update;

use crate::SharedState;
use crate::api::{ApiError, bad, ise, ok};
use crate::db::Mode;
use beat::{Beat, Link, Packet, Peers, State};
pub(crate) use data::{before_change, settle};
use join::{Invite, Side};
use link::{Answer, Ask, Identity};
use state::{Cluster, Followed, Member, Role};
pub(crate) use tell::{agent_elsewhere, answers_dhcp, order_for, pool_part, rename_group, servers};

/// UDP: heartbeats. TCP: requests.
const PORT: u16 = 7790;
const KEY: &str = "cluster";
const NOT_IN: &str = "this server is not in a cluster";
/// How often a secondary asks a primary it does not hear whether it is still a member.
const ASK_AGAIN: Duration = Duration::from_secs(10);
/// The longest that question may take: one that is off must not hold up the news of the others.
const ASK_FOR: Duration = Duration::from_secs(4);

/// The cluster this server is in, while it runs.
struct Live {
    cluster: Cluster,
    /// For the primary: it is one without doubt. Not while it starts, nor once it heard of a later one (lead.rs).
    sure: bool,
    /// The start number in its heartbeats: `cluster.start`, or higher (Beat::heard).
    start: u64,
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
/// The heartbeat's thread, and what ends it.
static HEART: Mutex<Option<(Arc<AtomicBool>, std::thread::JoinHandle<()>)>> = Mutex::new(None);
/// Why the port could not be opened, for the page.
static TROUBLE: Mutex<Option<String>> = Mutex::new(None);
/// PCs this server serves, counted by `watch`.
static PCS: AtomicU32 = AtomicU32::new(0);
/// PCs it could serve (route::room), read by `watch`.
static ROOM: AtomicU32 = AtomicU32::new(0);
/// This server is going down on purpose: its heartbeats say so.
static LEAVING: AtomicBool = AtomicBool::new(false);
/// This server's boot interface and address, read by `watch`.
static HERE: Mutex<(String, Option<Ipv4Addr>)> = Mutex::new((String::new(), None));
/// The address of everybody on the PCs' network, read by `watch`.
static EVERYBODY: Mutex<Option<Ipv4Addr>> = Mutex::new(None);
/// How far this server's clock is ahead of each other one's, in seconds, as it was heard last.
static AHEAD: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);
/// Clocks this far apart are said, in seconds.
const CLOCKS: i64 = 120;

/// The time for DHCP leases: that of the server whose clock is furthest behind. The ends of the leases are written by
/// all of them, and a server whose clock is ahead would take the ones that still run for ended.
pub(crate) fn lease_now() -> u64 {
    let ahead = AHEAD.lock();
    crate::now_secs().saturating_sub(behind(ahead.iter().flatten().map(|(_, s)| *s)))
}

/// How far to go back for that, from how far this clock is ahead of each other one. A clock that is wrong by more than a
/// day is not followed: once it is right again, all leases would have ended.
fn behind(ahead: impl Iterator<Item = i64>) -> u64 {
    let near = ahead.filter(|s| *s < 86_400);
    near.max().unwrap_or(0).max(0) as u64
}

/// It is the primary, and no other one is.
fn leads(l: &Live) -> bool {
    l.cluster.role() == Role::Primary && l.sure
}

/// This server is in a cluster and not its primary now: another one is, or it does not know yet.
pub(crate) fn secondary() -> bool {
    LIVE.lock().as_ref().is_some_and(|l| !leads(l))
}

/// The list as this server has it, with its signature, or that of the primary it is from.
fn sealed(l: &Live) -> (state::List, Option<seal::Seal>) {
    let list = l.cluster.list();
    if l.cluster.role() == Role::Secondary {
        return (list, l.cluster.seal.clone());
    }
    let own = l.identity.as_ref().filter(|_| leads(l));
    let s = own.and_then(|me| {
        let s = seal::seal(me, &list);
        s.inspect_err(|e| tracing::error!("cluster: {e}")).ok()
    });
    (list, s)
}

/// The answer to a server that is not in the list, whose certificate has SHA-256 `cert`.
fn not_member(c: &Cluster, cert: &str) -> Answer {
    let gone = c.gone.iter().any(|id| cert.starts_with(id.as_str()));
    Answer::NotMember { gone }
}

/// Servers that send heartbeats of this cluster, are not in this one's list and were not removed: where they are.
static UNKNOWN: Mutex<Option<HashMap<String, Ipv4Addr>>> = Mutex::new(None);

/// Server `id` is not there now.
fn away(id: &str) -> bool {
    LIVE.lock().as_ref().is_none_or(|l| l.peers.absent(id))
}

/// The primary of a cluster with other servers in it: they count on its DHCP.
pub(crate) fn leads_others() -> bool {
    LIVE.lock()
        .as_ref()
        .is_some_and(|l| leads(l) && l.cluster.members.len() > 1)
}

/// When this primary took the role from another server (unix seconds). 0 = it always had it, or it has not.
pub(crate) fn led_since() -> u64 {
    let g = LIVE.lock();
    let l = g.as_ref().filter(|l| leads(l));
    l.map_or(0, |l| l.cluster.since)
}

/// On a secondary: the primary's address.
pub(crate) fn primary_of() -> Option<Ipv4Addr> {
    let g = LIVE.lock();
    let l = g.as_ref()?;
    if l.cluster.role() == Role::Primary {
        return None;
    }
    let p = l.cluster.member(&l.cluster.primary)?;
    Some(l.peers.last(&p.id).map_or(p.addr, |b| b.addr))
}

/// What a signed-in user can change on a secondary too: things of this server itself. An entry ending in '/' stands for
/// everything below it. /api/dhcp takes only this server's own settings there (settings.rs).
const OWN: &[&str] = &[
    "/api/cluster/",
    "/api/password/again",
    "/api/dhcp",
    "/api/hostnet/",
    "/api/volumes/folder",
    "/api/volumes/format",
    "/api/volumes/priority",
    "/api/volumes/remove",
    "/api/diskless/volume",
    "/api/update/",
    "/api/config/tls",
    "/api/config/zram-reserve",
    "/api/config/golden-streams",
    "/api/vm/size",
    // Ending what ran here when it joined.
    "/api/vm/stop",
    "/api/onboard/cancel",
    "/api/diag/cancel",
    "/api/packages/install",
    "/api/notices/dismiss",
    "/api/bench/server",
    "/api/bench/request",
    "/api/power",
    "/api/wake",
];

/// What an owner can only do shortly after giving the password (auth.rs): servers in, out and in charge.
pub(crate) const ASKS_AGAIN: &[&str] = &[
    "/api/cluster/invite",
    "/api/cluster/join",
    "/api/cluster/server",
    "/api/cluster/remove",
    "/api/cluster/leave",
    "/api/cluster/primary",
    "/api/cluster/update",
];

/// Why the change at `path` cannot be made on this server. None = it can.
pub(crate) fn refuses(path: &str) -> Option<String> {
    let own = |o: &&str| match o.ends_with('/') {
        true => path.starts_with(*o),
        false => path == *o,
    };
    if OWN.iter().any(own) {
        return None;
    }
    if let Some(p) = primary_of() {
        return Some(format!(
            "this server is a secondary: make the change on the primary, {p}"
        ));
    }
    if secondary() {
        return Some(ASKING.into());
    }
    role::handing().then(|| "another server becomes the primary now: try again in a moment".into())
}

const ASKING: &str = "this server asks the others first whether there is another primary: try again in a few seconds";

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

/// What the database of a server with this role does with shared data.
fn mode_of(c: &Cluster) -> Mode {
    match c.role() {
        Role::Primary => Mode::Leads,
        Role::Secondary => Mode::Follows,
    }
}

/// At its start a primary asks the others whether there is another one now. Nobody else → no question.
fn sure_at_start(c: &Cluster) -> bool {
    c.role() == Role::Primary && c.members.len() < 2
}

fn set_mode(st: &SharedState, m: Mode) -> Result<(), String> {
    st.db.set_mode(m)?;
    *AHEAD.lock() = None;
    data::reset();
    files::reset();
    tell::reset();
    update::reset();
    bases::reset();
    data::note_head(st);
    Ok(())
}

// ---------- start and end ----------

/// At start, before DHCP: which cluster this server is in, and as whom.
pub fn load(st: &SharedState) {
    let mode = |m| {
        if let Err(e) = set_mode(st, m) {
            tracing::error!("cluster: {e}");
        }
    };
    let saved = st.db.get_config(KEY, "");
    if saved.is_empty() {
        return mode(Mode::Alone);
    }
    let mut c: Cluster = match serde_json::from_str(&saved) {
        Ok(c) => c,
        Err(e) => {
            mode(Mode::Alone); // turns a secondary's DHCP server off: no second one in the room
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
    // Its first copy replaces what it has. Joining kept that in a file, but a version before there was any copying did
    // not, nor did one that was cut off in between.
    if c.role() == Role::Secondary && st.db.mode() == Mode::Alone {
        match keep(st) {
            Ok(name) => tracing::info!("cluster: the database from before the first copy: {name}"),
            Err(e) => tracing::error!("cluster: the old database could not be kept: {e}"),
        }
    }
    let sure = sure_at_start(&c);
    if sure || c.role() == Role::Secondary || st.db.mode() == Mode::Alone {
        mode(mode_of(&c));
    }
    if !sure {
        mode(Mode::Follows);
    }
    let identity = Identity::load(&dir())
        .inspect_err(|e| *TROUBLE.lock() = Some(e.clone()))
        .ok()
        .map(Arc::new);
    *LIVE.lock() = Some(Live {
        start: c.start,
        cluster: c,
        sure,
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
                if !TASKS.lock().is_empty() {
                    return; // left meanwhile, and in another one that runs
                }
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
    let udp = UdpSocket::bind(at).map_err(e)?;
    udp.set_read_timeout(Some(BREATH)).map_err(e)?;
    udp.set_write_timeout(Some(BREATH)).map_err(e)?;
    udp.set_broadcast(true).map_err(e)?;
    // Room for what comes while this server hangs for a moment, or while somebody floods the port.
    let _ = socket2::SockRef::from(&udp).set_recv_buffer_size(4 << 20);
    Ok((udp, TcpListener::bind(at).await.map_err(e)?))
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
    let member = |who| caller(&who).is_some();
    let server = |ip| {
        let g = LIVE.lock();
        let l = g.as_ref();
        l.is_some_and(|l| {
            let of = |m| data::addresses(l, m).into_iter().any(|a| ip == a);
            l.cluster.others().any(of)
        })
    };
    let served = link::serve(tcp, me, member, server, move |who, ask| {
        let st = st2.clone();
        async move {
            match ask {
                Ask::Screen { mac, start, thumb } if caller(&who).is_some() => {
                    pcs::shown(&mac, start, thumb).await
                }
                ask => answer(st, who, ask).await.into(),
            }
        }
    })?;
    let stop = Arc::new(AtomicBool::new(false));
    let (stop2, id) = (stop.clone(), c.id.clone());
    let thread = std::thread::Builder::new()
        .name("heartbeat".into())
        .spawn(move || heartbeat(&udp, &key, &id, &stop2))
        .map_err(|e| e.to_string())?;
    *HEART.lock() = Some((stop, thread));
    let mut t = TASKS.lock();
    t.push(tokio::spawn(served));
    t.push(tokio::spawn(watch(st.clone())));
    t.push(tokio::spawn(follow(st.clone(), me.clone())));
    t.push(tokio::spawn(tell::watch(st.clone(), me.clone())));
    t.push(tokio::spawn(bases::fetch(st.clone(), me.clone())));
    t.push(tokio::spawn(role::watch(st.clone(), me.clone())));
    match c.role() {
        Role::Secondary => role::copy_from_primary(st, me),
        Role::Primary => role::get_lacking(st, me),
    }
    *TROUBLE.lock() = None;
    on_stop();
    Ok(())
}

/// systemd stops a service with SIGTERM: say goodbye before going. Once per process; the signal then does what it
/// would have done.
fn on_stop() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use tokio::signal::unix::{SignalKind, signal};
        let mut s = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(e) => return tracing::error!("cluster: SIGTERM: {e}"),
        };
        tokio::spawn(async move {
            s.recv().await;
            let _ = tokio::task::spawn_blocking(bye).await;
            // SAFETY: plain calls; the default action of SIGTERM ends this process.
            unsafe {
                libc::signal(libc::SIGTERM, libc::SIG_DFL);
                libc::raise(libc::SIGTERM);
            }
        });
    });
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
        if let Err(e) = set_mode(st, mode_of(&c)) {
            let _ = st.db.set_config(KEY, "");
            return Err(e);
        }
        *LIVE.lock() = Some(Live {
            start: c.start,
            sure: c.role() == Role::Primary,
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
    // Saved first: when that fails, it is still a whole member.
    {
        let _one = EDIT.lock();
        let saved = st.db.get_config(KEY, "");
        st.db.set_config(KEY, "")?;
        if let Err(e) = set_mode(st, Mode::Alone) {
            let _ = st.db.set_config(KEY, &saved);
            return Err(e);
        }
        *LIVE.lock() = None;
    }
    role::stop_copying().await;
    let tasks = std::mem::take(&mut *TASKS.lock());
    for t in tasks {
        t.abort();
        let _ = t.await;
    }
    let heart = HEART.lock().take();
    if let Some((stop, thread)) = heart {
        stop.store(true, Ordering::Relaxed);
        let _ = tokio::task::spawn_blocking(move || thread.join()).await;
    }
    *TROUBLE.lock() = None;
    files::forget();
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

/// The network card to the PCs is on and has a link. Unknown (no card named) = yes; a card that is gone = no.
/// Asked with an ioctl: the file under /sys can wait for whoever is changing the network's settings.
fn lan_up(iface: &str) -> bool {
    use std::os::fd::AsRawFd;
    if iface.is_empty() {
        return true;
    }
    let Ok(s) = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)) else {
        return true;
    };
    // SAFETY: an all-zero ifreq is a valid one; the name is cut to leave its last byte 0; the kernel fills ifru_flags,
    // which is read only after it said so.
    unsafe {
        let mut r: libc::ifreq = std::mem::zeroed();
        for (to, from) in r.ifr_name[..libc::IFNAMSIZ - 1]
            .iter_mut()
            .zip(iface.bytes())
        {
            *to = from as libc::c_char;
        }
        libc::ioctl(s.as_raw_fd(), libc::SIOCGIFFLAGS as _, &mut r) == 0
            && libc::c_int::from(r.ifr_ifru.ifru_flags) & libc::IFF_RUNNING != 0
    }
}

/// How often changes that nobody needs any more are dropped.
const TRIM: Duration = Duration::from_secs(600);
/// The longest the heartbeat's thread waits for a packet before it looks at the time.
const BREATH: Duration = Duration::from_millis(200);

/// The heartbeat, on a thread of its own: the web's and DHCP's work waits for the database, and with it every worker
/// of the runtime can — a server whose disk is busy is slow, not dead. Nothing here touches the database, and LIVE is
/// only held for moments.
fn heartbeat(udp: &UdpSocket, key: &[u8; 32], cluster: &str, stop: &AtomicBool) {
    let (mut seq, mut next, mut empty) = (0, Instant::now(), Instant::now());
    let mut buf = [0u8; 2048];
    while !stop.load(Ordering::Relaxed) {
        let got = udp.recv_from(&mut buf).ok();
        if let Some((n, _)) = got {
            hear(key, cluster, &buf[..n]);
        }
        let now = Instant::now();
        if LEAVING.load(Ordering::Relaxed) {
            next = next.min(now); // several, quickly: one may be lost
        }
        // Time counts only once the packets that waited were read — or a flood of them would stop it.
        if got.is_none() || now.duration_since(empty) >= Duration::from_millis(500) {
            empty = now;
            if let Some(l) = LIVE.lock().as_mut() {
                l.peers.listened(now);
            }
        }
        if now >= next {
            next = (next + Duration::from_secs(1)).max(now);
            seq += 1;
            speak(udp, key, seq);
        }
    }
}

/// A heartbeat to every other server, over the LAN and the direct cable.
fn speak(udp: &UdpSocket, key: &[u8; 32], seq: u64) {
    let (iface, addr) = HERE.lock().clone();
    let lan = lan_up(&iface);
    let mut out = Vec::new();
    if let Some(l) = LIVE.lock().as_ref()
        && let Some(me) = l.cluster.member(&l.cluster.me)
    {
        let c = &l.cluster;
        let everybody = *EVERYBODY.lock();
        for m in c.others() {
            let direct = m.link.filter(|_| me.link.is_some());
            // One that is not heard may have another address now, as this server may.
            let lost = everybody.filter(|_| !l.peers.over(&m.id, Link::Lan));
            let lan_to = [m.addr]
                .into_iter()
                .chain(lost)
                .map(|a| (Link::Lan, Some(a)));
            for (link, to) in lan_to.chain([(Link::Direct, direct)]) {
                let Some(to) = to else {
                    continue;
                };
                let b = Beat {
                    proto: beat::PROTO,
                    cluster: c.id.clone(),
                    id: c.me.clone(),
                    to: m.id.clone(),
                    start: l.start,
                    seq,
                    heard: l.peers.started(&m.id),
                    hears: l.peers.heard(&m.id),
                    link,
                    term: c.term,
                    primary: leads(l),
                    weight: me.weight,
                    rev: c.rev,
                    data: data::head(),
                    addr: addr.unwrap_or(me.addr),
                    lan,
                    pcs: PCS.load(Ordering::Relaxed),
                    room: ROOM.load(Ordering::Relaxed),
                    led: (leads(l) && lan) || l.peers.primary_heard(),
                    waits: role::waits(),
                    leaving: LEAVING.load(Ordering::Relaxed),
                    now: crate::now_secs(),
                    version: crate::VERSION.into(),
                };
                out.push((to, b));
            }
        }
    }
    for (to, b) in out {
        // An error (no route, cable out) is the other side's silence: it is seen there.
        let _ = udp.send_to(&beat::seal(key, &b), (to, PORT));
    }
}

fn hear(key: &[u8; 32], cluster: &str, raw: &[u8]) {
    let Some(p) = beat::open(key, cluster, raw) else {
        return;
    };
    let (id, heard) = match &p {
        Packet::Beat(b) => (&b.id, b.heard),
        Packet::Newer { id, .. } => (id, 0),
    };
    let mut g = LIVE.lock();
    let Some(l) = g.as_mut() else { return };
    if l.cluster.member(id).is_none() {
        // This server missed that it joined (seal.rs).
        if let Packet::Beat(b) = &p
            && !l.cluster.gone.contains(id)
        {
            let mut u = UNKNOWN.lock();
            let u = u.get_or_insert_default();
            if u.len() < 64 {
                u.insert(b.id.clone(), b.addr);
            }
        }
        return;
    }
    if let Packet::Beat(b) = &p
        && b.to != l.cluster.me
    {
        return;
    }
    if *id != l.cluster.me {
        if heard > l.start {
            l.start = heard + 1;
        }
        // Said now, not recorded earlier.
        if let Packet::Beat(b) = &p
            && b.now != 0
            && b.heard == l.start
        {
            let ahead = crate::now_secs() as i64 - b.now as i64;
            AHEAD
                .lock()
                .get_or_insert_default()
                .insert(b.id.clone(), ahead);
        }
        l.peers.hear(p, l.start);
    }
}

/// Tell the others that this server goes down now, on purpose: they serve its PCs at once, and wait for it to come
/// back. Blocking, for a moment.
pub fn bye() {
    if HEART.lock().is_none() {
        return;
    }
    LEAVING.store(true, Ordering::Relaxed);
    std::thread::sleep(3 * BREATH);
}

/// It did not go down after all.
pub fn stays() {
    LEAVING.store(false, Ordering::Relaxed);
}

/// What needs the database or may take a while, away from the heartbeat: this server's address and PCs, news of the
/// others, and on the primary the list following a server's new address.
async fn watch(st: SharedState) {
    let mut said = String::new();
    let mut trim = Instant::now();
    loop {
        let due = trim.elapsed() >= TRIM;
        if due {
            trim = Instant::now();
        }
        let st = st.clone();
        let mut e = std::mem::take(&mut said);
        said = tokio::task::spawn_blocking(move || {
            look(&st, &mut e);
            if due {
                if let Err(e) = st.db.trim_journal() {
                    tracing::error!("cluster: {e}");
                }
                if let Ok(l) = st.db.asides() {
                    let named: Vec<String> = l.into_iter().map(|a| a.file).collect();
                    tidy(crate::home(), &named);
                }
            }
            e
        })
        .await
        .unwrap_or_default();
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

fn look(st: &SharedState, said: &mut String) {
    data::note_head(st);
    // A start number raised by the heartbeat is kept.
    let start = LIVE.lock().as_ref().map_or(0, |l| l.start);
    if let Err(e) = edit(st, |c| {
        c.start = c.start.max(start);
        Ok(())
    }) {
        tracing::debug!("cluster: {e}");
    }
    let iface = st.db.get_config("dhcp_iface", "");
    let link = crate::sysmon::boot_link(&iface);
    let mbit = link.as_ref().and_then(|(_, s)| *s);
    ROOM.store(
        route::room(mbit, crate::sysmon::mem_total()),
        Ordering::Relaxed,
    );
    let iface = link.map_or(iface, |(i, _)| i);
    let own = own_addr(st);
    *HERE.lock() = (iface, own);
    let mask = st.db.get_config("dhcp_netmask", "255.255.255.0");
    let mask = mask.trim().parse::<Ipv4Addr>().ok();
    *EVERYBODY.lock() = own.zip(mask).map(|(a, m)| a | !m);
    PCS.store(pcs(st, own), Ordering::Relaxed);

    say_wrong(st);
    let (news, moved) = {
        let mut g = LIVE.lock();
        let Some(l) = g.as_mut() else {
            return;
        };
        let ids: Vec<String> = l.cluster.others().map(|m| m.id.clone()).collect();
        let news: Vec<_> = l
            .peers
            .changes(&ids)
            .into_iter()
            .filter_map(|(id, was, is)| Some((l.cluster.member(&id)?.clone(), was, is)))
            .collect();
        let mut moved: Vec<(String, Ipv4Addr)> = Vec::new();
        if leads(l) {
            moved.extend(own.map(|a| (l.cluster.me.clone(), a)));
            for id in ids {
                if matches!(l.peers.state(&id), State::Live | State::LanDown)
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
            State::Leaving => {
                tracing::info!("{who} is restarting");
                continue;
            }
            State::Live if matches!(was, State::Silent | State::LanDown | State::Leaving) => {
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
    tell::note_dhcp(st);
    if let Err(e) = tell::settle_homes(st) {
        tracing::error!("cluster: homes: {e}");
    }
}

/// Say once what is wrong with a server for longer than a moment: its clock, or that there are two of it.
fn say_wrong(st: &SharedState) {
    static SAID: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let ahead = AHEAD.lock().clone().unwrap_or_default();
    let mut now = Vec::new();
    if let Some(l) = LIVE.lock().as_ref() {
        for m in l.cluster.others() {
            let s = ahead.get(&m.id).copied().unwrap_or(0);
            if s.abs() > CLOCKS {
                let (n, how) = (s.abs() / 60, if s > 0 { "behind" } else { "ahead of" });
                let e = format!(
                    "Servers: the clock of {} is {n} minutes {how} this server's. Set both by the network (NTP): the \
                     times of leases, schedules and lists are not right.",
                    m.name
                );
                now.push((format!("cluster:clock:{}", m.id), e));
            }
            if l.peers.twin(&m.id) {
                let e = format!(
                    "Servers: two machines run as {} ({}): the disk of one is a copy of the other's. Switch the copy \
                     off, or install Broom anew on it.",
                    m.name, m.addr
                );
                now.push((format!("cluster:twin:{}", m.id), e));
            }
        }
    }
    let mut said = SAID.lock();
    let said = said.get_or_insert_default();
    said.retain(|k| now.iter().any(|(n, _)| n == k));
    for (k, e) in now {
        if said.insert(k.clone()) {
            crate::notices::warn(st, &k, &e);
        }
    }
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
    let agents: Vec<String> = crate::vnc::agents_here().into_iter().map(|a| a.0).collect();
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

/// A secondary keeps the primary's list: asked for when a heartbeat shows another number or another primary. And every
/// ASK_AGAIN each server that is not heard is asked: a primary does not send to one it removed.
async fn follow(st: SharedState, me: Arc<Identity>) {
    let mut asked: Option<Instant> = None;
    let mut met = HashMap::new();
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        meet_unknown(&st, &me, &mut met).await;
        let ids = to_ask(asked);
        if ids.is_empty() {
            continue;
        }
        asked = Some(Instant::now());
        let each = ids.iter().map(|id| {
            let ask = data::ask_member(&me, id, || Ask::List);
            async move { (id, tokio::time::timeout(ASK_FOR, ask).await) }
        });
        for (id, a) in futures_util::future::join_all(each).await {
            let r = match a {
                Ok(Ok((Answer::List(l, seal), _))) => {
                    let (st, id) = (st.clone(), id.clone());
                    tokio::task::spawn_blocking(move || edit(&st, |c| Ok(news(c, &id, &l, seal))))
                        .await
                        .unwrap_or_else(|e| Err(e.to_string()))
                }
                Ok(Ok((Answer::NotMember { gone: true }, _))) => Ok(Followed::Gone),
                Ok(Ok((a, _))) => {
                    tracing::debug!("cluster: {id}: {a:?}");
                    continue;
                }
                Ok(Err(e)) => {
                    tracing::debug!("cluster: {e}");
                    continue;
                }
                Err(_) => continue,
            };
            match r {
                Ok(Followed::Gone) => {
                    // Not in this task: leaving ends it.
                    tokio::spawn(removed(st));
                    return;
                }
                Ok(Followed::Changed) => tracing::info!("cluster: new list of servers"),
                Ok(Followed::Same | Followed::Unknown) => {}
                Err(e) => tracing::error!("cluster: {e}"),
            }
        }
    }
}

/// Server `id` sent `l`. Only a secondary takes one, and never an earlier primary's. From another secondary only a later
/// one than its own: the role may have gone to a server that this one does not know.
fn news(c: &mut Cluster, id: &str, l: &state::List, seal: Option<seal::Seal>) -> Followed {
    let good = match l.primary == id {
        true => l.term >= c.term,
        false => (l.term, l.rev) > (c.term, c.rev),
    };
    if c.role() == Role::Primary || !good {
        return Followed::Same;
    }
    c.follow(l, seal)
}

/// Ask the servers this one does not know for the primary's word that they belong to the cluster. `met`: when each was
/// asked last.
async fn meet_unknown(st: &SharedState, me: &Identity, met: &mut HashMap<String, Instant>) {
    let l = UNKNOWN.lock().take().unwrap_or_default();
    met.retain(|_, t| t.elapsed() < ASK_AGAIN);
    for (id, at) in l {
        if met.contains_key(&id) {
            continue;
        }
        met.insert(id.clone(), Instant::now());
        let ask = link::call(me, (at, PORT).into(), None, |_| Ask::Seal);
        let a = tokio::time::timeout(ASK_FOR, ask).await;
        let Ok(Ok((Answer::Seal(words), _))) = a else {
            tracing::debug!("cluster: {id} ({at}) is unknown here and shows nothing: {a:?}");
            continue;
        };
        let st = st.clone();
        // An earlier primary's list may name the later one. Not `any`: it would stop at the first that is new.
        let all = move |c: &mut Cluster| Ok(words.iter().filter(|s| c.catch_up(s)).count() > 0);
        let r = tokio::task::spawn_blocking(move || edit(&st, all)).await;
        match r.unwrap_or_else(|e| Err(e.to_string())) {
            Ok(true) => {
                tracing::warn!("cluster: {id} ({at}) had joined without this server's knowledge")
            }
            Ok(false) => {}
            Err(e) => tracing::error!("cluster: {e}"),
        }
    }
}

/// The servers to ask for their list now.
fn to_ask(asked: Option<Instant>) -> Vec<String> {
    let g = LIVE.lock();
    let Some(l) = g.as_ref() else {
        return Vec::new();
    };
    let c = &l.cluster;
    if c.role() == Role::Secondary {
        let top = c.others().filter(|m| l.peers.claims(&m.id));
        let top = top.filter_map(|m| l.peers.last(&m.id));
        if let Some(b) = top.max_by_key(|b| (b.term, b.weight, &b.id)) {
            let new = (&b.id, b.term, b.rev) != (&c.primary, c.term, c.rev);
            return match new && b.term >= c.term {
                true => vec![b.id.clone()],
                false => Vec::new(),
            };
        }
    }
    if asked.is_some_and(|t| t.elapsed() < ASK_AGAIN) {
        return Vec::new();
    }
    // Nobody it hears is the primary, but one has a later list: from a primary this server does not know.
    let later = |id: &str| {
        let b = l.peers.last(id);
        c.role() == Role::Secondary && b.is_some_and(|b| (b.term, b.rev) > (c.term, c.rev))
    };
    let ask = c.others().filter(|m| !l.peers.heard(&m.id) || later(&m.id));
    ask.map(|m| m.id.clone()).collect()
}

/// The certificate and addresses of server `id`.
fn member_at(l: &Live, id: &str) -> Option<([u8; 32], Vec<Ipv4Addr>)> {
    let m = l.cluster.member(id)?;
    Some((
        crate::tls::parse_fingerprint(&m.cert)?,
        data::addresses(l, m),
    ))
}

/// The primary removed this server.
async fn removed(st: SharedState) {
    let _one = BUSY.lock().await;
    if LIVE.lock().is_none() {
        return;
    }
    // Also one that was a primary itself, cut off from the others: it leaves like a secondary, without a DHCP server.
    if let Err(e) = data::blocking(&st, |st| st.db.set_mode(Mode::Follows)).await {
        return tracing::error!("cluster: leaving: {e}");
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

/// The id of the member whose certificate has SHA-256 `who`.
fn caller(who: &[u8; 32]) -> Option<String> {
    let cert = crate::pwproof::hex(who);
    let g = LIVE.lock();
    let m = g
        .as_ref()?
        .cluster
        .members
        .iter()
        .find(|m| m.cert == cert)?;
    Some(m.id.clone())
}

/// A request of another server, whose certificate has SHA-256 `who`.
async fn answer(st: SharedState, who: [u8; 32], ask: Ask) -> Answer {
    match (ask, caller(&who)) {
        (Ask::Changes(after), Some(id)) if !secondary() => data::changes(st, id, after).await,
        // Handing over: nothing more is stored here. They come again, to the new primary.
        (Ask::Reports(l), Some(_)) if !secondary() && !role::handing() => {
            data::reports(st, l).await
        }
        (Ask::Things { have }, Some(id)) if !secondary() => {
            tokio::task::spawn_blocking(move || files::things(&st, &id, have))
                .await
                .unwrap_or_else(|e| Answer::No { why: e.to_string() })
        }
        (Ask::Meet { trail, disks, seal }, Some(id)) if !secondary() && !role::handing() => {
            tokio::task::spawn_blocking(move || {
                if let Some(s) = seal
                    && edit(&st, |c| Ok(c.catch_up(&s))) == Ok(true)
                {
                    tracing::info!("cluster: the list of servers was changed on {id} meanwhile");
                }
                role::compared(&st, &id, &trail, &disks)
            })
            .await
            .unwrap_or_else(|e| Answer::No { why: e.to_string() })
        }
        (Ask::Lead { term, head }, Some(id)) => role::given(st, id, term, head).await,
        (Ask::AsideDone { id }, Some(_)) => {
            match data::blocking(&st, move |st| st.db.aside_done(id)).await {
                Ok(()) => Answer::Ok,
                Err(why) => Answer::No { why },
            }
        }
        (Ask::Update { tag }, Some(id)) => {
            let of = |l: &Live| l.cluster.role() == Role::Secondary && l.cluster.primary == id;
            let its = LIVE.lock().as_ref().is_some_and(of);
            match its {
                true => data::blocking(&st, move |_| Ok(update::told(tag)))
                    .await
                    .unwrap_or_else(|why| Answer::No { why }),
                false => Answer::No {
                    why: "it knows another primary".into(),
                },
            }
        }
        (Ask::Own, Some(_)) => {
            let me = LIVE.lock().as_ref().map(|l| l.cluster.me.clone());
            tell::answer(&me.unwrap_or_default())
        }
        (Ask::Tell(l), Some(_)) => Answer::Told(
            l.iter()
                .map(|(mac, cmd)| crate::vnc::command(mac, cmd))
                .collect(),
        ),
        (Ask::Thing { kind, name }, Some(_)) => {
            tokio::task::spawn_blocking(move || files::thing(&st, kind, name))
                .await
                .unwrap_or_else(|e| Answer::No { why: e.to_string() })
        }
        (Ask::Part { what, mine }, Some(_)) if what.any || !secondary() => {
            tokio::task::spawn_blocking(move || files::piece(&st, &what, &mine))
                .await
                .unwrap_or_else(|e| Answer::No { why: e.to_string() })
        }
        (ask, _) => tokio::task::spawn_blocking(move || answer_short(&st, who, ask))
            .await
            .unwrap_or_else(|e| Answer::No { why: e.to_string() }),
    }
}

/// The requests about the cluster itself.
fn answer_short(st: &SharedState, who: [u8; 32], ask: Ask) -> Answer {
    let no = |why: String| Answer::No { why };
    let Some((c, leads)) = (LIVE.lock().as_ref()).map(|l| (l.cluster.clone(), leads(l))) else {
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
        Ask::List if caller.is_some() => {
            let l = LIVE.lock().as_ref().map(sealed);
            l.map_or_else(|| no(NOT_IN.into()), |(l, s)| Answer::List(l, s))
        }
        Ask::Seal if caller.is_some() => Answer::Seal(c.words()),
        Ask::Leave if caller.is_some() && leads && !role::handing() => {
            let m = caller.expect("checked");
            match edit(st, |c| c.remove(&m.id)) {
                Ok(m) => {
                    tracing::info!("cluster: {} ({}) left", m.name, m.addr);
                    Answer::Ok
                }
                Err(e) => no(e),
            }
        }
        _ if leads && caller.is_none() => not_member(&c, &cert),
        _ => no("this server is not the primary".into()),
    }
}

/// Said once, when a cluster is made.
const OLD_GOLDENS: &str = "Servers: a golden made before this version of Broom only finds the server it was installed \
    from. Windows: start its maintenance once, shut down and Save. Linux: run the install line of the Diskless page in \
    it again, then Save. Until then its PCs start without their name and Remote agent while that server is off.";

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
    if secondary() || role::handing() {
        return Err("that server is not the primary at this moment — try again in a minute".into());
    }
    if let Some(why) = not_ready(st) {
        return Err(format!("the primary cannot take a server now: {why}"));
    }
    if proto != beat::PROTO {
        return Err("the two servers run different versions of Broom — update both first".into());
    }
    let own = c.member(&c.me).ok_or(NOT_IN)?;
    let mine = crate::tls::parse_fingerprint(&own.cert).ok_or("certificate fingerprint")?;
    let proof = crate::pwproof::unhex(proof).unwrap_or_default();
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
        // Its own DHCP server gave that address away and would take it back: a server's is never handed out.
        let now = lease_now() as i64;
        let leases = st.db.leases().map_err(|e| e.to_string())?;
        if leases.iter().any(|l| {
            l.ip.as_deref() == Some(&*addr.to_string())
                && l.expires > now
                && !l.mac.starts_with("declined-")
        }) {
            return Err(format!(
                "{addr} was given out by DHCP — give the new server a fixed address outside the DHCP range first (its \
                 Network page), then join with the same code"
            ));
        }
        let first = c.members.len() == 1;
        edit(st, |c| c.admit(m.clone()))?;
        let l = LIVE.lock().as_ref().map(sealed).ok_or(NOT_IN)?;
        if first && !crate::diskless::goldens(st).is_empty() {
            crate::notices::warn(st, "cluster:goldens", OLD_GOLDENS);
        }
        if !first && !st.db.machines().unwrap_or_default().is_empty() {
            let e = format!(
                "Servers: {} joined. The PCs stay with the servers they have: press \"Share the PCs out again\" on the \
                 Servers page to give it some.",
                m.name
            );
            crate::notices::warn(st, "cluster:spread", &e);
        }
        Ok(l)
    })();
    match done {
        Ok((list, seal)) => {
            tracing::info!("cluster: {} ({addr}) joined", m.name);
            Ok(Answer::Joined {
                proof: crate::pwproof::hex(&invite.answer(&who, &mine)),
                cluster: c.id.clone(),
                key: c.key.clone(),
                list,
                seal,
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
        .route("/api/cluster/primary", post(primary_web))
        .route("/api/cluster/aside", post(aside_web))
        .route("/api/cluster/update", post(update_web))
        .route("/api/cluster/home", post(tell::home_web))
        .route("/api/cluster/spread", post(tell::spread_web))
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
async fn status(Extract(st): Extract<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    let r = tokio::task::spawn_blocking(move || describe(&st)).await;
    Ok(Json(r.map_err(ise)?))
}

fn describe(st: &SharedState) -> serde_json::Value {
    let up = lan_up(&HERE.lock().0.clone());
    let mut out = serde_json::json!({
        "in": false,
        "name": own_name(),
        "addr": own_addr(st),
        "port": PORT,
        "not_ready": not_ready(st),
        "trouble": *TROUBLE.lock(),
        // The file joining keeps this server's database in.
        "keeps": free_name(),
        "machines": st.db.machines().map_or(0, |m| m.len()),
        // PCs that work with this server's own disks: joining takes those away.
        "in_use": pcs(st, own_addr(st)),
        "images": st.db.images().map_or(0, |i| i.len()) + crate::diskless::goldens(st).len(),
    });
    let own = st.db.head().unwrap_or_default();
    let g = LIVE.lock();
    let Some(l) = g.as_ref() else {
        return out;
    };
    let c = &l.cluster;
    let s = |link, id: &str| l.peers.ago(id, link).map(|d| d.as_secs());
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
                    true if !up => State::LanDown,
                    true => State::Live,
                    false => l.peers.state(&m.id),
                },
                // It has something that only it has, and cannot be the primary yet.
                "waits": if me { role::waits() } else { last.is_some_and(|b| b.waits) },
                // Seconds since it was heard, per link; null = never.
                "lan_ago": s(Link::Lan, &m.id),
                "link_ago": s(Link::Direct, &m.id),
                "pcs": if me { Some(PCS.load(Ordering::Relaxed)) } else { last.map(|b| b.pcs) },
                // Changes of the shared data it does not have yet; -1 = it is getting a full copy; null = not known.
                "behind": data::behind(l, own, &m.id),
                "version": if me { Some(crate::VERSION) } else { l.peers.version(&m.id) },
            })
        })
        .collect();
    out["in"] = true.into();
    out["me"] = c.me.clone().into();
    out["role"] = serde_json::json!(c.role());
    out["term"] = c.term.into();
    // When another server became the primary last; 0 = never.
    out["since"] = c.since.into();
    // false: the primary, but it asks the others first whether there is another one.
    out["sure"] = (c.role() == Role::Secondary || l.sure).into();
    out["code_left"] = l
        .invite
        .as_ref()
        .map_or(0, |i| i.left(Instant::now()))
        .into();
    out["servers"] = servers.into();
    let ids: Vec<String> = c.members.iter().map(|m| m.id.clone()).collect();
    let primary = c.primary.clone();
    // What answers another server has that list in hand when it needs LIVE.
    drop(g);
    out["disks"] = files::status(&primary, &ids);
    out["homes"] = tell::status(st);
    out["update"] = update::status();
    out
}

/// The name of server `id`.
fn name_of(id: &str) -> String {
    let g = LIVE.lock();
    let m = g.as_ref().and_then(|l| l.cluster.member(id));
    m.map_or_else(|| id.to_string(), |m| m.name.clone())
}

/// POST /api/cluster/invite (owner) — a one-time code for one more server; the first one makes this server the primary
/// of a new cluster. A new code ends the one before.
#[utoipa::path(post, path = "/api/cluster/invite", tag = "Servers", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn invite(Extract(st): Extract<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    whole(new_code(st)).await
}

/// Run `f` to its end: a request's own future is dropped halfway when the browser goes away.
async fn whole<T: Send + 'static>(
    f: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(f).await.map_err(ise)?
}

async fn new_code(st: SharedState) -> Result<Json<serde_json::Value>, ApiError> {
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
/// of its own; ask, then send `replace`. `kept`: the file with this server's data from before, in Broom's folder.
#[utoipa::path(post, path = "/api/cluster/join", tag = "Servers", request_body = JoinBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain"), (status = 409, description = "This server has data of its own", body = String, content_type = "text/plain")))]
async fn join_web(
    Extract(st): Extract<SharedState>,
    Json(b): Json<JoinBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    whole(join_with(st, b)).await
}

async fn join_with(st: SharedState, b: JoinBody) -> Result<Json<serde_json::Value>, ApiError> {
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
    let st2 = st.clone();
    let before = tokio::task::spawn_blocking(move || own_disks(&st2)).await;
    let (own_disks, targets) = before.map_err(ise)?;
    let name = join_now(&st, own, to, &code, s).await?;
    let _ = tokio::task::spawn_blocking(move || drop_targets(&targets)).await;
    restart_net(&st).await; // its DHCP server, if it had one, ends here
    if !own_disks.is_empty() {
        let e = format!(
            "Servers: what this server had before it joined stays in its folders, takes room there, and is on no page \
             any more: {}. Delete by hand what nobody needs.",
            own_disks.join(", ")
        );
        crate::notices::warn(&st, "cluster:before", &e);
    }
    tracing::info!("cluster: joined the one of {to}; the database before it: {name}");
    Ok(Json(serde_json::json!({"ok": true, "kept": name})))
}

/// The disks and images this server has by itself: their folders, for the administrator, and the images' targets.
fn own_disks(st: &SharedState) -> (Vec<String>, Vec<String>) {
    let (mut out, mut targets) = (Vec::new(), Vec::new());
    for i in st.db.images().unwrap_or_default() {
        targets.extend(crate::publish::target_names(st, &i.name));
        out.push(crate::images_dir().join(&i.name));
    }
    let dir = crate::diskless::dir_of(st, "golden").ok();
    let goldens = crate::diskless::goldens(st).into_iter();
    out.extend(goldens.filter_map(|g| Some(dir.as_ref()?.join(g.name))));
    let games = crate::games::disks(st).into_iter();
    out.extend(games.map(|d| crate::games::folder(&d.name)));
    out.retain(|p| p.exists());
    let out = out.iter().map(|p| p.display().to_string()).collect();
    (out, targets)
}

/// After the joining nobody can start from those targets, and nothing here knows their names any more. One that a PC
/// uses stays until the server restarts.
fn drop_targets(names: &[String]) {
    let all = crate::iscsi::list().unwrap_or_default();
    for t in all
        .iter()
        .filter(|t| t.sessions == 0 && names.contains(&t.iqn))
    {
        crate::iscsi::remove(&t.iqn);
    }
}

/// Most copies of the database that are kept from two servers that ran apart. Each is a whole one.
const COPIES: usize = 10;

/// The oldest copies beyond that go, but none that a list on the Servers page names.
fn tidy(home: &std::path::Path, named: &[String]) {
    let mut l: Vec<_> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let own = n.starts_with("set-aside") && n.ends_with(".db");
            own && !named.contains(&n)
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    l.sort();
    let old = l.len().saturating_sub(COPIES);
    for (_, p) in l.into_iter().take(old) {
        match std::fs::remove_file(&p) {
            Ok(()) => tracing::info!("cluster: {}: an old copy, deleted", p.display()),
            Err(e) => tracing::warn!("cluster: {}: {e}", p.display()),
        }
    }
}

/// The name of the next file `keep` writes: joining a second time must not take the place of the first one, which has
/// what this server had by itself.
fn free_name() -> String {
    free_file("before-joining")
}

/// A name for a copy of the database that no file in Broom's folder has.
fn free_file(what: &str) -> String {
    std::iter::once(format!("{what}.db"))
        .chain((2..1000).map(|n| format!("{what}-{n}.db")))
        .find(|n| !crate::home().join(n).exists())
        .unwrap_or_else(|| format!("{what}-1000.db"))
}

/// This server's database as it is now, in a file of its own: the shared data is about to be replaced.
fn keep(st: &SharedState) -> Result<String, String> {
    let name = free_name();
    st.db.backup(&crate::home().join(&name))?;
    Ok(name)
}

async fn join_now(
    st: &SharedState,
    own: Ipv4Addr,
    to: Ipv4Addr,
    code: &str,
    s: (UdpSocket, TcpListener),
) -> Result<String, ApiError> {
    let name = own_name();
    let me = Identity::make(&name).map_err(ise)?;
    let mine = me.sha;
    let ask = |theirs| Ask::Join {
        proto: beat::PROTO,
        proof: crate::pwproof::hex(&join::proof(code, Side::Joiner, &mine, &theirs)),
        name,
        addr: own,
    };
    let (a, theirs) = link::call(&me, SocketAddr::from((to, PORT)), None, ask)
        .await
        .map_err(|e| {
            bad(format!(
                "no primary answers there ({e}) — is the address right, is a code shown on it, and does the firewall \
                 of both servers let port {PORT} through (Ubuntu: ufw allow {PORT})?"
            ))
        })?;
    let c = match a {
        Answer::Joined {
            proof,
            cluster,
            key,
            list,
            seal,
        } => {
            let id = crate::pwproof::hex(&mine)[..16].to_string();
            let known = |id: &str, sha: &[u8; 32]| {
                list.members
                    .iter()
                    .any(|m| m.id == id && m.cert == crate::pwproof::hex(sha))
            };
            let proof = crate::tls::parse_fingerprint(&proof).unwrap_or_default();
            if !join::proves(code, Side::Primary, &proof, &mine, &theirs)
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
                since: list.since,
                rev: list.rev,
                start: 0,
                members: list.members,
                gone: list.gone,
                seal,
                seals: Vec::new(),
            }
        }
        Answer::No { why } => return Err(bad(why)),
        _ => return Err(bad("the server that answered is not a primary")),
    };
    // Before anything of it can be replaced, however the rest goes.
    let st2 = st.clone();
    let name = tokio::task::spawn_blocking(move || keep(&st2))
        .await
        .map_err(ise)?
        .map_err(|e| {
            tracing::error!("cluster: {e}");
            bad(format!(
                "this server did not join: its database could not be kept in a file: {e}"
            ))
        })?;
    enter(st, c, me, s).map_err(ise)?;
    Ok(name)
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
    if role::handing() {
        return Err(bad("another server becomes the primary now"));
    }
    if secondary() && primary_of().is_none() {
        return Err(bad(ASKING));
    }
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
        // The address it had already may be missing for a while: the cable is out.
        if let Some(a) = link
            && b.id == c.me
            && c.member(&c.me).is_some_and(|m| m.link != link)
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

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = ClusterPrimaryBody)]
struct PrimaryBody {
    id: String,
}

/// POST /api/cluster/primary (owner, on the primary) — another server becomes the primary, and this one a secondary. No
/// PC is disturbed. 400 when that server is not ready for it: nothing has changed then.
#[utoipa::path(post, path = "/api/cluster/primary", tag = "Servers", request_body = PrimaryBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn primary_web(
    Extract(st): Extract<SharedState>,
    Json(b): Json<PrimaryBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    whole(role::hand(st, b.id)).await?;
    Ok(ok())
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = ClusterAsideBody)]
struct AsideBody {
    /// The server that has the list.
    server: String,
    id: i64,
}

/// POST /api/cluster/aside (owner) — a list of changes that were set aside has been dealt with: it is not shown any
/// more. The copy of the database stays.
#[utoipa::path(post, path = "/api/cluster/aside", tag = "Servers", request_body = AsideBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn aside_web(
    Extract(st): Extract<SharedState>,
    Json(b): Json<AsideBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let (own, me) = {
        let g = LIVE.lock();
        let l = g.as_ref().ok_or_else(|| bad(NOT_IN))?;
        (l.cluster.me == b.server, l.identity.clone())
    };
    let id = b.id;
    if own {
        let r = data::blocking(&st, move |st| st.db.aside_done(id)).await;
        r.map_err(ise)?;
    } else {
        let me = me.ok_or_else(|| ise("no certificate"))?;
        match data::ask_member(&me, &b.server, || Ask::AsideDone { id }).await {
            Ok((Answer::Ok, _)) => {}
            Ok((Answer::No { why }, _)) => return Err(ise(why)),
            Ok((a, _)) => return Err(ise(format!("{a:?}"))),
            Err(e) => return Err(bad(format!("that server does not answer: {e}"))),
        }
    }
    tell::forget_aside(&b.server, id);
    Ok(ok())
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = ClusterUpdateBody)]
struct UpdateBody {
    /// A release tag; none = the latest.
    #[serde(default)]
    tag: Option<String>,
    /// The administrator saw what is running, and which servers are away, and goes on.
    #[serde(default)]
    confirm: bool,
}

/// POST /api/cluster/update {tag?, confirm?} (owner, on the primary) — a release of Broom on every server, one after the
/// other, this one last. 409 + {activity, away} until `confirm` when something is running or a server is not there. How
/// it goes: GET /api/cluster, `update`.
#[utoipa::path(post, path = "/api/cluster/update", tag = "Servers", request_body = UpdateBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain"), (status = 409, description = "What is running, and which servers are away", body = String, content_type = "text/plain")))]
async fn update_web(
    Extract(st): Extract<SharedState>,
    Json(b): Json<UpdateBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !leads_others() || role::handing() {
        return Err(bad("only the primary updates the other servers"));
    }
    if update::running() {
        return Err(bad("an update is already running"));
    }
    let tag = b.tag.filter(|t| !t.trim().is_empty());
    let target = tag.map_or(crate::update::Target::Latest, |t| {
        crate::update::Target::Tag(t.trim().to_string())
    });
    let r = tokio::task::spawn_blocking(move || {
        let rel = crate::update::fetch_release(&target).map_err(bad)?;
        if !update::wanted(&rel.tag) {
            return Ok(Json(
                serde_json::json!({"ok": true, "tag": rel.tag, "already": true}),
            ));
        }
        let (others, away) = update::waits();
        let mut act = crate::update::activity(&st);
        act.extend(others);
        if (!act.is_empty() || !away.is_empty()) && !b.confirm {
            let body = serde_json::json!({
                "error": "confirm", "tag": rel.tag, "activity": act, "away": away,
            });
            return Err((StatusCode::CONFLICT, body.to_string()));
        }
        update::start(&st, &rel, false).map_err(bad)?;
        Ok(Json(serde_json::json!({"ok": true, "tag": rel.tag})))
    });
    r.await.map_err(ise)?
}

/// POST /api/cluster/leave (owner) — this server goes on alone. A secondary tells its primary when it can (`told`:
/// false = it could not: remove it there). A primary can only end a cluster that has no other server.
#[utoipa::path(post, path = "/api/cluster/leave", tag = "Servers", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn leave_web(Extract(st): Extract<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    whole(leave(st)).await
}

async fn leave(st: SharedState) -> Result<Json<serde_json::Value>, ApiError> {
    let _one = BUSY.lock().await;
    let others = |l: &Live| l.cluster.role() == Role::Primary && l.cluster.members.len() > 1;
    if LIVE.lock().as_ref().is_some_and(others) {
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
                Ok((Answer::Ok | Answer::NotMember { .. }, _)) => told = true,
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
#[openapi(paths(
    status,
    invite,
    join_web,
    edit_web,
    remove_web,
    leave_web,
    primary_web,
    aside_web,
    update_web,
    tell::home_web,
    tell::spread_web
))]
struct Api;

pub(crate) fn openapi() -> utoipa::openapi::OpenApi {
    <Api as utoipa::OpenApi>::openapi()
}

#[cfg(test)]
#[path = "../tests/unit/cluster.rs"]
pub(crate) mod tests;
