// cluster/bases.rs — each PC's own set-up (its base layer: name, licence, agent key, what Windows does at a first
// start) on the server it belongs to and on the one it goes to next. Without it a PC would set itself up again after
// every failover: ten minutes each, for a whole room at once.
// - A server tells the others which bases it has (tell.rs), and only the good ones: made on the version the PC boots,
//   with what the shared data says of the PC today. Every server can judge that by itself, so a base that is out of
//   date is so everywhere, and nobody has to be told to drop one.
// - The two servers that keep a PC's base fetch it from whoever has one. It is put in place by the iSCSI daemon,
//   which knows whether the PC is connected.
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

use super::data::blocking;
use super::files::{self, Item, Kind, Stop};
use super::link::Identity;
use super::tell::{self, Base};
use super::{LIVE, route};
use crate::SharedState;
use crate::db::Machine;
use crate::diskless::{self, BaseState, Golden};
use crate::iscsid::golden::mac12;

/// One that could not be copied is tried again after this long.
const AGAIN: Duration = Duration::from_secs(30);
/// How often layers of PCs that are gone are looked for.
const SWEEP: Duration = Duration::from_secs(600);

/// Another server said something.
pub(super) static WAKE: Notify = Notify::const_new();
/// The drive for them is short of room: why, for the page.
static WHY: Mutex<Option<String>> = Mutex::new(None);

pub(super) fn why() -> Option<String> {
    WHY.lock().clone()
}

pub(super) fn reset() {
    *WHY.lock() = None;
}

/// A golden as the PCs get it here.
struct Served {
    g: Golden,
    newest: u64,
    /// By version.
    ids: std::collections::BTreeMap<u64, String>,
    /// MAC (12 digits) → what the daemon has of it.
    has: HashMap<String, Has>,
}

#[derive(Clone, Copy)]
struct Has {
    base: Option<u64>,
    session: Option<u64>,
    connected: bool,
}

fn served(st: &SharedState) -> Vec<Served> {
    let status = crate::iscsi::diskless_status().unwrap_or_default();
    let goldens = diskless::goldens(st).into_iter();
    goldens
        .filter_map(|g| {
            let i = status.iter().find(|i| !i.games && i.disk.name == g.name)?;
            let has = i.machines.iter();
            Some(Served {
                newest: i.disk.ver,
                ids: files::version_ids(st, Kind::Golden, &g.name),
                has: has
                    .map(|m| {
                        let h = Has {
                            base: m.base_ver,
                            session: m.session_ver,
                            connected: m.connected,
                        };
                        (m.mac.clone(), h)
                    })
                    .collect(),
                g,
            })
        })
        .collect()
}

fn dir(st: &SharedState, golden: &str, mac: &str) -> Result<PathBuf, String> {
    Ok(diskless::dir_of(st, "writeback")?.join(golden).join(mac))
}

/// A PC that set itself up: golden, MAC (12 digits), version.
type Done = (String, String, u64);

/// This server's good bases, and the first boots here that are finished: each becomes a base when its PC starts here
/// again.
pub(super) fn good(st: &SharedState) -> (Vec<Base>, Vec<Done>) {
    let (mut out, mut done) = (Vec::new(), Vec::new());
    let all = st.db.machines().unwrap_or_default();
    for s in served(st) {
        for m in diskless::machines_of(&s.g, &all) {
            let Some(mac) = mac12(&m.mac) else { continue };
            let Some(has) = s.has.get(&mac) else {
                continue;
            };
            let state = diskless::base_state(st, &s.g.name, &m.mac);
            let Some(ver) = &has.base else {
                let v = state.pending.filter(|v| Some(*v) == has.session);
                let kept = BaseState {
                    pending: None,
                    ..state
                };
                let fits = |v: &u64| diskless::base_good(st, &s.g, m, &kept, (*v, s.newest));
                done.extend(v.filter(fits).map(|v| (s.g.name.clone(), mac, v)));
                continue;
            };
            if !diskless::base_good(st, &s.g, m, &state, (*ver, s.newest)) {
                continue;
            }
            let (Some(id), Ok(dir)) = (s.ids.get(ver), dir(st, &s.g.name, &mac)) else {
                continue;
            };
            let file = |f: &str| files::info(&dir.join(f), f.into());
            // The list of blocks is missing when Windows wrote nothing: there is no such base.
            let (Some(a), Some(b)) = (file("base.ovl"), file("base.blocks")) else {
                continue;
            };
            out.push(Base {
                golden: s.g.name.clone(),
                mac,
                ver: *ver,
                id: id.clone(),
                state,
                files: vec![a, b],
            });
        }
    }
    (out, done)
}

/// A base to fetch, and the server to fetch it from.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Want {
    pub from: String,
    pub base: Base,
    /// The PC's MAC as the database has it.
    pub mac: String,
}

/// What this server should have and has not: of each PC whose base it keeps, a good one that another live server has.
fn wants(st: &SharedState) -> Vec<Want> {
    let all = st.db.machines().unwrap_or_default();
    let homes = tell::homes(st);
    let goldens = served(st);
    let (me, members, live) = {
        let g = LIVE.lock();
        let Some(l) = g.as_ref() else {
            return Vec::new();
        };
        let live: HashSet<String> = l
            .cluster
            .others()
            .filter(|m| !l.peers.absent(&m.id))
            .map(|m| m.id.clone())
            .collect();
        (l.cluster.me.clone(), l.cluster.members.clone(), live)
    };
    let theirs = tell::others(&live);
    let mut out = Vec::new();
    for s in &goldens {
        for m in diskless::machines_of(&s.g, &all) {
            let home = homes.of(&tell::mac_key(&m.mac), m.grp.as_deref());
            if !route::keepers(&members, home).iter().any(|k| k.id == me) {
                continue;
            }
            let Some(mac) = mac12(&m.mac) else { continue };
            let Some(has) = s.has.get(&mac) else {
                continue; // not served here yet
            };
            let fits = |ver: u64, state: &BaseState| {
                diskless::base_good(st, &s.g, m, state, (ver, s.newest))
            };
            let good = |v| fits(v, &diskless::base_state(st, &s.g.name, &m.mac));
            if has.connected || has.base.is_some_and(good) {
                continue;
            }
            out.extend(
                pick(&theirs, &s.g.name, &mac, &s.ids, fits).map(|(from, base)| Want {
                    from,
                    base,
                    mac: m.mac.clone(),
                }),
            );
        }
    }
    out
}

/// The first server of `theirs` with a base for PC `mac` on `golden` that `fits` and lies on the same version as here.
fn pick(
    theirs: &[(String, tell::Own)],
    golden: &str,
    mac: &str,
    ids: &std::collections::BTreeMap<u64, String>,
    fits: impl Fn(u64, &BaseState) -> bool,
) -> Option<(String, Base)> {
    theirs.iter().find_map(|(id, o)| {
        let b = o.bases.iter().find(|b| {
            b.golden == golden
                && b.mac == mac
                && ids.get(&b.ver).is_some_and(|i| !i.is_empty() && *i == b.id)
                && fits(b.ver, &b.state)
        })?;
        Some((id.clone(), b.clone()))
    })
}

/// Fetch what this server should keep, for ever.
pub(super) async fn fetch(st: SharedState, me: Arc<Identity>) {
    let mut wrong: HashMap<(String, String), Instant> = HashMap::new();
    let mut swept = Instant::now();
    loop {
        let mut why = None;
        // The list is made again for each: copying a room's takes long, and PCs start and set themselves up meanwhile.
        loop {
            let list = blocking(&st, |st| Ok(wants(st))).await.unwrap_or_default();
            wrong.retain(|_, t| t.elapsed() < AGAIN);
            let of = |w: &Want| (w.base.golden.clone(), w.base.mac.clone());
            if list.iter().any(|w| wrong.contains_key(&of(w))) {
                why = why.or_else(self::why);
            }
            let Some(w) = list.into_iter().find(|w| !wrong.contains_key(&of(w))) else {
                break;
            };
            let k = of(&w);
            match get(&st, &me, &w).await {
                Ok(()) => tracing::info!(
                    "cluster: golden {}: {}'s own set-up is here too",
                    k.0,
                    w.mac
                ),
                Err(e) => {
                    let e = match e {
                        Stop::Changed => "it changed meanwhile".to_string(),
                        Stop::Wrong(e) => e,
                    };
                    tracing::debug!("cluster: golden {}: base of {}: {e}", k.0, w.mac);
                    if e.contains("free") {
                        *WHY.lock() = Some(e.clone());
                        why = Some(e);
                    }
                    wrong.insert(k, Instant::now());
                }
            }
        }
        *WHY.lock() = why;
        if swept.elapsed() >= SWEEP {
            swept = Instant::now();
            let _ = blocking(&st, |st| {
                sweep(st);
                Ok(())
            })
            .await;
        }
        let _ = tokio::time::timeout(Duration::from_secs(10), WAKE.notified()).await;
    }
}

async fn get(st: &SharedState, me: &Identity, w: &Want) -> Result<(), Stop> {
    let b = &w.base;
    let i = Item {
        kind: Kind::Base,
        name: format!("{}/{}", b.golden, b.mac),
        id: String::new(),
        files: b.files.clone(),
        disk: None,
    };
    let (g, mac) = (b.golden.clone(), b.mac.clone());
    let dir = blocking(st, move |st| {
        let wb = diskless::dir_of(st, "writeback")?;
        let d = wb.join(&g).join(&mac);
        crate::volumes::place_layers(st, &wb, &d)?;
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        Ok(d)
    })
    .await?;
    for f in &b.files {
        let to = dir.join(f.path.replacen("base.", "copy.", 1));
        files::copy_file(st, me, Some(&w.from), &i, f, f.stamp(), to).await?;
    }
    // Not while its boot is being prepared here.
    let turn = diskless::Turn::take(&w.mac).await;
    if turn.is_none() {
        return Err(Stop::Wrong("it is starting".into()));
    }
    let w = w.clone();
    blocking(st, move |st| {
        let b = &w.base;
        // It may have set itself up here meanwhile, or be another PC by now (its name, its key).
        if !wants(st).iter().any(|x| x.base == *b) {
            return Err("not wanted any more".into());
        }
        // Its state here stays until the daemon took the new one: cut off in between, the old state does not fit it,
        // or it does and the base is a good one.
        crate::iscsi::diskless_base(&b.golden, &w.mac, b.ver)?;
        diskless::set_base_state(st, &b.golden, &w.mac, &b.state);
        drop(turn);
        Ok(())
    })
    .await?;
    Ok(())
}

/// Bases here of PCs that belong to other servers now, when the two that keep them have them: golden, MAC.
fn spare(st: &SharedState) -> Vec<(String, String)> {
    let all = st.db.machines().unwrap_or_default();
    let homes = tell::homes(st);
    let (me, members, live) = {
        let g = LIVE.lock();
        let Some(l) = g.as_ref() else {
            return Vec::new();
        };
        let live = l.cluster.others().filter(|m| !l.peers.absent(&m.id));
        let live: HashSet<String> = live.map(|m| m.id.clone()).collect();
        (l.cluster.me.clone(), l.cluster.members.clone(), live)
    };
    let theirs = tell::others(&live);
    let mut out = Vec::new();
    for s in served(st) {
        for m in diskless::machines_of(&s.g, &all) {
            let Some(mac) = mac12(&m.mac) else { continue };
            let here = s.has.get(&mac);
            if !here.is_some_and(|h| h.base.is_some() && !h.connected) {
                continue;
            }
            let home = homes.of(&tell::mac_key(&m.mac), m.grp.as_deref());
            let keep = route::keepers(&members, home);
            let keep: Vec<&str> = keep.iter().map(|k| k.id.as_str()).collect();
            if is_spare(&me, &keep, &theirs, &s.g.name, &mac) {
                out.push((s.g.name.clone(), mac));
            }
        }
    }
    out
}

/// Server `me` does not have to keep the base: all of `keep` have a good one.
fn is_spare(
    me: &str,
    keep: &[&str],
    theirs: &[(String, tell::Own)],
    golden: &str,
    mac: &str,
) -> bool {
    let has = |id: &&str| {
        let o = theirs.iter().find(|(i, _)| i == id);
        o.is_some_and(|(_, o)| o.bases.iter().any(|b| b.golden == golden && b.mac == mac))
    };
    keep.len() > 1 && !keep.contains(&me) && keep.iter().all(has)
}

/// Layers of PCs that were deleted (on the primary, by an administrator), and bases that other servers keep now.
fn sweep(st: &SharedState) {
    for (golden, mac) in spare(st) {
        match crate::iscsi::diskless_forget(&golden, &mac) {
            Ok(()) => tracing::info!("cluster: {golden}: the base of {mac} is kept by others now"),
            Err(e) => tracing::debug!("cluster: {golden}: base of {mac}: {e}"),
        }
    }
    let (Ok(all), Ok(wb)) = (st.db.machines(), diskless::dir_of(st, "writeback")) else {
        return;
    };
    let known: HashSet<String> = all.iter().filter_map(|m: &Machine| mac12(&m.mac)).collect();
    let goldens = diskless::goldens(st).into_iter().map(|g| (g.name, false));
    let games = crate::games::disks(st).into_iter().map(|d| (d.name, true));
    for (name, games) in goldens.chain(games) {
        let d = wb.join(if games {
            format!(".games-{name}")
        } else {
            name.clone()
        });
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if mac12(&n).as_deref() != Some(&n) || known.contains(&n) {
                continue;
            }
            let r = match games {
                true => crate::iscsi::diskless_games_forget(&name, &n),
                false => crate::iscsi::diskless_forget(&name, &n),
            };
            match r {
                Ok(()) => tracing::info!("cluster: {name}: layers of {n}, a deleted PC, removed"),
                Err(e) => tracing::debug!("cluster: {name}: layers of {n}: {e}"),
            }
        }
    }
}

/// A file of a base, for another server. `name` is "<golden>/<mac>".
pub(super) fn place(st: &SharedState, name: &str, path: &str) -> Result<PathBuf, String> {
    let (g, mac) = name.split_once('/').ok_or("no such base")?;
    if !diskless::valid_name(g)
        || mac12(mac).as_deref() != Some(mac)
        || !["base.ovl", "base.blocks"].contains(&path)
    {
        return Err("no such base".into());
    }
    Ok(dir(st, g, mac)?.join(path))
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/bases.rs"]
mod tests;
