// cluster/copies/lead.rs — which server is the primary, when each has a copy of the data of its own. Decisions only
// (`next`, `outcome`), from what the caller knows: no sockets, no clock, no database. role.rs does what is decided here.
// Nobody can be asked who it is, so a server that hears no primary becomes it, and two that were cut off from each other
// both may. What they changed meanwhile is compared afterwards.
// - A server that says it is the primary has a rank: its term, which each new primary raises, then its weight. Of two
//   that hear each other the lower one gives way — after they compared what each changed meanwhile.
// - A primary that has just started, or heard a later term, is in doubt: it says so to nobody, and changes nothing until
//   it knows.
use std::time::Duration;

use crate::cluster::Live;
use crate::cluster::beat::State;
use crate::cluster::role::Do;

/// No server says that it is the primary for this long: another one becomes it. A Broom that crashed is back by then.
pub const PROMOTE: Duration = Duration::from_secs(30);
/// A cable that was just put in carries nothing for this long at worst: a switch that looks for loops first. Hearing
/// nobody says nothing until then.
const SWITCH: Duration = Duration::from_secs(60);
/// A primary that starts asks the others for this long.
pub const ASK: Duration = Duration::from_secs(10);
/// A better one that does nothing is waited for this long.
const PATIENCE: Duration = Duration::from_secs(90);

/// Another server.
#[derive(Clone, Debug)]
pub struct Other {
    pub id: String,
    pub weight: u8,
    pub state: State,
    /// It is heard, and says it is the primary.
    pub claims: bool,
    /// What it said last. 0 = not heard since this server started.
    pub term: u64,
    /// The number of its last change.
    pub seq: i64,
    /// It has a whole copy of the data.
    pub copy: bool,
    /// Since when it does not say that it is the primary, to PCs that can reach it, or that it hears such a one. None =
    /// never heard to.
    pub quiet: Option<Duration>,
    /// Since when it is heard, counted from its last start. None = not heard yet.
    pub back: Option<Duration>,
    /// It crashes again and again: no primary to wait for, whatever it says between two crashes.
    pub failing: bool,
}

#[derive(Clone, Debug)]
pub struct View {
    pub me: String,
    pub weight: u8,
    /// Who is the primary, as this server knows it.
    pub primary: String,
    pub term: u64,
    /// This server is the primary, without doubt.
    pub sure: bool,
    pub seq: i64,
    pub copy: bool,
    /// How long its own network card to the PCs has had a link. Zero = it has none.
    pub lan: Duration,
    /// Somebody was heard over it since it has one.
    pub met: bool,
    /// How long it has listened.
    pub up: Duration,
    pub others: Vec<Other>,
}

/// What this server knows of the others. None = it is not in its own list. `lan`: View::lan.
fn view(l: &Live, lan: Duration) -> Option<View> {
    let (c, head) = (&l.cluster, super::head());
    let others = c.others().map(|m| {
        let b = l.peers.last(&m.id);
        Other {
            id: m.id.clone(),
            weight: b.map_or(m.weight, |b| b.weight),
            state: l.peers.state(&m.id),
            claims: l.peers.claims(&m.id),
            term: b.map_or(0, |b| b.term),
            seq: b.map_or(0, |b| b.data.seq),
            copy: b.is_some_and(|b| b.data.is_copy()),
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
        copy: head.is_copy(),
        lan,
        met: l.peers.met(lan),
        up: l.peers.up(),
        others: others.collect(),
    })
}

/// What to do now.
pub fn decide(l: &Live, lan: Duration) -> Option<Do> {
    Some(next(&view(l, lan)?))
}

pub fn next(v: &View) -> Do {
    let top = v.others.iter().filter(|o| o.claims);
    let top = top.max_by_key(|o| (o.term, o.weight, &o.id));
    let later = |o: &&Other| o.term > v.term;
    if v.primary == v.me {
        if let Some(o) = top.filter(|o| (o.term, o.weight, &o.id) > (v.term, v.weight, &v.me)) {
            return Do::Meet(o.id.clone());
        }
        if v.sure {
            let there = |o: &&Other| matches!(o.state, State::Live | State::LanDown);
            return match v.others.iter().filter(there).any(|o| later(&o)) {
                true => Do::Doubt,
                false => Do::Nothing,
            };
        }
        if !v.others.iter().any(|o| later(&o)) {
            let known = v.others.iter().all(|o| o.state != State::Never);
            return match known || v.up >= ASK {
                true => Do::Sure,
                false => Do::Nothing,
            };
        }
        // There was a later one, and it is gone: like any other server from here on.
    }
    // One whose cable to the PCs is out says over the direct one that it is the primary, and serves nobody.
    let serves = |o: &Other| o.claims && o.state != State::LanDown && !o.failing;
    let settled = if v.met { PROMOTE } else { SWITCH };
    if v.others.iter().any(serves) || v.lan < settled || !v.copy {
        return Do::Nothing;
    }
    // What a later version does is not known here.
    if v.others.iter().any(|o| o.state == State::Newer) {
        return Do::Nothing;
    }
    // The one that may be the primary still. This server was it itself: whoever knows of a later one, or has not said
    // anything yet.
    let was = v.primary == v.me;
    let old = |o: &&Other| match was {
        true => later(o) || o.state == State::Never,
        false => o.id == v.primary,
    };
    let old = || v.others.iter().filter(old);
    if old().any(|o| matches!(o.state, State::Never | State::Leaving)) {
        return Do::Nothing;
    }
    let works = |o: &&Other| !o.failing;
    let quiet = v.others.iter().filter(works);
    let quiet = quiet.filter_map(|o| o.quiet).min();
    // Just back from a restart: it asks first (`ASK`), and is let ask.
    let back = old().filter(works).filter_map(|o| o.back).min();
    let quiet = quiet.unwrap_or(v.up).min(back.unwrap_or(v.up));
    // The primary itself had its time: it is there, and does not say that it is one.
    let better = |o: &Other| {
        o.state == State::Live
            && !o.failing
            && o.id != v.primary
            && o.copy
            && (o.term, o.seq, o.weight, &o.id) > (v.term, v.seq, v.weight, &v.me)
    };
    if quiet < PROMOTE || (quiet < PATIENCE && v.others.iter().any(better)) {
        return Do::Nothing;
    }
    let last = v.others.iter().map(|o| o.term).max().unwrap_or(0);
    Do::Promote(last.max(v.term) + 1)
}

/// What the lower one of two primaries that met does.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Follow the other one. What an administrator changed here is set aside.
    Follow,
    /// Only here something was changed: be the primary, with the next term.
    Lead,
    /// The same, but this server cannot be the primary now: compare again later.
    Wait,
}

/// `common`: they know the last change both have. `mine`, `theirs`: things an administrator changed since, on each.
/// `can`: this server's cable to the PCs is in, and it stays up. Otherwise it would be replaced again after a moment,
/// for ever.
pub fn outcome(common: bool, mine: usize, theirs: usize, can: bool) -> Outcome {
    match common && mine > 0 && theirs == 0 {
        true if can => Outcome::Lead,
        true => Outcome::Wait,
        false => Outcome::Follow,
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/cluster/copies/lead.rs"]
mod tests;
