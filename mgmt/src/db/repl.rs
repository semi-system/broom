// db/repl.rs — the shared data of several servers (cluster.rs), as SQLite keeps it.
// - `repl` (one row): what this server is (Mode), and the number of its last change.
// - `journal`: every change of a shared row, numbered. Triggers write it, in the transaction of the change itself, so no
//   write can be forgotten; they are made from the tables' own columns, so no column can.
// - The primary's journal is sent to the secondaries, which make the same changes and write the same entries. The same
//   triggers refuse any other change of shared data there.
// - `outbox`: what PCs reported to a secondary and the primary does not have yet. It is applied here at once, and again
//   after each copied change, which may be older than it.
// - A server in no cluster (Mode::Alone) writes no journal: the triggers do nothing.
// - Two that both were the primary for a while compare their journals (`meet`). What an administrator changed on the one
//   that gives way is kept in `aside`, for the Servers page (`step_down`).
use rusqlite::{Connection, OptionalExtension, Transaction, params, params_from_iter, types};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::Notify;

use super::{DbResult, keys};

/// Something was written. Wakes who waits for the journal; it looks for itself.
pub static CHANGED: Notify = Notify::const_new();
/// A report waits in the outbox.
pub static REPORTED: Notify = Notify::const_new();

/// The shared tables and their keys.
const TABLES: [(&str, &str); 6] = [
    ("images", "id"),
    ("machines", "id"),
    ("drivers", "id"),
    ("config", "key"),
    ("leases", "mac"),
    ("machine_hw", "mac"),
];

/// Most entries, and bytes of them, in one answer.
const BATCH: usize = 500;
const BATCH_BYTES: usize = 8 << 20;
/// What is kept of the journal: a server that was away for longer gets a full copy.
const KEEP: i64 = 5000;
const KEEP_BYTES: i64 = 32 << 20;

const REFUSED: &str = "this server is a secondary: make the change on the primary";

pub(super) const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS repl(
        id    INTEGER PRIMARY KEY CHECK(id=1),
        mode  INTEGER NOT NULL DEFAULT 0,
        quiet INTEGER NOT NULL DEFAULT 0, -- 1 only inside a transaction: the triggers do nothing
        seq   INTEGER NOT NULL DEFAULT 0,
        uid   INTEGER NOT NULL DEFAULT 0,
        auto  INTEGER NOT NULL DEFAULT 0  -- 1 only inside a transaction: no administrator's change
    );
    INSERT OR IGNORE INTO repl(id) VALUES(1);
    CREATE TABLE IF NOT EXISTS journal(
        seq INTEGER PRIMARY KEY,
        uid INTEGER NOT NULL,             -- random: the same number in another history has another one
        tbl TEXT NOT NULL,                -- '' = only a starting point
        key TEXT NOT NULL,
        row TEXT,                         -- the new row, JSON; NULL = deleted
        at  INTEGER NOT NULL DEFAULT 0,   -- when, by the clock of the server it was made on
        auto INTEGER NOT NULL DEFAULT 0,  -- 1 = by a PC or Broom itself
        who TEXT                          -- the account, only on the server it was made on
    );
    CREATE TABLE IF NOT EXISTS marks(     -- of the journal that is not kept: every MARK-th number
        seq INTEGER PRIMARY KEY,
        uid INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS aside(     -- this server's own
        id   INTEGER PRIMARY KEY AUTOINCREMENT,
        at   INTEGER NOT NULL,
        file TEXT NOT NULL,
        list TEXT NOT NULL                -- [Mine], JSON
    );
    CREATE TABLE IF NOT EXISTS outbox(
        id     INTEGER PRIMARY KEY AUTOINCREMENT,
        what   TEXT NOT NULL UNIQUE,      -- a later report about the same thing takes its place
        report TEXT NOT NULL
    );
";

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

type Cells = Map<String, Value>;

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
    fn what(&self) -> String {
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

fn e(err: rusqlite::Error) -> String {
    err.to_string()
}

fn columns(c: &Connection, tbl: &str) -> DbResult<Vec<String>> {
    let mut s = c
        .prepare_cached("SELECT name FROM pragma_table_info(?1)")
        .map_err(e)?;
    let r = s.query_map([tbl], |r| r.get(0)).map_err(e)?;
    r.collect::<Result<_, _>>().map_err(e)
}

/// `json_object(...)` of a row; `of`: "NEW.", or "" in a query.
fn json_of(cols: &[String], of: &str) -> String {
    let list: Vec<String> = cols.iter().map(|c| format!("'{c}',{of}\"{c}\"")).collect();
    format!("json_object({})", list.join(","))
}

/// The SQL condition "what an administrator chose for a PC's disks is what it was".
fn same_choice(op: &str) -> String {
    let of = |row: &str, f: &str| {
        format!("CASE WHEN json_valid({row}.value) THEN json_extract({row}.value,'$.{f}') END")
    };
    let same = ["hide", "broom"].map(|f| {
        let was = match op {
            "INSERT" => "NULL".to_string(),
            _ => of("OLD", f),
        };
        format!("({}) IS ({was})", of("NEW", f))
    });
    format!("({})", same.join(" AND "))
}

/// The triggers as they must be: (name, SQL).
fn triggers(c: &Connection) -> DbResult<Vec<(String, String)>> {
    let mut out = Vec::new();
    for (t, k) in TABLES {
        let cols = columns(c, t)?;
        let changed: Vec<String> = cols
            .iter()
            .map(|c| format!("OLD.\"{c}\" IS NOT NEW.\"{c}\""))
            .collect();
        for (op, of, also) in [
            ("INSERT", "NEW", String::new()),
            ("UPDATE", "NEW", format!(" AND ({})", changed.join(" OR "))),
            ("DELETE", "OLD", String::new()),
        ] {
            let name = format!("repl_{t}_{}", op.to_lowercase());
            let mine = match t {
                "config" => format!(" AND {}", keys::sql(&format!("{of}.key"))),
                _ => String::new(),
            };
            let row = match op {
                "DELETE" => "NULL".into(),
                _ => json_of(&cols, "NEW."),
            };
            let auto = match t {
                "leases" | "machine_hw" => "1".into(),
                "config" => {
                    let k = format!("{of}.key");
                    let or = format!("auto OR {}", keys::reported(&k));
                    match op {
                        "DELETE" => or,
                        // Of a PC's disks the server is told by the PC which it has, by an administrator which to use.
                        _ => format!(
                            "CASE WHEN SUBSTR({k},1,6)='disks:' THEN {} ELSE {or} END",
                            same_choice(op)
                        ),
                    }
                }
                _ => "auto".to_string(),
            };
            let sql = format!(
                "CREATE TRIGGER {name} AFTER {op} ON {t} WHEN (SELECT mode<>0 AND quiet=0 FROM repl){mine}{also} BEGIN \
                 SELECT RAISE(ABORT,'{REFUSED}') FROM repl WHERE mode=2; \
                 UPDATE repl SET seq=seq+1, uid=random()|1; \
                 INSERT INTO journal(seq,uid,tbl,key,row,at,auto) \
                 SELECT seq,uid,'{t}',{of}.\"{k}\",{row},unixepoch(),{auto} FROM repl; END"
            );
            out.push((name, sql));
        }
    }
    Ok(out)
}

/// The columns a version before had not.
const LATER: [(&str, &str, &str); 4] = [
    ("repl", "auto", "INTEGER NOT NULL DEFAULT 0"),
    ("journal", "at", "INTEGER NOT NULL DEFAULT 0"),
    ("journal", "auto", "INTEGER NOT NULL DEFAULT 0"),
    ("journal", "who", "TEXT"),
];

/// At each open, in the transaction that made the tables.
pub(super) fn install(t: &Transaction) -> DbResult<()> {
    for (tbl, col, kind) in LATER {
        if !columns(t, tbl)?.iter().any(|c| c == col) {
            t.execute_batch(&format!("ALTER TABLE {tbl} ADD COLUMN {col} {kind}"))
                .map_err(e)?;
        }
    }
    let want = triggers(t)?;
    let have: Vec<(String, String)> = {
        let mut s = t
            .prepare("SELECT name, sql FROM sqlite_master WHERE type='trigger' AND name LIKE 'repl\\_%' ESCAPE '\\'")
            .map_err(e)?;
        let r = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
        r.collect::<Result<_, _>>().map_err(e)?
    };
    for (name, _) in have.iter().filter(|h| !want.contains(h)) {
        t.execute_batch(&format!("DROP TRIGGER {name}"))
            .map_err(e)?;
    }
    for (_, sql) in want.iter().filter(|w| !have.contains(w)) {
        t.execute_batch(sql).map_err(e)?;
    }
    if want.iter().all(|w| have.contains(w)) && have.len() == want.len() {
        return Ok(());
    }
    // Another version, with other columns or tables. A secondary left out what it did not know, under the same numbers;
    // what an update did to the primary's rows is in no journal. Everybody starts from a full copy.
    match mode(t)? {
        Mode::Alone => Ok(()),
        Mode::Follows => start_at(t, Head::default()),
        Mode::Leads => {
            let seq = head(t)?.seq + 1;
            start_at(t, new_history(t, seq)?)
        }
    }
}

/// A starting point no server has seen.
fn new_history(t: &Transaction, seq: i64) -> DbResult<Head> {
    t.query_row("SELECT random()|1", [], |r| r.get(0))
        .map(|uid| Head { seq, uid })
        .map_err(e)
}

/// `f` with the triggers off.
pub(super) fn quietly<R>(
    t: &Transaction,
    f: impl FnOnce(&Transaction) -> DbResult<R>,
) -> DbResult<R> {
    t.execute("UPDATE repl SET quiet=1", []).map_err(e)?;
    let r = f(t)?; // an error ends the transaction, and `quiet` with it
    t.execute("UPDATE repl SET quiet=0", []).map_err(e)?;
    Ok(r)
}

/// `f`, whose changes are a PC's or Broom's own.
pub(super) fn by_itself<R>(
    t: &Transaction,
    f: impl FnOnce(&Transaction) -> DbResult<R>,
) -> DbResult<R> {
    t.execute("UPDATE repl SET auto=1", []).map_err(e)?;
    let r = f(t)?;
    t.execute("UPDATE repl SET auto=0", []).map_err(e)?;
    Ok(r)
}

pub(super) fn mode(c: &Connection) -> DbResult<Mode> {
    let m: i64 = c
        .prepare_cached("SELECT mode FROM repl")
        .and_then(|mut s| s.query_row([], |r| r.get(0)))
        .map_err(e)?;
    Ok(match m {
        0 => Mode::Alone,
        1 => Mode::Leads,
        _ => Mode::Follows,
    })
}

/// A change a secondary may have by now must not be taken back by a power cut on the primary: every commit reaches the
/// disk. A server alone keeps SQLite's lighter setting.
pub(super) fn sync(c: &Connection, m: Mode) -> DbResult<()> {
    let s = if m == Mode::Alone { "NORMAL" } else { "FULL" };
    c.pragma_update(None, "synchronous", s).map_err(e)
}

pub(super) fn head(c: &Connection) -> DbResult<Head> {
    c.prepare_cached("SELECT seq,uid FROM repl")
        .and_then(|mut s| {
            s.query_row([], |r| {
                Ok(Head {
                    seq: r.get(0)?,
                    uid: r.get(1)?,
                })
            })
        })
        .map_err(e)
}

/// The history starts at `h`: nothing before it is kept.
fn start_at(t: &Transaction, h: Head) -> DbResult<()> {
    t.execute("DELETE FROM journal", []).map_err(e)?;
    t.execute("DELETE FROM marks", []).map_err(e)?;
    t.execute("UPDATE repl SET seq=?1, uid=?2", params![h.seq, h.uid])
        .map_err(e)?;
    if h.uid != 0 {
        t.execute(
            "INSERT INTO journal(seq,uid,tbl,key) VALUES(?1,?2,'','')",
            params![h.seq, h.uid],
        )
        .map_err(e)?;
    }
    Ok(())
}

pub(super) fn set_mode(t: &Transaction, m: Mode) -> DbResult<()> {
    let was = mode(t)?;
    if was == m {
        return Ok(());
    }
    quietly(t, |t| {
        match m {
            Mode::Alone => {
                start_at(t, Head::default())?;
                t.execute("DELETE FROM outbox", []).map_err(e)?;
                if was == Mode::Follows {
                    // The cluster it left has a DHCP server, and this copy says "on".
                    t.execute(
                        "INSERT OR REPLACE INTO config(key,value) VALUES('dhcp_mode','off')",
                        [],
                    )
                    .map_err(e)?;
                }
            }
            // What changed while nobody wrote it down is in no journal: a number no server has seen.
            Mode::Leads if was == Mode::Alone => start_at(t, new_history(t, 1)?)?,
            Mode::Follows if was == Mode::Alone => start_at(t, Head::default())?,
            _ => {}
        }
        t.execute("UPDATE repl SET mode=?1", [m as i64])
            .map(|_| ())
            .map_err(e)
    })?;
    if (was, m) == (Mode::Follows, Mode::Leads) {
        if head(t)?.uid == 0 {
            start_at(t, new_history(t, 1)?)?;
        }
        announce(t)?;
    }
    Ok(())
}

/// The reports that waited for a primary are in this server's rows, but in no journal. Now that it is the primary they
/// are changes like any other.
fn announce(t: &Transaction) -> DbResult<()> {
    let mut done = Vec::new();
    for r in waiting(t)? {
        for (tbl, key) in touched(t, &r)? {
            if done.contains(&(tbl, key.clone())) {
                continue;
            }
            let k = TABLES.iter().find(|x| x.0 == tbl).map_or("", |x| x.1);
            let row = json_of(&columns(t, tbl)?, "");
            t.execute("UPDATE repl SET seq=seq+1, uid=random()|1", [])
                .map_err(e)?;
            t.execute(
                &format!(
                    "INSERT INTO journal(seq,uid,tbl,key,row,at,auto) SELECT seq,uid,?1,?2,
                     (SELECT {row} FROM {tbl} WHERE {k}=?2),unixepoch(),1 FROM repl"
                ),
                [tbl, &key],
            )
            .map_err(e)?;
            done.push((tbl, key));
        }
    }
    t.execute("DELETE FROM outbox", []).map(|_| ()).map_err(e)
}

/// The rows a report is about: (table, key).
fn touched(t: &Transaction, r: &Report) -> DbResult<Vec<(&'static str, String)>> {
    Ok(match r {
        Report::Lease { mac, .. } | Report::Released { mac, .. } => vec![("leases", mac.clone())],
        Report::Hardware { mac, .. } => vec![("machine_hw", mac.clone())],
        Report::Config { key, .. } => vec![("config", key.clone())],
        Report::OnceUsed { .. } => vec![("config", "boot_once".into())],
        Report::License { mac, .. } | Report::LicenseResult { mac, .. } => {
            let mut s = t
                .prepare_cached("SELECT id FROM machines WHERE mac=?1")
                .map_err(e)?;
            let ids = s.query_map([mac], |r| r.get::<_, i64>(0)).map_err(e)?;
            ids.map(|i| i.map(|i| ("machines", i.to_string())).map_err(e))
                .collect::<DbResult<_>>()?
        }
    })
}

/// The changes after `after`.
pub(super) fn changes(c: &Connection, after: Head) -> DbResult<Changes> {
    let head = head(c)?;
    if after == head {
        return Ok(Changes::None);
    }
    let known: Option<i64> = c
        .query_row(
            "SELECT seq FROM journal WHERE seq=?1 AND uid=?2",
            params![after.seq, after.uid],
            |r| r.get(0),
        )
        .optional()
        .map_err(e)?;
    if known.is_none() {
        return Ok(Changes::Copy);
    }
    let mut s = c
        .prepare_cached(
            "SELECT seq,uid,tbl,key,row,at,auto FROM journal WHERE seq>?1 ORDER BY seq LIMIT ?2",
        )
        .map_err(e)?;
    let mut rows = s.query(params![after.seq, BATCH as i64]).map_err(e)?;
    let (mut out, mut bytes) = (Vec::new(), 0);
    while let Some(r) = rows.next().map_err(e)? {
        let row: Option<String> = r.get(4).map_err(e)?;
        bytes += row.as_ref().map_or(0, String::len);
        if bytes > BATCH_BYTES && !out.is_empty() {
            break;
        }
        out.push(Entry {
            seq: r.get(0).map_err(e)?,
            uid: r.get(1).map_err(e)?,
            tbl: r.get(2).map_err(e)?,
            key: r.get(3).map_err(e)?,
            row: row
                .map(|r| serde_json::from_str(&r))
                .transpose()
                .map_err(|e| e.to_string())?,
            at: r.get(5).map_err(e)?,
            auto: r.get(6).map_err(e)?,
        });
    }
    Ok(Changes::Next(out))
}

pub(super) fn dump(t: &Transaction) -> DbResult<Dump> {
    let mut tables = Vec::new();
    for (name, _) in TABLES {
        let only = match name {
            "config" => format!(" WHERE {}", keys::sql("key")),
            _ => String::new(),
        };
        let sql = format!(
            "SELECT {} FROM {name}{only}",
            json_of(&columns(t, name)?, "")
        );
        let mut s = t.prepare(&sql).map_err(e)?;
        let rows = s
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(e)?
            .map(|r| serde_json::from_str(&r.map_err(e)?).map_err(|e| e.to_string()))
            .collect::<DbResult<Vec<Cells>>>()?;
        tables.push((name.to_string(), rows));
    }
    Ok(Dump {
        head: head(t)?,
        tables,
    })
}

fn cell(v: &Value) -> types::Value {
    match v {
        Value::Null => types::Value::Null,
        Value::Bool(b) => types::Value::Integer(i64::from(*b)),
        Value::Number(n) => match n.as_i64() {
            Some(i) => types::Value::Integer(i),
            None => types::Value::Real(n.as_f64().unwrap_or_default()),
        },
        Value::String(s) => types::Value::Text(s.clone()),
        other => types::Value::Text(other.to_string()),
    }
}

/// `row` into `tbl`, over the one with its key. A column this server's version does not have is left out.
fn put(t: &Transaction, tbl: &str, key: &str, row: &Cells) -> DbResult<()> {
    let have = columns(t, tbl)?;
    let cols: Vec<&String> = row.keys().filter(|c| have.contains(c)).collect();
    let names: Vec<String> = cols.iter().map(|c| format!("\"{c}\"")).collect();
    let marks: Vec<String> = (1..=cols.len()).map(|i| format!("?{i}")).collect();
    let set: Vec<String> = names.iter().map(|c| format!("{c}=excluded.{c}")).collect();
    t.prepare_cached(&format!(
        "INSERT INTO {tbl}({}) VALUES({}) ON CONFLICT({key}) DO UPDATE SET {}",
        names.join(","),
        marks.join(","),
        set.join(",")
    ))
    .and_then(|mut s| s.execute(params_from_iter(cols.iter().map(|c| cell(&row[*c])))))
    .map(|_| ())
    .map_err(e)
}

/// The table and its key, when the primary's rows of it are taken (a later version may have more tables). Another
/// server's own settings never are.
fn table(tbl: &str, key: &str) -> Option<(&'static str, &'static str)> {
    if tbl == "config" && keys::kind(key) == Some(keys::Kind::Server) {
        tracing::warn!("cluster: {key:?} is a server's own setting: not taken from the primary");
        return None;
    }
    TABLES.into_iter().find(|(t, _)| *t == tbl)
}

fn follows(t: &Transaction) -> DbResult<()> {
    match mode(t)? {
        Mode::Follows => Ok(()),
        _ => Err("this server is not a secondary".into()),
    }
}

/// `f`, which may change the accounts: the sessions of those that are gone or have another password end with it.
fn accounts(t: &Transaction, f: impl FnOnce() -> DbResult<()>) -> DbResult<()> {
    let of = || -> DbResult<Vec<(String, Value)>> {
        let all: Vec<Value> =
            serde_json::from_str(&config(t, "users")?.unwrap_or_default()).unwrap_or_default();
        Ok(all
            .into_iter()
            .map(|u| {
                (
                    u["name"].as_str().unwrap_or("").to_string(),
                    u["pw"].clone(),
                )
            })
            .collect())
    };
    let before = of()?;
    f()?;
    let now = of()?;
    for (name, _) in before.iter().filter(|u| !now.contains(u)) {
        t.execute("DELETE FROM sessions WHERE user=?1", [name])
            .map_err(e)?;
    }
    Ok(())
}

/// The primary's next changes, in order and without a gap, or none of them.
pub(super) fn apply(t: &Transaction, list: &[Entry]) -> DbResult<()> {
    follows(t)?;
    let mut at = head(t)?.seq;
    quietly(t, |t| {
        t.execute_batch("PRAGMA defer_foreign_keys=ON").map_err(e)?;
        accounts(t, || {
            for x in list {
                if x.seq != at + 1 {
                    return Err(format!("change {} does not follow {at}", x.seq));
                }
                at = x.seq;
                if let Some((tbl, key)) = table(&x.tbl, &x.key) {
                    match &x.row {
                        Some(row) => put(t, tbl, key, row)?,
                        None => {
                            t.execute(&format!("DELETE FROM {tbl} WHERE {key}=?1"), [&x.key])
                                .map_err(e)?;
                        }
                    }
                }
                let row = x
                    .row
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|e| e.to_string())?;
                t.execute(
                    "INSERT INTO journal(seq,uid,tbl,key,row,at,auto) VALUES(?1,?2,?3,?4,?5,?6,?7)",
                    params![x.seq, x.uid, x.tbl, x.key, row, x.at, x.auto],
                )
                .map_err(e)?;
                t.execute("UPDATE repl SET seq=?1, uid=?2", params![x.seq, x.uid])
                    .map_err(e)?;
            }
            settled(t)?;
            again(t)
        })
    })
}

/// All shared data replaced by the primary's.
pub(super) fn replace(t: &Transaction, d: &Dump) -> DbResult<()> {
    follows(t)?;
    quietly(t, |t| {
        t.execute_batch("PRAGMA defer_foreign_keys=ON").map_err(e)?;
        accounts(t, || {
            for (name, _) in TABLES {
                let only = match name {
                    "config" => format!(" WHERE {}", keys::sql("key")),
                    _ => String::new(),
                };
                t.execute(&format!("DELETE FROM {name}{only}"), [])
                    .map_err(e)?;
            }
            for (name, rows) in &d.tables {
                for row in rows {
                    let key = row.get("key").and_then(Value::as_str).unwrap_or("");
                    if let Some((tbl, k)) = table(name, key) {
                        put(t, tbl, k, row)?;
                    }
                }
            }
            start_at(t, d.head)?;
            settled(t)?;
            again(t)
        })
    })
}

/// Two servers that ran apart for long find the last change both have by these, give or take as many.
const MARK: i64 = 50;
const MARKS: i64 = 5000;

pub(super) fn trim(c: &Connection, keep: i64, bytes: i64) -> DbResult<()> {
    let last: Option<i64> = c
        .query_row(
            "SELECT MAX(seq) FROM (SELECT seq, ROW_NUMBER() OVER w AS n,
             SUM(LENGTH(COALESCE(row,''))) OVER w AS size FROM journal WINDOW w AS (ORDER BY seq DESC))
             WHERE n>?1 OR (size>?2 AND n>1)",
            params![keep, bytes],
            |r| r.get(0),
        )
        .map_err(e)?;
    let Some(last) = last else { return Ok(()) };
    // First: a power cut in between leaves a number in both.
    c.execute(
        "INSERT OR REPLACE INTO marks SELECT seq,uid FROM journal WHERE seq<=?1 AND seq%?2=0",
        [last, MARK],
    )
    .and_then(|_| c.execute("DELETE FROM marks WHERE seq<=?1-?2", [last, MARK * MARKS]))
    .and_then(|_| c.execute("DELETE FROM journal WHERE seq<=?1", [last]))
    .map(|_| ())
    .map_err(e)
}

pub(super) fn trim_usual(c: &Connection) -> DbResult<()> {
    trim(c, KEEP, KEEP_BYTES)
}

// ---------- two servers that ran apart ----------

/// The numbers of the journal, and the marks of what it had before, oldest first.
pub(super) fn trail(c: &Connection) -> DbResult<Vec<(i64, i64)>> {
    let mut s = c
        .prepare_cached("SELECT seq,uid FROM marks UNION SELECT seq,uid FROM journal ORDER BY seq")
        .map_err(e)?;
    let r = s.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(e)?;
    r.collect::<Result<_, _>>().map_err(e)
}

/// `theirs`: another server's `trail`.
pub(super) fn meet(c: &Connection, theirs: &[(i64, i64)]) -> DbResult<Met> {
    let theirs: std::collections::HashSet<_> = theirs.iter().collect();
    let own = trail(c)?;
    let common = own.iter().rev().find(|x| theirs.contains(x));
    let common = common.map(|&(seq, uid)| Head { seq, uid });
    Ok(Met {
        common,
        changes: own_changes(c, common)?.len(),
    })
}

/// What administrators changed here after `since` (None = as far back as the journal goes): each thing once, as it is
/// in its last entry.
pub(super) fn own_changes(c: &Connection, since: Option<Head>) -> DbResult<Vec<Mine>> {
    let mut s = c
        .prepare_cached(
            "SELECT tbl, key, MAX(at), who,
               (SELECT row FROM journal l WHERE l.tbl=j.tbl AND l.key=j.key ORDER BY seq DESC LIMIT 1)
             FROM (SELECT * FROM journal WHERE seq>?1 AND auto=0 AND tbl<>'' ORDER BY seq) j
             GROUP BY tbl, key ORDER BY MAX(seq)",
        )
        .map_err(e)?;
    let rows = s
        .query_map([since.map_or(i64::MIN, |h| h.seq)], |r| {
            let row: Option<String> = r.get(4)?;
            Ok(Mine {
                tbl: r.get(0)?,
                key: r.get(1)?,
                at: r.get(2)?,
                who: r.get(3)?,
                row: row.and_then(|r| serde_json::from_str(&r).ok()),
            })
        })
        .map_err(e)?;
    rows.collect::<Result<_, _>>().map_err(e)
}

/// The changes `after`..=`upto` were made by a request of account `who`.
pub(super) fn name_changes(c: &Connection, after: i64, upto: i64, who: &str) -> DbResult<()> {
    c.prepare_cached(
        "UPDATE journal SET who=?3 WHERE seq>?1 AND seq<=?2 AND auto=0 AND who IS NULL",
    )
    .and_then(|mut s| s.execute(params![after, upto, who]))
    .map(|_| ())
    .map_err(e)
}

/// Another server is the primary. What happened here since `common`, the last change it has too: administrators'
/// changes into a list, what PCs told this server into the outbox. The rows themselves stay until the other's copy.
/// → how many changes are in the list. `file`: the copy of the database made before.
pub(super) fn step_down(t: &Transaction, common: Option<Head>, file: &str) -> DbResult<usize> {
    let n = keep_aside(t, common, file)?;
    let new: Vec<(String, String)> = {
        let mut s = t
            .prepare("SELECT DISTINCT tbl,key FROM journal WHERE seq>?1 AND auto=1")
            .map_err(e)?;
        let r = s
            .query_map([common.map_or(i64::MIN, |h| h.seq)], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(e)?;
        r.collect::<Result<_, _>>().map_err(e)?
    };
    let wait: Vec<String> = waiting(t)?.iter().map(Report::what).collect();
    let mut said_now = once_since(t, common)?;
    for (tbl, key) in new {
        said_now.extend(said(t, &tbl, &key)?);
    }
    for r in said_now.iter().filter(|r| !wait.contains(&r.what())) {
        queue(t, r)?;
    }
    set_mode(t, Mode::Follows)?;
    Ok(n)
}

/// What administrators changed here since `common`, into a list that names `file`. → how many.
pub(super) fn keep_aside(t: &Transaction, common: Option<Head>, file: &str) -> DbResult<usize> {
    let list = own_changes(t, common)?;
    // Stepping down, and then the primary's copy: the same changes, looked for twice.
    if asides(t)?.iter().any(|a| a.list == list) {
        return Ok(0);
    }
    if !list.is_empty() {
        let json = serde_json::to_string(&list).map_err(|e| e.to_string())?;
        t.execute(
            "INSERT INTO aside(at,file,list) VALUES(unixepoch(),?1,?2)",
            [file, &json],
        )
        .map_err(e)?;
    }
    Ok(list.len())
}

/// The one-time boots that PCs used up here since `common`: what a PC's request took out of `boot_once`.
fn once_since(t: &Transaction, common: Option<Head>) -> DbResult<Vec<Report>> {
    let mut s = t
        .prepare_cached(
            "SELECT seq,row,auto FROM journal WHERE tbl='config' AND key='boot_once' ORDER BY seq",
        )
        .map_err(e)?;
    let rows = s
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, bool>(2)?,
            ))
        })
        .map_err(e)?;
    let all = |row: Option<String>| -> Cells {
        let row: Option<Cells> = row.and_then(|r| serde_json::from_str(&r).ok());
        let v = row.and_then(|r| Some(r.get("value")?.as_str()?.to_string()));
        v.and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or_default()
    };
    let (mut before, mut out) = (Cells::new(), Vec::new());
    for r in rows {
        let (seq, row, auto) = r.map_err(e)?;
        let now = all(row);
        if auto && common.is_none_or(|c| seq > c.seq) {
            for (id, o) in before.iter().filter(|(id, _)| !now.contains_key(*id)) {
                if let (Ok(machine), Some(until)) = (id.parse(), o["until"].as_u64()) {
                    out.push(Report::OnceUsed { machine, until });
                }
            }
        }
        before = now;
    }
    Ok(out)
}

/// The reports that would make row `key` of `tbl` what it is here.
fn said(t: &Transaction, tbl: &str, key: &str) -> DbResult<Vec<Report>> {
    let one = |sql: &str, f: fn(&rusqlite::Row) -> rusqlite::Result<Vec<Report>>| {
        t.prepare_cached(sql)
            .and_then(|mut s| s.query_row([key], f).optional())
            .map(Option::unwrap_or_default)
            .map_err(e)
    };
    match tbl {
        "leases" => one(
            "SELECT mac,ip,hostname,expires FROM leases WHERE mac=?1",
            |r| {
                Ok(vec![Report::Lease {
                    mac: r.get(0)?,
                    ip: r.get(1)?,
                    hostname: r.get(2)?,
                    expires: r.get(3)?,
                }])
            },
        ),
        "machine_hw" => one("SELECT mac,hwids,seen FROM machine_hw WHERE mac=?1", |r| {
            Ok(vec![Report::Hardware {
                mac: r.get(0)?,
                hwids: r.get(1)?,
                seen: r.get(2)?,
            }])
        }),
        "machines" => one(
            "SELECT mac,license_gen,license_state,license_result,id FROM machines WHERE id=?1",
            |r| {
                let (mac, generation): (String, i64) = (r.get(0)?, r.get(1)?);
                let machine = r.get(4)?;
                let mut out = Vec::new();
                if r.get::<_, Option<String>>(2)?.as_deref() == Some("sent") {
                    let mac = mac.clone();
                    out.push(Report::License {
                        mac,
                        generation,
                        machine,
                    });
                }
                if let Some(text) = r.get(3)? {
                    out.push(Report::LicenseResult {
                        mac,
                        generation,
                        text,
                        machine,
                    });
                }
                Ok(out)
            },
        ),
        "config" if keys::by_pc(key) => {
            let value = config(t, key)?;
            let of = |value| Report::Config {
                key: key.into(),
                value,
            };
            Ok(value.map(of).into_iter().collect())
        }
        _ => Ok(Vec::new()),
    }
}

pub(super) fn asides(c: &Connection) -> DbResult<Vec<Aside>> {
    let mut s = c
        .prepare_cached("SELECT id,at,file,list FROM aside ORDER BY id")
        .map_err(e)?;
    let r = s
        .query_map([], |r| {
            let list: String = r.get(3)?;
            Ok(Aside {
                id: r.get(0)?,
                at: r.get(1)?,
                file: r.get(2)?,
                list: serde_json::from_str(&list).unwrap_or_default(),
            })
        })
        .map_err(e)?;
    r.collect::<Result<_, _>>().map_err(e)
}

/// The primary's data came: what is now as it was here needs nobody's attention any more.
fn settled(t: &Transaction) -> DbResult<()> {
    for a in asides(t)? {
        let n = a.list.len();
        let mut left = Vec::new();
        for m in a.list {
            if row_of(t, &m.tbl, &m.key)? != m.row {
                left.push(m);
            }
        }
        if left.len() == n {
            continue;
        }
        let json = serde_json::to_string(&left).map_err(|e| e.to_string())?;
        t.execute("UPDATE aside SET list=?2 WHERE id=?1", params![a.id, json])
            .map_err(e)?;
    }
    t.execute("DELETE FROM aside WHERE list='[]'", [])
        .map(|_| ())
        .map_err(e)
}

fn row_of(t: &Transaction, tbl: &str, key: &str) -> DbResult<Option<Cells>> {
    let Some((tbl, k)) = TABLES.into_iter().find(|x| x.0 == tbl) else {
        return Ok(None);
    };
    let row: Option<String> = t
        .query_row(
            &format!(
                "SELECT {} FROM {tbl} WHERE {k}=?1",
                json_of(&columns(t, tbl)?, "")
            ),
            [key],
            |r| r.get(0),
        )
        .optional()
        .map_err(e)?;
    row.map(|r| serde_json::from_str(&r).map_err(|e| e.to_string()))
        .transpose()
}

// ---------- reports ----------

/// Kept for the primary.
pub(super) fn queue(t: &Transaction, r: &Report) -> DbResult<()> {
    let json = serde_json::to_string(r).map_err(|e| e.to_string())?;
    // A new number, not the old one: `outbox_done` must not take it for the one that was sent.
    t.execute("DELETE FROM outbox WHERE what=?1", [r.what()])
        .map_err(e)?;
    t.execute(
        "INSERT INTO outbox(what,report) VALUES(?1,?2)",
        [&r.what(), &json],
    )
    .map(|_| ())
    .map_err(e)
}

/// The oldest waiting reports, and the number of the last of them.
pub(super) fn outbox(c: &Connection, max_bytes: usize) -> DbResult<(i64, Vec<Report>)> {
    let mut s = c
        .prepare_cached("SELECT id,report FROM outbox ORDER BY id LIMIT ?1")
        .map_err(e)?;
    let mut rows = s.query([BATCH as i64]).map_err(e)?;
    let (mut last, mut out, mut bytes) = (0, Vec::new(), 0);
    while let Some(r) = rows.next().map_err(e)? {
        let json: String = r.get(1).map_err(e)?;
        bytes += json.len();
        if bytes > max_bytes && last > 0 {
            break;
        }
        last = r.get(0).map_err(e)?;
        match serde_json::from_str(&json) {
            Ok(r) => out.push(r),
            Err(e) => tracing::warn!("cluster: a waiting report cannot be read: {e}"),
        }
    }
    Ok((last, out))
}

/// Every report that waits.
fn waiting(t: &Transaction) -> DbResult<Vec<Report>> {
    let mut s = t
        .prepare_cached("SELECT report FROM outbox ORDER BY id")
        .map_err(e)?;
    let r = s.query_map([], |r| r.get(0)).map_err(e)?;
    let all: Vec<String> = r.collect::<Result<_, _>>().map_err(e)?;
    Ok(all
        .iter()
        .filter_map(|r| serde_json::from_str(r).ok())
        .collect())
}

/// The reports that still wait, on top of the data that was just copied.
fn again(t: &Transaction) -> DbResult<()> {
    waiting(t)?.iter().try_for_each(|r| take(t, r))
}

/// A report from another server, or an own one on top of newer data: it counts only when it is the newer of the two.
pub(super) fn take(t: &Transaction, r: &Report) -> DbResult<()> {
    let run = |sql: &str, p: &[&dyn rusqlite::ToSql]| {
        t.prepare_cached(sql)
            .and_then(|mut s| s.execute(p))
            .map(|_| ())
            .map_err(e)
    };
    match r {
        Report::Lease {
            mac,
            ip,
            hostname,
            expires,
        } => run(
            "INSERT INTO leases(mac,ip,hostname,expires) VALUES(?1,?2,?3,?4)
             ON CONFLICT(mac) DO UPDATE SET ip=COALESCE(excluded.ip,ip),
               hostname=COALESCE(excluded.hostname,hostname), expires=excluded.expires
             WHERE excluded.expires >= expires",
            params![mac, ip, hostname, expires],
        ),
        Report::Released { mac, ip, expires } => run(
            "DELETE FROM leases WHERE mac=?1 AND ip IS ?2 AND expires <= ?3",
            params![mac, ip, expires],
        ),
        Report::Hardware { mac, hwids, seen } => run(
            "INSERT INTO machine_hw(mac,hwids,seen) VALUES(?1,?2,?3)
             ON CONFLICT(mac) DO UPDATE SET hwids=excluded.hwids, seen=excluded.seen WHERE excluded.seen >= seen",
            params![mac, hwids, seen],
        ),
        Report::License {
            mac,
            generation,
            machine,
        } => run(
            "UPDATE machines SET license_state='sent' WHERE (mac=?1 OR (id=?3 AND
               NOT EXISTS(SELECT 1 FROM machines WHERE mac=?1))) AND license_gen=?2 AND license_state='armed'",
            params![mac, generation, machine],
        ),
        Report::LicenseResult {
            mac,
            generation,
            text,
            machine,
        } => run(
            "UPDATE machines SET license_result=?3 WHERE (mac=?1 OR (id=?4 AND
               NOT EXISTS(SELECT 1 FROM machines WHERE mac=?1))) AND license_gen=?2 AND license_state IS NOT NULL",
            params![mac, generation, text, machine],
        ),
        Report::OnceUsed { machine, until } => {
            let mut all: Cells =
                serde_json::from_str(&config(t, "boot_once")?.unwrap_or_default()).unwrap_or_default();
            let id = machine.to_string();
            if all.get(&id).and_then(|o| o["until"].as_u64()) != Some(*until) {
                return Ok(());
            }
            all.remove(&id);
            set(t, "boot_once", &Value::Object(all).to_string())
        }
        Report::Config { key, value } => {
            if !keys::by_pc(key) || !registered(t, key)? {
                return Ok(());
            }
            let cur = config(t, key)?;
            match (newer(key, cur.as_deref(), value), cur) {
                (Some(v), _) => set(t, key, &v),
                // Turned down, but the server it came from has it: this one's value goes there as a new change.
                (None, Some(cur)) if cur != *value => set(t, key, &cur),
                _ => Ok(()),
            }
        }
    }
}

fn config(t: &Transaction, key: &str) -> DbResult<Option<String>> {
    t.prepare_cached("SELECT value FROM config WHERE key=?1")
        .and_then(|mut s| s.query_row([key], |r| r.get(0)).optional())
        .map_err(e)
}

pub(super) fn set(t: &Transaction, key: &str, value: &str) -> DbResult<()> {
    t.prepare_cached(
        "INSERT INTO config(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
    )
    .and_then(|mut s| s.execute([key, value]))
    .map(|_| ())
    .map_err(e)
}

/// The machine of a key "<what>:<mac>" is (still) in the list: one deleted on the primary leaves nothing behind.
fn registered(t: &Transaction, key: &str) -> DbResult<bool> {
    let mac = key.split_once(':').map_or("", |(_, m)| m);
    t.prepare_cached(
        "SELECT EXISTS(SELECT 1 FROM machines WHERE REPLACE(LOWER(mac),'-',':')=REPLACE(LOWER(?1),'-',':'))",
    )
    .and_then(|mut s| s.query_row([mac], |r| r.get(0)))
    .map_err(e)
}

/// What the reported `value` makes of the stored `cur`. None = nothing.
fn newer(key: &str, cur: Option<&str>, value: &str) -> Option<String> {
    let new: Value = serde_json::from_str(value).ok()?;
    let mut old = cur
        .and_then(|c| serde_json::from_str::<Value>(c).ok())
        .unwrap_or_default();
    let at = |v: &Value, f: &str| v[f].as_u64().unwrap_or(0);
    let what = key.split(':').next().unwrap_or("");
    match what {
        // {key, made, delivered}
        "agentkey" => {
            // Counted, not only dated: the clocks of two servers differ. The key itself decides between equals, so that
            // every server ends with the same one.
            let rank = |v: &Value| {
                (
                    at(v, "n"),
                    at(v, "made"),
                    v["key"].as_str().unwrap_or("").to_string(),
                )
            };
            let later = rank(&new) > rank(&old);
            let delivered = new["key"] == old["key"] && !new["delivered"].is_null();
            (new.is_object() && (old.is_null() || later || delivered)).then(|| value.to_string())
        }
        "inventory" => (at(&new, "at") >= at(&old, "at")).then(|| value.to_string()),
        // {disks, seen} are the PC's; the rest is the administrator's choice.
        "disks" => {
            if at(&new, "seen") < at(&old, "seen") {
                return None;
            }
            if !old.is_object() {
                old = Value::Object(Map::new());
            }
            for f in ["disks", "seen"] {
                old[f] = new[f].clone();
            }
            Some(old.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
#[path = "../../tests/unit/db/repl.rs"]
mod tests;
