use super::*;
use std::path::PathBuf;

const IMG: &str = "golden.img";

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("broom-disk-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    /// A disk with layers up to `top` over `base`, every version named by `tag`.
    fn disk(name: &str, tag: &str, base: u64, top: u64) -> Dir {
        let d = Dir::new(name);
        std::fs::write(d.0.join(IMG), tag).unwrap();
        std::fs::write(d.0.join("base.gen"), base.to_string()).unwrap();
        for v in base + 1..=top {
            d.layer(&format!("layer-{v}"), tag);
        }
        save_ids(&d.0, &ids(tag, 0, top)).unwrap();
        d
    }
    fn layer(&self, name: &str, tag: &str) {
        let l = self.0.join(name);
        std::fs::create_dir(&l).unwrap();
        for f in ["ovl", "blocks"] {
            std::fs::write(l.join(f), tag).unwrap();
        }
    }
    fn read(&self) -> Disk {
        read(&self.0, IMG, false).unwrap()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn ids(tag: &str, from: u64, to: u64) -> BTreeMap<u64, String> {
    (from..=to).map(|v| (v, format!("{tag}{v}"))).collect()
}

fn disk(tag: &str, base: u64, top: u64) -> Disk {
    Disk {
        size: 1,
        base,
        top,
        ids: ids(tag, 0, top),
        merging: false,
    }
}

#[test]
fn what_is_missing() {
    let r = disk("a", 5, 8);
    let same = Need::Whole { same: true };
    let other = Need::Whole { same: false };
    assert_eq!(need(None, &r), other);
    assert_eq!(need(Some(&disk("a", 5, 8)), &r), Need::Nothing);
    // How far each has merged is its own business.
    assert_eq!(need(Some(&disk("a", 8, 8)), &r), Need::Nothing);
    assert_eq!(need(Some(&disk("a", 0, 6)), &r), Need::Layers(7, 8));
    assert_eq!(need(Some(&disk("a", 5, 5)), &r), Need::Layers(6, 8));
    // The primary has merged the layer that would come next.
    assert_eq!(need(Some(&disk("a", 0, 4)), &r), same);
    // Another disk of that name, or one nobody gave an id.
    assert_eq!(need(Some(&disk("b", 5, 8)), &r), other);
    let mut l = disk("a", 5, 8);
    l.ids.clear();
    assert_eq!(need(Some(&l), &r), other);
    l.ids.insert(8, String::new());
    let mut r2 = r.clone();
    r2.ids.insert(8, String::new());
    assert_eq!(need(Some(&l), &r2), other);
}

/// Both saved a version 8 (a split), or this server has versions the primary does not.
#[test]
fn versions_only_this_server_has() {
    let r = disk("a", 5, 8);
    let mut l = disk("a", 5, 9);
    l.ids.insert(8, "mine".into());
    assert_eq!(need(Some(&l), &r), Need::Back(7));
    assert_eq!(need(Some(&disk("a", 5, 10)), &r), Need::Back(8));
    // The last one both had is merged away here: nothing to go back to.
    let mut l = disk("a", 9, 9);
    l.ids.insert(8, "mine".into());
    l.ids.insert(9, "mine".into());
    assert_eq!(need(Some(&l), &r), Need::Whole { same: false });
}

#[test]
fn a_disk_is_read_from_its_folder() {
    let d = Dir::new("read");
    assert!(read(&d.0, IMG, true).is_none(), "no disk yet");
    std::fs::write(d.0.join(IMG), "12345").unwrap();
    // New: version 0, unknown to anyone until the primary gives it an id.
    assert_eq!(d.read().ids, BTreeMap::new());
    let a = read(&d.0, IMG, true).unwrap();
    assert_eq!((a.size, a.base, a.top, a.ids.len()), (5, 0, 0, 1));
    assert_eq!(read(&d.0, IMG, true).unwrap(), a, "an id stays");
    assert_eq!(d.read(), a);
    // Saved twice, then a layer after a gap (cannot be), a save that was cut off, a copy that is running.
    for l in ["layer-1", "layer-2", "layer-4", "layer-3.tmp", "copy-3"] {
        d.layer(l, "x");
    }
    let b = read(&d.0, IMG, true).unwrap();
    assert_eq!((b.base, b.top), (0, 2));
    assert_eq!(b.ids[&0], a.ids[&0]);
    assert_eq!(b.ids.len(), 3);
    // Merged: the ids of what is gone stay, others may still have those versions.
    std::fs::write(d.0.join("base.gen"), "2").unwrap();
    for l in ["layer-1", "layer-2", "layer-4"] {
        std::fs::remove_dir_all(d.0.join(l)).unwrap();
    }
    std::fs::write(d.0.join("merging"), "2").unwrap();
    let c = d.read();
    assert_eq!((c.base, c.top, &c.ids, c.merging), (2, 2, &b.ids, true));
}

#[test]
fn a_layer_joins_whole() {
    let d = Dir::disk("layer", "a", 5, 6);
    d.layer("copy-7", "new");
    std::fs::write(d.0.join("update.ovl"), "unsaved").unwrap();
    std::fs::write(d.0.join("update.blocks"), "unsaved").unwrap();
    assert!(
        put_layer(&d.0, 7, "a7").unwrap(),
        "said, so that the admin is told"
    );
    let r = d.read();
    assert_eq!((r.base, r.top), (5, 7));
    assert_eq!(need(Some(&r), &disk("a", 5, 7)), Need::Nothing);
    assert!(!d.0.join("copy-7").exists());
    // Unsaved work belongs on the version before: kept apart.
    assert!(!d.0.join("update.ovl").exists());
    let kept = std::fs::read(d.0.join("aside/update-on-6/update.ovl")).unwrap();
    assert_eq!(kept, b"unsaved");
    assert_eq!(aside_on(&d.0), Some(6), "it can only be read on version 6");
    // A second one on the same version, after the first was brought back by hand: both stay.
    std::fs::write(d.0.join("update.ovl"), "second").unwrap();
    std::fs::write(d.0.join("update.blocks"), "second").unwrap();
    assert!(update_aside(&d.0, 6).unwrap());
    for (n, s) in [("", "unsaved"), ("-2", "second")] {
        let p = d.0.join(format!("aside/update-on-6{n}/update.ovl"));
        assert_eq!(std::fs::read_to_string(p).unwrap(), s);
    }
    // An update layer nobody wrote into is nothing to keep.
    let e = Dir::disk("layer0", "a", 5, 6);
    std::fs::write(e.0.join("update.ovl"), "").unwrap();
    std::fs::write(e.0.join("update.blocks"), "").unwrap();
    assert!(!update_aside(&e.0, 6).unwrap());
    assert!(!e.0.join("aside").exists() && !e.0.join("update.ovl").exists());
    // The id file did not make it to the disk: the layer still says whose it is.
    save_ids(&d.0, &ids("a", 0, 6)).unwrap();
    assert_eq!(d.read().ids[&7], "a7");
}

/// Stopped after any single step of the exchange: `finish` leaves the new disk, whole, and nothing of the old one.
#[test]
fn a_whole_disk_is_exchanged_or_not() {
    let files = |d: &Dir| -> Vec<String> {
        let mut v: Vec<_> = std::fs::read_dir(&d.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v
    };
    let mut steps = 0;
    for stop in 0.. {
        let d = Dir::disk("whole", "old", 5, 7);
        std::fs::write(d.0.join("merging"), "6").unwrap();
        std::fs::create_dir(d.0.join("copy")).unwrap();
        std::fs::write(d.0.join("copy").join(IMG), "new").unwrap();
        // Before it is ready, nothing happens.
        finish(&d.0, IMG).unwrap();
        assert_eq!(d.read().top, 7);
        ready(&d.0, &disk("new", 8, 9), false).unwrap();
        let mut n = 0;
        let r = exchange(&d.0, IMG, &mut || {
            n += 1;
            if n > stop {
                Err("cut off".into())
            } else {
                Ok(())
            }
        });
        if r.is_err() {
            let img = std::fs::read(d.0.join(IMG)).ok();
            assert!(
                img.is_none() || n == 1 || img.as_deref() == Some(b"new"),
                "step {n}: the old disk is served while its files go"
            );
            finish(&d.0, IMG).unwrap();
        }
        assert_eq!(files(&d), ["base.gen", IMG, "ids.json"], "stop {stop}");
        let got = d.read();
        assert_eq!((got.base, got.top, got.merging), (8, 8, false));
        assert_eq!(need(Some(&got), &disk("new", 8, 9)), Need::Layers(9, 9));
        assert_eq!(std::fs::read(d.0.join(IMG)).unwrap(), b"new");
        if r.is_ok() {
            break;
        }
        steps += 1;
    }
    assert!(steps >= 6, "{steps}");
}

/// A copy that is whole waits (PCs use the old disk) and the primary's changes meanwhile: once it is written into again
/// it is not whole, whatever happens then.
#[test]
fn a_copy_that_is_written_into_again_is_not_ready() {
    let d = Dir::disk("again", "a", 5, 5);
    assert_eq!(pending(&d.0), None);
    copy_begins(&d.0).unwrap();
    std::fs::write(d.0.join("copy").join(IMG), "new").unwrap();
    assert_eq!(pending(&d.0), None);
    ready(&d.0, &disk("a", 8, 9), true).unwrap();
    let p = pending(&d.0).unwrap();
    assert_eq!((p.base, &*p.id, p.same, p.moving), (8, "a8", true, false));
    copy_begins(&d.0).unwrap();
    assert_eq!(pending(&d.0), None);
    finish(&d.0, IMG).unwrap();
    assert_eq!(
        (d.read().base, std::fs::read(d.0.join(IMG)).unwrap()),
        (5, b"a".to_vec())
    );
    assert!(
        d.0.join("copy").join(IMG).exists(),
        "what has come is not lost"
    );
    // Not needed any more.
    ready(&d.0, &disk("b", 8, 9), false).unwrap();
    assert!(!pending(&d.0).unwrap().same);
    no_copy(&d.0).unwrap();
    assert!(!d.0.join("copy").exists());
}

/// Two servers ask for the list at the same moment, just after a version was saved.
#[test]
fn a_version_gets_one_id() {
    for i in 0..20 {
        let d = Dir::new(&format!("one-{i}"));
        std::fs::write(d.0.join(IMG), "1").unwrap();
        let l: Vec<Disk> = std::thread::scope(|s| {
            let t: Vec<_> = (0..8)
                .map(|_| s.spawn(|| read(&d.0, IMG, true).unwrap()))
                .collect();
            t.into_iter().map(|t| t.join().unwrap()).collect()
        });
        assert!(l.iter().all(|x| x.ids == d.read().ids), "{l:?}");
    }
}

#[test]
fn going_back_keeps_the_versions_nobody_else_has() {
    let d = Dir::disk("back", "a", 5, 8);
    std::fs::write(d.0.join("update.ovl"), "u").unwrap();
    std::fs::write(d.0.join("update.blocks"), "u").unwrap();
    back(&d.0, 6).unwrap();
    let r = d.read();
    assert_eq!((r.base, r.top), (5, 6));
    assert!(!r.ids.contains_key(&7), "another version 7 comes");
    for f in ["g7-a7/ovl", "g8-a8/blocks", "update-on-8/update.ovl"] {
        assert!(d.0.join("aside").join(f).exists(), "{f}");
    }
    // They lie on version 6: it has to stay.
    assert_eq!(aside_on(&d.0), Some(6));
    assert_eq!(aside_on(&Dir::disk("back2", "a", 0, 1).0), None);
}

#[test]
fn how_long_the_primary_keeps_layers() {
    let r = disk("a", 5, 8);
    let day = 86_400;
    let now = 100 * day;
    let at = |ver: Option<(u64, &str)>, days: u64| Holder {
        ver: ver.map(|(v, id)| (v, id.to_string())),
        ok_at: now - days * day,
    };
    assert_eq!(hold(&r, &[], now), None, "no other server");
    assert_eq!(hold(&r, &[at(Some((8, "a8")), 0)], now), None);
    assert_eq!(hold(&r, &[at(Some((6, "a6")), 0)], now), Some(6));
    assert_eq!(
        hold(&r, &[at(Some((8, "a8")), 0), at(Some((7, "a7")), 2)], now),
        Some(7)
    );
    // It has nothing yet, another disk, or one from before the last merge: all of it is needed.
    for v in [None, Some((8, "b8")), Some((3, "a3"))] {
        assert_eq!(hold(&r, &[at(v, 0)], now), Some(5), "{v:?}");
    }
    assert_eq!(hold(&r, &[at(None, 7)], now), Some(5));
    assert_eq!(hold(&r, &[at(None, 8)], now), None, "away too long");
    // The clock was set back.
    let ahead = Holder {
        ver: None,
        ok_at: now + 30 * day,
    };
    assert_eq!(hold(&r, &[ahead], now), Some(5));
}

#[test]
fn what_is_set_aside_stays_whole() {
    let d = Dir::new("aside");
    let vol = d.0.join("vol");
    for p in [d.0.join("goldens/plain"), vol.join("goldens/linked")] {
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join(IMG), "mine").unwrap();
    }
    std::os::unix::fs::symlink(vol.join("goldens/linked"), d.0.join("goldens/linked")).unwrap();
    for name in ["plain", "linked"] {
        let to = set_aside(&d.0.join("goldens").join(name)).unwrap();
        assert!(!d.0.join("goldens").join(name).exists());
        assert_eq!(std::fs::read(to.join(IMG)).unwrap(), b"mine");
    }
    // The place on the volume is free for the next one of that name.
    assert!(!vol.join("goldens/linked").exists());
    // A second one, and a file.
    std::fs::create_dir(d.0.join("goldens/plain")).unwrap();
    let b = set_aside(&d.0.join("goldens/plain")).unwrap();
    assert!(b.ends_with(".aside/plain-2"), "{}", b.display());
    std::fs::write(d.0.join("goldens/x.iso"), "i").unwrap();
    let c = set_aside(&d.0.join("goldens/x.iso")).unwrap();
    assert_eq!(std::fs::read(c).unwrap(), b"i");
}
