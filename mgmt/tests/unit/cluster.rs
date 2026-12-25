use super::*;

/// Each entry of OWN is a route: one that was renamed would be refused on a secondary without anyone noticing.
#[test]
fn what_a_secondary_may_change_exists() {
    let all = crate::openapi::tests::routed_paths();
    for own in OWN {
        let there = match own.ends_with('/') {
            true => all.iter().any(|p| p.starts_with(own)),
            false => all.contains(*own),
        };
        assert!(there, "{own} is no route");
    }
}

/// Run the test `name` in a process of its own: what it changes is one for the whole process, and other tests read it.
/// true = this is that process.
pub(crate) fn alone(name: &str) -> bool {
    const OWN: &str = "BROOM_TEST_ALONE";
    if std::env::var_os(OWN).is_some() {
        return true;
    }
    let home = std::env::temp_dir().join(format!("broom-alone-{}", name.replace(':', "")));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name])
        .env(OWN, "1")
        .env("BOOTROM_HOME", &home)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&home);
    let text = String::from_utf8_lossy(&out.stdout);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && text.contains("1 passed"),
        "{text}{err}"
    );
    false
}

/// `f` while this process is the primary of a cluster with one more server.
pub(crate) fn in_a_cluster(f: impl FnOnce()) {
    let m = |id: &str, n: u8| Member {
        id: id.into(),
        name: id.into(),
        addr: Ipv4Addr::new(10, 0, 0, n),
        link: None,
        weight: 100 - n,
        cert: String::new(),
    };
    let mut c = Cluster::new("c".into(), "00".repeat(32), m("me", 1));
    c.members.push(m("x", 2));
    *LIVE.lock() = Some(Live {
        start: 1,
        cluster: c,
        sure: true,
        identity: None,
        peers: Peers::default(),
        invite: None,
    });
    f();
    *LIVE.lock() = None;
}

pub(crate) async fn page(st: SharedState) {
    let r = status(Extract(st)).await.unwrap().0;
    assert_eq!(r["servers"].as_array().unwrap().len(), 2);
}

/// A heartbeat of server "x" arrives, in `in_a_cluster`.
pub(crate) fn beat_from_x(seq: u64, f: impl FnOnce(&mut Beat)) {
    let mut g = LIVE.lock();
    let l = g.as_mut().unwrap();
    let mut b = Beat {
        proto: beat::PROTO,
        cluster: "c".into(),
        id: "x".into(),
        to: "me".into(),
        start: 1,
        seq,
        heard: l.start,
        link: Link::Lan,
        term: 1,
        primary: false,
        weight: 98,
        rev: 1,
        data: Default::default(),
        addr: Ipv4Addr::new(10, 0, 0, 2),
        lan: true,
        hears: true,
        pcs: 0,
        room: 1,
        waits: false,
        leaving: false,
        now: 0,
        led: false,
        version: String::new(),
    };
    f(&mut b);
    l.peers.listened(Instant::now());
    assert!(l.peers.hear(Packet::Beat(b), l.start));
}

#[test]
fn only_the_newest_copies_from_a_split_stay() {
    let d = std::env::temp_dir().join(format!("broom-tidy-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let file = |n: &str, age: u64| {
        let f = std::fs::File::create(d.join(n)).unwrap();
        let t = std::time::SystemTime::now() - Duration::from_secs(age);
        f.set_modified(t).unwrap();
    };
    for n in 0..13 {
        file(&format!("set-aside-{n}.db"), n * 100);
    }
    file("before-joining.db", 9_999);
    file("bootrom.db", 9_999);
    tidy(&d, &["set-aside-12.db".into()]);
    let mut l: Vec<String> = std::fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    l.sort();
    std::fs::remove_dir_all(&d).unwrap();
    assert_eq!(l.len(), COPIES + 3);
    let gone = |n: &str| !l.contains(&n.to_string());
    assert!(gone("set-aside-10.db") && gone("set-aside-11.db"));
    assert!(!gone("set-aside-12.db"), "a list names it");
}

/// The leases go by the clock that is furthest behind, but not by one that is simply wrong (a dead battery: 1970).
#[test]
fn whose_clock_the_leases_go_by() {
    let of = |l: &[i64]| behind(l.iter().copied());
    assert_eq!(of(&[]), 0);
    assert_eq!(of(&[-7200, -5]), 0, "this one is the furthest behind");
    assert_eq!(of(&[300, 7200, -10]), 7200);
    assert_eq!(of(&[300, 1_800_000_000]), 300);
}
