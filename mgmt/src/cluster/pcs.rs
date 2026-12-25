// cluster/pcs.rs — the PCs of every server as one list: which run, their agents, readings and starts, and the sessions
// on each disk. Each server says what it knows of its own (tell.rs, every few seconds); the pages of any server show it
// together. In no cluster it is this server's alone.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use super::ask::ask_member;
use super::link::{self, Answer, Ask, Identity, Reply};
use super::{LIVE, tell};
use crate::SharedState;
use crate::iscsid::games;
use crate::iscsid::golden::{self, MachineInfo};
use crate::metrics::Metrics;
use crate::vnc::Screen;

/// What another server said counts this long: it says it every few seconds.
const KEEP: Duration = Duration::from_secs(10);

/// A PC's Remote agent.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Agent {
    pub host: String,
    #[serde(default)]
    pub grp: Option<String>,
    /// Somebody controls the PC.
    #[serde(default)]
    pub busy: bool,
    pub since: u64,
}

/// What a server knows of a PC now. Times are unix time by this server's clock; on the way to another one, seconds ago.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Pc {
    /// Lower case.
    pub mac: String,
    #[serde(default)]
    pub agent: Option<Agent>,
    #[serde(default)]
    pub metrics: Option<Metrics>,
    /// `Metrics` does not take its time from a reading.
    #[serde(default)]
    measured: u64,
    /// Its last network boot, and the address it had.
    #[serde(default)]
    pub pxe: Option<u64>,
    #[serde(default)]
    pub ip: Option<String>,
    /// Started Windows without a network boot.
    #[serde(default)]
    pub not_reset: Option<u64>,
    /// SSD almost full: bytes free, and when.
    #[serde(default)]
    pub ssd_low: Option<(u64, u64)>,
}

impl Pc {
    fn times(mut self, f: impl Fn(u64) -> u64) -> Pc {
        let on = |t: &mut u64| *t = f(*t);
        self.agent.iter_mut().for_each(|a| on(&mut a.since));
        self.pxe.iter_mut().for_each(on);
        self.not_reset.iter_mut().for_each(on);
        self.ssd_low.iter_mut().for_each(|(_, t)| on(t));
        self
    }

    /// As it goes to another server.
    fn sent(self, now: u64) -> Pc {
        let mut p = self.times(|t| now.saturating_sub(t));
        p.measured = p.metrics.as_ref().map_or(0, |m| now.saturating_sub(m.at));
        p
    }

    /// As it came from there.
    fn here(self, now: u64) -> Pc {
        let mut p = self.times(|t| now.saturating_sub(t));
        let at = now.saturating_sub(std::mem::take(&mut p.measured));
        p.metrics.iter_mut().for_each(|m| m.at = at);
        p
    }
}

/// `old` is the newest of both.
fn newest<T>(old: &mut Option<T>, new: Option<T>, at: impl Fn(&T) -> u64) {
    if new.as_ref().map(&at) > old.as_ref().map(&at) {
        *old = new;
    }
}

/// What several servers know of the same PCs, by MAC.
fn together(all: impl IntoIterator<Item = Pc>) -> HashMap<String, Pc> {
    let mut out: HashMap<String, Pc> = HashMap::new();
    for p in all {
        let e = out.entry(p.mac.clone()).or_insert_with(|| Pc {
            mac: p.mac.clone(),
            ..Pc::default()
        });
        newest(&mut e.agent, p.agent, |a| a.since);
        newest(&mut e.metrics, p.metrics, |m| m.at);
        newest(&mut e.not_reset, p.not_reset, |t| *t);
        newest(&mut e.ssd_low, p.ssd_low, |t| t.1);
        if e.ip.is_none() || (p.pxe > e.pxe && p.ip.is_some()) {
            e.ip = p.ip;
        }
        newest(&mut e.pxe, p.pxe, |t| *t);
    }
    for p in out.values_mut() {
        // Said before its last start, by the server it started from before.
        let start = p.pxe.unwrap_or(0);
        p.not_reset = p.not_reset.filter(|t| *t >= start);
        p.ssd_low = p.ssd_low.filter(|t| t.1 >= start);
        p.metrics = p.metrics.take().filter(|m| m.at >= start);
    }
    out
}

/// What this server knows itself.
fn own(st: &SharedState) -> HashMap<String, Pc> {
    let mut out: HashMap<String, Pc> = HashMap::new();
    let mut at = |mac: &str, f: &mut dyn FnMut(&mut Pc)| {
        let p = out.entry(mac.to_string()).or_insert_with(|| Pc {
            mac: mac.to_string(),
            ..Pc::default()
        });
        f(p);
    };
    for (mac, a) in crate::vnc::agents_here() {
        at(&mac, &mut |p| p.agent = Some(a.clone()));
    }
    for (mac, m) in crate::metrics::all() {
        at(&mac, &mut |p| p.metrics = Some(m.clone()));
    }
    for (mac, t) in st.pxe_seen.lock().iter() {
        at(mac, &mut |p| p.pxe = Some(*t));
    }
    for (mac, ip) in st.pxe_ip.lock().iter() {
        at(mac, &mut |p| p.ip = Some(ip.clone()));
    }
    for (mac, t) in st.not_reset.lock().iter() {
        at(mac, &mut |p| p.not_reset = Some(*t));
    }
    for (mac, t) in st.ssd_low.lock().iter() {
        at(mac, &mut |p| p.ssd_low = Some(*t));
    }
    out
}

/// This server's, for the others.
pub(super) fn told(st: &SharedState) -> Vec<Pc> {
    let now = crate::now_secs();
    own(st).into_values().map(|p| p.sent(now)).collect()
}

/// Another server's, as they came.
pub(super) fn came(l: Vec<Pc>) -> Vec<Pc> {
    let now = crate::now_secs();
    l.into_iter().map(|p| p.here(now)).collect()
}

/// Every server's PCs, by MAC (lower case).
pub(crate) fn all(st: &SharedState) -> HashMap<String, Pc> {
    let mut l: Vec<Pc> = own(st).into_values().collect();
    tell::each_other(KEEP, |_, o| l.extend(o.pcs.iter().cloned()));
    together(l)
}

/// A PC that started from another server since: what is kept here of the session before is over.
pub(super) fn forget_old(st: &SharedState) {
    let mut started: HashMap<String, u64> = HashMap::new();
    tell::each_other(KEEP, |_, o| {
        for p in &o.pcs {
            if let Some(t) = p.pxe {
                let e = started.entry(p.mac.clone()).or_default();
                *e = t.max(*e);
            }
        }
    });
    let over = |mac: &str, t: u64| started.get(mac).is_some_and(|s| t < *s);
    st.not_reset.lock().retain(|mac, t| !over(mac, *t));
    st.ssd_low.lock().retain(|mac, (_, t)| !over(mac, *t));
}

/// PC `mac`'s agent is connected to one of the servers.
pub(crate) fn connected(mac: &str) -> bool {
    let mac = mac.to_lowercase();
    crate::vnc::connected(&mac) || tell::agent_elsewhere(&mac, KEEP)
}

/// Where a PC's agent is connected.
#[derive(Clone, Debug, PartialEq)]
enum At {
    Here,
    /// Another server's id.
    There(String),
}

/// The server PC `mac`'s agent connected to last.
fn server_of(mac: &str) -> Option<At> {
    let here = crate::vnc::since(mac).map(|t| (t, At::Here));
    let mut best = here;
    tell::each_other(KEEP, |id, o| {
        let a = o.pcs.iter().filter(|p| p.mac == mac);
        for a in a.filter_map(|p| p.agent.as_ref()) {
            if best.as_ref().is_none_or(|(t, _)| a.since > *t) {
                best = Some((a.since, At::There(id.to_string())));
            }
        }
    });
    best.map(|(_, at)| at)
}

fn identity() -> Option<Arc<Identity>> {
    LIVE.lock().as_ref()?.identity.clone()
}

/// Another server has this long to pass commands on: an administrator waits.
const PASS_ON: Duration = Duration::from_secs(5);

/// Give each PC's agent (MAC) its command (vnc.rs signs it), whichever server it is connected to. Err = why it did not
/// get it.
pub(crate) async fn command(l: Vec<(String, String)>) -> Vec<Result<(), &'static str>> {
    let mut out = Vec::new();
    // Server → their places in `l`, and the commands.
    let mut away: HashMap<String, (Vec<usize>, Vec<_>)> = HashMap::new();
    for (i, (mac, cmd)) in l.into_iter().enumerate() {
        let mac = mac.to_lowercase();
        out.push(match server_of(&mac) {
            None => {
                Err("no Broom agent connected (off, still starting, or not running Broom's agent)")
            }
            Some(At::Here) if crate::vnc::command(&mac, &cmd) => Ok(()),
            Some(At::Here) => Err("the agent's connection is busy - try again"),
            Some(At::There(id)) => {
                let e = away.entry(id).or_default();
                e.0.push(i);
                e.1.push((mac, cmd));
                Err("the server it is connected to did not pass it on - try again")
            }
        });
    }
    let Some(me) = identity().filter(|_| !away.is_empty()) else {
        return out;
    };
    let each = away.into_iter().map(|(id, (places, cmds))| {
        let me = me.clone();
        async move {
            let ask = ask_member(&me, &id, || Ask::Tell(cmds));
            let got = match tokio::time::timeout(PASS_ON, ask).await {
                Ok(Ok((Answer::Told(got), _))) => got,
                Ok(Err(e)) => {
                    tracing::warn!("cluster: commands for PCs: {e}");
                    Vec::new()
                }
                _ => Vec::new(),
            };
            let all = places.into_iter().zip(got);
            all.filter(|(_, ok)| *ok).map(|(i, _)| i).collect()
        }
    });
    let done: Vec<Vec<usize>> = futures_util::future::join_all(each).await;
    for i in done.into_iter().flatten() {
        out[i] = Ok(());
    }
    out
}

/// PC `mac`'s screen (vnc.rs), whichever server its agent is connected to. None = there is none to be had now.
pub(crate) async fn screen(mac: &str, start: String, thumb: bool) -> Option<Screen> {
    let id = match server_of(mac)? {
        At::Here => return crate::vnc::open(mac, start, thumb).await,
        At::There(id) => id,
    };
    let me = identity()?;
    let (pin, to) = super::member_at(LIVE.lock().as_ref()?, &id)?;
    for a in to {
        let ask = Ask::Screen {
            mac: mac.into(),
            start: start.clone(),
            thumb,
        };
        match link::screen(&me, (a, super::PORT).into(), pin, ask).await {
            Ok(s) => return Some(s),
            Err(e) => tracing::debug!("cluster: the screen of {mac}: {e}"),
        }
    }
    None
}

/// Another server's administrator watches PC `mac`.
pub(super) async fn shown(mac: &str, start: String, thumb: bool) -> Reply {
    match crate::vnc::open(mac, start, thumb).await {
        Some(s) => Reply::Screen(s),
        None => Reply::Say(Answer::No {
            why: "it is in use, or not connected".into(),
        }),
    }
}

/// What the servers send the PC at `ip` now (sysmon.rs).
pub(crate) fn traffic(ip: &str) -> Option<(f64, f64)> {
    let mut sum = crate::sysmon::traffic(ip);
    tell::each_other(KEEP, |_, o| {
        if let Some((a, b)) = o.traffic.get(ip) {
            let s = sum.unwrap_or_default();
            sum = Some((s.0 + a, s.1 + b));
        }
    });
    sum
}

// ---------- the sessions on each disk ----------

/// The PCs that use a disk of another server.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Use {
    /// An iSCSI disk, not a golden.
    games: bool,
    /// Of a golden: its diskless PCs' copy of a games disk (golden::Info::games).
    #[serde(default)]
    copy: bool,
    name: String,
    sessions: usize,
    old: usize,
    /// Version, sessions.
    vers: Vec<(u64, usize)>,
    /// Those connected.
    #[serde(default)]
    pcs: Vec<MachineInfo>,
}

impl Use {
    pub(super) fn of(goldens: &[golden::Info], disks: &[games::Info]) -> Vec<Use> {
        let one = |d: &games::Info, pcs: Vec<MachineInfo>, games, copy| Use {
            games,
            copy,
            name: d.name.clone(),
            sessions: d.sessions,
            old: d.old_sessions,
            vers: d.versions.iter().map(|v| (v.ver, v.sessions)).collect(),
            pcs,
        };
        let on = |g: &golden::Info| {
            let l = g.machines.iter().filter(|m| m.connected);
            l.cloned().collect::<Vec<_>>()
        };
        let mut out: Vec<Use> = goldens
            .iter()
            .map(|g| one(&g.disk, on(g), false, g.games))
            .collect();
        out.extend(disks.iter().map(|d| one(d, Vec::new(), true, false)));
        out.retain(|u| u.sessions > 0 || !u.pcs.is_empty());
        out
    }

    fn add_to(&self, d: &mut games::Info) {
        d.sessions += self.sessions;
        d.old_sessions += self.old;
        for v in &mut d.versions {
            let n = self.vers.iter().find(|(ver, _)| *ver == v.ver);
            v.sessions += n.map_or(0, |(_, n)| *n);
        }
    }
}

fn add_goldens(own: &mut [golden::Info], said: &[Use]) {
    for g in own {
        let name = g.disk.name.clone();
        let of = |u: &&Use| !u.games && u.copy == g.games && u.name == name;
        for u in said.iter().filter(of) {
            u.add_to(&mut g.disk);
            for m in &u.pcs {
                match g.machines.iter_mut().find(|x| x.mac == m.mac) {
                    Some(x) if x.connected => {}
                    Some(x) => *x = m.clone(),
                    None => g.machines.push(m.clone()),
                }
            }
        }
    }
}

fn add_games(own: &mut [games::Info], said: &[Use]) {
    for d in own {
        let of = |u: &&Use| u.games && u.name == d.name;
        let l: Vec<&Use> = said.iter().filter(of).collect();
        l.into_iter().for_each(|u| u.add_to(d));
    }
}

fn uses() -> Vec<Use> {
    let mut l = Vec::new();
    tell::each_other(KEEP, |_, o| l.extend(o.uses.iter().cloned()));
    l
}

/// The goldens of this server with every server's sessions (the pages). Blocking.
pub(crate) fn goldens() -> Option<Vec<golden::Info>> {
    let mut l = crate::iscsi::diskless_status()?;
    add_goldens(&mut l, &uses());
    Some(l)
}

/// The iSCSI disks too. Blocking.
pub(crate) fn disks() -> Option<Vec<games::Info>> {
    let mut l = crate::iscsi::games_status()?;
    add_games(&mut l, &uses());
    Some(l)
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/pcs.rs"]
mod tests;
