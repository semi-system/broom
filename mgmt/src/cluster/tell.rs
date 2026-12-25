// cluster/tell.rs — what every server tells every other one each few seconds: the PCs whose set-up (base layer) it has,
// and the PCs whose Remote agent is connected to it. With the heartbeat and the list of disks it answers where a PC
// boots (`order_for`) and who answers DHCP (`answers_dhcp`).
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::ask::{ask_member, blocking};
use super::beat::State;
use super::copies::{self, Lost};
use super::files::{self, Info, Kind};
use super::link::{Answer, Ask, Identity};
use super::pcs::{self, Pc, Use};
use super::route::{self, Facts, Homes};
use super::state::Role;
use super::{HERE, LIVE, Live};
use crate::SharedState;
use crate::db::Machine;
use crate::diskless::BaseState;

const EVERY: Duration = Duration::from_secs(3);
pub(super) const HOMES: &str = "homes";

/// A PC's base layer that is good for its next boot on the server that has it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Base {
    pub golden: String,
    /// 12 hex digits.
    pub mac: String,
    /// The golden's version it lies on, and that version's id.
    pub ver: u64,
    pub id: String,
    pub state: BaseState,
    pub files: Vec<Info>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Own {
    pub bases: Vec<Base>,
    /// PCs that set themselves up there and will keep it when they start there again: golden, MAC (12 digits), version.
    #[serde(default)]
    pub done: Vec<(String, String, u64)>,
    /// MACs, lower case.
    pub agents: Vec<String>,
    #[serde(default)]
    pub pcs: Vec<Pc>,
    /// What it sends to each address now, bytes/s (sysmon.rs).
    #[serde(default)]
    pub traffic: HashMap<String, (f64, f64)>,
    #[serde(default)]
    pub uses: Vec<Use>,
    #[serde(default)]
    pub update: super::update::Said,
    /// Why base layers could not be copied here.
    #[serde(default)]
    pub why: Option<String>,
    /// What was changed there while another server was the primary too.
    #[serde(default)]
    pub asides: Vec<Lost>,
    /// Files that were set aside there (files::kept).
    #[serde(default)]
    pub kept: Vec<String>,
}

/// What each server said last and when, this one included. A server that died stays as it was.
static TOLD: Mutex<Option<HashMap<String, (Own, Instant)>>> = Mutex::new(None);
/// This server answers DHCP in the primary's place, as `watch` saw it last.
static LEADS: AtomicBool = AtomicBool::new(false);

/// Another cluster, or none.
pub(super) fn reset() {
    *TOLD.lock() = None;
    LEADS.store(false, Ordering::Relaxed);
}

/// What server `id` said last.
pub(super) fn of(id: &str) -> Option<Own> {
    TOLD.lock().as_ref()?.get(id).map(|(o, _)| o.clone())
}

/// What server `id` said last, if that was after `t`.
pub(super) fn since(id: &str, t: Instant) -> Option<Own> {
    let g = TOLD.lock();
    let (o, at) = g.as_ref()?.get(id)?;
    (*at > t).then(|| o.clone())
}

fn put(id: &str, o: Own) {
    let mut g = TOLD.lock();
    g.get_or_insert_default()
        .insert(id.into(), (o, Instant::now()));
}

/// This server's part, from the daemon and the database. Blocking.
fn own(st: &SharedState) -> Own {
    let (bases, done) = super::bases::good(st);
    let goldens = crate::iscsi::diskless_status().unwrap_or_default();
    let disks = crate::iscsi::games_status().unwrap_or_default();
    let agents = crate::vnc::agents_here();
    Own {
        bases,
        done,
        agents: agents.into_iter().map(|a| a.0).collect(),
        pcs: pcs::told(st),
        traffic: crate::sysmon::all_traffic(),
        uses: Use::of(&goldens, &disks),
        update: super::update::said(st),
        why: super::bases::why(),
        asides: copies::asides(st),
        kept: files::kept(st),
    }
}

/// The administrator has seen list `id` of server `server`.
pub(super) fn forget_aside(server: &str, id: i64) {
    if let Some((o, _)) = TOLD.lock().as_mut().and_then(|t| t.get_mut(server)) {
        o.asides.retain(|a| a.id != id);
    }
}

/// What the servers `ids` said last.
pub(super) fn others(ids: &HashSet<String>) -> Vec<(String, Own)> {
    let g = TOLD.lock();
    let l = g.iter().flatten().filter(|(id, _)| ids.contains(*id));
    l.map(|(id, (o, _))| (id.clone(), o.clone())).collect()
}

/// The answer to another server.
pub(super) fn answer(me: &str) -> Answer {
    Answer::Own(Box::new(of(me).unwrap_or_default()))
}

/// Ask every other server that is there, for ever.
pub(super) async fn watch(st: SharedState, me: Arc<Identity>) {
    loop {
        let (ids, all) = {
            let g = LIVE.lock();
            let Some(l) = g.as_ref() else { return };
            let there = l.cluster.others().filter(|m| !l.peers.absent(&m.id));
            let there: Vec<String> = there.map(|m| m.id.clone()).collect();
            let all: HashSet<String> = l.cluster.members.iter().map(|m| m.id.clone()).collect();
            ((l.cluster.me.clone(), there), all)
        };
        if let Some(t) = TOLD.lock().as_mut() {
            t.retain(|id, _| all.contains(id));
        }
        let id = ids.0.clone();
        let mine = move |st: &SharedState| {
            files::note_own(st, &id);
            Ok(own(st))
        };
        match blocking(&st, mine).await {
            Ok(o) => put(&ids.0, o),
            Err(e) => tracing::error!("cluster: {e}"),
        }
        let asked = ids.1.iter().map(|id| {
            let me = me.clone();
            async move {
                match ask_member(&me, id, || Ask::Own).await {
                    Ok((Answer::Own(mut o), _)) => {
                        o.pcs = pcs::came(o.pcs);
                        put(id, *o);
                    }
                    Ok((a, _)) => tracing::debug!("cluster: {id}: {a:?}"),
                    Err(e) => tracing::debug!("cluster: {id}: {e}"),
                }
            }
        });
        futures_util::future::join_all(asked).await;
        pcs::forget_old(&st);
        super::bases::WAKE.notify_one();
        tokio::time::sleep(EVERY).await;
    }
}

/// What every other server said last, `keep` ago at most.
pub(super) fn each_other(keep: Duration, mut f: impl FnMut(&str, &Own)) {
    let me = LIVE.lock().as_ref().map(|l| l.cluster.me.clone());
    let Some(me) = me else { return };
    let g = TOLD.lock();
    for (id, (o, at)) in g.iter().flatten() {
        if *id != me && at.elapsed() <= keep {
            f(id, o);
        }
    }
}

/// The Remote agent of `mac` (lower case) was connected to another server when that was last heard, `keep` ago at most.
pub(crate) fn agent_elsewhere(mac: &str, keep: Duration) -> bool {
    let mut found = false;
    each_other(keep, |_, o| found |= o.agents.iter().any(|a| a == mac));
    found
}

// ---------- DHCP ----------

/// This server answers DHCP now. True for a server in no cluster.
pub(crate) fn answers_dhcp() -> bool {
    LIVE.lock().as_ref().is_none_or(|l| {
        let c = &l.cluster;
        if c.role() == Role::Primary {
            return super::leads(l);
        }
        let lan = || super::lan_up(&HERE.lock().0.clone());
        // The primary is there, but does not know yet whether it is one: it answers nobody.
        let unsure =
            |id: &str| *id == c.primary && l.peers.state(id) == State::Live && !l.peers.claims(id);
        let absent = |id: &str| l.peers.absent(id) || unsure(id);
        // Another one took over, and this server does not have its list yet.
        let new = |m: &super::Member| l.peers.claims(&m.id) && !l.peers.absent(&m.id);
        // One that has no copy of the data yet knows no PC.
        copies::head().is_copy() && !c.others().any(new) && route::leads(c, lan(), absent)
    })
}

/// A secondary took the primary's place at DHCP, or gave it back: said once.
pub(super) fn note_dhcp(st: &SharedState) {
    let is = super::secondary() && answers_dhcp();
    if LEADS.swap(is, Ordering::Relaxed) == is {
        return;
    }
    if is {
        crate::notices::warn(
            st,
            "cluster:dhcp",
            "Servers: the primary does not serve the PCs now. This server starts them in its place.",
        );
    } else if super::secondary() {
        tracing::info!("cluster: the primary starts the PCs again");
    }
}

/// The part of the pool this server gives to new PCs, and whether the rest of it can be used too: only while every other
/// server is heard and hears this one — or it may be giving out the same addresses. None = all of it is its own.
pub(crate) fn pool_part(
    start: Ipv4Addr,
    end: Ipv4Addr,
) -> Option<(Option<(Ipv4Addr, Ipv4Addr)>, bool)> {
    let g = LIVE.lock();
    let l = g.as_ref().filter(|l| l.cluster.members.len() > 1)?;
    let i = l
        .cluster
        .members
        .iter()
        .position(|m| m.id == l.cluster.me)?;
    let all = l.cluster.others().all(|m| l.peers.both_ways(&m.id));
    Some((route::slice(start, end, i, l.cluster.members.len()), all))
}

// ---------- which server a PC boots from ----------

pub(super) fn homes(st: &SharedState) -> Homes {
    serde_json::from_str(&st.db.get_config(HOMES, "{}")).unwrap_or_default()
}

pub(super) fn mac_key(mac: &str) -> String {
    mac.to_lowercase().replace('-', ":")
}

/// Where server `m` is now.
pub(super) fn addr_of(l: &Live, m: &super::Member) -> Ipv4Addr {
    let now = match m.id == l.cluster.me {
        true => HERE.lock().1,
        false => l.peers.last(&m.id).map(|b| b.addr),
    };
    now.unwrap_or(m.addr)
}

/// Every server by weight, and those no PC can count on. None = in no cluster.
pub(crate) fn servers() -> Option<(Vec<Ipv4Addr>, Vec<Ipv4Addr>)> {
    let g = LIVE.lock();
    let l = g.as_ref()?;
    let of = |id: &str| Facts {
        absent: id != l.cluster.me && l.peers.absent(id),
        ..Facts::default()
    };
    let all = route::order(&l.cluster.members, None, |_| Facts::default());
    let down = all.iter().filter(|m| of(&m.id).absent);
    let down = down.map(|m| addr_of(l, m)).collect();
    Some((all.iter().map(|m| addr_of(l, m)).collect(), down))
}

/// What a PC boots, as far as it decides where.
enum Want {
    /// A golden and the version its group is held on.
    Golden(String, Option<u64>),
    Image(String),
}

fn want(st: &SharedState, m: &Machine) -> Option<Want> {
    let goldens = crate::diskless::goldens(st);
    let one = std::slice::from_ref(m);
    let mut mine = goldens
        .iter()
        .filter(|g| !crate::diskless::machines_of(g, one).is_empty());
    let images = crate::boot::images_of(st, m);
    let choice = crate::boot::choice_of(st, m.id).unwrap_or_default();
    let golden = |g: &crate::diskless::Golden| {
        Want::Golden(
            g.name.clone(),
            crate::pins::pin_for(&g.pins, m.grp.as_deref()),
        )
    };
    if let Some(n) = choice.strip_prefix("/boot/diskless?golden=")
        && let Some(g) = mine.clone().find(|g| g.name == n)
    {
        return Some(golden(g));
    }
    if let Some(n) = choice.strip_prefix("/boot/start?image=")
        && images.iter().any(|(i, _)| i == n)
    {
        return Some(Want::Image(n.into()));
    }
    mine.next().map(golden).or_else(|| {
        let i = images.into_iter().find(|(_, auto)| *auto)?;
        Some(Want::Image(i.0))
    })
}

/// PC `m` does an administrator's work, which is only on the primary.
fn works(st: &SharedState, m: &Machine) -> bool {
    crate::diskless::goldens(st)
        .iter()
        .any(|g| g.maint == Some(m.id))
        || crate::games::disks(st)
            .iter()
            .any(|d| d.update == Some(m.id))
        || crate::diag::menu_entry(m).is_some()
        || crate::onboard::menu_entry(st, m).is_some()
        || crate::boot::once_of(st, m.id).is_some_and(|o| o.what != "shell")
}

/// Every server in the order PC `mac` tries them. None = in no cluster. Blocking.
pub(crate) fn order_for(st: &SharedState, mac: &str) -> Option<Vec<Ipv4Addr>> {
    LIVE.lock().as_ref()?;
    let mac = mac_key(mac);
    let m = crate::machines::by_mac(st, &mac).ok().flatten();
    // Work for it waits, or it is a new PC: only the primary can do that.
    let m = m.filter(|m| !works(st, m));
    let want = m.as_ref().and_then(|m| want(st, m));
    let homes = homes(st);
    let have = files::haves();
    let told = TOLD.lock().clone().unwrap_or_default();
    let g = LIVE.lock();
    let l = g.as_ref()?;
    let c = &l.cluster;
    let absent = |id: &str| id != c.me && l.peers.absent(id);
    let home = match &m {
        Some(m) => homes.of(&mac, m.grp.as_deref()),
        None => Some(c.primary.as_str()),
    };
    let has = |id: &str, kind, name: &str| {
        let l = have.get(id)?.iter();
        l.clone()
            .find(|h| h.kind == kind && h.name == name)
            .cloned()
    };
    // The newest version somebody can serve now.
    let newest = |name: &str| {
        let there = c.members.iter().filter(|m| !absent(&m.id));
        let v = there.filter_map(|m| has(&m.id, Kind::Golden, name));
        v.map(|h| h.ver).max().unwrap_or(0)
    };
    let hex = mac.replace(':', "");
    let l2 = route::order(&c.members, home, |s| {
        let (lacks, base) = match &want {
            None => (false, true),
            Some(Want::Image(n)) => {
                let h = has(&s.id, Kind::Image, n);
                (h.is_none_or(|h| h.id.is_empty()), true)
            }
            Some(Want::Golden(n, pin)) => {
                let lacks = has(&s.id, Kind::Golden, n).is_none_or(|h| {
                    h.id.is_empty()
                        || match pin {
                            Some(v) => !(h.from..=h.ver).contains(v),
                            None => h.ver < newest(n),
                        }
                });
                let its = |g: &str, mac: &str| g == n && mac == hex;
                let base = told.get(&s.id).is_some_and(|(o, _)| {
                    o.bases.iter().any(|b| its(&b.golden, &b.mac))
                        || o.done.iter().any(|(g, mac, _)| its(g, mac))
                });
                (lacks, base)
            }
        };
        Facts {
            absent: absent(&s.id),
            lacks,
            base,
        }
    });
    Some(l2.iter().map(|m| addr_of(l, m)).collect())
}

/// What of `homes` an administrator may choose: the server of one PC, or of a group.
#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = ClusterHomeBody)]
pub(super) struct HomeBody {
    /// MAC of the PC. This or `group`.
    #[serde(default)]
    pc: Option<String>,
    #[serde(default)]
    group: Option<String>,
    /// The server's id; null = Broom chooses.
    #[serde(default)]
    server: Option<String>,
}

/// On the primary: change `homes` as one step.
fn edit_homes(
    st: &SharedState,
    f: impl FnOnce(&mut Homes) -> Result<(), String>,
) -> Result<(), String> {
    if super::secondary() {
        return Err("only the primary can change this".into());
    }
    crate::db::edit_json(&*st.db, HOMES, f)??;
    settle_homes(st)
}

fn set_home(st: &SharedState, b: HomeBody) -> Result<(), String> {
    if let Some(s) = &b.server {
        let g = LIVE.lock();
        let l = g.as_ref().ok_or(super::NOT_IN)?;
        l.cluster.member(s).ok_or("no such server")?;
    }
    let text = |s: Option<String>| s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    match (text(b.pc), text(b.group)) {
        (Some(pc), None) => {
            let mac = crate::devices::norm_mac(&pc).ok_or("that is not a MAC address")?;
            let mac = mac_key(&mac);
            let known = crate::machines::by_mac(st, &mac).map_err(|e| e.1)?;
            known.ok_or("no such PC")?;
            edit_homes(st, |h| {
                match b.server {
                    Some(s) => h.pcs.insert(mac, s),
                    None => h.pcs.remove(&mac),
                };
                Ok(())
            })
        }
        (None, Some(g)) => edit_homes(st, |h| {
            h.groups.retain(|k, _| !k.eq_ignore_ascii_case(&g));
            if let Some(s) = b.server {
                h.groups.insert(g, s);
            }
            Ok(())
        }),
        _ => Err("a PC or a group".into()),
    }
}

/// A group has another name now (None: it is gone): the server chosen for it goes with it.
pub(crate) fn rename_group(st: &SharedState, from: &str, to: Option<&str>) -> Result<(), String> {
    let same = |k: &String| k.eq_ignore_ascii_case(from);
    if !homes(st).groups.keys().any(same) {
        return Ok(());
    }
    crate::db::edit_json(&*st.db, HOMES, |h: &mut Homes| {
        let of = h
            .groups
            .iter()
            .find(|(k, _)| same(k))
            .map(|(_, s)| s.clone());
        h.groups.retain(|k, _| !same(k));
        if let (Some(to), Some(s)) = (to, of) {
            // Into a group that has a server of its own: that one counts.
            if !h.groups.keys().any(|k| k.eq_ignore_ascii_case(to)) {
                h.groups.insert(to.into(), s);
            }
        }
        Ok::<_, String>(())
    })?
}

async fn change(
    st: SharedState,
    f: impl FnOnce(&SharedState) -> Result<(), String> + Send + 'static,
) -> Result<axum::Json<serde_json::Value>, crate::api::ApiError> {
    let r = tokio::task::spawn_blocking(move || f(&st)).await;
    r.map_err(crate::api::ise)?.map_err(crate::api::bad)?;
    Ok(crate::api::ok())
}

/// POST /api/cluster/home (owner, on the primary) — the server a PC, or a group's PCs, start from.
#[utoipa::path(post, path = "/api/cluster/home", tag = "Servers", request_body = HomeBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
pub(super) async fn home_web(
    axum::extract::State(st): axum::extract::State<SharedState>,
    axum::Json(b): axum::Json<HomeBody>,
) -> Result<axum::Json<serde_json::Value>, crate::api::ApiError> {
    change(st, |st| set_home(st, b)).await
}

/// POST /api/cluster/spread (owner, on the primary) — the PCs nobody chose a server for are shared out again, over the
/// servers there are now.
#[utoipa::path(post, path = "/api/cluster/spread", tag = "Servers", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
pub(super) async fn spread_web(
    axum::extract::State(st): axum::extract::State<SharedState>,
) -> Result<axum::Json<serde_json::Value>, crate::api::ApiError> {
    let f = |h: &mut Homes| {
        // With one of them off all PCs would get the others, and stay there.
        let off: Vec<String> = LIVE.lock().as_ref().map_or_else(Vec::new, |l| {
            let off = l.cluster.others().filter(|m| l.peers.absent(&m.id));
            off.map(|m| m.name.clone()).collect()
        });
        if !off.is_empty() {
            return Err(format!(
                "{} is not there now: the PCs can be shared out when every server is on, or after it was removed",
                off.join(", ")
            ));
        }
        h.auto.clear();
        Ok(())
    };
    change(st, move |st| edit_homes(st, f)).await
}

/// On the primary: every PC gets a server. Blocking.
pub(super) fn settle_homes(st: &SharedState) -> Result<(), String> {
    let (all, ready) = {
        let g = LIVE.lock();
        let Some(l) = g
            .as_ref()
            .filter(|l| super::leads(l) && !super::role::handing())
        else {
            return Ok(());
        };
        let c = &l.cluster;
        if c.members.len() < 2 {
            return Ok(());
        }
        let mut ready = Vec::new();
        for m in route::order(&c.members, None, |_| Facts::default()) {
            let room = match m.id == c.me {
                true => Some(super::ROOM.load(Ordering::Relaxed)),
                false => l
                    .peers
                    .last(&m.id)
                    .filter(|b| !l.peers.absent(&m.id) && b.data.is_copy())
                    .map(|b| b.room),
            };
            ready.extend(room.map(|r| (m.id.clone(), r)));
        }
        (c.members.clone(), ready)
    };
    let pcs = st.db.machines().map_err(|e| e.to_string())?;
    let pcs: Vec<_> = pcs.into_iter().map(|m| (mac_key(&m.mac), m.grp)).collect();
    let mut h = homes(st);
    let before = h.clone();
    h.spread(&pcs, &all, &ready);
    if h == before {
        return Ok(());
    }
    // An administrator may be changing it at the same moment: as one step, on what is there.
    crate::db::edit_json_auto(&*st.db, HOMES, |h: &mut Homes| {
        h.spread(&pcs, &all, &ready);
        Ok::<_, String>(())
    })?
}

/// For the Servers page: PCs whose server is `id`, and (PCs with a set-up somewhere, those with it on two servers).
pub(super) fn status(st: &SharedState) -> serde_json::Value {
    let h = homes(st);
    let mut n: HashMap<&str, usize> = HashMap::new();
    let pcs = st.db.machines().unwrap_or_default();
    for m in &pcs {
        if let Some(s) = h.of(&mac_key(&m.mac), m.grp.as_deref()) {
            *n.entry(s).or_default() += 1;
        }
    }
    let told = TOLD.lock();
    let mut on: HashMap<(&str, &str), HashSet<&str>> = HashMap::new();
    for (id, (o, _)) in told.iter().flatten() {
        for b in &o.bases {
            on.entry((&b.golden, &b.mac)).or_default().insert(id);
        }
    }
    let why: HashMap<&String, &String> = told
        .iter()
        .flatten()
        .filter_map(|(id, (o, _))| Some((id, o.why.as_ref()?)))
        .collect();
    let asides = told.iter().flatten().flat_map(|(id, (o, _))| {
        let of = o.asides.iter();
        of.map(move |a| serde_json::json!({"server": id, "list": a}))
    });
    let asides: Vec<_> = asides.collect();
    let kept = told
        .iter()
        .flatten()
        .filter(|(_, (o, _))| !o.kept.is_empty());
    let kept: Vec<_> = kept
        .map(|(id, (o, _))| serde_json::json!({"server": id, "files": o.kept}))
        .collect();
    serde_json::json!({
        "asides": asides,
        "kept": kept,
        "homes": n,
        "groups": h.groups,
        "pcs": h.pcs,
        "bases": on.len(),
        "bases_twice": on.values().filter(|s| s.len() > 1).count(),
        "bases_why": why,
    })
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/tell.rs"]
mod tests;
