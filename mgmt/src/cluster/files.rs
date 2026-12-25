// cluster/files.rs — every server of a cluster has the disks: goldens, games disks, hybrid images, ISO files and driver
// packages. The database rows about them come with the shared data (data.rs); here come the files.
// - A secondary asks the primary every few seconds for the list of what it has, and says in the same request what it
//   has itself. What is missing it fetches one thing at a time, block by block (copy.rs, disk.rs), and serves it under
//   the names the primary uses.
// - The primary keeps the versions of a disk the others still need (`keep_from`).
// - Everybody gets everybody's holdings: for the Servers page, and to know which server a PC can boot from.
// - What a server had before it joined is not the cluster's: never deleted, only set aside. copies.json has what is.
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;

use super::LIVE;
use super::copy::{self, Mine, Part};
use super::data::{self, blocking};
use super::disk::{self, Disk, Holder, Need};
use super::link::{Answer, Ask, Identity};
use crate::SharedState;

/// How often a secondary asks for the list. A new version is on its way after half of that on average.
const ASK: Duration = Duration::from_secs(3);
/// Something that could not be copied is tried again after this long.
const AGAIN: Duration = Duration::from_secs(20);
/// So often in a row the primary may fail to answer before a file is begun again.
const TRIES: u32 = 10;
/// Bytes a second over the PCs' network when its speed is not known: a third of a gigabit.
const LAN: u64 = 40 << 20;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    // In the order they are copied: the small ones first, then what most PCs need.
    Driver,
    Golden,
    Image,
    Games,
    Iso,
    /// A PC's base layer (bases.rs): never in a list, only in a question for a piece of one. Any server answers it.
    Base,
}

/// One file of an item, as the primary has it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Info {
    pub path: String,
    pub len: u64,
    /// Its modification time, in ns: a part of what identifies an image (hash::stamp).
    pub time: u64,
    /// Bytes it takes on the disk.
    pub used: u64,
}

impl Info {
    pub fn stamp(&self) -> String {
        format!("{} {}", self.len, self.time)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    pub kind: Kind,
    pub name: String,
    /// Another one with every change: of a disk, its newest version's.
    pub id: String,
    pub files: Vec<Info>,
    pub disk: Option<Disk>,
}

/// What a server has of an item, or why it does not.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Have {
    pub kind: Kind,
    pub name: String,
    /// "" = nothing yet.
    pub id: String,
    /// Of a disk: the oldest and the newest version it can serve.
    #[serde(default)]
    pub from: u64,
    #[serde(default)]
    pub ver: u64,
    /// Of an ISO file or a driver package: when it was made.
    #[serde(default)]
    pub time: u64,
    /// Being copied: how far, in percent.
    #[serde(default)]
    pub pct: Option<u8>,
    #[serde(default)]
    pub why: Option<String>,
}

/// Which file a question is about. `stamp`: of the file the list named, so that a copy is never made of two files.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct What {
    pub kind: Kind,
    pub name: String,
    pub path: String,
    pub stamp: String,
    /// From whoever has it, not only from the primary.
    #[serde(default)]
    pub any: bool,
}

type Key = (Kind, String);
type Haves = HashMap<String, Vec<Have>>;

/// On a secondary: what the primary has. None = not heard yet since the start.
static LIST: Mutex<Option<Vec<Item>>> = Mutex::new(None);
/// What each server has, this one included.
static HAVE: Mutex<Option<Haves>> = Mutex::new(None);
/// On the primary: each other server's disks (cluster/holds.json).
static HOLDS: Mutex<Option<HashMap<String, HashMap<String, Held>>>> = Mutex::new(None);
/// Not served for a moment: their files are being exchanged.
static AWAY: Mutex<Option<HashSet<Key>>> = Mutex::new(None);
/// What is being copied: (it, bytes looked at, bytes in all).
static NOW: Mutex<Option<(Key, u64, u64)>> = Mutex::new(None);
/// What could not be copied, when, and why.
static WRONG: Mutex<Option<HashMap<Key, (Instant, String)>>> = Mutex::new(None);
/// There may be something to copy.
static WAKE: Notify = Notify::const_new();
/// Something was copied: tell the others.
static TELL: Notify = Notify::const_new();
/// copies.json is read, changed and written as one step.
static COPIES: Mutex<()> = Mutex::new(());

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
struct Held {
    ver: u64,
    id: String,
    ok_at: u64,
}

/// Another cluster, or none.
pub(super) fn reset() {
    *LIST.lock() = None;
    *HAVE.lock() = None;
    *HOLDS.lock() = None;
    *AWAY.lock() = None;
    *NOW.lock() = None;
    *WRONG.lock() = None;
}

/// The files here that belong to a cluster this server is leaving.
pub(super) fn forget() {
    reset();
    let _one = COPIES.lock();
    for f in ["copies.json", "holds.json", LACKING] {
        let _ = std::fs::remove_file(super::dir().join(f));
    }
}

/// Another server is the primary now, or this one: the old one's list, and who has what, are not right any more.
pub(super) fn another_primary() {
    *LIST.lock() = None;
    *HOLDS.lock() = None;
    *NOW.lock() = None;
    *WRONG.lock() = None;
    let _ = std::fs::remove_file(super::dir().join("holds.json"));
}

fn key(kind: Kind, name: &str) -> Key {
    (kind, name.to_string())
}

fn text(k: &Key) -> String {
    format!("{}/{}", serde_json::json!(k.0).as_str().unwrap_or(""), k.1)
}

fn read_json<T: serde::de::DeserializeOwned + Default>(file: &str) -> T {
    std::fs::read(super::dir().join(file))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn write_json(file: &str, v: &impl Serialize) -> Result<(), String> {
    let p = super::dir().join(file);
    crate::tls::private_dir(&super::dir()).map_err(|e| e.to_string())?;
    let json = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    crate::versions::write_durable(&p, &json).map_err(|e| format!("{}: {e}", p.display()))
}

pub(super) type Copies = BTreeMap<String, String>;

/// What this server had not whole when it became the primary: in which state it lies here ("" = nothing does). For the
/// database it is there, so it must not pass for the cluster's. Another state of it is a new one, made here.
const LACKING: &str = "lacking.json";
/// In `as_it_is`: an image being made now.
const BUSY: &str = "busy";

fn copies() -> Copies {
    read_json("copies.json")
}

/// The state `id` of `k` (None = no state) is one the cluster knows.
fn note(k: &Key, id: Option<&str>) -> Result<(), String> {
    let _one = COPIES.lock();
    // A step that was running while this server left its cluster: the file is gone, and stays so.
    if LIVE.lock().is_none() && !cfg!(test) {
        return Ok(());
    }
    let mut c = copies();
    let k = text(k);
    if c.get(&k).map(String::as_str) == id {
        return Ok(());
    }
    match id {
        Some(id) => c.insert(k, id.to_string()),
        None => c.remove(&k),
    };
    write_json("copies.json", &c)
}

// ---------- what is here ----------

/// The folder of a disk and its file's name.
fn disk_at(st: &SharedState, kind: Kind, name: &str) -> Result<(PathBuf, &'static str), String> {
    match kind {
        Kind::Golden => Ok((
            crate::diskless::dir_of(st, "golden")?.join(name),
            "golden.img",
        )),
        Kind::Games => Ok((crate::games::folder(name), "games.img")),
        _ => Err("not a disk".into()),
    }
}

/// Where file `path` of an item lies. `path` may come from another server: it never leads out of the item's folders.
fn place(st: &SharedState, kind: Kind, name: &str, path: &str) -> Result<PathBuf, String> {
    let plain = |p: &str| {
        !p.is_empty()
            && Path::new(p)
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
    };
    if kind == Kind::Base {
        return super::bases::place(st, name, path);
    }
    if !plain(name) || name.contains('/') || !plain(path) {
        return Err("not a file of this server's disks".into());
    }
    match kind {
        Kind::Golden | Kind::Games => Ok(disk_at(st, kind, name)?.0.join(path)),
        Kind::Image => {
            let (part, rest) = path.split_once('/').ok_or("no such file")?;
            Ok(image_part(name, part)?.join(rest))
        }
        Kind::Iso => Ok(crate::diskless::dir_of(st, "iso")?.join(name)),
        Kind::Driver => Ok(crate::drivers::tar_path(name)),
        Kind::Base => unreachable!("above"),
    }
}

/// The ids of the versions of disk `name` that this server has.
pub(super) fn version_ids(st: &SharedState, kind: Kind, name: &str) -> BTreeMap<u64, String> {
    let d = disk_at(st, kind, name).ok();
    let d = d.and_then(|(dir, img)| disk::read(&dir, img, false));
    d.map_or_else(BTreeMap::new, |d| {
        let base = d.base;
        d.ids.into_iter().filter(|(v, _)| *v >= base).collect()
    })
}

/// What each server has, this one included.
pub(super) fn haves() -> HashMap<String, Vec<Have>> {
    HAVE.lock().clone().unwrap_or_default()
}

/// The folder of a part of an image's files: the disk, what a Linux client boots, what a Windows client's stage fetches.
fn image_part(name: &str, part: &str) -> Result<PathBuf, String> {
    match part {
        "image" => Ok(crate::images_dir().join(name)),
        "boot" => Ok(crate::tftp_dir().join("broom").join(name)),
        "win" => Ok(crate::tftp_dir().join("broom-win").join(name)),
        _ => Err("no such part".into()),
    }
}

pub(super) fn info(at: &Path, path: String) -> Option<Info> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::metadata(at).ok().filter(|m| m.is_file())?;
    let t = m.modified().ok()?;
    let t = t.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(Info {
        path,
        len: m.len(),
        time: t.as_nanos() as u64,
        used: m.blocks() * 512,
    })
}

/// An image's files. Not golden.vhdx, which is made while it is read, nor anything half-made.
fn image_files(name: &str) -> Vec<Info> {
    let mut out: Vec<Info> = Vec::new();
    let img = crate::images_dir().join(name);
    out.extend(info(&img.join("image.img"), "image/image.img".into()));
    for (dir, as_) in [
        (img.join("orig"), "image/orig"),
        (image_part(name, "boot").unwrap_or_default(), "boot"),
        (image_part(name, "win").unwrap_or_default(), "win"),
    ] {
        for p in crate::golden::walk(&dir) {
            let rel = p.strip_prefix(&dir).unwrap_or(&p).to_string_lossy();
            if !rel.starts_with("golden.vhdx") && !rel.ends_with(".tmp") {
                out.extend(info(&p, format!("{as_}/{rel}")));
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

/// An image as published: the same on two servers when its files and what the database says of it are the same.
fn image_id(st: &SharedState, i: &crate::db::Image, files: &[Info]) -> String {
    let mut h = blake3::Hasher::new();
    let mut add = |s: &str| {
        h.update(&(s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    };
    add(&crate::publish::iqn_of(st, &i.name));
    add(i.hash.as_deref().unwrap_or(""));
    add(&i.cache_mode);
    for f in files {
        add(&f.path);
        add(&f.stamp());
    }
    h.finalize().to_hex()[..32].to_string()
}

fn image(st: &SharedState, i: &crate::db::Image) -> Option<Item> {
    match st.job_running(&i.name) {
        true => None,
        false => image_now(st, i),
    }
}

/// `image`, also while a job works on it.
fn image_now(st: &SharedState, i: &crate::db::Image) -> Option<Item> {
    i.boot_script.as_ref()?;
    let files = image_files(&i.name);
    files.iter().find(|f| f.path == "image/image.img")?;
    Some(Item {
        kind: Kind::Image,
        name: i.name.clone(),
        id: image_id(st, i, &files),
        files,
        disk: None,
    })
}

fn one_file(st: &SharedState, kind: Kind, name: &str) -> Option<Item> {
    let f = info(&place(st, kind, name, "file").ok()?, "file".into())?;
    Some(Item {
        kind,
        name: name.into(),
        id: f.stamp(),
        files: vec![f],
        disk: None,
    })
}

fn layered(st: &SharedState, kind: Kind, name: &str, name_new: bool) -> Option<Item> {
    let (dir, img) = disk_at(st, kind, name).ok()?;
    let d = disk::read(&dir, img, name_new)?;
    let mut files = vec![info(&dir.join(img), img.into())?];
    for v in d.base + 1..=d.top {
        for f in ["ovl", "blocks"] {
            let p = format!("layer-{v}/{f}");
            files.push(info(&dir.join(&p), p)?);
        }
    }
    Some(Item {
        kind,
        name: name.into(),
        id: d.id(d.top).into(),
        files,
        disk: Some(d),
    })
}

/// The names the database has, by kind. A list that cannot be read is an error, not an empty one: what is in no list
/// is deleted.
fn names(st: &SharedState) -> Result<Vec<Key>, String> {
    fn list<T: serde::de::DeserializeOwned>(st: &SharedState, key: &str) -> Result<Vec<T>, String> {
        serde_json::from_str(&st.db.get_config(key, "[]")).map_err(|e| format!("{key}: {e}"))
    }
    let mut out: Vec<Key> = Vec::new();
    out.extend(st.db.drivers()?.into_iter().map(|d| (Kind::Driver, d.name)));
    let g: Vec<crate::diskless::Golden> = list(st, "diskless_goldens")?;
    out.extend(g.into_iter().map(|g| (Kind::Golden, g.name)));
    out.extend(st.db.images()?.into_iter().map(|i| (Kind::Image, i.name)));
    let g: Vec<crate::games::Disk> = list(st, "games_disks")?;
    out.extend(g.into_iter().map(|d| (Kind::Games, d.name)));
    let l: Vec<crate::diskless::Iso> = list(st, "isos")?;
    out.extend(l.into_iter().map(|i| (Kind::Iso, i.name)));
    Ok(out)
}

/// `k` as this server has it.
fn here(st: &SharedState, k: &Key, name_new: bool) -> Option<Item> {
    match k.0 {
        Kind::Golden | Kind::Games => layered(st, k.0, &k.1, name_new),
        Kind::Iso | Kind::Driver => one_file(st, k.0, &k.1),
        Kind::Image => image(st, &st.db.image_by_name(&k.1).ok()??),
        Kind::Base => None,
    }
}

/// Everything this server has whole. `lead`: it is the primary, so what it has counts: all but what it lacks.
fn items(st: &SharedState, lead: bool) -> Result<Vec<Item>, String> {
    let known: Copies = read_json(if lead { LACKING } else { "copies.json" });
    let keys = names(st)?.into_iter();
    let mut l: Vec<Item> = keys
        .filter_map(|k| {
            let i = here(st, &k, lead)?;
            let id = known.get(&text(&k));
            let whole = match (&i.disk, lead) {
                // Served whatever version it has reached.
                (Some(_), false) => true,
                // There was none at all: what is here now is being copied.
                (Some(_), true) => id.is_none(),
                // A file is the whole one or not.
                (None, true) => !id.is_some_and(|was| still(was, &i)),
                (None, false) => id == Some(&i.id),
            };
            whole.then_some(i)
        })
        .collect();
    l.sort_by(|a, b| (a.kind, &a.name).cmp(&(b.kind, &b.name)));
    Ok(l)
}

/// Everything a primary has.
pub(super) fn all(st: &SharedState) -> Result<Vec<Item>, String> {
    items(st, true)
}

/// This server becomes the primary: remember what is not whole here.
pub(super) fn note_lacking(st: &SharedState) -> Result<(), String> {
    let known = copies();
    let mut out = Copies::new();
    for k in names(st)? {
        let i = match k.0 {
            Kind::Image => match st.db.image_by_name(&k.1)? {
                Some(i) if i.boot_script.is_some() => image_now(st, &i),
                _ => continue, // never published
            },
            _ => here(st, &k, false),
        };
        let t = text(&k);
        let whole = |i: &Item| i.disk.is_some() || known.get(&t) == Some(&i.id);
        if !i.as_ref().is_some_and(whole) {
            out.insert(t, i.map_or(String::new(), |i| mark(&i)));
        }
    }
    write_json(LACKING, &out)
}

/// How something that is not whole is known again in LACKING. An image by its files alone: a setting of it that changes
/// does not make it whole.
fn mark(i: &Item) -> String {
    if i.kind != Kind::Image {
        return i.id.clone();
    }
    let mut h = blake3::Hasher::new();
    for f in &i.files {
        h.update(format!("{} {}\n", f.path, f.stamp()).as_bytes());
    }
    h.finalize().to_hex()[..32].to_string()
}

/// `i` is as it was when it was not whole (`was`), or a power cut ended the exchange of its files.
fn still(was: &str, i: &Item) -> bool {
    mark(i) == was || (i.kind == Kind::Image && moving(&i.name).exists())
}

/// There while the files of image `name` are being exchanged.
fn moving(name: &str) -> PathBuf {
    crate::images_dir().join(name).join("moving")
}

/// Image `name` is being published on this server: whatever was being exchanged, its files are its own now.
pub(crate) fn published(name: &str) {
    let _ = std::fs::remove_file(moving(name));
}

/// What this primary has not whole: once it is here, or deleted, it is forgotten.
fn lacking(st: &SharedState) -> Result<Vec<Key>, String> {
    let l: Copies = read_json(LACKING);
    if l.is_empty() {
        return Ok(Vec::new());
    }
    let mut keep = Copies::new();
    let mut out = Vec::new();
    for k in names(st)? {
        let t = text(&k);
        let Some(was) = l.get(&t) else { continue };
        let row = match k.0 {
            Kind::Image => st.db.image_by_name(&k.1)?,
            _ => None,
        };
        // Published again here, or its files were exchanged.
        let new = row.is_some_and(|i| image_now(st, &i).is_some_and(|i| !still(was, &i)));
        if !new {
            keep.insert(t, was.clone());
            out.push(k);
        }
    }
    if keep != l {
        write_json(LACKING, &keep)?;
    }
    Ok(out)
}

fn not_lacking(k: &Key) -> Result<(), String> {
    let mut l: Copies = read_json(LACKING);
    match l.remove(&text(k)) {
        Some(_) => write_json(LACKING, &l),
        None => Ok(()),
    }
}

/// The names of what this primary still has not whole.
pub(super) fn lacking_here(st: &SharedState) -> Result<Vec<String>, String> {
    let l = as_it_is(st)?.into_iter().filter(|i| i.id.is_empty());
    Ok(l.map(|i| i.name).collect())
}

/// Image `i` as it lies here can be served by a primary.
pub(crate) fn usable(st: &SharedState, i: &crate::db::Image) -> bool {
    let l: Copies = read_json(LACKING);
    let Some(was) = l.get(&text(&key(Kind::Image, &i.name))) else {
        return true;
    };
    image_now(st, i).is_some_and(|i| !still(was, &i))
}

/// What a server that was or is the primary has, for another one of that kind: without the files. What it should have
/// and has not whole is there with no id.
pub(super) fn as_it_is(st: &SharedState) -> Result<Vec<Item>, String> {
    let lacking: Copies = read_json(LACKING);
    let mut out = Vec::new();
    for k in names(st)? {
        let was = lacking.get(&text(&k));
        let i = if k.0 == Kind::Image {
            let job = st.jobs.lock().get(&k.1).cloned().unwrap_or_default();
            let busy = job.starts_with('⏳') && !job.starts_with(crate::publish::RESTORING);
            let row = st.db.image_by_name(&k.1)?;
            match row {
                _ if busy => Some((BUSY.to_string(), None)),
                Some(i) if i.boot_script.is_some() => image_now(st, &i)
                    .filter(|i| !was.is_some_and(|was| still(was, i)))
                    .map(|i| (i.id, None)),
                _ => continue,
            }
        } else {
            here(st, &k, true).map(|i| (i.id, i.disk))
        };
        let whole = |(id, disk): &(String, Option<Disk>)| match (k.0, disk) {
            (Kind::Image, _) => true,
            (_, Some(_)) => was.is_none(),
            (_, None) => was != Some(id),
        };
        let (id, disk) = i.filter(whole).unwrap_or_default();
        out.push(Item {
            kind: k.0,
            name: k.1,
            id,
            files: Vec::new(),
            disk,
        });
    }
    Ok(out)
}

/// What this server has and the one that says `theirs` (its `as_it_is`) has not.
pub(super) fn ahead_of(st: &SharedState, theirs: &[Item]) -> Result<Vec<Item>, String> {
    Ok(ahead(&as_it_is(st)?, theirs, &copies()))
}

/// Of `mine`: what the other server should have and has not, or has in a different state that is no later one.
/// `known`: the states the cluster knows (copies.json). Of one of those, another one at the other server is a later
/// one, and none there means that it was deleted.
fn ahead(mine: &[Item], theirs: &[Item], known: &Copies) -> Vec<Item> {
    let ahead = |m: &&Item| {
        if m.id.is_empty() {
            return false;
        }
        let new = known.get(&text(&key(m.kind, &m.name))) != Some(&m.id);
        let Some(t) = find(theirs, m.kind, &m.name) else {
            return new;
        };
        if t.id.is_empty() {
            return true;
        }
        match (&m.disk, &t.disk) {
            (Some(m), Some(t)) => {
                let same = m.id(m.top) == t.id(m.top);
                // Merged there long ago, under an id nobody remembers.
                let forgotten = m.top < t.base && t.id(m.top).is_empty();
                m.top > t.top || !(same || forgotten)
            }
            _ => m.id == BUSY || (new && m.id != t.id),
        }
    };
    mine.iter().filter(ahead).cloned().collect()
}

/// Take out of `ahead` what the other server (`theirs`) should have like this and has not whole: it is the cluster's,
/// stays so here, and is copied there from here. Their names.
pub(super) fn only_whole_here(ahead: &mut Vec<Item>, theirs: &[Item]) -> Vec<String> {
    let lacks = |i: &Item| find(theirs, i.kind, &i.name).is_some_and(|t| t.id.is_empty());
    let whole = |i: &mut Item| i.id != BUSY && lacks(i);
    ahead.extract_if(.., whole).map(|i| i.name).collect()
}

/// This server is about to copy another one's disks over its own. They all are the cluster's, but for `ahead`: nobody
/// else has those, so they are set aside like files from before it joined.
pub(super) fn known_but(st: &SharedState, ahead: &[Item]) -> Result<(), String> {
    for i in as_it_is(st)?.iter().filter(|i| !i.id.is_empty()) {
        let k = key(i.kind, &i.name);
        let known = find(ahead, i.kind, &i.name).is_none();
        note(&k, known.then_some(i.id.as_str()))?;
    }
    Ok(())
}

/// The names of what server `id` does not have as this one does.
pub(super) fn lacks(st: &SharedState, id: &str) -> Result<Vec<String>, String> {
    let has = haves().remove(id).unwrap_or_default();
    let there = |i: &Item| {
        let same = |h: &Have| (h.kind, &h.name, &h.id) == (i.kind, &i.name, &i.id);
        has.iter().any(same)
    };
    let l = all(st)?.into_iter().filter(|i| !there(i));
    Ok(l.map(|i| i.name).collect())
}

fn have_of(i: &Item) -> Have {
    let d = i.disk.as_ref();
    Have {
        kind: i.kind,
        name: i.name.clone(),
        id: i.id.clone(),
        from: d.map_or(0, |d| d.base),
        ver: d.map_or(0, |d| d.top),
        time: match i.kind {
            Kind::Iso | Kind::Driver => i.files.iter().map(|f| f.time).max().unwrap_or(0),
            _ => 0,
        },
        pct: None,
        why: None,
    }
}

/// Image `name` lies here as the database describes it.
pub(crate) fn image_whole(st: &SharedState, name: &str) -> bool {
    here(st, &key(Kind::Image, name), false)
        .is_some_and(|i| copies().get(&text(&key(Kind::Image, name))) == Some(&i.id))
}

// ---------- for the disks' own code ----------

/// The files of disk `name` are being exchanged: not served now.
pub(crate) fn away(kind: Kind, name: &str) -> bool {
    AWAY.lock()
        .as_ref()
        .is_some_and(|a| a.contains(&key(kind, name)))
}

/// The oldest version of disk `name` that has to stay on this server: `pins` (a group held on it), what other servers
/// still need, and what lies in aside/. `retain`: versions are kept until the drive is short of room.
pub(crate) fn keep_from(
    st: &SharedState,
    kind: Kind,
    name: &str,
    pins: Option<u64>,
    retain: bool,
) -> Option<u64> {
    let Ok((dir, img)) = disk_at(st, kind, name) else {
        return pins;
    };
    let role = LIVE.lock().as_ref().map(|l| l.cluster.role());
    let others = role.and_then(|r| {
        let d = disk::read(&dir, img, false)?;
        match r {
            // Another server that cannot take the versions must not fill this one's drive with them.
            super::Role::Primary if is_low(&key(kind, name)) => None,
            super::Role::Primary => disk::hold(&d, &holders(&key(kind, name)), crate::now_secs()),
            // The same versions as the primary: a group can be held on any of them.
            super::Role::Secondary if retain => None,
            super::Role::Secondary => {
                let l = LIST.lock();
                let r = l.as_ref().and_then(|l| find(l, kind, name));
                let base = r.and_then(|i| i.disk.as_ref()).map_or(0, |d| d.base);
                (base < d.top).then_some(base)
            }
        }
    });
    [pins, others, disk::aside_on(&dir)]
        .into_iter()
        .flatten()
        .min()
}

fn find<'a>(l: &'a [Item], kind: Kind, name: &str) -> Option<&'a Item> {
    l.iter().find(|i| i.kind == kind && i.name == name)
}

/// Disks of this primary whose drive has less room than the administrator wants free.
static LOW: Mutex<Option<HashSet<Key>>> = Mutex::new(None);

fn is_low(k: &Key) -> bool {
    LOW.lock().as_ref().is_some_and(|l| l.contains(k))
}

/// Look at the drives. true = the daemon has to be told.
fn note_low(st: &SharedState, list: &[Item]) -> bool {
    let pct = crate::pins::min_free_pct(st);
    let low: HashSet<Key> = (list.iter().filter(|i| i.disk.is_some()))
        .filter(|i| {
            let d = disk_at(st, i.kind, &i.name);
            d.is_ok_and(|(dir, _)| crate::iscsid::games::short(&dir, pct))
        })
        .map(|i| key(i.kind, &i.name))
        .collect();
    let mut l = LOW.lock();
    let was = l.replace(low.clone()).unwrap_or_default();
    was != low
}

/// Push the disks' settings to the daemon: versions to keep, new versions, disks that are away.
fn sync(st: &SharedState) {
    // It does the goldens too, but not when a games disk is in the way. Both log their own errors.
    if crate::games::sync(st).is_err() {
        let _ = crate::diskless::sync(st);
    }
}

// ---------- on the primary ----------

/// Every other server, for disk `k`.
fn holders(k: &Key) -> Vec<Holder> {
    let ids: Vec<String> = LIVE.lock().as_ref().map_or_else(Vec::new, |l| {
        l.cluster.others().map(|m| m.id.clone()).collect()
    });
    let now = crate::now_secs();
    let mut g = HOLDS.lock();
    let all = g.get_or_insert_with(|| read_json("holds.json"));
    let k = text(k);
    let mut new = false;
    let out = ids
        .iter()
        .map(|id| {
            let its = all.entry(id.clone()).or_default();
            // Not heard of it yet: its time begins now.
            let h = its.entry(k.clone()).or_insert_with(|| {
                new = true;
                Held {
                    ver: 0,
                    id: String::new(),
                    ok_at: now,
                }
            });
            Holder {
                ver: (!h.id.is_empty()).then(|| (h.ver, h.id.clone())),
                ok_at: h.ok_at,
            }
        })
        .collect();
    if new && let Err(e) = write_json("holds.json", all) {
        tracing::error!("cluster: {e}");
    }
    out
}

/// Server `id` has `have`; this one has `mine`. → another version may have to stay, or may go.
fn note_holds(id: &str, have: &[Have], mine: &[Item], members: &HashSet<String>) -> bool {
    let now = crate::now_secs();
    let mut g = HOLDS.lock();
    let all = g.get_or_insert_with(|| read_json("holds.json"));
    // Servers that left do not count any more, nor do disks that are gone.
    all.retain(|id, _| members.contains(id));
    let its = all.entry(id.to_string()).or_default();
    let before = its.clone();
    its.clear();
    let (mut moved, mut save) = (false, false);
    for i in mine.iter().filter(|i| i.disk.is_some()) {
        let k = text(&key(i.kind, &i.name));
        let h = have.iter().find(|h| h.kind == i.kind && h.name == i.name);
        let was = before.get(&k);
        let ok = h.is_some_and(|h| h.id == i.id);
        let new = Held {
            ver: h.map_or(0, |h| h.ver),
            id: h.map_or(String::new(), |h| h.id.clone()),
            ok_at: if ok {
                now
            } else {
                was.map_or(now, |w| w.ok_at)
            },
        };
        let same = was.is_some_and(|w| (w.ver, &w.id) == (new.ver, &new.id));
        moved |= !same;
        // Once an hour is enough for the time alone.
        save |= !same || was.is_some_and(|w| now.abs_diff(w.ok_at) > 3600 && ok);
        its.insert(k, new);
    }
    save |= before.len() != its.len();
    if save && let Err(e) = write_json("holds.json", all) {
        tracing::error!("cluster: {e}");
    }
    moved
}

/// Server `id` asks what there is, and says what it has.
pub(super) fn things(st: &SharedState, id: &str, have: Vec<Have>) -> Answer {
    let list = match items(st, true) {
        Ok(l) => l,
        Err(why) => return Answer::No { why },
    };
    // Known to be in the cluster: this server may be told to replace or delete them one day.
    for i in &list {
        let there = |h: &Have| (h.kind, &h.name, &h.id) == (i.kind, &i.name, &i.id);
        if have.iter().any(there)
            && let Err(e) = note(&key(i.kind, &i.name), Some(&i.id))
        {
            tracing::error!("cluster: {e}");
        }
    }
    let own = own_haves(st, &list);
    // Before the lists are locked: LIVE is never waited for with one of them in hand (nor the other way round).
    let (me, members) = {
        let g = LIVE.lock();
        let c = g.as_ref().map(|l| &l.cluster);
        let all = c.map(|c| c.members.iter().map(|m| m.id.clone()).collect());
        (c.map(|c| c.me.clone()), all.unwrap_or_default())
    };
    if note_holds(id, &have, &list, &members) {
        sync(st);
    }
    let all = {
        let mut g = HAVE.lock();
        let all = g.get_or_insert_default();
        all.insert(id.to_string(), have);
        if let Some(me) = me {
            all.insert(me, own);
        }
        all.retain(|id, _| members.contains(id));
        all.clone()
    };
    Answer::Things { list, have: all }
}

/// What the primary has (`list`), and what it is copying from the others.
fn own_haves(st: &SharedState, list: &[Item]) -> Vec<Have> {
    let mut out: Vec<Have> = list.iter().map(have_of).collect();
    let l = lacking(st).unwrap_or_default();
    out.extend(l.iter().map(progress));
    out
}

/// `k`, which this server has not whole: how far the copy is, and what went wrong.
fn progress(k: &Key) -> Have {
    let now = NOW.lock().clone().filter(|n| n.0 == *k);
    let wrong = WRONG.lock();
    Have {
        kind: k.0,
        name: k.1.clone(),
        id: String::new(),
        from: 0,
        ver: 0,
        time: 0,
        pct: now.map(|(_, done, all)| (done * 100 / all.max(1)).min(99) as u8),
        why: wrong.as_ref().and_then(|w| w.get(k)).map(|w| w.1.clone()),
    }
}

/// `kind`, `name` as this server has it, for a primary that lacks it.
pub(super) fn thing(st: &SharedState, kind: Kind, name: String) -> Answer {
    let l = items(st, !super::secondary());
    match l {
        Ok(l) => Answer::Things {
            list: find(&l, kind, &name).cloned().into_iter().collect(),
            have: HashMap::new(),
        },
        Err(why) => Answer::No { why },
    }
}

/// The primary's own part of the list, also while nobody asks: which PC boots where depends on it.
pub(super) fn note_own(st: &SharedState, me: &str) {
    if super::secondary() {
        return;
    }
    if let Ok(l) = items(st, true) {
        let have = own_haves(st, &l);
        {
            let mut g = HAVE.lock();
            g.get_or_insert_default().insert(me.to_string(), have);
        }
        if note_low(st, &l) {
            sync(st);
        }
    }
}

/// A piece of a file of this server, for another one.
pub(super) fn piece(st: &SharedState, w: &What, m: &Mine) -> Answer {
    let r = (|| -> Result<Part, String> {
        let p = place(st, w.kind, &w.name, &w.path)?;
        let f = File::open(&p).map_err(|_| "gone")?;
        // The file that is open, not the one of that name now.
        let i = info(
            Path::new(&format!("/proc/self/fd/{}", fd(&f))),
            String::new(),
        );
        let i = i.ok_or("gone")?;
        // A disk's file changes when a merge writes into it, in blocks that are in a layer too: its size is enough.
        let layered = matches!(w.kind, Kind::Golden | Kind::Games);
        if i.stamp() != w.stamp && !(layered && i.len.to_string() == w.stamp) {
            return Err("changed".into());
        }
        crate::dedup::run_idle(|| copy::part(&f, i.len, m))
    })();
    match r {
        Ok(p) => Answer::Part(p),
        Err(why) => Answer::No { why },
    }
}

fn fd(f: &File) -> i32 {
    std::os::fd::AsRawFd::as_raw_fd(f)
}

// ---------- on a secondary ----------

/// What this server has of the primary's things, with what is being copied and what went wrong.
fn mine(st: &SharedState) -> Vec<Have> {
    let mut out: Vec<Have> = match items(st, false) {
        Ok(l) => l.iter().map(have_of).collect(),
        Err(e) => {
            tracing::error!("cluster: {e}");
            return Vec::new();
        }
    };
    // A version is "here" once PCs can start from it, not a moment before.
    let own = crate::iscsi::diskless_status().unwrap_or_default();
    let behind = |h: &Have| {
        let games = h.kind == Kind::Games;
        let mut same = own.iter().filter(|i| i.games == games);
        (games || h.kind == Kind::Golden)
            && !same.any(|i| i.disk.name == h.name && i.disk.ver >= h.ver)
    };
    if out.iter().any(behind) {
        sync(st);
    }
    let list = LIST.lock().clone().unwrap_or_default();
    let now = NOW.lock().clone();
    let wrong = WRONG.lock().clone().unwrap_or_default();
    for i in list {
        let k = key(i.kind, &i.name);
        let n = out.iter().position(|h| h.kind == k.0 && h.name == k.1);
        let n = n.unwrap_or_else(|| {
            out.push(progress(&k));
            out.len() - 1
        });
        let h = &mut out[n];
        if h.id == i.id {
            continue;
        }
        h.pct = now
            .as_ref()
            .filter(|n| n.0 == k)
            .map(|(_, done, all)| (done * 100 / (*all).max(1)).min(99) as u8);
        h.why = wrong.get(&k).map(|(_, e)| e.clone());
    }
    out
}

/// Ask the primary what there is, for ever.
pub(super) async fn watch(st: SharedState, me: Arc<Identity>) {
    loop {
        let r: Result<(), String> = async {
            let have = blocking(&st, |st| Ok(mine(st))).await?;
            let (list, all) = match data::ask(&me, || Ask::Things { have }).await?.0 {
                Answer::Things { list, have } => (list, have),
                Answer::No { why } => return Err(why),
                a => return Err(format!("{a:?}")),
            };
            *HAVE.lock() = Some(all);
            let list = Some(list);
            let changed = std::mem::replace(&mut *LIST.lock(), list.clone()) != list;
            if changed {
                WAKE.notify_one();
                blocking(&st, |st| {
                    sync(st);
                    Ok(())
                })
                .await?;
            }
            Ok(())
        }
        .await;
        if let Err(e) = r {
            tracing::debug!("cluster: files: {e}");
        }
        let _ = tokio::time::timeout(ASK, TELL.notified()).await;
    }
}

pub(super) enum Stop {
    /// The list is not right any more: look again.
    Changed,
    /// Said on the page, tried again later.
    Wrong(String),
}

impl From<String> for Stop {
    fn from(e: String) -> Stop {
        Stop::Wrong(e)
    }
}

/// Copy what is missing here, for ever.
pub(super) async fn fetch(st: SharedState, me: Arc<Identity>) {
    // An exchange of files that a power cut ended.
    let _ = blocking(&st, |st| {
        finish_all(st);
        Ok(())
    })
    .await;
    loop {
        let list = LIST.lock().clone();
        let mut busy = false;
        if let Some(list) = list {
            let l = list.clone();
            if let Err(e) = blocking(&st, move |st| clean(st, &l)).await {
                tracing::error!("cluster: {e}");
            }
            for i in list {
                let k = key(i.kind, &i.name);
                let wait = |w: &HashMap<Key, (Instant, String)>| {
                    w.get(&k).is_some_and(|(t, _)| t.elapsed() < AGAIN)
                };
                if WRONG.lock().as_ref().is_some_and(wait) {
                    continue;
                }
                let r = get(&st, &me, &i, None).await;
                *NOW.lock() = None;
                match r {
                    Ok(false) => {
                        if let Some(w) = WRONG.lock().as_mut() {
                            w.remove(&k);
                        }
                    }
                    Ok(true) => {
                        if let Some(w) = WRONG.lock().as_mut() {
                            w.remove(&k);
                        }
                        busy = true;
                        TELL.notify_one();
                        break; // the list may have changed meanwhile
                    }
                    // The others of the list have their turn before it is tried again.
                    Err(Stop::Changed) => {
                        busy = true;
                        TELL.notify_one();
                        tokio::time::sleep(Duration::from_secs(1)).await;
                    }
                    Err(Stop::Wrong(e)) => {
                        let old = WRONG
                            .lock()
                            .get_or_insert_default()
                            .insert(k.clone(), (Instant::now(), e.clone()));
                        if old.is_none_or(|(_, o)| o != e) {
                            tracing::warn!("cluster: {} not copied: {e}", text(&k));
                        }
                        TELL.notify_one();
                    }
                }
            }
        }
        if !busy {
            let _ = tokio::time::timeout(Duration::from_secs(5), WAKE.notified()).await;
        }
    }
}

/// On a primary: fetch what it has not whole from a server that has it, for ever.
pub(super) async fn get_lacking(st: SharedState, me: Arc<Identity>) {
    let _ = blocking(&st, |st| {
        finish_all(st);
        Ok(())
    })
    .await;
    loop {
        let l = match super::secondary() {
            true => Vec::new(),
            false => blocking(&st, lacking).await.unwrap_or_default(),
        };
        for k in l {
            let wait = |w: &HashMap<Key, (Instant, String)>| {
                w.get(&k).is_some_and(|(t, _)| t.elapsed() < AGAIN)
            };
            if WRONG.lock().as_ref().is_some_and(wait) {
                continue;
            }
            let r = get_whole(&st, &me, &k).await;
            *NOW.lock() = None;
            match r {
                Ok(()) => {
                    if let Some(w) = WRONG.lock().as_mut() {
                        w.remove(&k);
                    }
                    tracing::info!("cluster: {} is whole now", text(&k));
                }
                Err(Stop::Changed) => {}
                Err(Stop::Wrong(e)) => {
                    tracing::warn!("cluster: {} not copied: {e}", text(&k));
                    let mut w = WRONG.lock();
                    w.get_or_insert_default().insert(k, (Instant::now(), e));
                }
            }
        }
        tokio::time::sleep(ASK).await;
    }
}

#[derive(Debug, PartialEq)]
enum Source {
    Server(String),
    /// Nobody has a later version than this server.
    Done,
    /// Who has it, or the latest version of it, is not there now.
    Nobody,
}

/// Where this primary gets `k`, of which it has version `top`: `all` is what the other servers have, those that are
/// `away` as they were heard last. The latest version, or the file made last, counts: with an earlier one the server that has the latest would
/// set it aside.
fn source(k: &Key, top: Option<u64>, all: &Haves, away: impl Fn(&str) -> bool) -> Source {
    let has = |l: &Vec<Have>| {
        let whole = |h: &&Have| (h.kind, &h.name) == (k.0, &k.1) && !h.id.is_empty();
        l.iter().find(whole).map(|h| (h.ver, h.time))
    };
    let top = top.map(|v| (v, 0));
    let all = all.iter().filter_map(|(id, l)| Some((has(l)?, id)));
    let last = all.clone().map(|(v, _)| v).max();
    if top.is_some() && last.is_some() && last <= top {
        return Source::Done;
    }
    match all.filter(|(_, id)| !away(id)).max() {
        Some((v, id)) if top.is_none_or(|t| v > t) => Source::Server(id.clone()),
        _ => Source::Nobody,
    }
}

/// All of `k` from the others: a disk in steps, its file, then each version on it.
async fn get_whole(st: &SharedState, me: &Identity, k: &Key) -> Result<(), Stop> {
    let disk = matches!(k.0, Kind::Golden | Kind::Games);
    loop {
        let k2 = k.clone();
        let here = blocking(st, move |st| Ok(here(st, &k2, false).filter(|_| disk))).await?;
        let top = here.and_then(|i| i.disk).map(|d| d.top);
        let mut all = haves();
        {
            let g = LIVE.lock();
            let c = &g.as_ref().ok_or(Stop::Changed)?.cluster;
            all.retain(|id, _| c.others().any(|m| m.id == *id));
        }
        let from = match source(k, top, &all, super::away) {
            Source::Server(id) => id,
            Source::Done => break,
            Source::Nobody => return Err(Stop::Changed),
        };
        let i = one_of(me, &from, k).await?;
        if i.disk.as_ref().map(|d| d.top) < top {
            return Err(Stop::Changed); // it has gone back since it was heard
        }
        let more = get(st, me, &i, Some(&from)).await?;
        if !disk {
            break;
        }
        if !more {
            return Err(Stop::Changed); // the same
        }
    }
    let k = k.clone();
    blocking(st, move |st| {
        not_lacking(&k)?;
        sync(st);
        Ok(())
    })
    .await?;
    Ok(())
}

async fn one_of(me: &Identity, from: &str, k: &Key) -> Result<Item, Stop> {
    let ask = || Ask::Thing {
        kind: k.0,
        name: k.1.clone(),
    };
    match data::ask_member(me, from, ask).await {
        Ok((Answer::Things { mut list, .. }, _)) => list.pop().ok_or(Stop::Changed),
        _ => Err(Stop::Changed),
    }
}

/// Every disk whose exchange a power cut ended: completed.
fn finish_all(st: &SharedState) {
    for (kind, name) in names(st).unwrap_or_default() {
        if let Ok((dir, img)) = disk_at(st, kind, &name)
            && let Some(p) = disk::pending(&dir)
            && let Err(e) = put_whole(st, &key(kind, &name), &dir, img, p.same)
        {
            tracing::warn!("cluster: {name}: {e}"); // get_disk tries again
        }
    }
    sync(st);
}

/// The copy of disk `k` in `dir` is whole: it takes the disk's place. Refused while a PC uses the old one.
fn put_whole(st: &SharedState, k: &Key, dir: &Path, img: &str, same: bool) -> Result<(), String> {
    // A change of role does not end what the tasks of the role before are just doing.
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    if disk::pending(dir).is_none() {
        return Ok(());
    }
    not_served(st, k, || {
        // First: a PC's layers of the old disk must not be read on the new one, whenever the power goes.
        if !same {
            drop_layers(st, k.0, &k.1)?;
        }
        disk::finish(dir, img)?;
        let d = disk::read(dir, img, false).ok_or("no disk")?;
        note(k, Some(d.id(d.top)))?;
        tracing::info!("cluster: {}: the disk is here, version g{}", k.1, d.top);
        Ok(())
    })
}

/// Bring `i` one step closer to what the primary has, or, on a primary that lacks it, server `from`. false = nothing was
/// missing.
async fn get(st: &SharedState, me: &Identity, i: &Item, from: Option<&str>) -> Result<bool, Stop> {
    // Its names are another server's: none leads out of its folders.
    for f in &i.files {
        place(st, i.kind, &i.name, &f.path)?;
    }
    match i.kind {
        Kind::Golden | Kind::Games => get_disk(st, me, i, from).await,
        _ => get_files(st, me, i, from).await,
    }
}

/// Bytes a second this server may fetch over the PCs' network: a third of it, the PCs come first. All servers but one
/// fetch from that one: they share the third.
fn lan_limit() -> u64 {
    let iface = super::HERE.lock().0.clone();
    let mbit = crate::sysmon::boot_link(&iface).and_then(|(_, s)| s);
    let n = LIVE
        .lock()
        .as_ref()
        .map_or(1, |l| l.cluster.others().count());
    share(mbit, n)
}

fn share(mbit: Option<u64>, servers: usize) -> u64 {
    let third = mbit.map_or(LAN, |m| m * 1_000_000 / 8 / 3);
    (third / servers.max(1) as u64).max(4 << 20)
}

/// The PCs' network carries one copy at a time: a disk's and a base's together take no more than one of them.
static LINE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// File `f` of `i`, from the primary or from server `from`, into `to`, whatever `to` has already. On the disk when this
/// returns.
pub(super) async fn copy_file(
    st: &SharedState,
    me: &Identity,
    server: Option<&str>,
    i: &Item,
    f: &Info,
    stamp: String,
    to: PathBuf,
) -> Result<(), Stop> {
    let (len, to2) = (f.len, to.clone());
    let need = f.used.min(f.len);
    let out = blocking(st, move |_| {
        let e = |e: std::io::Error| format!("{}: {e}", to2.display());
        let dir = to2.parent().ok_or("no folder")?;
        std::fs::create_dir_all(dir).map_err(e)?;
        let out = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&to2)
            .map_err(e)?;
        out.set_len(len).map_err(e)?;
        let has = info(&to2, String::new()).map_or(0, |i| i.used);
        crate::publish::need_space(dir, need.saturating_sub(has), "the copy")?;
        Ok(Arc::new(out))
    })
    .await?;
    let what = What {
        kind: i.kind,
        name: i.name.clone(),
        path: f.path.clone(),
        stamp,
        any: server.is_some(),
    };
    let (mut from, limit, mut tries) = (0, lan_limit(), 0);
    while from < len.div_ceil(copy::BLOCK) {
        let t = Instant::now();
        let o = out.clone();
        let m = blocking(st, move |_| {
            crate::dedup::run_idle(|| copy::mine(&o, len, from))
        })
        .await?;
        let ask = || Ask::Part {
            what: what.clone(),
            mine: m,
        };
        let line = LINE.lock().await;
        let r = match server {
            Some(id) => data::ask_member(me, id, ask).await,
            None => data::ask(me, ask).await,
        };
        let (p, direct) = match r {
            Ok((Answer::Part(p), direct)) => (p, direct),
            Ok((Answer::No { why }, _)) if why == "changed" || why == "gone" => {
                return Err(Stop::Changed);
            }
            Ok((Answer::No { why }, _)) => return Err(Stop::Wrong(why)),
            Ok(_) => return Err(Stop::Changed), // it is not the primary any more
            // Busy, or gone for a moment: the same piece again. From the start would read all of it once more.
            Err(e) => {
                tracing::debug!("cluster: files: {e}");
                tries += 1;
                // Others may have it too.
                if tries >= TRIES || server.is_some_and(super::away) {
                    return Err(Stop::Changed);
                }
                drop(line);
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
        };
        tries = 0;
        let next = p.next;
        if next <= from {
            return Err(Stop::Wrong("the primary's answer makes no sense".into()));
        }
        let o = out.clone();
        let came = blocking(st, move |_| copy::store(&o, len, &p)).await?;
        // What the page shows is the disks.
        if i.kind != Kind::Base
            && let Some(n) = NOW.lock().as_mut()
        {
            n.1 += (next.min(len.div_ceil(copy::BLOCK)) - from) * copy::BLOCK;
        }
        from = next;
        if !direct {
            let due = Duration::from_secs_f64(came as f64 / limit as f64);
            tokio::time::sleep(due.saturating_sub(t.elapsed())).await;
        }
        drop(line);
    }
    let (to2, time) = (to, f.time);
    blocking(st, move |_| {
        out.set_modified(std::time::UNIX_EPOCH + Duration::from_nanos(time))
            .and_then(|_| out.sync_all())
            .map_err(|e| format!("{}: {e}", to2.display()))
    })
    .await?;
    Ok(())
}

fn begin(i: &Item, files: &[Info]) {
    let all = files.iter().map(|f| f.len).sum();
    *NOW.lock() = Some((key(i.kind, &i.name), 0, all));
}

/// Run `f` while the daemon does not serve disk `k`. Refused while a PC uses it, or versions of it are being merged.
fn not_served(
    st: &SharedState,
    k: &Key,
    f: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let set = |on: bool| {
        let mut g = AWAY.lock();
        let a = g.get_or_insert_default();
        match on {
            true => a.insert(k.clone()),
            false => a.remove(k),
        };
    };
    match in_use(k.0, &k.1) {
        0 => {}
        n => {
            return Err(format!(
                "{n} PC(s) still use the version here: exchanged once they restart"
            ));
        }
    }
    const MERGE: &str = "versions of it are being merged here: exchanged after that";
    if served(k.0, &k.1).is_some_and(|d| d.merging) {
        return Err(MERGE.into());
    }
    set(true);
    sync(st);
    let (dir, img) = disk_at(st, k.0, &k.1)?;
    let r = if served(k.0, &k.1).is_some() {
        Err("the iSCSI server does not let go of it".into())
    } else if dir.join("merging").exists() && dir.join(img).exists() {
        Err(MERGE.into()) // one that was cut off: ended once it is served again
    } else {
        f()
    };
    set(false);
    sync(st);
    r
}

/// Sessions on disk `name` of this server.
fn in_use(kind: Kind, name: &str) -> usize {
    let own = crate::iscsi::diskless_status().unwrap_or_default();
    let of = own
        .iter()
        .filter(|i| i.games == (kind == Kind::Games) && i.disk.name == name);
    // A PC's own disk counts as a session of the shared one too.
    let own = of.map(|i| {
        let pcs = i.machines.iter().filter(|m| m.connected).count();
        pcs.max(i.disk.sessions)
    });
    let own = own.max().unwrap_or(0);
    let shared = match kind {
        Kind::Games => crate::iscsi::games_status().unwrap_or_default(),
        _ => Vec::new(),
    };
    let shared = shared.iter().find(|i| i.name == name);
    own.max(shared.map_or(0, |i| i.sessions))
}

/// The folder of the PCs' own layers on a disk.
fn layers_at(st: &SharedState, kind: Kind, name: &str) -> Result<PathBuf, String> {
    let wb = crate::diskless::dir_of(st, "writeback")?;
    Ok(match kind {
        Kind::Games => wb.join(format!(".games-{name}")),
        _ => wb.join(name),
    })
}

/// The PCs' own layers on a disk whose history is another one now: a base layer fits one version of one disk.
fn drop_layers(st: &SharedState, kind: Kind, name: &str) -> Result<(), String> {
    let d = layers_at(st, kind, name)?;
    match crate::volumes::remove_tree_deep(&d) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", d.display())),
        _ => Ok(()),
    }
}

/// The PCs' layers in `dir` that were made on versions after `ver`: other versions get those numbers.
fn layers_after(dir: &Path, ver: u64) -> Result<(), String> {
    for pc in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        for what in ["base", "session"] {
            let of = |ext: &str| pc.path().join(format!("{what}.{ext}"));
            let v = std::fs::read_to_string(of("gen")).ok();
            if v.and_then(|v| v.trim().parse().ok())
                .is_none_or(|v: u64| v <= ver)
            {
                continue;
            }
            // The number first: a layer without one is not read.
            for ext in ["gen", "blocks", "ovl"] {
                match std::fs::remove_file(of(ext)) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                        return Err(format!("{}: {e}", of(ext).display()));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}

fn aside(st: &SharedState, k: &Key, at: &Path) -> Result<(), String> {
    let to = disk::set_aside(at)?;
    let name = &k.1;
    crate::notices::warn(
        st,
        &format!("cluster:aside:{}", text(k)),
        &format!(
            "Servers: this server had {name} from before; the cluster has another {name}. Its files were moved to {}",
            to.display()
        ),
    );
    Ok(())
}

async fn get_disk(
    st: &SharedState,
    me: &Identity,
    i: &Item,
    from: Option<&str>,
) -> Result<bool, Stop> {
    let r = i.disk.clone().ok_or_else(|| "no disk".to_string())?;
    let (kind, name) = (i.kind, i.name.clone());
    let (dir, img) = disk_at(st, kind, &name)?;
    let (l, dir2) = blocking(st, move |_| Ok((disk::read(&dir, img, false), dir))).await?;
    let dir = dir2;
    let k = key(kind, &name);
    // An exchange that was cut off: this server has no such disk until it is done.
    let dir2 = dir.clone();
    let waits = blocking(st, move |_| Ok(disk::pending(&dir2))).await?;
    if let Some(p) = waits.clone().filter(|p| p.moving) {
        blocking(st, move |st| put_whole(st, &k, &dir, img, p.same)).await?;
        return Ok(true);
    }
    let need = disk::need(l.as_ref(), &r);
    // Files that nobody will ask for again.
    let keep = match need {
        Need::Layers(v, _) => Some(Some(v)),
        Need::Nothing | Need::Back(_) => Some(None),
        Need::Whole { .. } => None,
    };
    if let Some(keep) = keep {
        let (dir, name) = (dir.clone(), name.clone());
        blocking(st, move |_| {
            stale(&dir, &name, keep);
            Ok(())
        })
        .await?;
    }
    match need {
        Need::Nothing => {
            let l = l.unwrap_or_default();
            note(&k, Some(&i.id))?;
            if l.size < r.size {
                let p = dir.join(img);
                blocking(st, move |st| {
                    grow(&p, r.size)?;
                    sync(st);
                    Ok(())
                })
                .await?;
                return Ok(true);
            }
            Ok(false)
        }
        Need::Layers(v, _) => {
            let files: Vec<Info> = i
                .files
                .iter()
                .filter(|f| f.path.starts_with(&format!("layer-{v}/")))
                .cloned()
                .collect();
            if files.len() != 2 {
                return Err(Stop::Changed);
            }
            begin(i, &files);
            for f in &files {
                let to = dir.join(f.path.replacen("layer-", "copy-", 1));
                copy_file(st, me, from, i, f, f.stamp(), to).await?;
            }
            let id = r.id(v).to_string();
            blocking(st, move |st| {
                if served(kind, &name).is_some_and(|d| d.update_connected) {
                    return Err("its maintenance machine is still on".into());
                }
                // Before the version: it may have data where the disk ended until now.
                grow(&dir.join(img), r.size)?;
                if disk::put_layer(&dir, v, &id)? {
                    say_aside(st, &k, &dir);
                }
                note(&k, Some(&id))?;
                sync(st);
                tracing::info!("cluster: {name}: version g{v} is here");
                Ok(())
            })
            .await?;
            Ok(true)
        }
        Need::Back(v) => {
            blocking(st, move |st| {
                not_served(st, &k, || {
                    layers_after(&layers_at(st, k.0, &k.1)?, v)?;
                    disk::back(&dir, v)
                })?;
                say_aside(st, &k, &dir);
                Ok(())
            })
            .await?;
            Ok(true)
        }
        Need::Whole { same } => {
            // Whole already, but PCs used the old one.
            let whole = |p: &disk::Pending| (p.base, &*p.id) == (r.base, r.id(r.base));
            if let Some(p) = waits.filter(whole) {
                blocking(st, move |st| put_whole(st, &k, &dir, img, p.same)).await?;
                return Ok(true);
            }
            if r.merging {
                return Err(Stop::Changed);
            }
            let known = same
                || l.as_ref()
                    .is_some_and(|l| copies().get(&text(&k)).is_some_and(|c| c == l.id(l.top)));
            let (i2, dir2, had) = (i.clone(), dir.clone(), l.is_some());
            let (len, same2) = (r.size, same);
            blocking(st, move |st| {
                let k = key(i2.kind, &i2.name);
                let only_here = || disk::aside_on(&dir2).is_some() || disk::unsaved(&dir2);
                let lost = had && (!known || only_here());
                if lost {
                    not_served(st, &k, || {
                        aside(st, &k, &dir2)?;
                        // What its PCs have on it goes with it.
                        let l = layers_at(st, i2.kind, &i2.name)?;
                        match std::fs::symlink_metadata(&l) {
                            Ok(_) => disk::set_aside(&l).map(|_| ()),
                            Err(_) => Ok(()),
                        }
                    })?;
                }
                new_place(st, i2.kind, &i2.name, &dir2)?;
                disk::copy_begins(&dir2)?;
                let to = dir2.join("copy").join(img);
                if had && !lost && same2 && !to.exists() {
                    let part = to.with_extension("seed");
                    let used = info(&dir2.join(img), String::new()).map_or(0, |i| i.used);
                    if crate::publish::need_space(&dir2, used, "the copy").is_ok() {
                        copy::seed(&dir2.join(img), &part, len)?;
                        std::fs::rename(&part, &to).map_err(|e| e.to_string())?;
                    }
                }
                Ok(())
            })
            .await?;
            let f = i.files.iter().find(|f| f.path == img);
            let f = f.ok_or(Stop::Changed)?;
            begin(i, std::slice::from_ref(f));
            let to = dir.join("copy").join(img);
            copy_file(st, me, from, i, f, f.len.to_string(), to).await?;
            // Merged into meanwhile: some blocks are of a later version. Once more, only those travel.
            let now = match from {
                Some(from) => one_of(me, from, &k).await?,
                None => fresh(st, me, kind, &name).await?,
            };
            let nd = now.disk.as_ref().ok_or(Stop::Changed)?;
            if nd.merging || nd.base != r.base || nd.id(nd.base) != r.id(r.base) {
                return Err(Stop::Changed);
            }
            blocking(st, move |st| {
                disk::ready(&dir, &r, same)?;
                put_whole(st, &k, &dir, img, same)
            })
            .await?;
            Ok(true)
        }
    }
}

/// Copies in `dir` that are not whole go, but for version `keep`'s.
fn stale(dir: &Path, name: &str, keep: Option<u64>) {
    if let Err(e) = disk::no_copy(dir) {
        tracing::warn!("cluster: {name}: {e}");
    }
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        let copy = n.strip_prefix("copy-");
        if copy.is_some_and(|v| v.parse().ok() != keep) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// What was set aside here and nobody deleted yet: versions of disks that only this server had, and disks and images
/// from before it joined. Their paths, for the Servers page.
pub(super) fn kept(st: &SharedState) -> Vec<String> {
    const MOST: usize = 100;
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut tops: HashSet<PathBuf> = [crate::images_dir().join(".aside")].into();
    for (kind, name) in names(st).unwrap_or_default() {
        if let Ok((dir, _)) = disk_at(st, kind, &name) {
            tops.extend(dir.parent().map(|p| p.join(".aside")));
            dirs.push(dir.join("aside"));
        } else if let Ok(p) = place(st, kind, &name, "image/image.img") {
            tops.extend((kind != Kind::Image).then(|| p.with_file_name(".aside")));
        }
    }
    dirs.extend(tops);
    let all = dirs.iter().filter_map(|d| std::fs::read_dir(d).ok());
    let all = all.flatten().flatten().filter(|e| e.file_name() != "on");
    let mut out: Vec<String> = all.map(|e| e.path().display().to_string()).collect();
    out.sort();
    out.truncate(MOST);
    out
}

/// The primary's disk grew: so does this one, empty at its end. PCs that use it keep the size they saw.
fn grow(p: &Path, size: u64) -> Result<(), String> {
    let f = File::options().write(true).open(p);
    f.and_then(|f| match f.metadata()?.len() < size {
        true => f.set_len(size).and_then(|_| f.sync_all()),
        false => Ok(()),
    })
    .map_err(|e| format!("{}: {e}", p.display()))
}

fn say_aside(st: &SharedState, k: &Key, dir: &Path) {
    crate::notices::warn(
        st,
        &format!("cluster:aside:{}", text(k)),
        &format!(
            "Servers: this server had work on {} that the primary does not have. It was set aside in {}",
            k.1,
            dir.join("aside").display()
        ),
    );
}

/// `p` is about to be written into: when it is a second name of the file that is served, that file is left alone.
fn own_file(p: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.nlink() > 1 => {
            std::fs::remove_file(p).map_err(|e| format!("{}: {e}", p.display()))
        }
        _ => Ok(()),
    }
}

fn served(kind: Kind, name: &str) -> Option<crate::iscsid::games::Info> {
    match kind {
        Kind::Golden => crate::diskless::served(name).map(|i| i.disk),
        _ => crate::iscsi::games_status()?
            .into_iter()
            .find(|i| i.name == name),
    }
}

/// The primary's list as it is this moment.
async fn fresh(st: &SharedState, me: &Identity, kind: Kind, name: &str) -> Result<Item, Stop> {
    let have = blocking(st, |st| Ok(mine(st))).await?;
    match data::ask(me, || Ask::Things { have }).await {
        Ok((Answer::Things { list, .. }, _)) => {
            let i = find(&list, kind, name).cloned();
            *LIST.lock() = Some(list);
            i.ok_or(Stop::Changed)
        }
        _ => Err(Stop::Changed),
    }
}

/// The folder of something this server does not have yet, on the drive its own settings choose.
fn new_place(st: &SharedState, kind: Kind, name: &str, dir: &Path) -> Result<(), String> {
    // A link to a folder that a power cut left behind after the folder was set aside (disk::set_aside).
    if std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_symlink()) && !dir.exists() {
        std::fs::remove_file(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    if std::fs::symlink_metadata(dir).is_err() {
        match kind {
            Kind::Golden => {
                if let Some(d) = crate::volumes::choose(st, "golden", None)? {
                    crate::volumes::link(st, &d, dir, &Path::new("goldens").join(name))?;
                }
            }
            _ => {
                let kind = if kind == Kind::Image {
                    "image"
                } else {
                    "games"
                };
                let d = crate::volumes::choose(st, kind, None)?;
                crate::volumes::create_on(st, d.as_deref(), kind, name)?;
            }
        }
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// `p` with `.copy` behind its name: where it lies until it is whole.
fn beside(p: &Path) -> PathBuf {
    let mut n = p.as_os_str().to_owned();
    n.push(".copy");
    n.into()
}

/// Images, ISO files, driver packages.
async fn get_files(
    st: &SharedState,
    me: &Identity,
    i: &Item,
    from: Option<&str>,
) -> Result<bool, Stop> {
    let k = key(i.kind, &i.name);
    let (i2, k2) = (i.clone(), k.clone());
    let there = blocking(st, move |st| {
        if i2.kind == Kind::Image && st.job_running(&i2.name) {
            return Err("this server is still working on it".into());
        }
        let l = here(st, &k2, false);
        let whole = l.as_ref().is_some_and(|l| l.id == i2.id);
        if whole {
            if copies().get(&text(&k2)) != Some(&i2.id) {
                note(&k2, Some(&i2.id))?;
                serve(st, &k2)?;
            }
            return Ok(true);
        }
        // Its own from before it joined.
        let at = match i2.kind {
            Kind::Image => crate::images_dir().join(&i2.name),
            _ => place(st, i2.kind, &i2.name, "file")?,
        };
        let file = match i2.kind {
            Kind::Image => at.join("image.img"),
            _ => at.clone(),
        };
        if !copies().contains_key(&text(&k2)) {
            if file.exists() {
                if i2.kind == Kind::Image {
                    // The daemon serves it under the name the cluster's gets.
                    if crate::publish::image_in_use(st, &i2.name) {
                        return Err("PCs still use this server's own image of that name".into());
                    }
                    crate::publish::drop_all_targets(st, &i2.name);
                }
                aside(st, &k2, &at)?;
            }
            // From here on what lies there is a copy, of whatever state.
            note(&k2, Some(""))?;
        }
        if i2.kind == Kind::Image {
            new_place(st, i2.kind, &i2.name, &at)?;
        }
        Ok(false)
    })
    .await?;
    if there {
        return Ok(false);
    }
    begin(i, &i.files);
    // All of it, before hours are spent on the first files.
    let i2 = i.clone();
    blocking(st, move |st| {
        let mut need = 0;
        for f in &i2.files {
            let here = |p: &Path| info(p, String::new());
            let old = here(&place(st, i2.kind, &i2.name, &f.path)?);
            if old.is_none_or(|o| o.stamp() != f.stamp()) {
                let has = here(&staged(st, &i2, f)?).map_or(0, |i| i.used);
                need += f.used.min(f.len).saturating_sub(has);
            }
        }
        let first = i2.files.iter().max_by_key(|f| f.len).ok_or("no files")?;
        let at = staged(st, &i2, first)?;
        let dir = at.ancestors().find(|d| d.is_dir()).ok_or("no folder")?;
        crate::publish::need_space(dir, need, "the copy")
    })
    .await?;
    for f in &i.files {
        let at = place(st, i.kind, &i.name, &f.path)?;
        let to = staged(st, i, f)?;
        let (at2, to2, f2) = (at.clone(), to.clone(), f.clone());
        // What has not changed is linked, an older one is what the copy begins with.
        let linked = blocking(st, move |_| {
            if let Some(d) = to2.parent() {
                std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
            }
            let old = info(&at2, String::new());
            if old.as_ref().is_some_and(|o| o.stamp() == f2.stamp()) {
                let _ = std::fs::remove_file(&to2);
                if std::fs::hard_link(&at2, &to2).is_ok() {
                    return Ok(true);
                }
            }
            own_file(&to2)?;
            if let Some(o) = old.filter(|o| o.len > 64 << 20 && !to2.exists())
                && crate::publish::need_space(&at2, o.used, "the copy").is_ok()
            {
                let part = beside(&to2);
                copy::seed(&at2, &part, f2.len)?;
                std::fs::rename(&part, &to2).map_err(|e| e.to_string())?;
            }
            Ok(false)
        })
        .await?;
        match linked {
            true => {
                if let Some(n) = NOW.lock().as_mut() {
                    n.1 += f.len;
                }
            }
            false => copy_file(st, me, from, i, f, f.stamp(), to).await?,
        }
    }
    let i = i.clone();
    let lead = from.is_some();
    let done = blocking(st, move |st| {
        // Published here meanwhile: that one counts.
        if lead && (st.job_running(&i.name) || !lacking(st)?.contains(&k)) {
            return Ok(false);
        }
        exchange(st, &i)?;
        // The database may be a moment ahead of the files, or behind them.
        let l = here(st, &k, false);
        let now = l.as_ref().is_some_and(|l| l.id == i.id);
        note(&k, Some(if now { &i.id } else { "" }))?;
        if now {
            serve(st, &k)?;
            tracing::info!("cluster: {} is here", text(&k));
        } else if let Some(l) = l {
            let stamps = |f: &[Info]| -> Vec<String> { f.iter().map(Info::stamp).collect() };
            if stamps(&l.files) != stamps(&i.files) {
                return Err("its files do not look like the primary's after the copy".into());
            }
        }
        Ok(now)
    })
    .await?;
    if done { Ok(true) } else { Err(Stop::Changed) }
}

/// Where file `f` lies until all of `i` is here.
fn staged(st: &SharedState, i: &Item, f: &Info) -> Result<PathBuf, String> {
    let at = place(st, i.kind, &i.name, &f.path)?;
    let Some((part, rest)) = f.path.split_once('/').filter(|_| i.kind == Kind::Image) else {
        // The library may be a link to a file on a disk. The same one until it is whole: the disk with the most room is
        // another one while the copy fills this one.
        static CHOSEN: Mutex<Option<HashMap<String, PathBuf>>> = Mutex::new(None);
        if i.kind == Kind::Iso && std::fs::symlink_metadata(&at).is_err() {
            let mut g = CHOSEN.lock();
            let was = g.get_or_insert_default();
            if let Some(p) = was.get(&i.name).filter(|p| p.exists()) {
                return Ok(p.clone());
            }
            if let Some(d) = crate::volumes::choose(st, "iso", None)? {
                let dir = crate::volumes::folder_on(st, &d, "isos")?;
                let p = beside(&dir.join(&i.name));
                was.insert(i.name.clone(), p.clone());
                return Ok(p);
            }
        }
        return Ok(beside(&std::fs::canonicalize(&at).unwrap_or(at)));
    };
    let dir = image_part(&i.name, part)?;
    Ok(match part {
        // On the image's own drive.
        "image" => dir.join("copy").join(rest),
        _ => beside(&dir).join(rest),
    })
}

/// The staged files of `i` take their places. Cut off in between, `i` is not whole and all of it is looked at again.
fn exchange(st: &SharedState, i: &Item) -> Result<(), String> {
    let e = |p: &Path| {
        let p = p.display().to_string();
        move |e: std::io::Error| format!("{p}: {e}")
    };
    if i.kind != Kind::Image {
        let at = place(st, i.kind, &i.name, "file")?;
        let from = staged(st, i, &i.files[0])?;
        let mut to = from.clone();
        to.set_extension("");
        std::fs::rename(&from, &to).map_err(e(&from))?;
        if std::fs::symlink_metadata(&at).is_err() {
            std::os::unix::fs::symlink(&to, &at).map_err(e(&at))?; // on another disk
        }
        return Ok(());
    }
    let dir = crate::images_dir().join(&i.name);
    crate::versions::write_durable(&moving(&i.name), b"").map_err(e(&dir))?;
    let new = dir.join("copy");
    let mut moves = vec![(new.join("orig"), dir.join("orig"))];
    for part in ["boot", "win"] {
        let d = image_part(&i.name, part)?;
        moves.push((beside(&d), d));
    }
    for (from, to) in moves {
        match std::fs::remove_dir_all(&to) {
            Err(x) if x.kind() != std::io::ErrorKind::NotFound => return Err(e(&to)(x)),
            _ => {}
        }
        if from.exists() {
            std::fs::rename(&from, &to).map_err(e(&from))?;
        }
    }
    let (from, to) = (new.join("image.img"), dir.join("image.img"));
    std::fs::rename(&from, &to).map_err(e(&from))?;
    let _ = std::fs::remove_dir_all(&new);
    crate::versions::sync_fs(&dir)?;
    std::fs::remove_file(moving(&i.name)).map_err(e(&dir))
}

/// Something that is whole now: PCs can get it.
fn serve(st: &SharedState, k: &Key) -> Result<(), String> {
    if k.0 != Kind::Image {
        return Ok(());
    }
    let Some(i) = st.db.image_by_name(&k.1)? else {
        return Ok(());
    };
    match i.os.as_str() {
        "windows" => crate::goldenram::restore(st, &i),
        _ => crate::publish::serve_copy(st, &i),
    }
}

/// Of the copies `c`: what neither this server's data nor the primary's list has any more.
fn gone(st: &SharedState, c: &Copies, list: &[Item]) -> Result<Vec<Key>, String> {
    let keep = names(st)?;
    let of = |t: &String| {
        let (kind, name) = t.split_once('/')?;
        Some(key(serde_json::from_value(kind.into()).ok()?, name))
    };
    let there = |k: &Key| keep.contains(k) || find(list, k.0, &k.1).is_some();
    Ok(c.keys().filter_map(of).filter(|k| !there(k)).collect())
}

/// What the cluster had and has no more goes here too.
fn clean(st: &SharedState, list: &[Item]) -> Result<(), String> {
    for k in gone(st, &copies(), list)? {
        let (kind, name, t) = (k.0, &*k.1, text(&k));
        if matches!(kind, Kind::Golden | Kind::Games) && in_use(kind, name) > 0 {
            continue;
        }
        let r = match kind {
            Kind::Golden | Kind::Games => {
                sync(st);
                let (dir, _) = disk_at(st, kind, name)?;
                // With versions that only this server has: those are for the admin to delete.
                let r = match disk::aside_on(&dir).is_some() || disk::unsaved(&dir) {
                    true => aside(st, &k, &dir),
                    false => crate::volumes::remove_tree_deep(&dir).map_err(|e| e.to_string()),
                };
                r.and_then(|_| drop_layers(st, kind, name))
            }
            Kind::Image => {
                if crate::publish::image_in_use(st, name) {
                    continue;
                }
                crate::publish::unpublish(st, name);
                crate::volumes::remove_tree(&crate::images_dir().join(name))
                    .map_err(|e| e.to_string())
            }
            Kind::Base => Ok(()),
            Kind::Iso | Kind::Driver => {
                crate::volumes::remove_file_link(&place(st, kind, name, "file")?)
                    .map_err(|e| e.to_string())
            }
        };
        // Tried again with the next look; said once.
        static SAID: Mutex<Option<HashSet<Key>>> = Mutex::new(None);
        if let Err(e) = r {
            if SAID.lock().get_or_insert_default().insert(k) {
                tracing::warn!("cluster: {t} is gone from the cluster; deleting it here: {e}");
            }
            continue;
        }
        if let Some(s) = SAID.lock().as_mut() {
            s.remove(&k);
        }
        note(&k, None)?;
        tracing::info!("cluster: {t} deleted, as on the primary");
    }
    Ok(())
}

// ---------- the Servers page ----------

/// Each thing and which of the servers `ids` have it, for GET /api/cluster: also what the primary lacks itself.
pub(super) fn status(primary: &str, ids: &[String]) -> serde_json::Value {
    let g = HAVE.lock();
    let Some(all) = g.as_ref() else {
        return serde_json::json!([]);
    };
    let Some(top) = all.get(primary) else {
        return serde_json::json!([]);
    };
    let of = |id: &String, t: &Have| {
        let l = all.get(id)?;
        l.iter().find(|h| h.kind == t.kind && h.name == t.name)
    };
    let rows = top.iter().map(|t| {
        // The one that counts: the primary's, or while it has none, that of a server that has it.
        let whole = |h: &&Have| !h.id.is_empty();
        let t = match t.id.is_empty() {
            true => ids.iter().filter_map(|id| of(id, t)).find(whole),
            false => None,
        }
        .unwrap_or(t);
        let on = ids.iter().map(|id| {
            let h = of(id, t);
            serde_json::json!({
                "server": id,
                "ok": h.is_some_and(|h| h.id == t.id && !h.id.is_empty()),
                "ver": h.filter(|h| !h.id.is_empty()).map(|h| h.ver),
                "pct": h.and_then(|h| h.pct),
                "why": h.and_then(|h| h.why.clone()),
            })
        });
        serde_json::json!({
            "kind": t.kind,
            "name": t.name,
            "ver": matches!(t.kind, Kind::Golden | Kind::Games).then_some(t.ver),
            "on": on.collect::<Vec<_>>(),
        })
    });
    rows.collect::<Vec<_>>().into()
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/files.rs"]
pub(crate) mod tests;
