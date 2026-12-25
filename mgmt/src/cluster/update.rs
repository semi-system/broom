// cluster/update.rs — a new release of Broom on every server of the cluster, one after the other: the PCs always have
// the others. The primary tells them, the lowest weight first, and does itself last. The next one begins when the one
// before runs the new release and has shown that it stays up (update.rs `prove`); one that cannot ends it all, and the
// servers after it stay as they are.
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::beat::State;
use super::data::{self, blocking};
use super::link::{Answer, Ask, Identity};
use super::{LIVE, tell};
use crate::SharedState;
use crate::update::{Busy, Release, Step, Target};

/// The longest one server may take: the download, the restart, and the time to show that it stays up.
const LONGEST: Duration = Duration::from_secs(600);
const TOO_LONG: &str = "it does not run the new release after 10 minutes";
/// What a server says of itself is this old at most when it gets here.
const NEWS: Duration = Duration::from_secs(8);

/// Another server.
#[derive(Clone, Debug)]
struct Server {
    id: String,
    weight: u8,
    version: String,
    /// It is heard.
    there: bool,
    /// Not known yet whether it stays up with what it runs.
    proving: bool,
    /// Why the update failed there.
    why: Option<String>,
}

#[derive(Debug, PartialEq)]
enum Do {
    /// That server is the next one.
    Tell(String),
    Wait,
    /// That server did not get it, and why.
    Stop(String, String),
    /// All others have it.
    Itself,
}

fn older(version: &str, tag: &str) -> bool {
    crate::update::decide(version, &Target::Latest, tag) == Step::Install
}

/// `at`: the server that is at it, and for how long.
fn next(all: &[Server], tag: &str, at: Option<(&str, Duration)>) -> Do {
    let now = at.and_then(|(id, t)| Some((all.iter().find(|s| s.id == id)?, t)));
    if let Some((s, t)) = now {
        if let Some(why) = &s.why {
            return Do::Stop(s.id.clone(), why.clone());
        }
        if !s.there || s.proving || older(&s.version, tag) {
            return match t >= LONGEST {
                true => Do::Stop(s.id.clone(), TOO_LONG.into()),
                false => Do::Wait,
            };
        }
    }
    let left = all.iter().filter(|s| s.there && older(&s.version, tag));
    match left.min_by_key(|s| (s.weight, &s.id)) {
        Some(s) => Do::Tell(s.id.clone()),
        None => Do::Itself,
    }
}

// ---------- on the server that is told ----------

/// What a server says about updates of itself (tell::Own).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Said {
    /// What says this. Empty: nobody has looked yet.
    #[serde(default)]
    version: String,
    /// The release that could not be installed, or did not stay up, and why.
    #[serde(default)]
    failed: Option<(String, String)>,
    #[serde(default)]
    proving: bool,
    /// `failed` is the release's own fault: it did not stay up. Otherwise it could not be got, this time.
    #[serde(default)]
    bad: bool,
    /// What a restart would cut off.
    #[serde(default)]
    busy: Vec<Busy>,
    /// It is the primary, and all servers are being updated.
    #[serde(default)]
    all: bool,
}

/// What could not be installed since this server started.
static FAILED: Mutex<Option<(String, String)>> = Mutex::new(None);

/// Blocking.
pub(super) fn said(st: &SharedState) -> Said {
    let failed = FAILED.lock().clone();
    Said {
        bad: failed.is_none() && crate::update::rolled_back().is_some(),
        version: crate::VERSION.into(),
        failed: failed.or_else(crate::update::rolled_back),
        proving: crate::update::proving(),
        busy: crate::update::activity(st),
        all: running(),
    }
}

/// What server `s`, told to install release `tag`, said since then. The word of a process that runs no more says
/// nothing about this one.
fn heard(s: &mut Server, said: Option<&Said>, tag: &str) {
    let said = said.filter(|o| o.version == s.version);
    s.proving = said.is_none_or(|o| o.proving);
    let failed = said.and_then(|o| o.failed.clone());
    s.why = failed.filter(|(t, _)| t == tag).map(|(_, why)| why);
}

/// Another server is at an update: why this one does not begin with its own now. Two at once could both be gone.
pub(crate) fn elsewhere() -> Option<String> {
    if running() {
        return Some(
            "all servers are being updated, one after the other: see the Servers page".into(),
        );
    }
    let mut all = false;
    tell::each_other(NEWS, |_, o| all |= o.update.all);
    match all {
        true => Some("the primary is updating all servers, one after the other".into()),
        false => just_updated(),
    }
}

/// Another server has not shown yet that it stays up: that is said.
fn just_updated() -> Option<String> {
    let mut which = None;
    tell::each_other(NEWS, |id, o| {
        if o.update.proving {
            which = Some(id.to_string());
        }
    });
    let name = super::name_of(&which?);
    Some(format!(
        "{name} has just been updated, and has to show first that it stays up: try again in a minute"
    ))
}

/// The primary says: install release `tag`. The answer comes at once; how it went is in `said`, or in this server's
/// version. Blocking.
pub(super) fn told(tag: String) -> Answer {
    if let Err(why) = crate::update::may_begin(&tag) {
        return Answer::No { why };
    }
    *FAILED.lock() = None;
    std::thread::spawn(move || {
        let r = crate::update::fetch_release(&Target::Tag(tag.clone()))
            .and_then(|rel| crate::update::run_locked(&rel, &Step::Install));
        match r {
            Ok(()) => tracing::warn!("update: {tag} installed, as the primary says"),
            Err(e) => {
                tracing::warn!("update to {tag}: {e}");
                *FAILED.lock() = Some((tag, e));
            }
        }
    });
    Answer::Ok
}

// ---------- on the primary ----------

/// The update of all servers that goes on, or how the last one ended.
struct Run {
    tag: String,
    /// The server that is at it.
    at: Option<(String, Instant)>,
    /// Where it ended, and why.
    stopped: Option<(String, String)>,
    /// When it began.
    since: Instant,
}

/// One that ended for a reason that may be gone by now is tried again by itself after this long.
const AGAIN: Duration = Duration::from_secs(6 * 3600);

static RUN: Mutex<Option<Run>> = Mutex::new(None);

/// Another cluster, or none.
pub(super) fn reset() {
    *RUN.lock() = None;
}

pub(super) fn running() -> bool {
    RUN.lock().as_ref().is_some_and(|r| r.stopped.is_none())
}

/// For GET /api/cluster.
pub(super) fn status() -> serde_json::Value {
    let g = RUN.lock();
    g.as_ref().map_or(serde_json::Value::Null, |r| {
        serde_json::json!({
            "tag": r.tag,
            "at": r.at.as_ref().map(|(id, _)| id),
            "stopped": r.stopped.as_ref().map(|(id, why)| serde_json::json!({"server": id, "why": why})),
        })
    })
}

/// The other servers, for `next`. None = this server is not the primary now.
fn others(tag: &str, at: Option<&(String, Instant)>) -> Option<Vec<Server>> {
    // LIVE is not held while tell's list is read.
    let l: Vec<(Server, State)> = {
        let g = LIVE.lock();
        let l = g.as_ref().filter(|l| super::leads(l))?;
        let of = |m: &super::Member| {
            let state = l.peers.state(&m.id);
            let s = Server {
                id: m.id.clone(),
                weight: m.weight,
                version: l.peers.version(&m.id).unwrap_or_default().to_string(),
                there: matches!(state, State::Live | State::LanDown | State::Newer),
                proving: false,
                why: None,
            };
            (s, state)
        };
        l.cluster.others().map(of).collect()
    };
    let l = l.into_iter().map(|(mut s, state)| {
        // What it said before it was told is not about this.
        if let Some((_, t)) = at.filter(|(id, _)| *id == s.id) {
            let own = tell::since(&s.id, *t + NEWS);
            heard(&mut s, own.as_ref().map(|o| &o.update), tag);
            // One of a later protocol cannot be asked: that it is heard has to do.
            s.proving &= state != State::Newer;
        }
        s
    });
    Some(l.collect())
}

/// The version of the server that is furthest behind, of those that are there.
pub(crate) fn oldest() -> String {
    let l = others("", None).unwrap_or_default();
    let all = l.into_iter().filter(|s| s.there).map(|s| s.version);
    all.chain([crate::VERSION.to_string()])
        // A build of no release is older than every release.
        .min_by_key(|v| crate::update::valid_tag(v).then(|| v.clone()))
        .unwrap_or_default()
}

/// What a restart of the others would cut off, and the names of those that are not there.
pub(crate) fn waits() -> (Vec<Busy>, Vec<String>) {
    let (mut busy, mut away) = (Vec::new(), Vec::new());
    for s in others("", None).unwrap_or_default() {
        let name = super::name_of(&s.id);
        if !s.there {
            away.push(name);
            continue;
        }
        let o = tell::of(&s.id).unwrap_or_default();
        busy.extend(o.update.busy.into_iter().map(|b| Busy {
            detail: match b.detail.is_empty() {
                true => name.clone(),
                false => format!("{name}: {}", b.detail),
            },
            ..b
        }));
    }
    (busy, away)
}

/// Some server is there and older than `tag`, this one or another.
pub(super) fn wanted(tag: &str) -> bool {
    older(&oldest(), tag)
}

/// Put `rel` on every server. `by_itself`: nobody pressed a button; one that ended is not tried again and again.
pub(crate) fn start(st: &SharedState, rel: &Release, by_itself: bool) -> Result<(), String> {
    let me = {
        let g = LIVE.lock();
        let l = g.as_ref().filter(|l| super::leads(l));
        l.ok_or("only the primary updates the other servers")?
            .identity
            .clone()
            .ok_or("no certificate")?
    };
    if crate::update::at_it() {
        return Err("an update is already running".into());
    }
    if let Some(why) = just_updated() {
        return Err(why);
    }
    {
        let mut g = RUN.lock();
        match g.as_ref() {
            Some(r) if r.stopped.is_none() => return Err("an update is already running".into()),
            Some(r) if by_itself && r.tag == rel.tag && r.since.elapsed() < AGAIN => {
                return Err(format!(
                    "updating all servers to {} has failed: it is tried again in some hours, or on the Servers page",
                    rel.tag
                ));
            }
            _ => {}
        }
        *g = Some(Run {
            tag: rel.tag.clone(),
            at: None,
            stopped: None,
            since: Instant::now(),
        });
    }
    // After `RUN` is set, as role.rs looks at that after `Handing`: one of the two sees the other.
    if super::role::handing() {
        *RUN.lock() = None;
        return Err("another server becomes the primary now: try again in a moment".into());
    }
    tracing::warn!("cluster: updating all servers to {}", rel.tag);
    tokio::spawn(run(st.clone(), me, rel.clone()));
    Ok(())
}

async fn run(st: SharedState, me: Arc<Identity>, rel: Release) {
    let Err((id, why)) = all(&st, &me, &rel).await else {
        *RUN.lock() = None;
        tracing::info!("cluster: every server runs {}", rel.tag);
        return;
    };
    if tell::of(&id).is_some_and(|o| o.update.bad) {
        crate::update::leave_alone(&st, &rel.tag);
    }
    let text = format!(
        "Servers: updating to {} ended at {}: {why}. The servers that do not have it yet stay as they are.",
        rel.tag,
        super::name_of(&id)
    );
    if let Some(r) = RUN.lock().as_mut() {
        r.at = None;
        r.stopped = Some((id, why));
    }
    crate::notices::warn(&st, "cluster:update", &text);
}

/// Err = where it ended, and why.
async fn all(st: &SharedState, me: &Arc<Identity>, rel: &Release) -> Result<(), (String, String)> {
    let own = LIVE.lock().as_ref().map(|l| l.cluster.me.clone());
    let own = own.unwrap_or_default();
    loop {
        let at = RUN.lock().as_ref().and_then(|r| r.at.clone());
        let Some(l) = others(&rel.tag, at.as_ref()) else {
            return Err((own, "this server is not the primary any more".into()));
        };
        let since = at.as_ref().map(|(id, t)| (id.as_str(), t.elapsed()));
        match next(&l, &rel.tag, since) {
            Do::Wait => {}
            Do::Stop(id, why) => return Err((id, why)),
            Do::Tell(id) => {
                let ask = || Ask::Update {
                    tag: rel.tag.clone(),
                };
                match data::ask_member(me, &id, ask).await {
                    Ok((Answer::Ok, _)) => {}
                    Ok((Answer::No { why }, _)) | Err(why) => return Err((id, why)),
                    Ok((a, _)) => return Err((id, format!("{a:?}"))),
                }
                if let Some(r) = RUN.lock().as_mut() {
                    r.at = Some((id, Instant::now()));
                }
            }
            Do::Itself if !older(crate::VERSION, &rel.tag) => return Ok(()),
            Do::Itself => {
                if let Some(r) = RUN.lock().as_mut() {
                    r.at = Some((own.clone(), Instant::now()));
                }
                let rel = rel.clone();
                let r = blocking(st, move |_| crate::update::run_locked(&rel, &Step::Install));
                r.await.map_err(|e| (own.clone(), e))?;
                // This process ends now.
                tokio::time::sleep(Duration::from_secs(60)).await;
                return Err((own, "the restart failed: see its log".into()));
            }
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/update.rs"]
mod tests;
