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
    let is = |mine: Item, theirs: &[Item]| !ahead(&[mine], theirs).is_empty();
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
}
