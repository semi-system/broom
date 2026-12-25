// cluster/data.rs — every server of a cluster has the shared data (db/repl.rs keeps the journal it is copied with).
// - A secondary asks the primary for what follows its last change, again and again; the primary holds the question while
//   there is nothing (link::HOLD). The next question says that the changes before it are on the secondary's disk.
// - What PCs tell a secondary goes the other way, and comes back to all as a change like any other.
// - After an administrator's change the primary's answer waits until the live secondaries have it, SETTLE at most.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::sync::Notify;

use super::beat::{Link, State};
use super::link::{self, Answer, Ask, Identity};
use super::{LIVE, PORT};
use crate::SharedState;
use crate::db::{Changes, Entry, Head, repl};

/// The longest an administrator waits for the secondaries.
const SETTLE: Duration = Duration::from_secs(1);
/// Bytes of reports in one request: far below link::MAX_MEMBER, which one report alone never reaches (what a PC may
/// send is limited).
const REPORTS: usize = 1 << 20;

/// The last change in this server's data, for the heartbeat, which must not wait for the database.
static HEAD: Mutex<Head> = Mutex::new(Head { seq: 0, uid: 0 });
/// On the primary: the last change each secondary said it has. (0, 0) = it is getting a full copy.
static ACKED: Mutex<Option<HashMap<String, Head>>> = Mutex::new(None);
static ACK: Notify = Notify::const_new();

pub(super) fn head() -> Head {
    *HEAD.lock()
}

/// Read the last change again.
pub(super) fn note_head(st: &SharedState) {
    match st.db.head() {
        Ok(h) => *HEAD.lock() = h,
        Err(e) => tracing::error!("cluster: {e}"),
    }
}

/// Another cluster, or none.
pub(super) fn reset() {
    *ACKED.lock() = None;
    *HEAD.lock() = Head::default();
}

pub(super) async fn blocking<R: Send + 'static>(
    st: &SharedState,
    f: impl FnOnce(&SharedState) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    let st = st.clone();
    tokio::task::spawn_blocking(move || f(&st))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
}

// ---------- on the primary ----------

/// This server is the primary, and `id` a server of its cluster.
fn mine(id: &str) -> bool {
    LIVE.lock()
        .as_ref()
        .is_some_and(|l| super::leads(l) && l.cluster.member(id).is_some())
}

/// Another server is the primary: who has which change is not known yet.
pub(super) fn nobody_has_it() {
    *ACKED.lock() = None;
}

/// Server `id` said that `h` is its last change.
pub(super) fn has(id: &str, h: Head) -> bool {
    ACKED.lock().as_ref().and_then(|a| a.get(id)) == Some(&h)
}

fn acked(id: &str, h: Head) {
    let was = ACKED
        .lock()
        .get_or_insert_default()
        .insert(id.to_string(), h);
    if was != Some(h) {
        ACK.notify_waiters();
    }
}

/// Server `id` has everything up to `after`: what follows, held until there is something.
pub(super) async fn changes(st: SharedState, id: String, after: Head) -> Answer {
    let end = Instant::now() + link::HOLD;
    let no = |why: String| Answer::No { why };
    let mut first = true;
    loop {
        let woke = repl::CHANGED.notified();
        tokio::pin!(woke);
        woke.as_mut().enable(); // from here on, before looking: a change in between is not missed
        if !mine(&id) {
            let g = LIVE.lock();
            let c = g.as_ref().map(|l| super::not_member(&l.cluster, &id));
            return c.unwrap_or_else(|| no(super::NOT_IN.into()));
        }
        match blocking(&st, move |st| st.db.changes(after)).await {
            Ok(Changes::Copy) => {
                acked(&id, Head::default());
                tracing::info!("cluster: server {id} gets a full copy of the data");
                return match blocking(&st, |st| st.db.dump()).await {
                    Ok(d) => Answer::Copy(d),
                    Err(e) => no(e),
                };
            }
            r => {
                if std::mem::take(&mut first) {
                    acked(&id, after);
                }
                match r {
                    Ok(Changes::Next(l)) => return Answer::Changes(l),
                    Ok(_) => {}
                    Err(e) => return no(e),
                }
            }
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Answer::Changes(Vec::new());
        }
        let _ = tokio::time::timeout(left.min(Duration::from_secs(1)), woke).await;
    }
}

/// What PCs told another server. One that cannot be stored does not keep the others waiting.
pub(super) async fn reports(st: SharedState, list: Vec<repl::Report>) -> Answer {
    let r = blocking(&st, move |st| {
        let Err(all) = st.db.take_reports(&list) else {
            return Ok(());
        };
        let bad = list
            .iter()
            .filter(|r| {
                st.db
                    .take_reports(std::slice::from_ref(r))
                    .inspect_err(|e| tracing::warn!("cluster: a report is dropped ({e}): {r:?}"))
                    .is_err()
            })
            .count();
        // None at all: it is not the reports, they come again.
        if bad == list.len() { Err(all) } else { Ok(()) }
    });
    match r.await {
        Ok(()) => Answer::Ok,
        Err(why) => Answer::No { why },
    }
}

/// The last change, when others have to follow it.
pub(crate) fn before_change(st: &SharedState) -> Option<Head> {
    super::leads_others().then(|| st.db.head().ok()).flatten()
}

/// After a request that may have changed something since `before`: wait until every live secondary has it, but not for
/// longer than SETTLE — one that does not answer must not stop the administrator.
/// `who` made the request: the changes are noted as this account's.
pub(crate) async fn settle(st: &SharedState, before: Option<Head>, who: &str) {
    let Some(before) = before else { return };
    let Ok(now) = st.db.head() else { return };
    if now == before {
        return;
    }
    if let Err(e) = st.db.name_changes(before.seq, now.seq, who) {
        tracing::error!("cluster: {e}");
    }
    let all = async {
        loop {
            let woke = ACK.notified();
            tokio::pin!(woke);
            woke.as_mut().enable();
            if have(now) {
                return;
            }
            woke.await;
        }
    };
    let _ = tokio::time::timeout(SETTLE, all).await;
}

/// Every live secondary has change `h`. One in the middle of a full copy, not heard asking yet, or not heard at this
/// moment (it may just have died) is not waited for.
fn have(h: Head) -> bool {
    let g = LIVE.lock();
    let Some(l) = g.as_ref() else {
        return true;
    };
    let acked = ACKED.lock();
    let of = |id: &str| acked.as_ref().and_then(|a| a.get(id)).copied();
    l.cluster
        .others()
        .filter(|m| matches!(l.peers.state(&m.id), State::Live | State::LanDown))
        .filter(|m| l.peers.now(&m.id))
        .filter_map(|m| of(&m.id).filter(|a| a.uid != 0))
        .all(|a| a.seq >= h.seq)
}

/// How far the data of server `id` is behind the primary's, as this server knows it: Some(n) = n changes,
/// Some(-1) = it is getting a full copy, None = not known.
pub(super) fn behind(l: &super::Live, own: Head, id: &str) -> Option<i64> {
    let c = &l.cluster;
    let lead = |id: &str| match id == c.me {
        true => Some(own),
        false => l.peers.last(id).map(|b| b.data),
    };
    let top = lead(&c.primary)?;
    if id == c.primary {
        return Some(0);
    }
    let has = match c.role() {
        // What it confirmed, not what it says every second.
        super::Role::Primary => ACKED.lock().as_ref()?.get(id).copied()?,
        super::Role::Secondary => lead(id)?,
    };
    match has.uid {
        0 => Some(-1),
        _ => Some((top.seq - has.seq).max(0)),
    }
}

// ---------- on a secondary ----------

/// Keep this server's data equal to the primary's, for ever.
pub(super) async fn pull(st: SharedState, me: Arc<Identity>) {
    let (mut whole, mut told) = (false, false);
    loop {
        let r = next(&st, &me, whole).await;
        match r {
            Ok(()) => (whole, told) = (false, false),
            Err(Wrong::Unreachable(e)) => {
                tracing::debug!("cluster: data: {e}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
            Err(Wrong::Own(e)) => {
                tracing::error!("cluster: what only this server has cannot be kept: {e}");
                if !std::mem::replace(&mut told, true) {
                    let e = format!(
                        "Servers: this server has changes that the primary does not have, and they cannot be kept in a \
                         file: {e}. It does not follow the primary's data until they can."
                    );
                    crate::notices::warn(&st, "cluster:data", &e);
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(Wrong::Stored(e)) => {
                tracing::error!("cluster: the primary's data cannot be stored: {e}");
                if whole && !std::mem::replace(&mut told, true) {
                    let e = format!("Servers: the primary's data cannot be stored here: {e}");
                    crate::notices::warn(&st, "cluster:data", &e);
                }
                tokio::time::sleep(Duration::from_secs(if whole { 5 } else { 1 })).await;
                whole = true;
            }
        }
    }
}

enum Wrong {
    Unreachable(String),
    Stored(String),
    /// What only this server has could not be put in a file.
    Own(String),
}

/// One question to the primary, and its answer stored. `whole`: all of it, not only what is new.
async fn next(st: &SharedState, me: &Identity, whole: bool) -> Result<(), Wrong> {
    let own = blocking(st, |st| st.db.head())
        .await
        .map_err(Wrong::Unreachable)?;
    let after = if whole { Head::default() } else { own };
    let keys = match ask(me, || Ask::Changes(after))
        .await
        .map_err(Wrong::Unreachable)?
        .0
    {
        Answer::Changes(l) if l.is_empty() => return Ok(()),
        Answer::Changes(l) => blocking(st, move |st| {
            st.db.apply(&l)?;
            note_head(st);
            Ok(keys_of(&l))
        })
        .await
        .map_err(Wrong::Stored)?,
        Answer::Copy(d) => {
            // Not without that: it would be lost.
            if own.uid != 0 {
                keep_own(st, me).await?;
            }
            blocking(st, move |st| {
                st.db.replace(&d)?;
                note_head(st);
                Ok(())
            })
            .await
            .map_err(Wrong::Stored)?;
            tracing::info!("cluster: full copy of the primary's data");
            None
        }
        Answer::No { why } => return Err(Wrong::Unreachable(why)),
        // Removed: `follow` finds out and leaves.
        a => return Err(Wrong::Unreachable(format!("{a:?}"))),
    };
    came(st, keys.as_deref()).await;
    Ok(())
}

/// The primary's data is about to replace this server's, which goes on otherwise than the primary's after some change:
/// that primary took the role without what the one before had changed last, and this server knows it. It must not be
/// lost without a word.
async fn keep_own(st: &SharedState, me: &Identity) -> Result<(), Wrong> {
    let trail = blocking(st, |st| st.db.trail()).await.map_err(Wrong::Own)?;
    let disks = Vec::new();
    let seal = None;
    let met = ask(me, || Ask::Meet { trail, disks, seal }).await;
    let common = match met.map_err(Wrong::Unreachable)?.0 {
        Answer::Met { common, .. } => common,
        a => return Err(Wrong::Unreachable(format!("{a:?}"))),
    };
    // None: it was away for so long that nobody can tell.
    let Some(common) = common else { return Ok(()) };
    let n = blocking(st, move |st| {
        if st.db.own_changes(Some(common))?.is_empty() {
            return Ok(0);
        }
        let file = super::free_file("set-aside");
        let copy = crate::home().join(&file);
        let n = (st.db.backup(&copy)).and_then(|_| st.db.keep_aside(common, &file));
        if !n.as_ref().is_ok_and(|n| *n > 0) {
            let _ = std::fs::remove_file(&copy); // it is in a list already, or tried again
        }
        n
    })
    .await
    .map_err(Wrong::Own)?;
    if n > 0 {
        let e = "Servers: the primary does not have the last changes that this server had from the primary before it. \
                 The list is on the Servers page.";
        crate::notices::warn(st, "cluster:role", e);
    }
    Ok(())
}

fn keys_of(l: &[Entry]) -> Option<Vec<String>> {
    let config = l.iter().filter(|e| e.tbl == "config");
    Some(config.map(|e| e.key.clone()).collect())
}

/// Settings came from the primary (None = all of them): what this process keeps outside the database follows.
async fn came(st: &SharedState, keys: Option<&[String]>) {
    let any = |f: fn(&str) -> bool| keys.is_none_or(|l| l.iter().any(|k| f(k)));
    if any(|_| true) {
        crate::boot::pc_menu_init(st);
        crate::boot::boot_debug_init(st);
    }
    // Secure Boot PCs need files that come with the stage bundle, as when the switch is turned on here (settings.rs).
    if any(|k| k == "ipxe_signed") && st.db.get_config("ipxe_signed", "0") == "1" {
        tokio::task::spawn_blocking(crate::publish::prepare_stage);
    }
    // TFTP and DNS run on every server. In a task of its own: this one ends when the role changes, and must not end
    // between the old listeners and the new ones.
    if any(|k| k.starts_with("dhcp_") || k.starts_with("dns_") || k == "ipxe_signed") {
        let st = st.clone();
        let _ = tokio::spawn(async move { super::restart_net(&st).await }).await;
    }
}

/// What PCs tell this server, to the primary, for ever. It waits on this server's disk while there is none.
pub(super) async fn report(st: SharedState, me: Arc<Identity>) {
    loop {
        let r: Result<bool, String> = async {
            let (upto, list) = blocking(&st, |st| st.db.outbox(REPORTS)).await?;
            if upto == 0 {
                return Ok(false);
            }
            match ask(&me, || Ask::Reports(list)).await?.0 {
                Answer::Ok => blocking(&st, move |st| st.db.outbox_done(upto)).await?,
                a => return Err(format!("{a:?}")),
            }
            Ok(true)
        }
        .await;
        match r {
            Ok(true) => {}
            Ok(false) => {
                let _ =
                    tokio::time::timeout(Duration::from_secs(5), repl::REPORTED.notified()).await;
            }
            Err(e) => {
                tracing::debug!("cluster: reports: {e}");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    }
}

/// Ask the primary (`ask_member`).
pub(super) async fn ask(
    me: &Identity,
    what: impl FnOnce() -> Ask,
) -> Result<(Answer, bool), String> {
    let p = {
        let g = LIVE.lock();
        let c = &g.as_ref().ok_or(super::NOT_IN)?.cluster;
        if c.role() == super::Role::Primary {
            return Err("this server is the primary".into());
        }
        c.primary.clone()
    };
    ask_member(me, &p, what).await
}

/// Ask server `id`, at the first of its addresses that answers. → its answer, and whether it came over the direct
/// cable.
pub(super) async fn ask_member(
    me: &Identity,
    id: &str,
    what: impl FnOnce() -> Ask,
) -> Result<(Answer, bool), String> {
    let (pin, to, cable) = {
        let g = LIVE.lock();
        let l = g.as_ref().ok_or(super::NOT_IN)?;
        let (pin, to) = super::member_at(l, id).ok_or("that server is not in the list")?;
        (pin, to, l.cluster.member(id).and_then(|m| m.link))
    };
    let what = what();
    let mut wrong = String::new();
    for a in to {
        let ask = what.clone();
        match link::call(me, (a, PORT).into(), Some(pin), |_| ask).await {
            Ok((answer, _)) => return Ok((answer, Some(a) == cable)),
            Err(e) => wrong = e,
        }
    }
    Err(wrong)
}

/// The addresses of server `m` as seen from here, the best first: the direct cable while it is heard there, where its
/// packets say it is, where the list says it is, the direct cable all the same.
pub(super) fn addresses(l: &super::Live, m: &super::Member) -> Vec<std::net::Ipv4Addr> {
    let own_link = l.cluster.member(&l.cluster.me).and_then(|x| x.link);
    let direct = m.link.filter(|_| own_link.is_some());
    let mut to = Vec::new();
    for a in [
        direct.filter(|_| l.peers.over(&m.id, Link::Direct)),
        l.peers.last(&m.id).map(|b| b.addr),
        Some(m.addr),
        direct,
    ]
    .into_iter()
    .flatten()
    {
        if !to.contains(&a) {
            to.push(a);
        }
    }
    to
}
