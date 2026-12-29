// cluster/route.rs — with several servers: which of them answers DHCP, which PC belongs to which server, and in what
// order a PC tries them. Decisions only, from what the caller knows: no sockets, no clock, no database.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;

use super::state::{Cluster, Member, Role};

/// This server answers DHCP. The primary does; while no PC can count on it, the server with the highest weight of those
/// that are there. `absent`: a server no PC can count on. `lan`: this server's own network card to the PCs has a link.
pub fn leads(c: &Cluster, lan: bool, absent: impl Fn(&str) -> bool) -> bool {
    if c.role() == Role::Primary {
        return true;
    }
    let Some(me) = c.member(&c.me) else {
        return false;
    };
    lan && absent(&c.primary)
        && !c
            .others()
            .any(|m| m.weight > me.weight && m.id != c.primary && !absent(&m.id))
}

/// Server `i` of `n` gives new PCs addresses of its own part of the pool: two servers that cannot hear each other never
/// give the same one. None = the pool is too small for a part of its own.
pub fn slice(start: Ipv4Addr, end: Ipv4Addr, i: usize, n: usize) -> Option<(Ipv4Addr, Ipv4Addr)> {
    let (a, b) = (u64::from(u32::from(start)), u64::from(u32::from(end)));
    let size = (b + 1).checked_sub(a)?;
    let at = |k: usize| a + size * k as u64 / n.max(1) as u64;
    let (from, to) = (at(i), at(i + 1));
    let ip = |v: u64| Ipv4Addr::from(v as u32);
    (i < n && from < to).then(|| (ip(from), ip(to - 1)))
}

/// What is known of a server, for one PC.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Facts {
    /// No PC can count on it now.
    pub absent: bool,
    /// It has not got what this PC boots.
    pub lacks: bool,
    /// It has this PC's own set-up (its base layer).
    pub base: bool,
}

/// The order in which a PC of server `home` tries `servers`: its own, then the others by weight. A server without its
/// set-up comes behind one that has it, one without its disk behind those, one that is down last.
pub fn order<'a>(
    servers: &'a [Member],
    home: Option<&str>,
    of: impl Fn(&Member) -> Facts,
) -> Vec<&'a Member> {
    let mut l: Vec<&Member> = servers.iter().collect();
    l.sort_by_cached_key(|m| {
        let f = of(m);
        let away = Some(m.id.as_str()) != home;
        (f.absent, f.lacks, !f.base, away, u8::MAX - m.weight)
    });
    l
}

/// The servers that keep a PC's set-up: its own, and the one it tries next when that is down.
pub fn keepers<'a>(servers: &'a [Member], home: Option<&str>) -> Vec<&'a Member> {
    let mut l = order(servers, home, |_| Facts::default());
    l.truncate(2);
    l
}

/// Which PC belongs to which server (config `homes`): MAC in lower case, or group, → server id.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Homes {
    /// The administrator's choice for one PC.
    #[serde(default)]
    pub pcs: BTreeMap<String, String>,
    /// The administrator's choice for a group.
    #[serde(default)]
    pub groups: BTreeMap<String, String>,
    /// Broom's own choice for the rest (`spread`).
    #[serde(default)]
    pub auto: BTreeMap<String, String>,
}

impl Homes {
    pub fn of(&self, mac: &str, grp: Option<&str>) -> Option<&str> {
        let grp = || {
            let g = grp?;
            let same = |(k, _): &(&String, &String)| k.eq_ignore_ascii_case(g);
            self.groups.iter().find(same).map(|(_, v)| v)
        };
        self.pcs
            .get(mac)
            .or_else(grp)
            .or_else(|| self.auto.get(mac))
            .map(String::as_str)
    }

    /// Forget servers and PCs that are gone, and give every PC without a server one of `ready` (id, PCs it can carry):
    /// the one with the fewest PCs for its size. `ready` in the order of weight, for equals.
    pub fn spread(
        &mut self,
        pcs: &[(String, Option<String>)],
        all: &[Member],
        ready: &[(String, u32)],
    ) {
        let there = |id: &String| all.iter().any(|m| m.id == *id);
        let known: std::collections::HashSet<&String> = pcs.iter().map(|(m, _)| m).collect();
        self.pcs.retain(|m, s| known.contains(m) && there(s));
        self.auto.retain(|m, s| known.contains(m) && there(s));
        self.groups.retain(|_, s| there(s));
        if ready.len() < 2 {
            return;
        }
        let mut n: HashMap<String, u64> = HashMap::new();
        let mut rest = Vec::new();
        for (mac, grp) in pcs {
            match self.of(mac, grp.as_deref()) {
                Some(s) => *n.entry(s.to_string()).or_default() += 1,
                None => rest.push(mac),
            }
        }
        for mac in rest {
            let full = |(id, room): &&(String, u32)| {
                let has = n.get(id).copied().unwrap_or(0) + 1;
                has * 1_000_000 / u64::from((*room).max(1))
            };
            let Some((id, _)) = ready.iter().min_by_key(full) else {
                return;
            };
            *n.entry(id.clone()).or_default() += 1;
            self.auto.insert(mac.clone(), id.clone());
        }
    }
}

/// PCs a server can carry, by its network link (Mbit/s, None = not known) and its RAM: only good for comparing servers.
/// 50 Mbit/s and half a gigabyte a PC.
pub fn room(mbit: Option<u64>, ram: u64) -> u32 {
    let by_ram = ram / (512 << 20);
    let by_net = mbit.map_or(u64::MAX, |m| m / 50);
    by_ram.min(by_net).clamp(1, 100_000) as u32
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/route.rs"]
mod tests;
