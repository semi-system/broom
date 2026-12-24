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

/// Look, decide, do: for ever. A change of role holds BUSY: leaving the cluster ends this task only in between.
pub(super) async fn watch(st: SharedState, me: Arc<Identity>) {
    // Since when this server's network card to the PCs has a link, by the clock of `Peers`.
    let mut link: Option<Duration> = None;
    let mut said = String::new();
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
        if matches!(decide(&mut link), None | Some(Do::Nothing)) {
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
                let r = take_lead(&st, term).await;
                if r.is_ok() {
                    let e = format!(
                        "Servers: {old} did not answer for half a minute. This server is the primary now: make changes \
                         here."
                    );
                    crate::notices::warn(&st, "cluster:role", &e);
                }
                r
            }
            Some(Do::Meet(id)) => meet(&st, &me, &id).await,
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

/// A primary's own disks and jobs (publish.rs). It can take long; nobody waits for it.
fn serve_as_primary(st: &SharedState) {
    let st = st.clone();
    tokio::task::spawn_blocking(move || crate::publish::start_iscsi(&st));
}

/// Be the primary from now on. BUSY is held.
async fn take_lead(st: &SharedState, term: u64) -> Result<(), String> {
    stop_copying().await;
    let r = blocking(st, move |st| {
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

/// The higher one's answer: what it knows of the caller's journal, and what it has. Blocking.
pub(super) fn compared(st: &SharedState, trail: &[(i64, i64)]) -> Answer {
    let list = LIVE.lock().as_ref().map(|l| l.cluster.list());
    let r = list.ok_or(super::NOT_IN.to_string()).and_then(|list| {
        let Met { common, changes } = st.db.meet(trail)?;
        Ok(Answer::Met {
            common,
            changes,
            disks: files::all(st)?,
            list,
        })
    });
    r.unwrap_or_else(|why| Answer::No { why })
}

/// Server `id` is the primary with the higher rank: follow it, unless only this server's administrator did something.
async fn meet(st: &SharedState, me: &Arc<Identity>, id: &str) -> Result<(), String> {
    doubt(st).await?;
    let trail = blocking(st, |st| st.db.trail()).await?;
    let (common, changes, disks, list) =
        match data::ask_member(me, id, || Ask::Meet { trail }).await?.0 {
            Answer::Met {
                common,
                changes,
                disks,
                list,
            } => (common, changes, disks, list),
            Answer::No { why } => return Err(why),
            a => return Err(format!("{a:?}")),
        };
    if list.primary != id {
        return Err("the server that said it is the primary is not".into());
    }
    let (own, ahead) = blocking(st, move |st| {
        let ahead = files::ahead(&files::all(st)?, &disks);
        Ok((st.db.own_changes(common)?.len(), ahead))
    })
    .await?;
    let term = LIVE.lock().as_ref().map_or(0, |l| l.cluster.term);
    tracing::info!(
        "cluster: compared with {id}: changes here {own}, there {changes}, disks only here {}, common {common:?}",
        ahead.len()
    );
    match lead::outcome(common.is_some(), own + ahead.len(), changes) {
        Outcome::Lead => {
            take_lead(st, list.term.max(term) + 1).await?;
            let e = "Servers: another server was the primary for a while, but nothing was changed there. This server \
                     has the later changes and is the primary again.";
            crate::notices::warn(st, "cluster:role", e);
        }
        Outcome::Follow => give_way(st, me, common, list, ahead).await?,
    }
    Ok(())
}

/// Follow the primary of `list`, which has this server's changes up to `common`. `ahead`: disks that only this server
/// has like this. BUSY is held.
async fn give_way(
    st: &SharedState,
    me: &Arc<Identity>,
    common: Option<Head>,
    list: List,
    ahead: Vec<files::Item>,
) -> Result<(), String> {
    let disks: Vec<String> = ahead.iter().map(|i| i.name.clone()).collect();
    let n = blocking(st, move |st| {
        let file = match st.db.own_changes(common)?.is_empty() {
            true => String::new(),
            false => {
                let f = super::free_file("set-aside");
                st.db.backup(&crate::home().join(&f))?;
                f
            }
        };
        files::known_but(st, &ahead)?;
        let follow = |c: &mut Cluster| match c.follow(&list) {
            Followed::Gone => Err("this server is not in the primary's list".into()),
            _ => Ok(()),
        };
        swap(st, false, follow, |c| st.db.step_down(common, &file, c))
    })
    .await?;
    data::nobody_has_it();
    files::another_primary();
    copy_from_primary(st, me);
    let who = primary_name();
    let mut text = format!("Servers: {who} is the primary now, and this server follows it.");
    if n > 0 {
        text += " What was changed here meanwhile did not go to the others: the list is on the Servers page.";
    }
    if !disks.is_empty() {
        text += &format!(
            " These disks were made or changed only here, and stay in this server's folders: {}.",
            disks.join(", ")
        );
    }
    tracing::warn!("{text}");
    if n > 0 || !disks.is_empty() {
        crate::notices::warn(st, "cluster:role", &text);
    }
    Ok(())
}

// ---------- the administrator chooses another primary ----------

/// Give the role to server `id`.
pub(super) async fn hand(st: SharedState, id: String) -> Result<(), ApiError> {
    let _one = BUSY.lock().await;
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
        let me = l.identity.clone().ok_or_else(|| ise("no certificate"))?;
        (me, l.cluster.term + 1, m.name.clone())
    };
    let id2 = id.clone();
    let lacks = blocking(&st, move |st| files::lacks(st, &id2)).await;
    let lacks = lacks.map_err(ise)?;
    if !lacks.is_empty() {
        return Err(bad(format!(
            "{name} does not have every disk yet: {}",
            lacks.join(", ")
        )));
    }
    HANDING.store(true, Ordering::Relaxed);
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
        }
    }
    HANDING.store(false, Ordering::Relaxed);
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
        Answer::List(l) if l.primary == id && l.term == term => {
            give_way(st, me, Some(head), l, Vec::new()).await
        }
        Answer::No { why } => Err(why),
        a => Err(format!("{a:?}")),
    }
}

/// The primary, server `from`, gives this server its role.
pub(super) async fn given(st: SharedState, from: String, term: u64, head: Head) -> Answer {
    let r: Result<List, String> = async {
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
        let l = LIVE.lock().as_ref().map(|l| l.cluster.list());
        l.ok_or_else(|| super::NOT_IN.into())
    }
    .await;
    match r {
        Ok(l) => Answer::List(l),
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
