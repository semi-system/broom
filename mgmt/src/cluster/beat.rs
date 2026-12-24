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
    pub data: crate::db::Head,
    /// The address it has now.
    pub addr: Ipv4Addr,
    /// Its network card to the PCs has a link.
    pub lan: bool,
    /// PCs it serves.
    pub pcs: u32,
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
    /// Per link: (start, seq) of the newest packet and when it came.
    heard: HashMap<Link, ((u64, u64), Duration)>,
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
    /// Memory only: right after this server's own start, recorded packets of a DEAD server can still pass; of a live one
    /// the real packets have higher numbers.
    pub fn hear(&mut self, p: Packet) -> bool {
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
        if e.heard.get(&b.link).is_some_and(|(last, _)| n <= *last)
            || e.last.as_ref().is_some_and(|l| b.start < l.start)
        {
            return false;
        }
        e.heard.insert(b.link, (n, now));
        e.newer = None;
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
        if e.heard.is_empty() {
            if ago(e.since) < FIRST {
                State::Never
            } else {
                State::Silent
            }
        } else if !e.heard.values().any(|(_, t)| fresh(*t)) {
            State::Silent
        } else if e.last.as_ref().is_some_and(|l| !l.lan) {
            State::LanDown
        } else {
            State::Live
        }
    }

    /// Heard over `link` lately.
    pub fn up(&self, id: &str, link: Link) -> bool {
        self.ago(id, link).is_some_and(|t| t < SILENT)
    }

    pub fn last(&self, id: &str) -> Option<&Beat> {
        self.all.get(id)?.last.as_ref()
    }

    /// The start number it was last heard with, for `Beat::heard`.
    pub fn started(&self, id: &str) -> u64 {
        self.last(id).map_or(0, |b| b.start)
    }

    /// Time since the last packet over `link`. None = never one.
    pub fn ago(&self, id: &str, link: Link) -> Option<Duration> {
        let (_, t) = self.all.get(id)?.heard.get(&link)?;
        Some(self.clock.saturating_sub(*t))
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
