// cluster/state.rs — what one server keeps of its cluster: who is in it, who is primary, its own name in it. The list of
// members is the primary's: only the primary edits it, and each edit raises `rev`; the others follow it. No sockets
// and no database here: cluster.rs saves it (config key `cluster`) and carries it between servers.
use super::seal::Seal;
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Primary,
    Secondary,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Member {
    /// The first 16 hex digits of its certificate's SHA-256: a server that joins again is a new one.
    pub id: String,
    pub name: String,
    pub addr: Ipv4Addr,
    /// Its address on the direct cable between the servers.
    #[serde(default)]
    pub link: Option<Ipv4Addr>,
    pub weight: u8,
    /// SHA-256 of its certificate, in hex.
    pub cert: String,
}

/// What the primary tells the others.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct List {
    pub primary: String,
    pub term: u64,
    /// When it became the primary, by its clock (unix seconds). 0 = it always was.
    #[serde(default)]
    pub since: u64,
    pub rev: u64,
    pub members: Vec<Member>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Cluster {
    pub id: String,
    /// 32 bytes in hex: every heartbeat is made with it.
    pub key: String,
    /// This server's id.
    pub me: String,
    pub primary: String,
    /// Raised by each new primary.
    pub term: u64,
    #[serde(default)]
    pub since: u64,
    pub rev: u64,
    /// This server's last start number (`next_start`).
    #[serde(default)]
    pub start: u64,
    pub members: Vec<Member>,
    /// The last list a primary sent, with its signature.
    #[serde(default)]
    pub seal: Option<Seal>,
    /// On a server that took the role: the number of the list it had then.
    #[serde(default)]
    pub base: u64,
}

#[derive(Debug, PartialEq)]
pub enum Followed {
    Same,
    Changed,
    /// This server is not in the list any more.
    Gone,
}

const FIRST_WEIGHT: u8 = 100;
pub const WEIGHT_RULE: &str = "the weight is a number from 1 to 254";

impl Cluster {
    /// A cluster of this one server, its primary.
    pub fn new(id: String, key: String, me: Member) -> Cluster {
        Cluster {
            id,
            key,
            me: me.id.clone(),
            primary: me.id.clone(),
            term: 1,
            since: 0,
            rev: 1,
            start: 0,
            members: vec![Member {
                weight: FIRST_WEIGHT,
                ..me
            }],
            seal: None,
            base: 0,
        }
    }

    pub fn role(&self) -> Role {
        if self.me == self.primary {
            Role::Primary
        } else {
            Role::Secondary
        }
    }

    pub fn member(&self, id: &str) -> Option<&Member> {
        self.members.iter().find(|m| m.id == id)
    }

    pub fn others(&self) -> impl Iterator<Item = &Member> {
        self.members.iter().filter(|m| m.id != self.me)
    }

    pub fn list(&self) -> List {
        List {
            primary: self.primary.clone(),
            term: self.term,
            since: self.since,
            rev: self.rev,
            members: self.members.clone(),
        }
    }

    /// This server is the primary from now on (`unix`).
    pub fn lead(&mut self, term: u64, unix: u64) {
        self.primary = self.me.clone();
        self.base = self.rev;
        self.term = term;
        self.since = unix;
    }

    /// The number of this start, higher than every one before it. It also follows the clock (`unix`), so a server put
    /// back from a backup is not taken for an old packet of itself until it has been started as often as before.
    pub fn next_start(&mut self, unix: u64) -> u64 {
        self.start = unix.max(self.start + 1);
        self.start
    }

    /// Half the lowest weight; no room below → the highest free one.
    fn next_weight(&self) -> u8 {
        let used = |w: u8| self.members.iter().any(|m| m.weight == w);
        let half = self.members.iter().map(|m| m.weight).min().unwrap_or(0) / 2;
        if half > 0 {
            return half;
        }
        (1..=254).rev().find(|w| !used(*w)).unwrap_or(1)
    }

    /// A server joins. One at an address the list has already (it joined before and lost its data, or its joining
    /// broke off halfway) takes that place, with its weight and direct link.
    pub fn admit(&mut self, m: Member) -> Result<(), String> {
        if self.member(&self.me).is_some_and(|x| x.addr == m.addr) {
            return Err(format!("{} is this server's own address", m.addr));
        }
        if let Some(x) = self.members.iter_mut().find(|x| x.addr == m.addr) {
            *x = Member {
                weight: x.weight,
                link: x.link,
                ..m
            };
        } else {
            if self.members.len() >= 254 {
                return Err("the cluster is full".into());
            }
            let weight = self.next_weight();
            self.members.push(Member { weight, ..m });
        }
        self.rev += 1;
        Ok(())
    }

    pub fn remove(&mut self, id: &str) -> Result<Member, String> {
        if id == self.primary {
            return Err("the primary cannot be removed".into());
        }
        let i = self.at(id)?;
        self.rev += 1;
        Ok(self.members.remove(i))
    }

    fn at(&self, id: &str) -> Result<usize, String> {
        self.members
            .iter()
            .position(|m| m.id == id)
            .ok_or_else(|| "no such server in this cluster".to_string())
    }

    /// Weight and direct link of one server; `lan`: is this address on the servers' normal network.
    pub fn edit(
        &mut self,
        id: &str,
        weight: u8,
        link: Option<Ipv4Addr>,
        lan: impl Fn(Ipv4Addr) -> bool,
    ) -> Result<(), String> {
        let i = self.at(id)?;
        if weight == 0 || weight == 255 {
            return Err(WEIGHT_RULE.into());
        }
        let mut rest = self.members.iter().filter(|m| m.id != id);
        if let Some(m) = rest.clone().find(|m| m.weight == weight) {
            return Err(format!("weight {weight} is already {}'s", m.name));
        }
        if let Some(a) = link {
            if a.is_unspecified() || a.is_loopback() || a.is_multicast() || a.is_broadcast() {
                return Err(format!("{a} is not an address a server can have"));
            }
            if let Some(m) = rest.find(|m| m.addr == a || m.link == Some(a)) {
                return Err(format!("{a} is already {}'s", m.name));
            }
            if lan(a) {
                return Err(format!(
                    "{a} is on the same network as the PCs — a direct cable needs a network of its own"
                ));
            }
        }
        self.members[i].weight = weight;
        self.members[i].link = link;
        self.rev += 1;
        Ok(())
    }

    /// Server `id` now has address `addr`. false = it had it already.
    pub fn moved(&mut self, id: &str, addr: Ipv4Addr) -> Result<bool, String> {
        let i = self.at(id)?;
        if self.members[i].addr == addr {
            return Ok(false);
        }
        if let Some(m) = self.members.iter().find(|m| m.addr == addr) {
            return Err(format!("{addr} is already {}'s", m.name));
        }
        self.members[i].addr = addr;
        self.rev += 1;
        Ok(true)
    }

    /// The primary with `term`, which took the role with list `base`, does not know this server: it was removed, or that
    /// one missed that it joined.
    pub fn missed(&self, term: u64, base: u64) -> bool {
        self.term < term && self.rev > base
    }

    /// Another server showed the list `s`, which this one never got: that of the primary it follows, or of the one it
    /// took over from. true = something of it is new here.
    pub fn catch_up(&mut self, s: &Seal) -> bool {
        let cert = |id: &str| self.member(id).map(|m| m.cert.clone());
        let Some(l) = s.open(cert) else { return false };
        if !l.members.iter().any(|m| m.id == self.me) {
            return false; // removed: the primary says so itself
        }
        if self.role() == Role::Secondary {
            let newer = (l.term, l.rev) > (self.term, self.rev);
            return newer && self.follow(&l, Some(s.clone())) == Followed::Changed;
        }
        if l.term >= self.term || l.rev <= self.base {
            return false;
        }
        self.base = l.rev;
        let mut new = false;
        for m in l.members {
            let taken = self
                .members
                .iter()
                .any(|x| x.id == m.id || x.addr == m.addr);
            if taken {
                continue;
            }
            let used = self.members.iter().any(|x| x.weight == m.weight);
            let weight = if used { self.next_weight() } else { m.weight };
            self.members.push(Member { weight, ..m });
            new = true;
        }
        self.rev = self.rev.max(l.rev) + 1;
        new
    }

    /// Take over the primary's list. Any difference counts, not only a higher number: the primary may have been put
    /// back from a backup.
    pub fn follow(&mut self, l: &List, seal: Option<Seal>) -> Followed {
        if !l.members.iter().any(|m| m.id == self.me) {
            return Followed::Gone;
        }
        self.seal = seal.or(self.seal.take());
        if *l == self.list() {
            return Followed::Same;
        }
        self.primary = l.primary.clone();
        self.term = l.term;
        self.since = l.since;
        self.rev = l.rev;
        self.members = l.members.clone();
        Followed::Changed
    }
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/state.rs"]
mod tests;
