// cluster/beat.rs — the heartbeat: a small packet every second to each other server over every link, and what follows
// from the ones that arrive (or do not). Time is this server's own monotonic clock; the clocks of two servers are never
// compared. No sockets here: cluster.rs sends and receives.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

/// Raised when a packet's meaning changes; new fields alone do not (unknown ones are ignored).
pub const PROTO: u32 = 1;
/// Not heard for this long on any link: PCs cannot count on that server.
pub const SILENT: Duration = Duration::from_secs(6);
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
    pub link: Link,
    pub term: u64,
    pub primary: bool,
    pub weight: u8,
    /// Its member list's number.
    pub rev: u64,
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
    /// Not heard since this server started (or since that one joined).
    Never,
    Live,
    /// Heard, but it says its network card to the PCs has no link: it serves nobody.
    LanDown,
    Silent,
    /// Runs a later version that this one does not understand.
    Newer,
}

#[derive(Default)]
struct Peer {
    last: Option<Beat>,
    /// Per link: (start, seq) of the newest packet and when it came.
    heard: HashMap<Link, ((u64, u64), Instant)>,
    newer: Option<(String, Instant)>,
    /// The state `changes` told last.
    told: Option<State>,
}

/// What this server heard from the others.
#[derive(Default)]
pub struct Peers(HashMap<String, Peer>);

impl Peers {
    /// A packet arrived. false = an old one (repeated, late, or from before that server's last start): dropped.
    /// Memory only: right after this server's own start an old packet of a DEAD server can still pass once; of a live
    /// one the real packets have higher numbers.
    pub fn hear(&mut self, p: Packet, now: Instant) -> bool {
        let b = match p {
            Packet::Beat(b) => b,
            Packet::Newer { id, version } => {
                self.0.entry(id).or_default().newer = Some((version, now));
                return true;
            }
        };
        let e = self.0.entry(b.id.clone()).or_default();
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

    pub fn state(&self, id: &str, now: Instant) -> State {
        let Some(e) = self.0.get(id) else {
            return State::Never;
        };
        let fresh = |t: Instant| now.saturating_duration_since(t) < SILENT;
        if let Some((_, t)) = &e.newer {
            return if fresh(*t) {
                State::Newer
            } else {
                State::Silent
            };
        }
        if e.heard.is_empty() {
            State::Never
        } else if !e.heard.values().any(|(_, t)| fresh(*t)) {
            State::Silent
        } else if e.last.as_ref().is_some_and(|l| !l.lan) {
            State::LanDown
        } else {
            State::Live
        }
    }

    pub fn last(&self, id: &str) -> Option<&Beat> {
        self.0.get(id)?.last.as_ref()
    }

    /// Time since the last packet over `link`. None = never one.
    pub fn ago(&self, id: &str, link: Link, now: Instant) -> Option<Duration> {
        let (_, t) = self.0.get(id)?.heard.get(&link)?;
        Some(now.saturating_duration_since(*t))
    }

    /// The servers `ids` whose state is another than the last time: (id, before, now). Every other server is forgotten.
    pub fn changes(&mut self, ids: &[String], now: Instant) -> Vec<(String, State, State)> {
        self.0.retain(|id, _| ids.contains(id));
        let mut out = Vec::new();
        for id in ids {
            let is = self.state(id, now);
            let Some(e) = self.0.get_mut(id) else {
                continue;
            };
            let was = e.told.replace(is).unwrap_or(State::Never);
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
