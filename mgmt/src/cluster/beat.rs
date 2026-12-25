// cluster/beat.rs — the heartbeat: a small packet every second to each other server over every link, and what follows
// from the ones that arrive (or do not). The clocks of two servers are never compared, and time is not even this
// server's clock but the time it LISTENED (`Peers::listened`): one that hung for a while (a paused VM, a machine out of
// memory) heard nobody because of itself, and must not conclude that all the others are dead. No sockets here:
// cluster.rs sends and receives.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

/// Raised when a packet's meaning changes; new fields alone do not (unknown ones are ignored).
pub const PROTO: u32 = 1;
/// Not heard for this long on any link: PCs cannot count on that server.
pub const SILENT: Duration = Duration::from_secs(6);
/// A server not heard since this one started is given this long: after a power cut machines take minutes to start.
pub const FIRST: Duration = Duration::from_secs(60);
/// The most one gap between two calls of `listened` counts for.
const GAP: Duration = Duration::from_secs(1);
/// One that said it is going down is given this long to come back before it counts as silent.
pub const RESTART: Duration = Duration::from_secs(120);
/// Two packets of a server come within this time.
const NOW: Duration = Duration::from_millis(2500);
/// A server that died without a word this often within this time cannot be the primary: it never stays away long enough
/// for another one to take over by the clock.
const CRASHES: usize = 3;
const CRASHED: Duration = Duration::from_secs(300);
/// So many packets of an earlier start, among those of a later one: two servers send under the same name.
const TWINS: u32 = 5;
const MAC: usize = 32;

/// The way a packet went.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "lowercase")]
pub enum Link {
    Lan,
    Direct,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Beat {
    pub proto: u32,
    pub cluster: String,
    pub id: String,
    /// Who it is for: `heard` and `hears` are about that one. One that is not heard is looked for with a packet to
    /// everybody.
    #[serde(default)]
    pub to: String,
    /// The sender's start number and its packet's number since: later packets have higher ones.
    pub start: u64,
    pub seq: u64,
    /// The start number this packet's receiver was last heard with. One that sees a higher number than its own (it was
    /// put back from a backup) goes on above it: its packets would be dropped as old ones.
    #[serde(default)]
    pub heard: u64,
    pub link: Link,
    pub term: u64,
    pub primary: bool,
    pub weight: u8,
    /// Its member list's number.
    pub rev: u64,
    /// The last change of the shared data it has.
    #[serde(default)]
    pub data: super::copies::Head,
    /// The address it has now.
    pub addr: Ipv4Addr,
    /// Its network card to the PCs has a link.
    pub lan: bool,
    /// It hears this packet's receiver.
    #[serde(default)]
    pub hears: bool,
    /// PCs it serves.
    pub pcs: u32,
    /// PCs it could serve: only to be compared with the others'.
    #[serde(default)]
    pub room: u32,
    /// It is a primary that PCs can reach, or hears one.
    #[serde(default)]
    pub led: bool,
    /// It has something that only it has, and cannot be the primary yet (role.rs).
    #[serde(default)]
    pub waits: bool,
    /// It is going down on purpose: a restart, an update.
    #[serde(default)]
    pub leaving: bool,
    /// Its clock (unix seconds). 0 = a version that did not say.
    #[serde(default)]
    pub now: u64,
    pub version: String,
}

#[derive(Debug, PartialEq)]
pub enum Packet {
    Beat(Beat),
    /// Of a later protocol: only who sent it.
    Newer {
        id: String,
        version: String,
    },
}

/// The key of the packets, made from the cluster's.
fn key(cluster: &[u8; 32]) -> [u8; 32] {
    blake3::derive_key("broom cluster heartbeat 2026-12", cluster)
}

fn seal_json(cluster_key: &[u8; 32], json: &[u8]) -> Vec<u8> {
    let mut out = blake3::keyed_hash(&key(cluster_key), json)
        .as_bytes()
        .to_vec();
    out.extend_from_slice(json);
    out
}

/// The packet: a 32-byte MAC, then the JSON.
pub fn seal(cluster_key: &[u8; 32], b: &Beat) -> Vec<u8> {
    seal_json(cluster_key, &serde_json::to_vec(b).unwrap_or_default())
}

/// A packet of this cluster, or None (another cluster's, or not made with its key).
pub fn open(cluster_key: &[u8; 32], cluster: &str, raw: &[u8]) -> Option<Packet> {
    #[derive(Deserialize)]
    struct Head {
        proto: u32,
        cluster: String,
        id: String,
        #[serde(default)]
        version: String,
    }
    let (mac, json) = raw.split_at_checked(MAC)?;
    let mac: [u8; MAC] = mac.try_into().ok()?;
    // blake3::Hash compares in constant time.
    if blake3::keyed_hash(&key(cluster_key), json) != blake3::Hash::from_bytes(mac) {
        return None;
    }
    let h: Head = serde_json::from_slice(json).ok()?;
    if h.cluster != cluster {
        return None;
    }
    if h.proto > PROTO {
        return Some(Packet::Newer {
            id: h.id,
            version: h.version,
        });
    }
    serde_json::from_slice(json).ok().map(Packet::Beat)
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Not heard yet, and not for long: this server just started, or that one just joined.
    Never,
    Live,
    /// Heard, but it says its network card to the PCs has no link: it serves nobody.
    LanDown,
    /// It said it is going down, and is not back yet.
    Leaving,
    Silent,
    /// Runs a later version that this one does not understand.
    Newer,
}

/// Times are `Peers::clock`.
#[derive(Default)]
struct Peer {
    /// Known since.
    since: Duration,
    last: Option<Beat>,
    /// Per link: (start, seq) of the newest packet, and when the newest one came that repeats this server's own start
    /// number. Only those say that the sender is alive: one recorded before this start cannot know the number.
    heard: HashMap<Link, ((u64, u64), Option<Duration>)>,
    /// When it said it is going down.
    left: Option<Duration>,
    /// When it last said that it is the primary and PCs can reach it, or that it hears such a one.
    led: Option<Duration>,
    /// Its start number, and when it was first heard with it.
    came: Option<(u64, Duration)>,
    /// When it came back from a start it had not announced.
    crashes: Vec<Duration>,
    /// Packets of an earlier start than the newest, and when the first of them came.
    twins: Option<(u32, Duration)>,
    newer: Option<(String, Duration)>,
    /// The state `changes` told last.
    told: Option<State>,
}

/// What this server heard from the others.
#[derive(Default)]
pub struct Peers {
    all: HashMap<String, Peer>,
    /// How long this server has listened.
    clock: Duration,
    at: Option<Instant>,
}

impl Peers {
    /// Everything that arrived until `now` was given to `hear`. Called several times a second.
    pub fn listened(&mut self, now: Instant) {
        let gap = self
            .at
            .map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
        self.clock += gap.min(GAP);
        self.at = Some(now);
    }

    fn peer(&mut self, id: &str) -> &mut Peer {
        let since = self.clock;
        self.all.entry(id.to_string()).or_insert_with(|| Peer {
            since,
            ..Peer::default()
        })
    }

    /// A packet arrived. false = an old one (repeated, late, or from before that server's last start): dropped.
    /// `start`: this server's own start number.
    pub fn hear(&mut self, p: Packet, start: u64) -> bool {
        let now = self.clock;
        let b = match p {
            Packet::Beat(b) => b,
            Packet::Newer { id, version } => {
                self.peer(&id).newer = Some((version, now));
                return true;
            }
        };
        let e = self.peer(&b.id);
        let n = (b.start, b.seq);
        // It knows this server's own start number, so it is sent now: by another process than the newest packet was.
        if b.heard == start && e.last.as_ref().is_some_and(|l| b.start < l.start) {
            let t = e.twins.get_or_insert((0, now));
            if now.saturating_sub(t.1) > FIRST {
                *t = (if t.0 >= TWINS { TWINS } else { 0 }, now);
            }
            t.0 += 1;
        }
        if e.heard.get(&b.link).is_some_and(|(last, _)| n <= *last)
            || e.last.as_ref().is_some_and(|l| b.start < l.start)
        {
            return false;
        }
        let before = e.heard.get(&b.link).and_then(|(_, t)| *t);
        let proven = b.heard == start;
        e.heard
            .insert(b.link, (n, if proven { Some(now) } else { before }));
        e.newer = None;
        if proven {
            if e.came.is_none_or(|(n, _)| n != b.start) {
                if e.came.is_some() && e.left.is_none() {
                    e.crashes.push(now);
                }
                e.came = Some((b.start, now));
            }
            e.left = b.leaving.then(|| e.left.unwrap_or(now));
            if b.led || (b.primary && b.lan) {
                e.led = Some(now);
            }
        }
        // The same second's packet comes over each link: what the newest one says counts.
        if e.last.as_ref().is_none_or(|l| n >= (l.start, l.seq)) {
            e.last = Some(b);
        }
        true
    }

    pub fn state(&self, id: &str) -> State {
        let Some(e) = self.all.get(id) else {
            return State::Never;
        };
        let ago = |t: Duration| self.clock.saturating_sub(t);
        let fresh = |t: Duration| ago(t) < SILENT;
        if let Some((_, t)) = &e.newer {
            return if fresh(*t) {
                State::Newer
            } else {
                State::Silent
            };
        }
        if let Some(t) = e.left {
            return if ago(t) < RESTART {
                State::Leaving
            } else {
                State::Silent
            };
        }
        let mut times = e.heard.values().filter_map(|(_, t)| *t).peekable();
        if times.peek().is_none() {
            if ago(e.since) < FIRST {
                State::Never
            } else {
                State::Silent
            }
        } else if !times.any(fresh) {
            State::Silent
        } else if e.last.as_ref().is_some_and(|l| !l.lan) {
            State::LanDown
        } else {
            State::Live
        }
    }

    /// No PC can count on this server now: silent, its cable out, going down, or not heard since this server listens and
    /// that is no moment ago. One of a later version is there: it serves, this server just does not understand it.
    pub fn absent(&self, id: &str) -> bool {
        match self.state(id) {
            State::Live | State::Newer => false,
            State::Silent | State::LanDown | State::Leaving => true,
            State::Never => self
                .all
                .get(id)
                .is_some_and(|e| self.clock.saturating_sub(e.since) >= SILENT),
        }
    }

    /// It crashes again and again.
    pub fn failing(&self, id: &str) -> bool {
        self.all.get(id).is_some_and(|e| {
            let lately = |t: &&Duration| self.clock.saturating_sub(**t) < CRASHED;
            !self.twin(id) && e.crashes.iter().filter(lately).count() >= CRASHES
        })
    }

    /// Two servers send under this name: the disk of one was copied.
    pub fn twin(&self, id: &str) -> bool {
        let t = self.all.get(id).and_then(|e| e.twins);
        t.is_some_and(|(n, since)| n >= TWINS && self.clock.saturating_sub(since) <= 2 * FIRST)
    }

    /// Some server was heard over the PCs' network within the last `t`.
    pub fn met(&self, t: Duration) -> bool {
        let over = |id: &String| self.ago(id, Link::Lan).is_some_and(|a| a < t);
        self.all.keys().any(over)
    }

    /// A primary that PCs can reach is heard here, this moment: not one that another server hears.
    pub fn primary_heard(&self) -> bool {
        self.all
            .iter()
            .filter(|(id, _)| !self.failing(id))
            .any(|(id, e)| self.now(id) && e.last.as_ref().is_some_and(|b| b.primary && b.lan))
    }

    /// Since when `id` does not say that it is the primary, to PCs that can reach it, or that it hears one. None = never
    /// heard to.
    pub fn quiet(&self, id: &str) -> Option<Duration> {
        let t = self.all.get(id)?.led?;
        Some(self.clock.saturating_sub(t))
    }

    /// Since when `id` is heard, counted from its last start. None = not heard yet.
    pub fn back(&self, id: &str) -> Option<Duration> {
        let (_, t) = self.all.get(id)?.came?;
        Some(self.clock.saturating_sub(t))
    }

    /// It is heard, and says that it is the primary.
    pub fn claims(&self, id: &str) -> bool {
        self.heard(id) && self.last(id).is_some_and(|b| b.primary)
    }

    /// How long this server has listened.
    pub fn up(&self) -> Duration {
        self.clock
    }

    /// Heard now, and it hears this server too.
    pub fn both_ways(&self, id: &str) -> bool {
        !self.absent(id) && self.last(id).is_some_and(|b| b.hears)
    }

    /// Heard this moment, over any link.
    pub fn now(&self, id: &str) -> bool {
        let over = |l| self.ago(id, l).is_some_and(|t| t < NOW);
        over(Link::Lan) || over(Link::Direct)
    }

    /// Heard over any link lately, whatever it says of itself.
    pub fn heard(&self, id: &str) -> bool {
        self.over(id, Link::Lan) || self.over(id, Link::Direct)
    }

    /// Heard over `link` lately.
    pub fn over(&self, id: &str, link: Link) -> bool {
        self.ago(id, link).is_some_and(|t| t < SILENT)
    }

    pub fn last(&self, id: &str) -> Option<&Beat> {
        self.all.get(id)?.last.as_ref()
    }

    /// The version it said last.
    pub fn version(&self, id: &str) -> Option<&str> {
        let e = self.all.get(id)?;
        let later = e.newer.as_ref().map(|(v, _)| v.as_str());
        later.or_else(|| e.last.as_ref().map(|b| b.version.as_str()))
    }

    /// The start number it was last heard with, for `Beat::heard`.
    pub fn started(&self, id: &str) -> u64 {
        self.last(id).map_or(0, |b| b.start)
    }

    /// Time since the last packet over `link`. None = never one.
    pub fn ago(&self, id: &str, link: Link) -> Option<Duration> {
        let (_, t) = self.all.get(id)?.heard.get(&link)?;
        Some(self.clock.saturating_sub((*t)?))
    }

    /// The servers `ids` whose state is another than the last time: (id, before, now). Every other server is forgotten.
    pub fn changes(&mut self, ids: &[String]) -> Vec<(String, State, State)> {
        self.all.retain(|id, _| ids.contains(id));
        let mut out = Vec::new();
        for id in ids {
            self.peer(id); // known from now on, heard or not
            let is = self.state(id);
            let was = self.peer(id).told.replace(is).unwrap_or(State::Never);
            if was != is {
                out.push((id.clone(), was, is));
            }
        }
        out
    }
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/beat.rs"]
mod tests;
