// cluster/copies.rs — what is only right where every server has a copy of the database of its own (SQLite; the database's
// part of it is db/copies.rs). The rest of the cluster — who is alive, DHCP, the disks, the PCs, what a change of role
// takes — is the same whatever the database is, and uses only what this file has, not its parts:
//   copies/lead.rs     which server is the primary. With copies nobody but the servers themselves can say, so the choice
//                      goes by who is heard, whose copy is the latest, and the weight; two can both think they are it.
//   copies/journal.rs  the copying: from the primary's journal to the others, what PCs report the other way
//   copies/aside.rs    two that both were the primary: what one of them gives up is kept in a list and a file
// A database that all servers share has none of this. It needs a file beside this one with an answer to the same
// questions — most of them empty, as there is nothing to copy or to compare — and a choice of the primary of its own: the
// database is there to be asked, and two servers never have different data.
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::task::JoinHandle;

use super::ask::blocking;
use super::link::{self, Identity};
use crate::SharedState;
use crate::db::copies::{Copies, Dump, Entry, Report, known};

mod aside;
mod journal;
mod lead;

pub(super) use crate::db::copies::{Head, Met, Mode};
pub(super) use aside::{Lost, asides, free_name, give_up, keep};
pub(crate) use journal::{before_change, settle};
pub(super) use journal::{behind, has, head, nobody_has_it, note_head};
pub(super) use lead::{Outcome, decide, outcome};

const SHARED: &str = "several servers need a database that each of them has a copy of (SQLite)";

fn db(st: &SharedState) -> Result<&dyn Copies, String> {
    st.db.copies().ok_or_else(|| SHARED.into())
}

/// Why this server's database cannot be used in a cluster. None = it can.
pub(super) fn unusable(st: &SharedState) -> Option<&'static str> {
    st.db.copies().is_none().then_some(SHARED)
}

// ---------- between the servers ----------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// What follows this change of the shared data: the last one the caller has.
    Changes(Head),
    /// What PCs told the caller.
    Reports(#[serde(deserialize_with = "known")] Vec<Report>),
    /// The administrator has seen list `id` of what was set aside on the server asked.
    AsideDone { id: i64 },
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    /// None: nothing new for now.
    Changes(Vec<Entry>),
    /// All shared data: the caller's is too old, or another history.
    Copy(Dump),
}

/// The numbers of a server's journal: two that both were the primary find by them what both have.
pub type Trail = Vec<(i64, i64)>;

/// What member `id` asks. None: that is for the primary, and this server is not it now.
pub(super) async fn answer(st: SharedState, id: String, ask: Ask) -> Option<link::Answer> {
    let done = |r: Result<(), String>| match r {
        Ok(()) => link::Answer::Ok,
        Err(why) => link::Answer::No { why },
    };
    match ask {
        Ask::Changes(after) if !super::secondary() => Some(journal::changes(st, id, after).await),
        // Handing over: nothing more is stored here. They come again, to the new primary.
        Ask::Reports(l) if !super::secondary() && !super::role::handing() => {
            Some(journal::reports(st, l).await)
        }
        Ask::AsideDone { id } => Some(done(aside_done(&st, id).await)),
        _ => None,
    }
}

/// On a secondary: keep its copy equal to the primary's, and tell that one what PCs say here. For ever.
pub(super) fn follow(st: &SharedState, me: &Arc<Identity>) -> [JoinHandle<()>; 2] {
    [
        tokio::spawn(journal::pull(st.clone(), me.clone())),
        tokio::spawn(journal::report(st.clone(), me.clone())),
    ]
}

// ---------- this server's copy ----------

/// What this server's database does with shared data.
pub(super) fn mode(st: &SharedState) -> Mode {
    db(st).map_or(Mode::Alone, |d| d.mode())
}

/// Another cluster, another start, or none.
pub(super) fn set_mode(st: &SharedState, m: Mode) -> Result<(), String> {
    if m == Mode::Alone && unusable(st).is_some() {
        return Ok(());
    }
    db(st)?.set_mode(m)?;
    journal::reset();
    note_head(st);
    Ok(())
}

/// Another role: the database's part, and the cluster's settings (`cluster`), as one step.
pub(super) fn turn(st: &SharedState, m: Mode, cluster: &str) -> Result<(), String> {
    db(st)?.turn(m, cluster)
}

/// The last change, as the database has it now.
pub(super) fn last(st: &SharedState) -> Result<Head, String> {
    db(st)?.head()
}

pub(super) fn trail(st: &SharedState) -> Result<Trail, String> {
    db(st)?.trail()
}

/// This server's changes beside another one's.
pub(super) fn meet(st: &SharedState, trail: &Trail) -> Result<Met, String> {
    db(st)?.meet(trail)
}

/// How many things an administrator changed here after `common`.
pub(super) fn own_changes(st: &SharedState, common: Option<Head>) -> Result<usize, String> {
    Ok(db(st)?.own_changes(common)?.len())
}

pub(super) async fn aside_done(st: &SharedState, id: i64) -> Result<(), String> {
    blocking(st, move |st| db(st)?.aside_done(id)).await
}

/// Now and then: what is too old to be of use goes.
pub(super) fn tidy(st: &SharedState) -> Result<(), String> {
    db(st)?.trim_journal()?;
    aside::tidy(st)
}
