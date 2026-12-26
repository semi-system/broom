// db/copies.rs — what a database must do beyond `Db` when each server of a cluster has a copy of its own: number its
// changes, hand them on, take another server's, and tell what two servers have that ran apart. SQLite does (sqlite/).
// Only cluster/copies.rs uses this. A database that all servers share has nothing of it (`Db::copies`), and what the
// cluster does with copies, how it chooses the primary among them too, is not right for one.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::Notify;

use super::DbResult;

/// Something was written. Wakes who waits for the journal; it looks for itself.
pub static CHANGED: Notify = Notify::const_new();
/// A report waits in the outbox.
pub static REPORTED: Notify = Notify::const_new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// In no cluster.
    Alone = 0,
    /// The primary: its changes are the ones that count.
    Leads = 1,
    /// A secondary.
    Follows = 2,
}

/// The last change of a server's data. (0, 0) = it has no copy yet.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Head {
    pub seq: i64,
    pub uid: i64,
}

impl Head {
    /// The server has a copy of the data.
    pub fn is_copy(&self) -> bool {
        self.uid != 0
    }
}

pub type Cells = Map<String, Value>;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub seq: i64,
    pub uid: i64,
    pub tbl: String,
    pub key: String,
    /// None = deleted.
    pub row: Option<Cells>,
    #[serde(default)]
    pub at: i64,
    /// By a PC or Broom itself, not by an administrator.
    #[serde(default)]
    pub auto: bool,
}

/// What an administrator changed on this server while another one was the primary too.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Mine {
    pub at: i64,
    pub who: Option<String>,
    pub tbl: String,
    pub key: String,
    /// As it was last on this server. None = deleted.
    pub row: Option<Cells>,
}

/// Such changes that did not go to the other servers.
#[derive(Clone, Debug, PartialEq)]
pub struct Aside {
    pub id: i64,
    pub at: i64,
    /// The whole database as it was.
    pub file: String,
    pub list: Vec<Mine>,
}

/// This server's journal beside another one's.
#[derive(Debug, PartialEq)]
pub struct Met {
    /// The last change both have.
    pub common: Option<Head>,
    /// Things an administrator changed here after it.
    pub changes: usize,
}

#[derive(Debug, PartialEq)]
pub enum Changes {
    None,
    Next(Vec<Entry>),
    /// The journal does not go back to there, or it is another history.
    Copy,
}

/// All shared data, and the change it is as of.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Dump {
    pub head: Head,
    pub tables: Vec<(String, Vec<Cells>)>,
}

/// What a PC told the server it is connected to, or got from it. Not an administrator's change.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Report {
    Lease {
        mac: String,
        ip: Option<String>,
        hostname: Option<String>,
        expires: i64,
    },
    Released {
        mac: String,
        ip: Option<String>,
        expires: i64,
    },
    Hardware {
        mac: String,
        hwids: String,
        seen: i64,
    },
    /// A key of keys::by_pc.
    Config { key: String, value: String },
    /// The key with this generation was handed out. `machine`: its id, when its network card was exchanged meanwhile.
    License {
        mac: String,
        generation: i64,
        #[serde(default)]
        machine: Option<i64>,
    },
    LicenseResult {
        mac: String,
        generation: i64,
        text: String,
        #[serde(default)]
        machine: Option<i64>,
    },
    /// The one-time boot that would have ended at `until`.
    OnceUsed { machine: i64, until: u64 },
}

/// Reports as another server sent them. One that this version does not know (yet) is left out: it must not keep those
/// behind it waiting until this server is updated.
pub fn known<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Report>, D::Error> {
    let all = Vec::<Value>::deserialize(d)?;
    let one = |v: Value| {
        let what = v.as_object().and_then(|o| o.keys().next().cloned());
        serde_json::from_value(v)
            .inspect_err(|e| tracing::warn!("cluster: a report ({what:?}) is not understood: {e}"))
            .ok()
    };
    Ok(all.into_iter().filter_map(one).collect())
}

impl Report {
    pub fn what(&self) -> String {
        match self {
            Report::Lease { mac, .. } | Report::Released { mac, .. } => format!("lease {mac}"),
            Report::Hardware { mac, .. } => format!("hardware {mac}"),
            Report::Config { key, .. } => format!("config {key}"),
            Report::License { mac, .. } => format!("license {mac}"),
            Report::LicenseResult { mac, .. } => format!("result {mac}"),
            Report::OnceUsed { machine, .. } => format!("once {machine}"),
        }
    }
}

pub trait Copies: Send + Sync {
    fn mode(&self) -> Mode;
    /// Alone → Leads or Follows starts a new history; back to Alone forgets it.
    fn set_mode(&self, m: Mode) -> DbResult<()>;
    /// `set_mode`, and config `cluster` = `cluster`, as one step.
    fn turn(&self, m: Mode, cluster: &str) -> DbResult<()>;
    /// The numbers (seq, uid) of this server's journal, oldest first.
    fn trail(&self) -> DbResult<Vec<(i64, i64)>>;
    /// Another server's `trail` beside this one's.
    fn meet(&self, trail: &[(i64, i64)]) -> DbResult<Met>;
    /// What administrators changed here after `since`; None = all the journal has.
    fn own_changes(&self, since: Option<Head>) -> DbResult<Vec<Mine>>;
    /// The changes `after`..=`upto` were made by a request of account `who`.
    fn name_changes(&self, after: i64, upto: i64, who: &str) -> DbResult<()>;
    /// Become a secondary of a server that has the changes up to `common`, and config `cluster` = `cluster`, as one
    /// step. What administrators changed since goes into a list (`asides`), which names `file`. → how many.
    fn step_down(&self, common: Option<Head>, file: &str, cluster: &str) -> DbResult<usize>;
    /// On a secondary, before its data is replaced: what is in no other server's since `common` goes into such a list.
    fn keep_aside(&self, common: Head, file: &str) -> DbResult<usize>;
    fn asides(&self) -> DbResult<Vec<Aside>>;
    fn aside_done(&self, id: i64) -> DbResult<()>;
    /// The last change of the shared data.
    fn head(&self) -> DbResult<Head>;
    /// On the primary: what comes after `after`.
    fn changes(&self, after: Head) -> DbResult<Changes>;
    fn dump(&self) -> DbResult<Dump>;
    /// On a secondary: the primary's next changes, all or none.
    fn apply(&self, list: &[Entry]) -> DbResult<()>;
    /// On a secondary: all shared data replaced.
    fn replace(&self, d: &Dump) -> DbResult<()>;
    /// Entries too old to be of use go.
    fn trim_journal(&self) -> DbResult<()>;
    /// On a secondary: the oldest reports the primary does not have yet (at most `bytes`), and the last one's number.
    fn outbox(&self, bytes: usize) -> DbResult<(i64, Vec<Report>)>;
    /// The primary has them up to this number.
    fn outbox_done(&self, upto: i64) -> DbResult<()>;
    /// On the primary: what PCs reported to another server.
    fn take_reports(&self, list: &[Report]) -> DbResult<()>;
    /// A copy of the whole database in a new file.
    fn backup(&self, to: &std::path::Path) -> DbResult<()>;
}
