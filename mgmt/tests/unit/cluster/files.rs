use super::*;
use std::time::Duration;

/// The lists are the server's, one of each per process.
static ONE: Mutex<()> = Mutex::new(());

pub(crate) fn state() -> SharedState {
    Arc::new(crate::AppState {
        db: crate::db::open(":memory:").unwrap(),
        jobs: Default::default(),
        job_tx: tokio::sync::broadcast::channel(8).0,
        versions_lock: Default::default(),
        net: Default::default(),
        pxe_seen: Default::default(),
        pxe_ip: Default::default(),
        not_reset: Default::default(),
        ssd_low: Default::default(),
        health: Default::default(),
    })
}

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("broom-files-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The heartbeat and DHCP need LIVE every second: whoever waits for a list of this file must not hold it, nor wait for
/// it with that list in hand.
#[test]
fn the_page_and_a_question_do_not_wait_for_each_other() {
    let own = "cluster::files::tests::the_page_and_a_question_do_not_wait_for_each_other";
    if !super::super::tests::alone(own) {
        return;
    }
    let _one = ONE.lock();
    let st = state();
    // The page, while a question of another server has the list.
    let list = HAVE.lock();
    let st2 = st.clone();
    let page = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        super::super::tests::in_a_cluster(|| rt.block_on(super::super::tests::page(st2)));
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(LIVE.try_lock_for(Duration::from_secs(1)).is_some());
    drop(list);
    page.join().unwrap();
    // The question, while something else has LIVE.
    let live = LIVE.lock();
    let ask = std::thread::spawn(move || things(&st, "x", Vec::new()));
    std::thread::sleep(Duration::from_millis(300));
    assert!(HAVE.try_lock_for(Duration::from_secs(1)).is_some());
    assert!(HOLDS.try_lock_for(Duration::from_secs(1)).is_some());
    drop(live);
    ask.join().unwrap();
    reset();
}

/// The list cannot be read, or this version of Broom does not understand it: that is no reason to delete the disks.
#[test]
fn a_list_that_cannot_be_read_deletes_nothing() {
    let _one = ONE.lock();
    let st = state();
    for key in ["diskless_goldens", "games_disks", "isos"] {
        st.db.set_config(key, r#"[{"name": 5}]"#).unwrap();
        assert!(names(&st).is_err(), "{key}");
        st.db.set_config(key, "[]").unwrap();
    }
    assert_eq!(names(&st).unwrap(), []);
    // Gone from this server's data, but the primary still has it.
    let k = key(Kind::Golden, "w11");
    let there = Item {
        kind: Kind::Golden,
        name: "w11".into(),
        id: "a".into(),
        files: Vec::new(),
        disk: None,
    };
    let c: Copies = [(text(&k), "a".to_string())].into();
    assert_eq!(gone(&st, &c, &[there]).unwrap(), Vec::<Key>::new());
    assert_eq!(gone(&st, &c, &[]).unwrap(), [k]);
}

/// A staged file that is a second name of the one PCs read now is not written into.
#[test]
fn a_linked_file_is_let_go_before_a_copy() {
    let d = Dir::new("link");
    let (live, copy) = (d.0.join("image.img"), d.0.join("copy.img"));
    std::fs::write(&live, "live").unwrap();
    std::fs::hard_link(&live, &copy).unwrap();
    own_file(&copy).unwrap();
    assert!(!copy.exists() && live.exists());
    std::fs::write(&copy, "half").unwrap();
    own_file(&copy).unwrap();
    assert!(copy.exists(), "one of its own goes on where it was");
    own_file(&d.0.join("none")).unwrap();
}

/// A PC's layers fit the version of the disk they were made on, not another one with the same number.
#[test]
fn layers_of_versions_that_go_are_dropped() {
    let d = Dir::new("layers");
    for (pc, base, session) in [("a", Some(8), 8), ("b", Some(6), 7), ("c", None, 6)] {
        let p = d.0.join(pc);
        std::fs::create_dir(&p).unwrap();
        for (what, v) in [("base", base), ("session", Some(session))] {
            let Some(v) = v else { continue };
            std::fs::write(p.join(format!("{what}.gen")), v.to_string()).unwrap();
            std::fs::write(p.join(format!("{what}.ovl")), "x").unwrap();
            std::fs::write(p.join(format!("{what}.blocks")), "x").unwrap();
        }
    }
    layers_after(&d.0, 6).unwrap();
    let left = |pc: &str| {
        let mut v: Vec<_> = std::fs::read_dir(d.0.join(pc))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        v.sort();
        v.join(" ")
    };
    assert_eq!(left("a"), "");
    assert_eq!(left("b"), "base.blocks base.gen base.ovl");
    assert_eq!(left("c"), "session.blocks session.gen session.ovl");
    layers_after(&d.0.join("none"), 6).unwrap();
}

/// These servers (id, version) have golden `name`, as the last list said.
pub(crate) fn have(name: &str, on: &[(&str, u64)]) {
    let h = |ver: u64| Have {
        kind: Kind::Golden,
        name: name.into(),
        id: format!("v{ver}"),
        from: 0,
        ver,
        time: 0,
        pct: None,
        why: None,
    };
    let all = on.iter().map(|(s, v)| (s.to_string(), vec![h(*v)]));
    *HAVE.lock() = Some(all.collect());
}

/// Two that both were the primary: which disks one of them has and the other does not know.
#[test]
fn disks_made_on_one_side_only() {
    let disk = |name: &str, base: u64, ids: &[(u64, &str)]| {
        let top = ids.last().unwrap();
        Item {
            kind: Kind::Games,
            name: name.into(),
            id: top.1.into(),
            files: Vec::new(),
            disk: Some(Disk {
                base,
                top: top.0,
                ids: ids.iter().map(|(v, i)| (*v, i.to_string())).collect(),
                ..Disk::default()
            }),
        }
    };
    let image = |id: &str| Item {
        kind: Kind::Image,
        name: "ubuntu".into(),
        id: id.into(),
        files: Vec::new(),
        disk: None,
    };
    // As the cluster knows it.
    let known: Copies = [
        ("games/g".to_string(), "k".to_string()),
        ("image/ubuntu".to_string(), "k".to_string()),
    ]
    .into();
    let is = |mine: Item, theirs: &[Item]| !ahead(&[mine], theirs, &known).is_empty();
    let g = |base, ids: &[(u64, &str)]| disk("g", base, ids);
    assert!(!is(
        g(0, &[(0, "a"), (1, "b")]),
        &[g(0, &[(0, "a"), (1, "b")])]
    ));
    assert!(
        !is(g(0, &[(0, "a")]), &[g(0, &[(0, "a"), (1, "b")])]),
        "behind"
    );
    assert!(
        is(g(0, &[(0, "a"), (1, "b")]), &[g(0, &[(0, "a")])]),
        "newer"
    );
    assert!(is(
        g(0, &[(0, "a"), (1, "b")]),
        &[g(0, &[(0, "a"), (1, "c")])]
    ));
    assert!(is(
        g(0, &[(0, "a"), (1, "b")]),
        &[g(0, &[(0, "a"), (1, "c"), (2, "d")])]
    ));
    assert!(
        !is(g(0, &[(1, "b")]), &[g(5, &[(5, "e")])]),
        "merged long ago"
    );
    assert!(is(g(0, &[(0, "a")]), &[disk("other", 0, &[(0, "a")])]));
    assert!(!is(image("x"), &[image("x")]) && is(image("x"), &[image("y")]));
    assert!(is(image("x"), &[]), "only here");
    // One the other server had too, or somebody else: the other one's is later, or it was deleted there.
    assert!(!is(image("k"), &[image("y")]) && !is(image("k"), &[]));
    assert!(!is(g(0, &[(0, "k")]), &[]));
    // It should be there, and is not whole.
    let none = |i: Item| Item {
        id: String::new(),
        disk: None,
        ..i
    };
    assert!(is(image("k"), &[none(image("k"))]));
    assert!(is(g(0, &[(0, "k")]), &[none(g(0, &[(0, "k")]))]));
    assert!(!is(none(image("x")), &[image("y")]) && !is(none(image("x")), &[]));
    // Being made now, on both.
    assert!(is(image(BUSY), &[image(BUSY)]) && is(image(BUSY), &[image("k")]));
    assert!(!is(image("k"), &[image(BUSY)]));
}

/// A server that becomes the primary with half of an image does not offer it, nor say that it has it: until there is
/// another one.
#[test]
fn what_a_new_primary_lacks_is_not_offered() {
    let own = "cluster::files::tests::what_a_new_primary_lacks_is_not_offered";
    if !super::super::tests::alone(own) {
        return;
    }
    let st = state();
    let dir = |n: &str| crate::images_dir().join(n);
    for n in ["old", "whole", "raw"] {
        std::fs::create_dir_all(dir(n)).unwrap();
        std::fs::write(dir(n).join("image.img"), n).unwrap();
    }
    for (name, boot_script) in [("old", Some("x")), ("whole", Some("x")), ("raw", None)] {
        let i = crate::db::NewImage {
            name,
            os: "linux",
            boot_script,
            cache_mode: "disk",
        };
        st.db.add_image(&i).unwrap();
    }
    let whole = |n: &str| {
        let i = here(&st, &key(Kind::Image, n), false).unwrap();
        note(&key(Kind::Image, n), Some(&i.id)).unwrap();
    };
    whole("old");
    whole("whole");
    // The primary published "old" again: the database says so, the files are not here yet.
    let row = st.db.image_by_name("old").unwrap().unwrap();
    st.db.set_published(row.id, "x", "h2", false).unwrap();
    let names = |l: Vec<Item>| -> Vec<String> { l.into_iter().map(|i| i.name).collect() };
    assert_eq!(names(all(&st).unwrap()), ["old", "whole"]);
    note_lacking(&st).unwrap();
    assert_eq!(names(all(&st).unwrap()), ["whole"]);
    assert_eq!(lacking_here(&st).unwrap(), ["old"]);
    let img = |n: &str| st.db.image_by_name(n).unwrap().unwrap();
    assert!(!usable(&st, &img("old")) && usable(&st, &img("whole")));
    let said = |n: &str| {
        let l = as_it_is(&st).unwrap();
        find(&l, Kind::Image, n).map(|i| i.id.clone())
    };
    assert_eq!(said("old").as_deref(), Some(""));
    assert_eq!(said("raw"), None);
    // Its own job counts, but for the one that only serves it again.
    let id = said("whole");
    st.set_job("whole", format!("{}...", crate::publish::RESTORING));
    assert_eq!(said("whole"), id);
    st.set_job("whole", "⏳ upload".into());
    assert_eq!(said("whole").as_deref(), Some(BUSY));
    // A setting of it does not make it whole.
    let k = key(Kind::Image, "old");
    st.db.set_published(row.id, "x", "h3", false).unwrap();
    assert_eq!(lacking_here(&st).unwrap(), ["old"]);
    assert!(!usable(&st, &img("old")));
    // Nor do files of which a power cut left one half exchanged.
    std::fs::write(dir("old").join("image.img"), "newer").unwrap();
    std::fs::write(moving("old"), "").unwrap();
    assert_eq!(names(all(&st).unwrap()), Vec::<String>::new());
    assert_eq!(lacking(&st).unwrap(), [k]);
    assert_eq!(said("old").as_deref(), Some(""));
    assert!(!usable(&st, &img("old")));
    // Made again here.
    published("old");
    assert_eq!(names(all(&st).unwrap()), ["old"]);
    assert_eq!(lacking_here(&st).unwrap(), Vec::<String>::new());
    assert!(usable(&st, &img("old")));
}

/// Server a has the last Save of a disk, c an earlier one, and this new primary nothing.
#[test]
fn a_new_primary_takes_the_latest_version() {
    let k = key(Kind::Games, "steam");
    let of = |ver: u64| {
        vec![Have {
            kind: Kind::Games,
            name: "steam".into(),
            id: format!("g{ver}"),
            from: 0,
            ver,
            time: 0,
            pct: None,
            why: None,
        }]
    };
    let all: Haves = [("a".to_string(), of(5)), ("c".to_string(), of(3))].into();
    let from = |top, away: &[&str]| source(&k, top, &all, |id| away.contains(&id));
    let server = |s: &str| Source::Server(s.into());
    assert_eq!(from(None, &[]), server("a"));
    assert_eq!(from(Some(3), &[]), server("a"), "c's was here first");
    assert_eq!(from(Some(5), &[]), Source::Done);
    // While a is off: c's is better than none, but it is not all there is.
    assert_eq!(from(None, &["a"]), server("c"));
    assert_eq!(from(Some(3), &["a"]), Source::Nobody);
    assert_eq!(from(Some(4), &["a"]), Source::Nobody, "never back to c's");
    assert_eq!(
        source(&k, Some(3), &Haves::new(), |_| false),
        Source::Nobody
    );
    // An ISO file that was exchanged under its name: the one made last.
    let iso = |time| {
        let i = Have {
            kind: Kind::Iso,
            time,
            ..of(0).remove(0)
        };
        vec![i]
    };
    let l: Haves = [("a".to_string(), iso(9)), ("b".into(), iso(7))].into();
    let k2 = key(Kind::Iso, "steam");
    assert_eq!(source(&k2, None, &l, |_| false), server("a"));
    let c: Haves = [("c".to_string(), of(3))].into();
    assert_eq!(
        source(&k, Some(3), &c, |_| false),
        Source::Done,
        "a was removed"
    );
}

#[test]
fn the_servers_share_the_part_of_the_network_that_copies_may_take() {
    let gigabit = 1000 * 1_000_000 / 8;
    assert_eq!(share(Some(1000), 1), gigabit / 3);
    assert_eq!(share(Some(1000), 3), gigabit / 9);
    assert_eq!(share(None, 2), LAN / 2);
    assert_eq!(share(Some(100), 50), 4 << 20, "it still gets on");
}

/// What the primary deleted and could not be deleted here is tried again: it must not stay as this server's own.
#[test]
fn a_deletion_that_fails_is_tried_again() {
    let own = "cluster::files::tests::a_deletion_that_fails_is_tried_again";
    if !super::super::tests::alone(own) {
        return;
    }
    let st = state();
    let k = key(Kind::Iso, "x.iso");
    let at = place(&st, Kind::Iso, "x.iso", "file").unwrap();
    std::fs::create_dir_all(&at).unwrap(); // no file: it cannot be removed like one
    note(&k, Some("a")).unwrap();
    clean(&st, &[]).unwrap();
    assert!(copies().contains_key(&text(&k)));
    std::fs::remove_dir(&at).unwrap();
    std::fs::write(&at, "x").unwrap();
    clean(&st, &[]).unwrap();
    assert!(!at.exists() && copies().is_empty());
}

/// Versions stay for another server that lacks them, but not when they fill this one's drive.
#[test]
fn a_full_drive_keeps_nothing_for_others() {
    let own = "cluster::files::tests::a_full_drive_keeps_nothing_for_others";
    if !super::super::tests::alone(own) {
        return;
    }
    let st = state();
    let dir = crate::games::folder("steam");
    for v in 1..=2 {
        std::fs::create_dir_all(dir.join(format!("layer-{v}"))).unwrap();
    }
    std::fs::write(dir.join("games.img"), "x").unwrap();
    super::super::tests::in_a_cluster(|| {
        let keep = || keep_from(&st, Kind::Games, "steam", None, false);
        assert_eq!(keep(), Some(0), "server x has nothing of it yet");
        *LOW.lock() = Some([key(Kind::Games, "steam")].into());
        assert_eq!(keep(), None);
        let pinned = keep_from(&st, Kind::Games, "steam", Some(1), false);
        assert_eq!(pinned, Some(1), "a group is held on it here");
    });
}

#[test]
fn copies_that_are_not_whole_go() {
    let d = Dir::new("stale");
    for n in ["copy", "copy-4", "copy-5", "layer-3"] {
        std::fs::create_dir_all(d.0.join(n)).unwrap();
    }
    let left = || {
        let l = std::fs::read_dir(&d.0).unwrap();
        let mut l: Vec<_> = l
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        l.sort();
        l
    };
    stale(&d.0, "x", Some(5));
    assert_eq!(left(), ["copy-5", "layer-3"]);
    stale(&d.0, "x", None);
    assert_eq!(left(), ["layer-3"]);
}
