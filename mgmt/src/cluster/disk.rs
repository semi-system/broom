// cluster/disk.rs — a layered disk (a golden or a games disk) as several servers have it: which versions, whether they
// are the same ones, what is missing, and putting it in its place so that a power cut leaves the old disk or the new
// one. Files only: files.rs fetches them, the iSCSI daemon serves them (iscsid/games.rs has the layout).
//
//   <disk>/golden.img, base.gen, layer-<n>/…      as Save and the merges leave them
//   <disk>/ids.json                                version → its id
//   <disk>/copy/, copy-<n>/                        a copy that is not complete
//   <disk>/aside/                                  what only this server had when another history won
//
// A number does not say which version it is: two servers that could not hear each other both saved their "version 8",
// and a golden deleted and made again starts at 0 again. So each version has a random id, given by the primary when it
// first sees it.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

/// A server that has not had the newest version for this long does not hold layers back any more, in seconds.
const AWAY: u64 = 7 * 86_400;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Disk {
    pub size: u64,
    /// The version inside the disk file, and the newest.
    pub base: u64,
    pub top: u64,
    /// Of merged versions too: another server may still have those.
    pub ids: BTreeMap<u64, String>,
    #[serde(default)]
    pub merging: bool,
}

impl Disk {
    pub fn id(&self, ver: u64) -> &str {
        self.ids.get(&ver).map_or("", |s| s)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Need {
    Nothing,
    /// These versions, one after the other.
    Layers(u64, u64),
    /// This server's versions after this one are its own: set them aside.
    Back(u64),
    /// The disk file and what lies on it. `same`: what is here is an older state of it.
    Whole {
        same: bool,
    },
}

/// What `l`, this server's disk, lacks of the primary's, `r`.
pub fn need(l: Option<&Disk>, r: &Disk) -> Need {
    let Some(l) = l else {
        return Need::Whole { same: false };
    };
    let equal = |v: &u64| !l.id(*v).is_empty() && l.id(*v) == r.id(*v);
    if l.top <= r.top && equal(&l.top) {
        return match l.top {
            t if t == r.top => Need::Nothing,
            t if t >= r.base => Need::Layers(t + 1, r.top),
            _ => Need::Whole { same: true },
        };
    }
    match (l.base..=l.top.min(r.top)).rev().find(equal) {
        Some(v) => Need::Back(v),
        None => Need::Whole { same: false },
    }
}

fn layer(dir: &Path, v: u64) -> PathBuf {
    dir.join(format!("layer-{v}"))
}

fn load_ids(dir: &Path) -> BTreeMap<u64, String> {
    std::fs::read(dir.join("ids.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save_ids(dir: &Path, ids: &BTreeMap<u64, String>) -> Result<(), String> {
    let p = dir.join("ids.json");
    let json = serde_json::to_vec(ids).map_err(|e| e.to_string())?;
    crate::versions::write_durable(&p, &json).map_err(on(&p))?;
    // Its name too: an id that others know must not be another one after a power cut.
    File::open(dir).and_then(|d| d.sync_all()).map_err(on(dir))
}

fn base_of(dir: &Path) -> u64 {
    std::fs::read_to_string(dir.join("base.gen"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// Two servers ask at the same moment: a new version gets one id, not two.
static NAMING: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// The disk in `dir`, its file being `img`. `name_new` (the primary): versions without an id get one.
pub fn read(dir: &Path, img: &str, name_new: bool) -> Option<Disk> {
    let _one = NAMING.lock();
    loop {
        let d = look(dir, img, name_new)?;
        // The daemon ended a merge in between: layers that were counted on may be gone.
        if base_of(dir) == d.base {
            return Some(d);
        }
    }
}

fn look(dir: &Path, img: &str, name_new: bool) -> Option<Disk> {
    let size = std::fs::metadata(dir.join(img)).ok()?.len();
    let base = base_of(dir);
    let top = (base..).find(|v| !layer(dir, v + 1).is_dir())?;
    let mut ids = load_ids(dir);
    ids.retain(|v, _| *v <= top);
    let mut new = false;
    for v in base..=top {
        if ids.get(&v).is_some_and(|s| !s.is_empty()) {
            continue;
        }
        // Written with the layer, in case ids.json was not any more.
        let own = std::fs::read_to_string(layer(dir, v).join("id")).ok();
        if let Some(id) = own.or_else(|| name_new.then(random)) {
            ids.insert(v, id);
            new = true;
        }
    }
    if new && let Err(e) = save_ids(dir, &ids) {
        tracing::error!("cluster: {e}");
        return None; // the next look would give other ids
    }
    Some(Disk {
        size,
        base,
        top,
        ids,
        merging: dir.join("merging").exists(),
    })
}

fn random() -> String {
    crate::pwproof::hex(&crate::auth::random32()[..16])
}

fn on(p: &Path) -> impl Fn(std::io::Error) -> String + '_ {
    move |e| format!("{}: {e}", p.display())
}

fn gone(p: &Path) -> Result<(), String> {
    let r = match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) => Err(e),
    };
    match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(on(p)(e)),
        _ => Ok(()),
    }
}

/// Somebody worked on it and has not saved that yet.
pub fn unsaved(dir: &Path) -> bool {
    std::fs::metadata(dir.join("update.blocks")).is_ok_and(|m| m.len() > 0)
}

/// What lies in aside/ can only be read on version `ver`: it has to stay.
fn hold_for_aside(dir: &Path, ver: u64) -> Result<(), String> {
    let aside = dir.join("aside");
    std::fs::create_dir_all(&aside).map_err(on(&aside))?;
    let ver = aside_on(dir).map_or(ver, |v| v.min(ver));
    crate::versions::write_durable(&aside.join("on"), ver.to_string().as_bytes())
        .map_err(on(&aside))
}

/// Work not saved, on top of version `ver`, goes aside: another version comes on top of that one. → there was some.
fn update_aside(dir: &Path, ver: u64) -> Result<bool, String> {
    let there = unsaved(dir);
    let mut to = dir.join("aside").join(format!("update-on-{ver}"));
    if there {
        hold_for_aside(dir, ver)?;
        for n in 2.. {
            if !to.exists() {
                break;
            }
            to.set_file_name(format!("update-on-{ver}-{n}"));
        }
        std::fs::create_dir_all(&to).map_err(on(&to))?;
    }
    // The list of blocks last: `unsaved` goes by it.
    for f in ["update.ovl", "update.blocks"] {
        let p = dir.join(f);
        match there && p.exists() {
            true => std::fs::rename(&p, to.join(f)).map_err(on(&p))?,
            false => gone(&p)?,
        }
    }
    Ok(there)
}

/// copy-<ver>/ is complete and on the disk: it becomes version `ver`. → work that was not saved went aside.
pub fn put_layer(dir: &Path, ver: u64, id: &str) -> Result<bool, String> {
    let from = dir.join(format!("copy-{ver}"));
    crate::versions::write_durable(&from.join("id"), id.as_bytes()).map_err(on(&from))?;
    let work = update_aside(dir, ver - 1)?;
    std::fs::rename(&from, layer(dir, ver)).map_err(on(&from))?;
    crate::versions::sync_fs(dir)?;
    let mut ids = load_ids(dir);
    ids.insert(ver, id.into());
    save_ids(dir, &ids)?;
    Ok(work)
}

/// copy/ is about to be written into: from here on it is not a whole one, also after a power cut.
pub fn copy_begins(dir: &Path) -> Result<(), String> {
    let c = dir.join("copy");
    std::fs::create_dir_all(&c).map_err(on(&c))?;
    gone(&c.join("ready"))?;
    File::open(&c).and_then(|d| d.sync_all()).map_err(on(&c))
}

/// Nobody needs copy/ any more.
pub fn no_copy(dir: &Path) -> Result<(), String> {
    let c = dir.join("copy");
    if !c.exists() {
        return Ok(());
    }
    copy_begins(dir)?;
    gone(&c)
}

/// A copy that is whole and has not taken its place yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub base: u64,
    pub id: String,
    /// The disk it replaces is an older state of the same one.
    pub same: bool,
    /// The exchange has begun: the old disk is gone, only `finish` gives this server one again.
    pub moving: bool,
}

pub fn pending(dir: &Path) -> Option<Pending> {
    let c = dir.join("copy");
    let read = |f: &str| std::fs::read_to_string(c.join(f)).ok();
    let (how, moving) = match read("moving") {
        Some(s) => (s, true),
        None => (read("ready")?, false),
    };
    let base = base_of(&c);
    Some(Pending {
        base,
        id: load_ids(&c).remove(&base).unwrap_or_default(),
        same: how == "same",
        moving,
    })
}

/// copy/<img> is complete and on the disk; it is version `r.base` of `r`. From here on only `finish` is missing.
/// `same`: Pending::same.
pub fn ready(dir: &Path, r: &Disk, same: bool) -> Result<(), String> {
    let c = dir.join("copy");
    let ids = r.ids.iter().filter(|(v, _)| **v <= r.base);
    save_ids(&c, &ids.map(|(v, s)| (*v, s.clone())).collect())?;
    let put = |f: &str, s: String| {
        let p = c.join(f);
        crate::versions::write_durable(&p, s.as_bytes()).map_err(on(&p))
    };
    put("base.gen", r.base.to_string())?;
    crate::versions::sync_fs(&c)?;
    put("ready", if same { "same" } else { "other" }.into())?;
    crate::versions::sync_fs(&c)
}

/// Exchange the disk for a copy that is ready. Nothing serves the disk meanwhile. Also at start: one that was cut off
/// is completed. No copy ready: nothing happens.
pub fn finish(dir: &Path, img: &str) -> Result<(), String> {
    exchange(dir, img, &mut || Ok(()))
}

/// `step` runs before each step (the tests stop there).
fn exchange(
    dir: &Path,
    img: &str,
    step: &mut dyn FnMut() -> Result<(), String>,
) -> Result<(), String> {
    let c = dir.join("copy");
    let (ready, moving) = (c.join("ready"), c.join("moving"));
    if ready.exists() {
        step()?;
        // The disk file first: without it there is no disk here, whatever else lies around.
        gone(&dir.join(img))?;
        crate::versions::sync_fs(dir)?;
        let mut old: Vec<String> = std::fs::read_dir(dir)
            .map_err(on(dir))?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("layer-") || n.starts_with("copy-"))
            .collect();
        old.extend(
            [
                "base.gen",
                "merging",
                "ids.json",
                "update.ovl",
                "update.blocks",
            ]
            .map(String::from),
        );
        for f in old {
            step()?;
            gone(&dir.join(f))?;
        }
        step()?;
        crate::versions::sync_fs(dir)?;
        std::fs::rename(&ready, &moving).map_err(on(&ready))?;
    }
    if moving.exists() {
        // The disk file last: with it the disk is there again.
        for f in ["base.gen", "ids.json", img] {
            step()?;
            crate::versions::sync_fs(dir)?;
            match std::fs::rename(c.join(f), dir.join(f)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(on(&c)(e)),
                _ => {}
            }
        }
        step()?;
        crate::versions::sync_fs(dir)?;
        gone(&c)?;
    }
    Ok(())
}

/// The versions after `ver` are only this server's: kept in aside/, out of the way of the ones that come. Nothing
/// serves the disk meanwhile.
pub fn back(dir: &Path, ver: u64) -> Result<(), String> {
    let mut ids = load_ids(dir);
    let top = (ver..).find(|v| !layer(dir, v + 1).is_dir()).unwrap_or(ver);
    update_aside(dir, top)?;
    let aside = dir.join("aside");
    hold_for_aside(dir, ver)?;
    for v in (ver + 1..=top).rev() {
        let id = ids.remove(&v).unwrap_or_else(random);
        let to = aside.join(format!("g{v}-{id}"));
        std::fs::rename(layer(dir, v), &to).map_err(on(&to))?;
    }
    crate::versions::sync_fs(dir)?;
    ids.retain(|v, _| *v <= ver);
    save_ids(dir, &ids)
}

/// The version that has to stay for what lies in aside/.
pub fn aside_on(dir: &Path) -> Option<u64> {
    let s = std::fs::read_to_string(dir.join("aside/on")).ok()?;
    s.trim().parse().ok()
}

/// A server that has to get the primary's versions.
#[derive(Clone, Debug, PartialEq)]
pub struct Holder {
    /// The newest version it has, and its id.
    pub ver: Option<(u64, String)>,
    /// When it last had the primary's newest one, or was first seen (unix seconds).
    pub ok_at: u64,
}

/// The oldest version the primary has to keep for the other servers. None = they have everything.
pub fn hold(r: &Disk, others: &[Holder], now: u64) -> Option<u64> {
    others
        .iter()
        .filter(|h| now.saturating_sub(h.ok_at) <= AWAY)
        .map(|h| match &h.ver {
            Some((v, id)) if *v >= r.base && !id.is_empty() && r.id(*v) == id => *v,
            _ => r.base,
        })
        .min()
        .filter(|v| *v < r.top)
}

/// Move `p` (a folder, a link to one on a volume, a file) into `.aside/` beside it. → where it is now.
pub fn set_aside(p: &Path) -> Result<PathBuf, String> {
    let name = p.file_name().ok_or("no name")?.to_string_lossy();
    let free = |dir: &Path| -> Result<PathBuf, String> {
        let a = dir.join(".aside");
        std::fs::create_dir_all(&a).map_err(on(&a))?;
        let names = std::iter::once(name.to_string()).chain((2..).map(|n| format!("{name}-{n}")));
        let mut free = names
            .map(|n| a.join(n))
            .filter(|t| std::fs::symlink_metadata(t).is_err());
        free.next().ok_or_else(|| "no free name".into())
    };
    let beside = |p: &Path| p.parent().ok_or("no folder".to_string()).and_then(free);
    if let Ok(real) = std::fs::read_link(p) {
        // Cut off in between, the files can still be found, and at worst `p` leads nowhere (files.rs `new_place`).
        let (to, link) = (beside(&real)?, beside(p)?);
        std::os::unix::fs::symlink(&to, &link).map_err(on(&link))?;
        if let Err(e) = std::fs::rename(&real, &to) {
            let _ = std::fs::remove_file(&link);
            return Err(on(&real)(e));
        }
        std::fs::remove_file(p).map_err(on(p))?;
        return Ok(link);
    }
    let to = beside(p)?;
    std::fs::rename(p, &to).map_err(on(p))?;
    Ok(to)
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/disk.rs"]
mod tests;
