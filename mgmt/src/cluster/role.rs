// cluster/role.rs — this server becomes the primary, or stops being it. lead.rs decides, here it is done.
// - `watch` looks once a second at what the heartbeats say.
// - A change of role is one step in the database (its mode and who the primary is, together); then the tasks of the
//   role are exchanged. Heartbeat, server list and base layers go on. A power cut leaves the old role or the new one.
// - Two primaries that meet: the lower one compares its journal and its disks with the other's (`Ask::Meet`), and then
//   follows it, or leads with a later term. What an administrator changed on the one that follows is kept in a list
//   (db/repl.rs) and in a copy of its database; disks that only it has are set aside when the other's come (files.rs).
// - `hand` gives the role to another server because an administrator wants it.
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::beat::State;
use super::data::{self, blocking};
use super::lead::{self, Do, Other, Outcome, View};
use super::link::{Answer, Ask, Identity};
use super::seal::Seal;
use super::state::{Cluster, Followed, List, Role};
use super::{BUSY, EDIT, HERE, LIVE, Live, files};
use crate::SharedState;
use crate::api::{ApiError, bad, ise};
use crate::db::{Aside, Head, Met, Mode};

/// How long the last changes may take to reach the server that is to be the primary.
const LAST: Duration = Duration::from_secs(10);

/// What runs on a secondary only.
static TASKS: Mutex<Vec<tokio::task::JoinHandle<()>>> = Mutex::new(Vec::new());
/// This server is giving its role to another one: it is still the primary for the others, and changes nothing.
static HANDING: AtomicBool = AtomicBool::new(false);

pub(super) fn handing() -> bool {
    HANDING.load(Ordering::Relaxed)
}

/// While it lives, `handing`.
struct Handing;

impl Handing {
    fn new() -> Handing {
        HANDING.store(true, Ordering::Relaxed);
        Handing
    }
}

impl Drop for Handing {
    fn drop(&mut self) {
        HANDING.store(false, Ordering::Relaxed);
    }
}

/// Copy the primary's data and disks, from now on.
pub(super) fn copy_from_primary(st: &SharedState, me: &Arc<Identity>) {
    let mut t = TASKS.lock();
    t.push(tokio::spawn(data::pull(st.clone(), me.clone())));
    t.push(tokio::spawn(data::report(st.clone(), me.clone())));
    t.push(tokio::spawn(files::watch(st.clone(), me.clone())));
    t.push(tokio::spawn(files::fetch(st.clone(), me.clone())));
}

pub(super) async fn stop_copying() {
    let tasks = std::mem::take(&mut *TASKS.lock());
    for t in tasks {
        t.abort();
        let _ = t.await;
    }
}

/// A server that has something only here, and cannot be the primary now, compares again after this long.
const AGAIN: Duration = Duration::from_secs(10);
const WAITS: &str = "something was changed only here, but this server cannot be the primary yet: its cable to the PCs \
                     is out, or it crashed again and again";

static WAITING: AtomicBool = AtomicBool::new(false);

/// This server has something that only it has, and cannot be the primary yet: for the Servers page.
pub(super) fn waits() -> bool {
    WAITING.load(Ordering::Relaxed)
}

/// Look, decide, do: for ever. A change of role holds BUSY: leaving the cluster ends this task only in between.
pub(super) async fn watch(st: SharedState, me: Arc<Identity>) {
    // Since when this server's network card to the PCs has a link, by the clock of `Peers`.
    let mut link: Option<Duration> = Some(Duration::ZERO);
    let mut said = String::new();
    // When it was last compared with another primary, and has to wait before it may take the role.
    let mut waits: Option<Instant> = None;
    loop {
        tokio::time::sleep(Duration::from_secs(1)).await;
        let lan = super::lan_up(&HERE.lock().0.clone());
        let decide = |link: &mut Option<Duration>| {
            let g = LIVE.lock();
            let l = g.as_ref()?;
            let now = l.peers.up();
            *link = lan.then(|| link.unwrap_or(now));
            let since = link.map_or(Duration::ZERO, |t| now.saturating_sub(t));
            Some(lead::next(&view(l, data::head(), since)?))
        };
        let what = decide(&mut link);
        if !matches!(what, Some(Do::Meet(_))) {
            WAITING.store(false, Ordering::Relaxed);
        }
        if matches!(what, None | Some(Do::Nothing)) {
            continue;
        }
        // Somebody joins, leaves or gets the role: afterwards it may look different.
        let Ok(_one) = BUSY.try_lock() else { continue };
        let r = match decide(&mut link) {
            None | Some(Do::Nothing) => continue,
            Some(Do::Doubt) => doubt(&st).await,
            Some(Do::Sure) => sure(&st).await,
            Some(Do::Promote(term)) => {
                let old = primary_name();
                let failing = LIVE.lock().as_ref().is_some_and(|l| {
                    let p = &l.cluster.primary;
                    l.peers.failing(p) && l.peers.heard(p)
                });
                let r = take_lead(&st, term).await;
                if r.is_ok() {
                    let why = match failing {
                        true => "keeps crashing: look at its log",
                        false => "did not answer for half a minute",
                    };
                    let mut e = format!(
                        "Servers: {old} {why}. This server is the primary now: make changes here."
                    );
                    let l = blocking(&st, files::lacking_here).await.unwrap_or_default();
                    if !l.is_empty() {
                        e += &format!(
                            " Not copied here in time, so PCs cannot use it until {old} is back and it is copied from \
                             there: {}.",
                            l.join(", ")
                        );
                    }
                    crate::notices::warn(&st, "cluster:role", &e);
                }
                r
            }
            // Nothing new comes of asking every second.
            Some(Do::Meet(_)) if waits.is_some_and(|t| t.elapsed() < AGAIN) => continue,
            Some(Do::Meet(id)) => {
                let r = meet(&st, &me, &id, lan).await;
                waits = matches!(r, Ok(false)).then(Instant::now);
                WAITING.store(waits.is_some(), Ordering::Relaxed);
                match r {
                    Ok(false) => Err(WAITS.into()),
                    r => r.map(|_| ()),
                }
            }
        };
        let e = r.err().unwrap_or_default();
        if !e.is_empty() && e != said {
            tracing::warn!("cluster: role: {e}");
        }
        said = e;
    }
}

/// What this server knows of the others. None = it is not in its own list.
fn view(l: &Live, head: Head, lan: Duration) -> Option<View> {
    let c = &l.cluster;
    let others = c.others().map(|m| {
        let b = l.peers.last(&m.id);
        Other {
            id: m.id.clone(),
            weight: b.map_or(m.weight, |b| b.weight),
            state: l.peers.state(&m.id),
            claims: l.peers.claims(&m.id),
            term: b.map_or(0, |b| b.term),
            seq: b.map_or(0, |b| b.data.seq),
            copy: b.is_some_and(|b| b.data.uid != 0),
            quiet: l.peers.quiet(&m.id),
            back: l.peers.back(&m.id),
            failing: l.peers.failing(&m.id),
        }
    });
    Some(View {
        me: c.me.clone(),
        weight: c.member(&c.me)?.weight,
        primary: c.primary.clone(),
        term: c.term,
        sure: l.sure,
        seq: head.seq,
        copy: head.uid != 0,
        lan,
        met: l.peers.met(lan),
        up: l.peers.up(),
        others: others.collect(),
    })
}

/// The primary's name and address, for a notice.
fn primary_name() -> String {
    let g = LIVE.lock();
    let c = g.as_ref().map(|l| &l.cluster);
    let m = c.and_then(|c| c.others().find(|m| m.id == c.primary));
    m.map_or_else(
        || "the primary".into(),
        |m| format!("{} ({})", m.name, m.addr),
    )
}

/// Change the cluster and, in the same transaction, what the database does with shared data (`to_db`). A server that is
/// not `sure` after it stops being the primary before anything else, one that is becomes it last. Blocking.
fn swap<R>(
    st: &SharedState,
    sure: bool,
    change: impl FnOnce(&mut Cluster) -> Result<(), String>,
    to_db: impl FnOnce(&str) -> Result<R, String>,
) -> Result<R, String> {
    let _one = EDIT.lock();
    let mut c = {
        let mut g = LIVE.lock();
        let l = g.as_mut().ok_or(super::NOT_IN)?;
        l.sure &= sure;
        l.cluster.clone()
    };
    change(&mut c)?;
    let r = to_db(&serde_json::to_string(&c).map_err(|e| e.to_string())?)?;
    data::note_head(st);
    if let Some(l) = LIVE.lock().as_mut() {
        l.cluster = c;
        l.sure = sure;
    }
    Ok(r)
}

/// Not the primary for now: nothing is changed here, no PC gets an address from here.
async fn doubt(st: &SharedState) -> Result<(), String> {
    let was = LIVE.lock().as_ref().is_some_and(|l| l.sure);
    if was {
        tracing::warn!("cluster: another server may be the primary: this one stops until it knows");
    }
    blocking(st, move |st| {
        if !was && st.db.mode() == Mode::Follows {
            return Ok(());
        }
        swap(st, false, |_| Ok(()), |c| st.db.turn(Mode::Follows, c))
    })
    .await
}

/// The primary again, as before this server's start.
async fn sure(st: &SharedState) -> Result<(), String> {
    blocking(st, |st| {
        swap(st, true, |_| Ok(()), |c| st.db.turn(Mode::Leads, c))
    })
    .await?;
    tracing::info!("cluster: no other primary: this server is it");
    serve_as_primary(st);
    Ok(())
}

/// Get what this primary has not whole, from now on.
pub(super) fn get_lacking(st: &SharedState, me: &Arc<Identity>) {
    let mut t = TASKS.lock();
    t.push(tokio::spawn(files::get_lacking(st.clone(), me.clone())));
}

/// A primary's own disks and jobs (publish.rs). It can take long; nobody waits for it.
fn serve_as_primary(st: &SharedState) {
    let st = st.clone();
    tokio::task::spawn_blocking(move || crate::publish::start_iscsi(&st));
}

/// Be the primary from now on. BUSY is held.
async fn take_lead(st: &SharedState, term: u64) -> Result<(), String> {
    stop_copying().await;
    let r = blocking(st, move |st| {
        // One that was the primary before knows it from then.
        let follows = |l: &Live| l.cluster.role() == Role::Secondary;
        if LIVE.lock().as_ref().is_some_and(follows)
            && let Err(e) = files::note_lacking(st)
        {
            tracing::error!("cluster: {e}");
        }
        let lead = |c: &mut Cluster| {
            c.lead(term, crate::now_secs());
            Ok(())
        };
        swap(st, true, lead, |c| st.db.turn(Mode::Leads, c))
    })
    .await;
    if let Err(e) = r {
        go_on_copying(st);
        return Err(e);
    }
    data::nobody_has_it();
    files::another_primary();
    tracing::warn!("cluster: this server is the primary now (term {term})");
    serve_as_primary(st);
    let me = LIVE.lock().as_ref().and_then(|l| l.identity.clone());
    if let Some(me) = me {
        get_lacking(st, &me);
    }
    Ok(())
}

/// The change of role came to nothing: a secondary goes on as one.
fn go_on_copying(st: &SharedState) {
    let me = LIVE.lock().as_ref().and_then(|l| {
        let is = l.cluster.role() == Role::Secondary;
        l.identity.clone().filter(|_| is)
    });
    if let Some(me) = me.filter(|_| TASKS.lock().is_empty()) {
        copy_from_primary(st, &me);
    }
}

// ---------- two primaries meet ----------

/// The higher one's answer to a server with the journal `trail` and `disks`: what both know, what was done only here,
/// and what there is here. Blocking. Both count alike: when the caller takes the role because of what it has, this
/// server finds nothing to take it back for.
pub(super) fn compared(
    st: &SharedState,
    id: &str,
    trail: &[(i64, i64)],
    disks: &[files::Item],
) -> Answer {
    let live = LIVE.lock();
    let l = live.as_ref();
    let l = l.map(|l| (super::sealed(l), l.peers.failing(id)));
    drop(live);
    let r = l
        .ok_or(super::NOT_IN.to_string())
        .and_then(|((list, seal), failing)| {
            let Met { common, changes } = st.db.meet(trail)?;
            Ok(Answer::Met {
                common,
                changes: changes + files::ahead_of(st, disks)?.len(),
                disks: files::as_it_is(st)?,
                list,
                seal,
                failing,
            })
        });
    r.unwrap_or_else(|why| Answer::No { why })
}

/// Server `id` is the primary with the higher rank: follow it, unless only this server's administrator did something.
/// `lan`: this server's cable to the PCs is in. false = it has to wait before it can be the primary.
async fn meet(st: &SharedState, me: &Arc<Identity>, id: &str, lan: bool) -> Result<bool, String> {
    doubt(st).await?;
    let (trail, disks) = blocking(st, |st| Ok((st.db.trail()?, files::as_it_is(st)?))).await?;
    // This server's word for it: it was the primary.
    let own = LIVE.lock().as_ref().map(|l| l.cluster.list());
    let own = own.filter(|l| l.primary == crate::pwproof::hex(&me.sha)[..16]);
    let seal = own.and_then(|l| super::seal::seal(me, &l).ok());
    let ask = || Ask::Meet { trail, disks, seal };
    let (common, changes, disks, list, seal, can) = match data::ask_member(me, id, ask).await?.0 {
        Answer::Met {
            common,
            changes,
            disks,
            list,
            seal,
            failing,
        } => (common, changes, disks, list, seal, lan && !failing),
        Answer::No { why } => return Err(why),
        a => return Err(format!("{a:?}")),
    };
    if list.primary != id {
        return Err("the server that said it is the primary is not".into());
    }
    let (own, ahead, whole) = blocking(st, move |st| {
        let own = st.db.own_changes(common)?.len();
        let mut ahead = files::ahead_of(st, &disks)?;
        // Both know the same of it, and only this server has it.
        let whole = match own {
            0 => files::only_whole_here(&mut ahead, &disks),
            _ => Vec::new(),
        };
        Ok((own, ahead, whole))
    })
    .await?;
    let term = LIVE.lock().as_ref().map_or(0, |l| l.cluster.term);
    tracing::info!(
        "cluster: compared with {id}: changes here {own}, there {changes}, disks only here {}, common {common:?}",
        ahead.len() + whole.len()
    );
    let mine = own + ahead.len() + whole.len();
    match lead::outcome(common.is_some(), mine, changes, can) {
        Outcome::Lead => {
            take_lead(st, list.term.max(term) + 1).await?;
            let e = "Servers: another server was the primary for a while, but nothing was changed there. This server \
                     has the later changes and is the primary again.";
            crate::notices::warn(st, "cluster:role", e);
        }
        Outcome::Wait => return Ok(false),
        Outcome::Follow => give_way(st, me, common, (list, seal), ahead, whole).await?,
    }
    Ok(true)
}

/// Follow the primary of `list`, which has this server's changes up to `common`. `ahead`: disks that only this server
/// has like this. `whole`: those of the cluster that only this server has whole. BUSY is held.
async fn give_way(
    st: &SharedState,
    me: &Arc<Identity>,
    common: Option<Head>,
    (list, seal): (List, Option<Seal>),
    ahead: Vec<files::Item>,
    whole: Vec<String>,
) -> Result<(), String> {
    let own = LIVE.lock().as_ref().map(|l| l.cluster.list());
    let servers = own.map_or_else(Vec::new, |own| only_in(&own, &list));
    let disks: Vec<String> = ahead.iter().map(|i| i.name.clone()).collect();
    stop_copying().await;
    let r = blocking(st, move |st| {
        let file = match st.db.own_changes(common)?.is_empty() {
            true => String::new(),
            false => super::free_file("set-aside"),
        };
        let copy = crate::home().join(&file);
        let r = (|| {
            if !file.is_empty() {
                st.db.backup(&copy)?;
            }
            files::known_but(st, &ahead)?;
            let follow = |c: &mut Cluster| match c.follow(&list, seal) {
                Followed::Gone | Followed::Unknown => {
                    Err("this server is not in the primary's list".into())
                }
                _ => Ok(()),
            };
            swap(st, false, follow, |c| st.db.step_down(common, &file, c))
        })();
        // Tried again in a second: each time would leave a whole database.
        if r.is_err() && !file.is_empty() {
            let _ = std::fs::remove_file(&copy);
        }
        r
    })
    .await;
    if r.is_err() {
        get_lacking(st, me);
    }
    let n = r?;
    data::nobody_has_it();
    files::another_primary();
    copy_from_primary(st, me);
    let who = primary_name();
    let mut text = format!("Servers: {who} is the primary now, and this server follows it.");
    if n > 0 {
        text += " What was changed here meanwhile did not go to the others: the list is on the Servers page.";
    }
    if !servers.is_empty() {
        text += &format!(
            " The list of servers was another one here: {}. Set that again on the primary's page.",
            servers.join(", ")
        );
    }
    if !disks.is_empty() {
        text += &format!(
            " These disks were made or changed only here, and stay in this server's folders: {}.",
            disks.join(", ")
        );
    }
    if !whole.is_empty() {
        text += &format!(
            " {who} does not have these whole, and copies them from this server now: {}.",
            whole.join(", ")
        );
    }
    tracing::warn!("{text}");
    if n > 0 || !disks.is_empty() || !whole.is_empty() || !servers.is_empty() {
        crate::notices::warn(st, "cluster:role", &text);
    }
    Ok(())
}

/// What the list `own` says otherwise than `theirs`, when it is no older one: for the administrator.
fn only_in(own: &List, theirs: &List) -> Vec<String> {
    if own.rev < theirs.rev && own.term < theirs.term {
        return Vec::new();
    }
    let each = own.members.iter().filter_map(|m| {
        let Some(t) = theirs.members.iter().find(|t| t.id == m.id) else {
            return Some(format!("{} ({}) had joined", m.name, m.addr));
        };
        let link = |l: Option<std::net::Ipv4Addr>| l.map_or("none".into(), |l| l.to_string());
        if t.weight != m.weight {
            return Some(format!("{} had weight {}", m.name, m.weight));
        }
        (t.link != m.link).then(|| format!("{} had direct cable {}", m.name, link(m.link)))
    });
    let out = theirs.members.iter().filter(|m| own.gone.contains(&m.id));
    each.chain(out.map(|m| format!("{} ({}) had been removed", m.name, m.addr)))
        .collect()
}

// ---------- the administrator chooses another primary ----------

/// What is being made on this server, which the new primary would not have.
fn at_work(st: &SharedState) -> Vec<String> {
    const JOBS: [&str; 4] = ["upload", "image-job", "add-hardware", "maintenance-vm"];
    let mut out: Vec<String> = crate::update::activity(st)
        .into_iter()
        .filter(|b| JOBS.contains(&b.kind.as_str()))
        .map(|b| match b.detail.is_empty() {
            true => b.kind,
            false => b.detail,
        })
        .collect();
    let goldens = crate::diskless::goldens(st).into_iter();
    out.extend(goldens.filter(|g| g.maint.is_some()).map(|g| g.name));
    let games = crate::games::disks(st).into_iter();
    let open = |d: &crate::games::Disk| {
        d.update.is_some() || super::disk::unsaved(&crate::games::folder(&d.name))
    };
    out.extend(games.filter(open).map(|d| d.name));
    if super::update::running() {
        out.push("the update of all servers".into());
    }
    out.sort();
    out.dedup();
    out
}

/// Give the role to server `id`.
pub(super) async fn hand(st: SharedState, id: String) -> Result<(), ApiError> {
    let _one = BUSY.lock().await;
    // First: nothing begins between the look at what is going on and the change.
    let _handing = Handing::new();
    let (me, term, name) = {
        let g = LIVE.lock();
        let l = g.as_ref().ok_or_else(|| bad(super::NOT_IN))?;
        if !super::leads(l) {
            return Err(bad("only the primary can give its role to another server"));
        }
        let m = l.cluster.others().find(|m| m.id == id);
        let m = m.ok_or_else(|| bad("no such server"))?;
        let ready = l.peers.last(&id).is_some_and(|b| b.data.uid != 0);
        if l.peers.state(&id) != State::Live || !ready {
            return Err(bad(format!(
                "{} cannot be the primary now: it has to be on, with its cable to the PCs in and a copy of the data",
                m.name
            )));
        }
        if l.peers.last(&id).is_some_and(|b| b.rev != l.cluster.rev) {
            return Err(bad(format!(
                "{} does not have the newest list of servers yet: try again in a moment",
                m.name
            )));
        }
        let me = l.identity.clone().ok_or_else(|| ise("no certificate"))?;
        (me, l.cluster.term + 1, m.name.clone())
    };
    let work = blocking(&st, |st| Ok(at_work(st))).await.map_err(ise)?;
    if !work.is_empty() {
        return Err(bad(format!(
            "something is being made or changed on this server, and only here: finish it first ({})",
            work.join(", ")
        )));
    }
    let id2 = id.clone();
    let lacks = blocking(&st, move |st| files::lacks(st, &id2)).await;
    let lacks = lacks.map_err(ise)?;
    if !lacks.is_empty() {
        return Err(bad(format!(
            "{name} does not have every disk yet: {}",
            lacks.join(", ")
        )));
    }
    let r = hand_now(&st, &me, &id, term).await;
    if let Err(e) = &r {
        // The other one may have taken it all the same: then its heartbeat says so, and the two compare.
        tracing::warn!("cluster: {name} did not become the primary: {e}");
        if let Err(e) = blocking(&st, |st| {
            swap(st, true, |_| Ok(()), |c| st.db.turn(Mode::Leads, c))
        })
        .await
        {
            tracing::error!("cluster: role: {e}");
            // Its data takes no changes now: in doubt, `watch` makes it the primary again as soon as it can.
            if let Some(l) = LIVE.lock().as_mut() {
                l.sure = false;
            }
        }
    }
    r.map_err(|e| bad(format!("{name} did not become the primary: {e}")))
}

async fn hand_now(st: &SharedState, me: &Arc<Identity>, id: &str, term: u64) -> Result<(), String> {
    // From here on nothing changes any more. What PCs say waits for the new primary.
    let head = blocking(st, |st| {
        swap(st, true, |_| Ok(()), |c| st.db.turn(Mode::Follows, c))?;
        st.db.head()
    })
    .await?;
    let end = Instant::now() + LAST;
    while !data::has(id, head) {
        if Instant::now() > end {
            return Err("it did not get the last changes in time".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    match data::ask_member(me, id, || Ask::Lead { term, head })
        .await?
        .0
    {
        Answer::List(l, seal) if l.primary == id && l.term == term => {
            give_way(st, me, Some(head), (l, seal), Vec::new(), Vec::new()).await
        }
        Answer::No { why } => Err(why),
        a => Err(format!("{a:?}")),
    }
}

/// The primary, server `from`, gives this server its role.
pub(super) async fn given(st: SharedState, from: String, term: u64, head: Head) -> Answer {
    let r: Result<(List, Option<Seal>), String> = async {
        let wait = tokio::time::timeout(Duration::from_secs(5), BUSY.lock());
        let _one = wait.await.map_err(|_| "it is busy")?;
        let ok = LIVE
            .lock()
            .as_ref()
            .is_some_and(|l| l.cluster.primary == from && l.cluster.term < term);
        if !ok {
            return Err("it knows another primary".into());
        }
        if !super::lan_up(&HERE.lock().0.clone()) {
            return Err("its cable to the PCs is out".into());
        }
        if blocking(&st, |st| st.db.head()).await? != head {
            return Err("it does not have the last change".into());
        }
        take_lead(&st, term).await?;
        let l = LIVE.lock().as_ref().map(super::sealed);
        l.ok_or_else(|| super::NOT_IN.into())
    }
    .await;
    match r {
        Ok((l, seal)) => Answer::List(l, seal),
        Err(why) => Answer::No { why },
    }
}

// ---------- what was set aside, for the Servers page ----------

/// Most changes shown of one list; its file has all.
const SHOWN: usize = 200;

/// A list of changes that did not go to the other servers (db::Aside), without anything secret.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Lost {
    pub id: i64,
    pub at: i64,
    pub file: String,
    /// How many there are.
    pub n: usize,
    pub changes: Vec<Change>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Change {
    pub at: i64,
    pub who: Option<String>,
    /// The table: "machines", "config", …
    pub what: String,
    /// A PC's or an image's name, or the setting's.
    pub name: String,
    /// What it was here. None = deleted.
    pub now: Option<String>,
}

pub(super) fn asides(st: &SharedState) -> Vec<Lost> {
    let all = st.db.asides().unwrap_or_default();
    all.into_iter().map(shown).collect()
}

fn shown(a: Aside) -> Lost {
    let changes = a.list.iter().take(SHOWN).map(|m| {
        let text = |k: &str| {
            let v = m.row.as_ref()?.get(k)?.as_str()?;
            (!v.is_empty()).then(|| v.to_string())
        };
        let name = match m.tbl.as_str() {
            "config" => None,
            _ => text("hostname")
                .or_else(|| text("name"))
                .or_else(|| text("mac")),
        };
        Change {
            at: m.at,
            who: m.who.clone(),
            what: m.tbl.clone(),
            name: name.unwrap_or_else(|| m.key.clone()),
            now: m.row.as_ref().map(|r| match m.tbl.as_str() {
                "config" => value_shown(&m.key, text("value").unwrap_or_default()),
                _ => short(&open(&serde_json::Value::Object(r.clone())).to_string()),
            }),
        }
    });
    Lost {
        id: a.id,
        at: a.at,
        file: a.file,
        n: a.list.len(),
        changes: changes.collect(),
    }
}

fn value_shown(key: &str, value: String) -> String {
    if key == "guest_password" || key.starts_with("agentkey:") {
        return "•••".into();
    }
    match serde_json::from_str::<serde_json::Value>(&value) {
        Ok(v) if v.is_array() || v.is_object() => short(&open(&v).to_string()),
        _ => short(&value),
    }
}

/// `v` without passwords and keys, and without what is empty.
fn open(v: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    const SECRET: [&str; 6] = ["pw", "password", "license_key", "key", "secret", "token"];
    match v {
        Value::Object(m) => {
            let l = m.iter().filter(|(_, v)| !v.is_null());
            let l = l.map(|(k, v)| match SECRET.contains(&k.as_str()) {
                true => (k.clone(), "•••".into()),
                false => (k.clone(), open(v)),
            });
            Value::Object(l.collect())
        }
        Value::Array(l) => l.iter().map(open).collect(),
        v => v.clone(),
    }
}

fn short(s: &str) -> String {
    match s.char_indices().nth(300) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/role.rs"]
mod tests;
