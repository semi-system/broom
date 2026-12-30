// cluster/copies/aside.rs — copies of the database in files, and lists of what did not go to the other servers: what a
// server had before it joined, and what an administrator changed on the one of two primaries that gives way.
use serde::{Deserialize, Serialize};
use std::path::Path;

use super::db;
use crate::SharedState;
use crate::db::copies::{Aside, Head};

/// Most copies of the database that are kept from two servers that ran apart. Each is a whole one.
const COPIES: usize = 10;

/// The oldest copies beyond that go, but none that a list on the Servers page names.
pub fn tidy(st: &SharedState) -> Result<(), String> {
    let named: Vec<String> = db(st)?.asides()?.into_iter().map(|a| a.file).collect();
    tidy_in(crate::home(), &named);
    Ok(())
}

fn tidy_in(home: &Path, named: &[String]) {
    let mut l: Vec<_> = std::fs::read_dir(home)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            let own = n.starts_with("set-aside") && n.ends_with(".db");
            own && !named.contains(&n)
        })
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    l.sort();
    let old = l.len().saturating_sub(COPIES);
    for (_, p) in l.into_iter().take(old) {
        match std::fs::remove_file(&p) {
            Ok(()) => tracing::info!("cluster: {}: an old copy, deleted", p.display()),
            Err(e) => tracing::warn!("cluster: {}: {e}", p.display()),
        }
    }
}

/// The name of the next file `keep` writes: joining a second time must not take the place of the first one, which has
/// what this server had by itself.
pub fn free_name() -> String {
    free_file("before-joining")
}

/// A name for a copy of the database that no file in Broom's folder has.
pub fn free_file(what: &str) -> String {
    std::iter::once(format!("{what}.db"))
        .chain((2..1000).map(|n| format!("{what}-{n}.db")))
        .find(|n| !crate::home().join(n).exists())
        .unwrap_or_else(|| format!("{what}-1000.db"))
}

/// This server's database as it is now, in a file of its own: the shared data is about to be replaced.
pub fn keep(st: &SharedState) -> Result<String, String> {
    let name = free_name();
    db(st)?.backup(&crate::home().join(&name))?;
    Ok(name)
}

/// This server stops being the primary, for one that has its changes up to `common`. `step` makes the change of role: it
/// gets what the database has to do for that, with the cluster's new settings. → how many changes of administrators the
/// other one does not have; they are in a list, and the whole database as it was in a file.
pub fn give_up(
    st: &SharedState,
    common: Option<Head>,
    step: impl FnOnce(&dyn Fn(&str) -> Result<usize, String>) -> Result<usize, String>,
) -> Result<usize, String> {
    let db = db(st)?;
    let file = match db.own_changes(common)?.is_empty() {
        true => String::new(),
        false => free_file("set-aside"),
    };
    let copy = crate::home().join(&file);
    let r = (|| {
        if !file.is_empty() {
            db.backup(&copy)?;
        }
        step(&|cluster| db.step_down(common, &file, cluster))
    })();
    // Tried again in a second: each time would leave a whole database.
    if r.is_err() && !file.is_empty() {
        let _ = std::fs::remove_file(&copy);
    }
    r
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

pub fn asides(st: &SharedState) -> Vec<Lost> {
    let all = db(st).and_then(|d| d.asides()).unwrap_or_default();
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
#[path = "../../../tests/unit/cluster/copies/aside.rs"]
mod tests;
