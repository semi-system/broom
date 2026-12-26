use super::*;
use crate::db::sqlite::Sqlite;
use crate::db::{Db, Machine, NewImage};

fn open() -> Sqlite {
    Sqlite::open(":memory:").unwrap()
}

/// (the primary, a secondary with its first copy).
fn pair() -> (Sqlite, Sqlite) {
    let (a, b) = (open(), open());
    a.set_mode(Mode::Leads).unwrap();
    b.set_mode(Mode::Follows).unwrap();
    assert_eq!(b.head().unwrap(), Head::default());
    follow(&a, &b);
    (a, b)
}

/// What a secondary does until it has everything. true = it took a full copy.
fn follow(a: &Sqlite, b: &Sqlite) -> bool {
    let mut copied = false;
    loop {
        match a.changes(b.head().unwrap()).unwrap() {
            Changes::None => return copied,
            Changes::Next(l) => {
                let sent: Vec<Entry> =
                    serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
                b.apply(&sent).unwrap();
            }
            Changes::Copy => {
                copied = true;
                b.replace(&a.dump().unwrap()).unwrap();
            }
        }
    }
}

fn tables(s: &Sqlite) -> Vec<(String, Vec<Cells>)> {
    let mut t = s.dump().unwrap().tables;
    for (_, rows) in &mut t {
        rows.sort_by_key(|r| serde_json::to_string(r).unwrap());
    }
    t
}

fn image<'a>(name: &'a str) -> NewImage<'a> {
    NewImage {
        name,
        os: "linux",
        boot_script: Some("boot"),
        cache_mode: "disk",
    }
}

fn lease(mac: &str, ip: &str, expires: i64) -> crate::db::Lease {
    crate::db::Lease {
        mac: mac.into(),
        ip: Some(ip.into()),
        hostname: None,
        expires,
    }
}

const A: &str = "aa:aa:aa:aa:aa:01";
const B: &str = "aa:aa:aa:aa:aa:02";

/// Every write of `Db` on shared data, by name. Each must change something.
type Write = (&'static str, fn(&Sqlite));

fn writes() -> Vec<Write> {
    vec![
        ("add_image", |d| {
            d.add_image(&image("one")).unwrap();
            d.add_image(&image("two")).unwrap();
        }),
        ("add_machine", |d| {
            d.add_machine(A, Some("10.0.0.1"), Some("pc1")).unwrap();
        }),
        ("add_machine_row", |d| {
            let m = Machine {
                mac: B.into(),
                notes: Some("it's \"quoted\"\n".into()),
                ..Default::default()
            };
            assert_eq!(d.add_machine_row(&m).unwrap(), 2, "the row's own id");
        }),
        ("set_config", |d| d.set_config("boot_timeout", "9").unwrap()),
        ("a key of many", |d| {
            d.set_config("iscsi_gen:one", "4").unwrap()
        }),
        ("update_config", |d| {
            d.update_config("groups", "[]", &mut |_| Ok(Some("[\"vip\"]".into())))
                .unwrap()
        }),
        ("delete_config", |d| d.delete_config("groups").unwrap()),
        ("set_default_image", |d| d.set_default_image(2).unwrap()),
        ("set_boot_script", |d| d.set_boot_script(1, "x").unwrap()),
        ("set_published", |d| {
            d.set_published(1, "y", "h", false).unwrap()
        }),
        ("set_cache_mode", |d| d.set_cache_mode(1, "zram").unwrap()),
        ("set_use_ssd", |d| d.set_use_ssd(1, false).unwrap()),
        ("set_image_groups", |d| {
            d.set_image_groups(1, &["g".into()]).unwrap()
        }),
        ("set_preload", |d| d.set_preload(1, true).unwrap()),
        ("set_active_version", |d| {
            d.set_active_version(1, Some("v1")).unwrap()
        }),
        ("set_machine_image", |d| {
            d.set_machine_image(1, Some(2)).unwrap()
        }),
        ("set_machine_base", |d| {
            d.set_machine_base(1, Some(2)).unwrap()
        }),
        ("set_machine_group", |d| {
            d.set_machine_group(1, Some("vip")).unwrap()
        }),
        ("set_license", |d| {
            d.set_license(1, Some("KEY-12345")).unwrap()
        }),
        ("take_license", |d| {
            assert_eq!(d.take_license(1).unwrap().as_deref(), Some("KEY-12345"));
            assert_eq!(d.take_license(1).unwrap(), None, "once");
        }),
        ("set_license_result", |d| {
            d.set_license_result(1, "activated").unwrap()
        }),
        ("rearm_quiet", |d| assert!(d.rearm_quiet(1).unwrap())),
        ("rearm_license", |d| d.rearm_license(1).unwrap()),
        ("swapped addresses", |d| {
            let mut m = d.machines().unwrap();
            m.sort_by_key(|m| m.id);
            for (m, mac) in m.iter_mut().zip(["x", A]) {
                m.mac = mac.into();
                d.update_machine(m).unwrap();
            }
            m[0].mac = B.into();
            d.update_machine(&m[0]).unwrap();
        }),
        ("put_machine_hw", |d| {
            d.put_machine_hw(B, &["PCI\\1".into(), "PCI\\2".into()], 7)
                .unwrap()
        }),
        ("put_driver", |d| {
            d.put_driver("lan", "sha", 1 << 40, &["PCI\\1".into()], 5)
                .unwrap()
        }),
        ("set_driver_targets", |d| {
            d.set_driver_targets(1, true, &["vip".into()]).unwrap()
        }),
        ("put_lease", |d| {
            d.put_lease(&lease(A, "10.0.0.50", 100)).unwrap()
        }),
        ("delete_lease", |d| d.delete_lease(A).unwrap()),
        ("prune_leases", |d| {
            d.put_lease(&lease(B, "10.0.0.51", 5)).unwrap();
            assert_eq!(d.prune_leases(50).unwrap(), 1);
        }),
        ("a PC's report", |d| {
            d.set_config(&format!("inventory:{A}"), "{\"at\":5}")
                .unwrap()
        }),
        ("once_used", |d| {
            d.set_config("boot_once", r#"{"1":{"what":"shell","until":9}}"#)
                .unwrap();
            assert!(d.once_used(1, 9).unwrap());
            assert!(!d.once_used(1, 9).unwrap(), "only once");
            assert_eq!(d.get_config("boot_once", ""), "{}");
        }),
        ("delete_image", |d| d.delete_image(2).unwrap()),
        ("delete_machine", |d| d.delete_machine(1).unwrap()),
        ("delete_driver", |d| d.delete_driver(1).unwrap()),
    ]
}

#[test]
fn a_copy_follows_every_change() {
    let (a, b) = pair();
    assert_eq!(tables(&a), tables(&b));
    for (what, write) in writes() {
        let (before, was) = (a.head().unwrap(), tables(&a));
        write(&a);
        let after = a.head().unwrap();
        assert!(after.seq > before.seq && after.uid != before.uid, "{what}");
        if what != "prune_leases" {
            assert_ne!(tables(&a), was, "{what} changed something");
        }
        assert!(!follow(&a, &b), "{what}: by its entries, not a full copy");
        assert_eq!(tables(&a), tables(&b), "{what}");
        assert_eq!(b.head().unwrap(), after, "{what}");
    }
    // The same in one go, and as a full copy.
    let (a, b) = pair();
    let c = open();
    c.set_mode(Mode::Follows).unwrap();
    writes().iter().for_each(|(_, w)| w(&a));
    assert!(!follow(&a, &b) && follow(&a, &c));
    assert_eq!(tables(&a), tables(&b));
    assert_eq!(tables(&a), tables(&c));
    assert_eq!(c.head().unwrap(), a.head().unwrap());
}

#[test]
fn alone_writes_no_journal() {
    let a = open();
    writes().iter().for_each(|(_, w)| w(&a));
    assert_eq!(a.mode(), Mode::Alone);
    assert_eq!(a.head().unwrap(), Head::default());
    assert_eq!(a.outbox(1000).unwrap(), (0, vec![]));
}

#[test]
fn a_servers_own_things_are_not_copied() {
    let (a, b) = pair();
    let was = a.head().unwrap();
    for d in [&a, &b] {
        d.set_config("dhcp_server_ip", "10.0.0.1").unwrap();
        d.delete_config("dhcp_server_ip").unwrap();
        d.set_config(&format!("diskless:w11:{A}"), "{}").unwrap();
        d.put_session("id", "admin", "k", 10, 1).unwrap();
    }
    a.set_config("volumes", "[1]").unwrap();
    // The same value again is no change.
    a.set_config("boot_timeout", "3").unwrap();
    assert_eq!(a.head().unwrap(), was);
    // Nor does a full copy bring or remove any.
    b.set_config("volumes", "[2]").unwrap();
    b.replace(&a.dump().unwrap()).unwrap();
    assert_eq!(b.get_config("volumes", ""), "[2]");
    assert!(b.session("id", 5).unwrap().is_some());
}

/// Even if a primary sent one.
#[test]
fn a_servers_own_setting_is_not_taken() {
    let (a, b) = pair();
    b.set_config("volumes", "[2]").unwrap();
    let mut row = Cells::new();
    row.insert("key".into(), "volumes".into());
    row.insert("value".into(), "[1]".into());
    let at = b.head().unwrap();
    b.apply(&[Entry {
        at: 0,
        auto: false,
        seq: at.seq + 1,
        uid: 77,
        tbl: "config".into(),
        key: "volumes".into(),
        row: Some(row.clone()),
    }])
    .unwrap();
    let mut d = a.dump().unwrap();
    d.tables.push(("config".into(), vec![row]));
    b.replace(&d).unwrap();
    assert_eq!(b.get_config("volumes", ""), "[2]");
}

#[test]
fn a_secondary_refuses_shared_writes() {
    let (a, b) = pair();
    a.add_machine(A, None, None).unwrap();
    a.add_image(&image("one")).unwrap();
    a.put_lease(&lease(B, "10.0.0.9", 5)).unwrap();
    follow(&a, &b);
    let was = tables(&b);
    for r in [
        b.add_machine(B, None, None).map(|_| ()),
        b.delete_machine(1),
        b.set_license(1, Some("K")),
        b.set_config("boot_timeout", "9"),
        b.delete_config("boot_timeout"),
        b.set_boot_script(1, "x"),
        b.delete_image(1),
        b.put_driver("d", "s", 1, &[], 1),
    ] {
        assert!(r.unwrap_err().contains("secondary"));
    }
    // An old lease goes when the primary drops it, without an error every ten minutes until then.
    assert_eq!(b.prune_leases(i64::MAX).unwrap(), 0);
    assert_eq!(tables(&b), was);
    // What it had already is no change.
    b.set_config("boot_timeout", "3").unwrap();
}

fn file(name: &str) -> String {
    let p = std::env::temp_dir().join(format!("broom-repl-{name}-{}.db", std::process::id()));
    for s in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{s}", p.display()));
    }
    p.to_string_lossy().into_owned()
}

#[test]
fn another_history_asks_for_a_copy() {
    // The primary is put back from a backup and goes on: its numbers are those the secondary has, its data is not.
    let old = file("old");
    let (a, b) = pair();
    a.set_config("boot_timeout", "4").unwrap();
    a.backup(std::path::Path::new(&old)).unwrap();
    a.set_config("boot_timeout", "5").unwrap();
    follow(&a, &b);
    let a = Sqlite::open(&old).unwrap();
    assert_eq!(
        (a.mode(), a.get_config("boot_timeout", "")),
        (Mode::Leads, "4".into())
    );
    assert_eq!(
        a.changes(b.head().unwrap()).unwrap(),
        Changes::Copy,
        "ahead"
    );
    a.set_config("boot_timeout", "6").unwrap();
    assert_eq!(a.head().unwrap().seq, b.head().unwrap().seq);
    assert!(follow(&a, &b));
    assert_eq!(tables(&a), tables(&b));
    drop(a);
    file("old");

    // Too far behind.
    let (a, b) = pair();
    for i in 0..20 {
        a.set_config("boot_timeout", &i.to_string()).unwrap();
    }
    let at = a.head().unwrap().seq;
    a.trim_for_test(5, 1 << 20);
    assert_eq!(a.changes(b.head().unwrap()).unwrap(), Changes::Copy);
    assert!(follow(&a, &b));
    // Within what is kept: by entries. By size too, but never the last one.
    a.set_config("boot_timeout", "x").unwrap();
    a.trim_for_test(5, 1 << 20);
    assert!(!follow(&a, &b));
    a.trim_for_test(5, 1);
    assert_eq!(a.head().unwrap().seq, at + 1);
    a.set_config("boot_timeout", "y").unwrap();
    assert!(!follow(&a, &b));

    // Alone for a while: what changed then is in no journal.
    a.set_mode(Mode::Alone).unwrap();
    a.set_config("boot_timeout", "z").unwrap();
    a.set_mode(Mode::Leads).unwrap();
    assert!(follow(&a, &b));
    assert_eq!(b.get_config("boot_timeout", ""), "z");
    // Said twice (every start does): the same history.
    let was = a.head().unwrap();
    a.set_mode(Mode::Leads).unwrap();
    assert_eq!(a.head().unwrap(), was);
}

#[test]
fn entries_out_of_order_change_nothing() {
    let (a, b) = pair();
    let at = b.head().unwrap();
    for i in 0..3 {
        a.set_config("boot_timeout", &format!("{i}")).unwrap();
    }
    let Changes::Next(l) = a.changes(at).unwrap() else {
        panic!()
    };
    let was = tables(&b);
    assert!(b.apply(&l[1..]).is_err());
    assert!(b.apply(&[l[0].clone(), l[2].clone()]).is_err());
    assert_eq!((b.head().unwrap(), tables(&b)), (at, was));
    b.apply(&l).unwrap();
    assert!(b.apply(&l).is_err(), "twice");
    // The primary itself takes none.
    assert!(a.apply(&l).is_err() && a.replace(&b.dump().unwrap()).is_err());
    // And after a refusal the triggers are still on.
    assert!(b.set_config("boot_timeout", "9").is_err());
}

#[test]
fn an_unknown_column_is_ignored() {
    let (a, b) = pair();
    let at = b.head().unwrap();
    a.add_machine(A, None, Some("pc")).unwrap();
    let Changes::Next(mut l) = a.changes(at).unwrap() else {
        panic!()
    };
    let row = l[0].row.as_mut().unwrap();
    row.insert("of_a_later_version".into(), 1.into());
    row.remove("notes");
    b.apply(&l).unwrap();
    assert_eq!(b.machines().unwrap()[0].hostname.as_deref(), Some("pc"));
}

#[test]
fn leaving_turns_dhcp_off() {
    let (a, b) = pair();
    a.set_config("dhcp_mode", "full").unwrap();
    follow(&a, &b);
    assert_eq!(b.get_config("dhcp_mode", ""), "full");
    for d in [&a, &b] {
        d.set_mode(Mode::Alone).unwrap();
        d.set_config("boot_timeout", "8").unwrap();
        assert_eq!(d.head().unwrap(), Head::default());
    }
    assert_eq!(a.get_config("dhcp_mode", ""), "full");
    assert_eq!(b.get_config("dhcp_mode", ""), "off");
}

/// A version that comes with one more default starts on a secondary, whose primary does not have it yet.
#[test]
fn a_new_default_does_not_stop_a_secondary() {
    let p = file("default");
    let a = open();
    a.set_mode(Mode::Leads).unwrap();
    a.delete_config("guest_user").unwrap();
    let b = Sqlite::open(&p).unwrap();
    b.set_mode(Mode::Follows).unwrap();
    follow(&a, &b);
    assert_eq!(b.get_config("guest_user", "none"), "none");
    drop(b);
    let b = Sqlite::open(&p).unwrap();
    assert_eq!(b.get_config("guest_user", "none"), "guest");
    assert_eq!(b.mode(), Mode::Follows);
    assert!(b.set_config("guest_user", "x").is_err(), "still refuses");
    drop(b);
    file("default");
}

#[test]
fn a_backup_is_complete_and_private() {
    use std::os::unix::fs::PermissionsExt;
    let (from, to) = (file("from"), file("to"));
    let a = Sqlite::open(&from).unwrap();
    a.add_machine(A, None, None).unwrap();
    std::fs::write(&to, "an older one").unwrap();
    a.backup(std::path::Path::new(&to)).unwrap();
    assert_eq!(
        std::fs::metadata(&to).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(tables(&Sqlite::open(&to).unwrap()), tables(&a));
    drop(a);
    file("from");
    file("to");
}

// ---------- reports ----------

/// Two servers with machine 1 (A), its licence armed.
fn with_pc() -> (Sqlite, Sqlite) {
    let (a, b) = pair();
    a.add_machine(A, None, None).unwrap();
    a.set_license(1, Some("KEY-12345")).unwrap();
    follow(&a, &b);
    (a, b)
}

/// The secondary's reports sent, and what the primary made of them copied back.
fn deliver(a: &Sqlite, b: &Sqlite) {
    let (upto, list) = b.outbox(1 << 20).unwrap();
    let sent: Vec<Report> = serde_json::from_str(&serde_json::to_string(&list).unwrap()).unwrap();
    a.take_reports(&sent).unwrap();
    b.outbox_done(upto).unwrap();
    follow(a, b);
    assert_eq!(b.outbox(1 << 20).unwrap(), (0, vec![]));
    assert_eq!(tables(a), tables(b));
}

#[test]
fn what_pcs_report_to_a_secondary_reaches_the_primary() {
    let (a, b) = with_pc();
    let key = format!("agentkey:{A}");
    b.put_lease(&lease(A, "10.0.0.50", 100)).unwrap();
    b.put_machine_hw(A, &["PCI\\1".into()], 7).unwrap();
    assert_eq!(b.take_license(1).unwrap().as_deref(), Some("KEY-12345"));
    assert_eq!(b.take_license(1).unwrap(), None, "once here too");
    b.set_license_result(1, "activated").unwrap();
    b.update_config(&key, "", &mut |_| {
        Ok(Some(r#"{"key":"k1","made":5,"delivered":6}"#.into()))
    })
    .unwrap();
    b.set_config(&format!("inventory:{A}"), r#"{"at":5}"#)
        .unwrap();
    assert_eq!(b.outbox(1 << 20).unwrap().1.len(), 6);
    deliver(&a, &b);
    let m = &a.machines().unwrap()[0];
    assert_eq!(m.license_state.as_deref(), Some("sent"));
    assert_eq!(m.license_result.as_deref(), Some("activated"));
    assert_eq!(a.take_license(1).unwrap(), None);
    assert!(a.get_config(&key, "").contains("k1"));
    assert_eq!(a.leases().unwrap(), b.leases().unwrap());
    assert_eq!(a.machine_hw().unwrap().len(), 1);
    b.delete_lease(A).unwrap();
    deliver(&a, &b);
    assert!(a.leases().unwrap().is_empty());
}

#[test]
fn the_newer_of_two_counts() {
    let (a, b) = with_pc();
    let conf = |d: &Sqlite, k: &str, v: &str| d.set_config(&format!("{k}:{A}"), v).unwrap();
    // The lease: the later one wins, also over a release of the one before.
    b.put_lease(&lease(A, "10.0.0.50", 100)).unwrap();
    a.put_lease(&lease(A, "10.0.0.50", 200)).unwrap();
    deliver(&a, &b);
    assert_eq!(a.leases().unwrap()[0].expires, 200);
    b.delete_lease(A).unwrap();
    a.put_lease(&lease(A, "10.0.0.50", 300)).unwrap();
    deliver(&a, &b);
    assert_eq!(b.leases().unwrap()[0].expires, 300);
    // A new licence key meanwhile: the old one's delivery says nothing about it.
    b.take_license(1).unwrap();
    b.set_license_result(1, "old").unwrap();
    a.set_license(1, Some("KEY-67890")).unwrap();
    deliver(&a, &b);
    let m = &b.machines().unwrap()[0];
    assert_eq!(
        (m.license_state.as_deref(), &m.license_result),
        (Some("armed"), &None)
    );
    // The agent's key: made again by the administrator, the old one's delivery is late.
    conf(&a, "agentkey", r#"{"key":"k1","made":5,"delivered":null}"#);
    follow(&a, &b);
    conf(&b, "agentkey", r#"{"key":"k1","made":5,"delivered":8}"#);
    conf(&a, "agentkey", r#"{"key":"k2","made":7,"delivered":null}"#);
    deliver(&a, &b);
    assert!(b.get_config(&format!("agentkey:{A}"), "").contains("k2"));
    // Delivered, but the primary knows it only as made.
    conf(&b, "agentkey", r#"{"key":"k2","made":7,"delivered":9}"#);
    deliver(&a, &b);
    assert!(a.get_config(&format!("agentkey:{A}"), "").contains("9"));
    // Both gave it a key while they did not hear each other. The one that had more counts, whatever the clocks say, and
    // both have that one in the end.
    conf(
        &a,
        "agentkey",
        r#"{"key":"k3","made":90,"delivered":90,"n":1}"#,
    );
    conf(
        &b,
        "agentkey",
        r#"{"key":"k4","made":20,"delivered":21,"n":2}"#,
    );
    deliver(&a, &b);
    for d in [&a, &b] {
        assert!(d.get_config(&format!("agentkey:{A}"), "").contains("k4"));
    }
    conf(
        &a,
        "agentkey",
        r#"{"key":"k6","made":30,"delivered":30,"n":3}"#,
    );
    conf(
        &b,
        "agentkey",
        r#"{"key":"k5","made":30,"delivered":30,"n":3}"#,
    );
    deliver(&a, &b);
    for d in [&a, &b] {
        assert!(d.get_config(&format!("agentkey:{A}"), "").contains("k6"));
    }
    // An older hardware report; the administrator's choice of disk is not the PC's.
    conf(&b, "inventory", r#"{"at":5}"#);
    conf(&a, "inventory", r#"{"at":6}"#);
    conf(
        &b,
        "disks",
        r#"{"seen":5,"disks":[1],"broom":null,"hide":null}"#,
    );
    conf(
        &a,
        "disks",
        r#"{"seen":4,"disks":[],"broom":"d1","hide":true}"#,
    );
    b.put_machine_hw(A, &["old".into()], 5).unwrap();
    a.put_machine_hw(A, &["new".into()], 6).unwrap();
    deliver(&a, &b);
    assert_eq!(b.get_config(&format!("inventory:{A}"), ""), r#"{"at":6}"#);
    let d: Value = serde_json::from_str(&b.get_config(&format!("disks:{A}"), "")).unwrap();
    assert_eq!(
        d,
        serde_json::json!({"seen":5,"disks":[1],"broom":"d1","hide":true})
    );
    assert_eq!(b.machine_hw().unwrap()[0].1, ["new"]);
    // The one-time boot: another one set meanwhile stays.
    a.set_config("boot_once", r#"{"1":{"what":"shell","until":9}}"#)
        .unwrap();
    follow(&a, &b);
    assert!(b.once_used(1, 9).unwrap());
    assert_eq!(b.get_config("boot_once", ""), "{}");
    a.set_config("boot_once", r#"{"1":{"what":"shell","until":12}}"#)
        .unwrap();
    deliver(&a, &b);
    assert!(b.get_config("boot_once", "").contains("12"));
}

#[test]
fn a_copied_change_does_not_hide_a_waiting_report() {
    let (a, b) = with_pc();
    a.put_lease(&lease(A, "10.0.0.50", 100)).unwrap();
    a.set_machine_group(1, Some("vip")).unwrap(); // the row still says "armed"
    b.put_lease(&lease(A, "10.0.0.50", 200)).unwrap();
    b.take_license(1).unwrap();
    for full in [false, true] {
        if full {
            b.replace(&a.dump().unwrap()).unwrap();
        } else {
            follow(&a, &b);
        }
        assert_eq!(b.leases().unwrap()[0].expires, 200, "{full}");
        assert_eq!(
            b.take_license(1).unwrap(),
            None,
            "{full}: not a second time"
        );
        assert_eq!(b.machines().unwrap()[0].grp.as_deref(), Some("vip"));
    }
    deliver(&a, &b);
}

#[test]
fn a_report_waits_through_a_restart_and_may_come_twice() {
    let p = file("outbox");
    let a = open();
    a.set_mode(Mode::Leads).unwrap();
    a.add_machine(A, None, None).unwrap();
    let b = Sqlite::open(&p).unwrap();
    b.set_mode(Mode::Follows).unwrap();
    follow(&a, &b);
    for i in 1..=3 {
        b.put_lease(&lease(A, "10.0.0.50", i)).unwrap();
        b.put_lease(&lease(B, "10.0.0.51", i)).unwrap();
    }
    drop(b);
    let b = Sqlite::open(&p).unwrap();
    let (upto, list) = b.outbox(1 << 20).unwrap();
    assert_eq!(
        list.len(),
        2,
        "one per PC, however long the primary is away"
    );
    a.take_reports(&list).unwrap();
    let was = a.head().unwrap();
    a.take_reports(&list).unwrap();
    assert_eq!(a.head().unwrap(), was, "the second time changes nothing");
    // Reported again while the first was on its way: still waits.
    b.put_lease(&lease(A, "10.0.0.50", 9)).unwrap();
    b.outbox_done(upto).unwrap();
    assert_eq!(b.outbox(1 << 20).unwrap().1.len(), 1);
    deliver(&a, &b);
    assert_eq!(b.outbox(1).unwrap().1.len(), 0);
    b.put_lease(&lease(A, "10.0.0.50", 10)).unwrap();
    b.put_lease(&lease(B, "10.0.0.51", 10)).unwrap();
    assert_eq!(
        b.outbox(1).unwrap().1.len(),
        1,
        "at least one, however long"
    );
    drop(b);
    file("outbox");
}

/// A PC deleted on the primary leaves nothing behind; other keys are not a report's to change.
#[test]
fn reports_cannot_touch_the_rest() {
    let (a, _) = with_pc();
    let was = tables(&a);
    let of = |key: &str| Report::Config {
        key: key.into(),
        value: r#"{"at":5,"made":5,"key":"x"}"#.into(),
    };
    a.take_reports(&[
        of("users"),
        of("volumes"),
        of(&format!("inventory:{B}")),
        of(&format!("agentkey:{B}")),
        of("inventory"),
    ])
    .unwrap();
    assert_eq!(tables(&a), was);
}

#[test]
fn who_waits_is_told() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    rt.block_on(async {
        let a = open();
        let mut told = std::pin::pin!(CHANGED.notified());
        told.as_mut().enable();
        a.set_config("boot_timeout", "5").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(5), told)
            .await
            .unwrap();
    });
}

/// Another version with another column or table: what this one left out of the changes is not here, although the numbers
/// are the same. All of it is copied again.
#[test]
fn another_version_starts_over() {
    let p = file("version");
    let open = || Sqlite::open(&p).unwrap();
    let new_column = |name: &str| {
        let c = rusqlite::Connection::open(&p).unwrap();
        c.execute_batch(&format!("ALTER TABLE machines ADD COLUMN {name} TEXT"))
            .unwrap();
    };
    let a = Sqlite::open(":memory:").unwrap();
    a.set_mode(Mode::Leads).unwrap();
    a.add_machine(A, None, None).unwrap();
    let b = open();
    b.set_mode(Mode::Follows).unwrap();
    b.replace(&a.dump().unwrap()).unwrap();
    drop(b);
    assert_eq!(
        open().head().unwrap(),
        a.head().unwrap(),
        "the same version"
    );
    new_column("later1");
    let b = open();
    assert_eq!(b.head().unwrap(), Head::default());
    assert_eq!(a.changes(b.head().unwrap()).unwrap(), Changes::Copy);
    drop(b);

    // The primary: what its update did to the rows is in no journal.
    let b = open();
    b.set_mode(Mode::Leads).unwrap();
    b.add_machine(B, None, None).unwrap();
    let was = b.head().unwrap();
    drop(b);
    assert_eq!(open().changes(was).unwrap(), Changes::None);
    new_column("later2");
    let b = open();
    assert_eq!(b.changes(was).unwrap(), Changes::Copy);
    assert_ne!(b.head().unwrap().uid, 0);
    drop(b);
    file("version");
}

// ---------- two servers that ran apart ----------

fn auto(d: &Sqlite) -> Vec<(String, bool)> {
    let Changes::Next(l) = d.changes(first(d)).unwrap() else {
        return Vec::new();
    };
    let of = |e: Entry| (if e.tbl == "config" { e.key } else { e.tbl }, e.auto);
    l.into_iter().map(of).collect()
}

/// The oldest entry of the journal.
fn first(d: &Sqlite) -> Head {
    let (seq, uid) = d.trail().unwrap()[0];
    Head { seq, uid }
}

/// `pair` with a PC, both the primary now.
fn apart() -> (Sqlite, Sqlite) {
    let (a, b) = with_pc();
    b.set_mode(Mode::Leads).unwrap();
    (a, b)
}

#[test]
fn what_no_administrator_did_is_marked() {
    let a = open();
    a.set_mode(Mode::Leads).unwrap();
    a.add_machine(A, None, None).unwrap();
    a.set_license(1, Some("KEY-12345")).unwrap();
    a.take_license(1).unwrap();
    a.put_lease(&lease(A, "10.0.0.50", 1)).unwrap();
    a.prune_leases(5).unwrap();
    a.put_machine_hw(A, &["x".into()], 5).unwrap();
    a.set_config(&format!("inventory:{A}"), r#"{"at":1}"#)
        .unwrap();
    a.take_reports(&[Report::LicenseResult {
        mac: A.into(),
        generation: 1,
        text: "activated".into(),
        machine: None,
    }])
    .unwrap();
    a.update_config_auto("homes", "", &mut |_| Ok(Some("{}".into())))
        .unwrap();
    a.set_config("groups", "[]").unwrap();
    // A PC that Broom put in the group for new ones, and an image made ready again after a restart.
    let new = Machine {
        mac: B.into(),
        ..Default::default()
    };
    a.add_machine_row(&new).unwrap();
    a.add_image(&image("one")).unwrap();
    a.set_published(1, "x", "h", true).unwrap();
    a.set_published(1, "y", "h", false).unwrap();
    let want = [
        ("machines", false),
        ("machines", false),
        ("machines", true),
        ("leases", true),
        ("leases", true),
        ("machine_hw", true),
        ("inventory:aa:aa:aa:aa:aa:01", true),
        ("machines", true),
        ("homes", true),
        ("groups", false),
        ("machines", true),
        ("images", false),
        ("images", true),
        ("images", false),
    ];
    assert_eq!(auto(&a), want.map(|(t, x)| (t.to_string(), x)));
}

/// One value has what the PC reports of its disks and what the administrator chose: only the choice is a change.
#[test]
fn the_choice_of_a_pcs_disk_is_an_administrators() {
    let a = open();
    a.set_mode(Mode::Leads).unwrap();
    let k = format!("disks:{A}");
    let mut last = 0;
    for (v, by_itself) in [
        (r#"{"seen":1,"disks":[],"broom":null,"hide":null}"#, true),
        (r#"{"seen":2,"disks":[],"broom":null,"hide":null}"#, true),
        (r#"{"seen":2,"disks":[],"broom":null,"hide":true}"#, false),
        (r#"{"seen":3,"disks":[],"broom":null,"hide":true}"#, true),
        (r#"{"seen":3,"disks":[],"broom":"d1","hide":true}"#, false),
        (r#"{"seen":3,"disks":[],"broom":"d1","hide":null}"#, false),
        ("not JSON", false),
        (r#"{"seen":4}"#, true),
    ] {
        a.update_config(&k, "", &mut |_| Ok(Some(v.into())))
            .unwrap();
        let l = auto(&a);
        assert_eq!(l.len(), last + 1);
        assert_eq!(l[last], (k.clone(), by_itself), "{v}");
        last += 1;
    }
    a.set_config(&format!("disks:{B}"), r#"{"hide":true}"#)
        .unwrap();
    assert!(!auto(&a)[last].1);
}

#[test]
fn a_secondary_keeps_when_and_by_whom_not_who() {
    let (a, b) = pair();
    let was = b.head().unwrap();
    a.add_machine(A, None, None).unwrap();
    let now = a.head().unwrap();
    a.name_changes(was.seq, now.seq, "anna").unwrap();
    a.put_lease(&lease(A, "10.0.0.50", 1)).unwrap();
    follow(&a, &b);
    assert_eq!(auto(&a), auto(&b));
    let (x, y) = (a.own_changes(Some(was)), b.own_changes(Some(was)));
    let (x, y) = (x.unwrap(), y.unwrap());
    assert_eq!((x.len(), y.len()), (1, 1), "{x:?}");
    assert_eq!(
        (x[0].who.as_deref(), y[0].who.as_deref()),
        (Some("anna"), None)
    );
    assert!(x[0].at > 1_700_000_000);
    assert_eq!(x[0].at, y[0].at);
}

#[test]
fn the_last_change_both_have() {
    let (a, b) = apart();
    let both = a.head().unwrap();
    // Nobody changed anything.
    let m = a.meet(&b.trail().unwrap()).unwrap();
    assert_eq!((m.common, m.changes), (Some(both), 0));
    // One did.
    b.set_config("groups", "[\"x\"]").unwrap();
    b.set_config("groups", "[\"y\"]").unwrap();
    b.put_lease(&lease(A, "10.0.0.60", 5)).unwrap();
    let m = a.meet(&b.trail().unwrap()).unwrap();
    assert_eq!((m.common, m.changes), (Some(both), 0));
    let m = b.meet(&a.trail().unwrap()).unwrap();
    assert_eq!((m.common, m.changes), (Some(both), 1), "one thing, twice");
    // Both did: the same numbers, other changes.
    a.set_config("boot_timeout", "7").unwrap();
    let m = a.meet(&b.trail().unwrap()).unwrap();
    assert_eq!((m.common, m.changes), (Some(both), 1));
    // The journal does not go back that far.
    for i in 0..5 {
        a.set_config("boot_timeout", &i.to_string()).unwrap();
    }
    a.trim_for_test(2, i64::MAX);
    assert_eq!(a.meet(&b.trail().unwrap()).unwrap().common, None);
    assert_eq!(a.meet(&[]).unwrap().common, None);
}

/// They ran apart for longer than the journal goes back: the last change both have is found by the marks, give or take
/// as many as lie between two of them.
#[test]
fn apart_for_longer_than_the_journal() {
    let (a, b) = with_pc();
    for i in 0..120 {
        a.set_config("boot_timeout", &i.to_string()).unwrap();
    }
    let Changes::Next(l) = a.changes(b.head().unwrap()).unwrap() else {
        panic!("the journal goes back that far");
    };
    b.apply(&l).unwrap();
    let both = a.head().unwrap();
    assert_eq!(b.head().unwrap(), both);
    b.set_mode(Mode::Leads).unwrap();
    for d in [&a, &b] {
        for i in 0..200 {
            d.set_config("groups", &format!("[\"{i}\"]")).unwrap();
        }
        d.trim_for_test(20, i64::MAX);
    }
    let m = b.meet(&a.trail().unwrap()).unwrap();
    let common = m.common.unwrap();
    assert!(common.seq <= both.seq && common.seq > both.seq - 50);
    assert_eq!(m.changes, 1);
    // Another history has other marks.
    let (_, c) = apart();
    assert!(c.meet(&a.trail().unwrap()).unwrap().common.is_none());
}

/// The one that gives way: what PCs told it goes to the other, what an administrator changed is listed, and the rest
/// becomes the other's.
#[test]
fn giving_way() {
    let (a, b) = apart();
    let both = a.head().unwrap();
    a.set_config("groups", "[\"a\"]").unwrap();
    a.set_config("dns_mode", "on").unwrap();
    b.set_config("groups", "[\"b\"]").unwrap();
    b.name_changes(both.seq, b.head().unwrap().seq, "bob")
        .unwrap();
    b.set_config("dns_mode", "on").unwrap(); // both the same
    b.set_config("dns_upstream", "7").unwrap();
    b.delete_config("dns_upstream").unwrap();
    b.put_lease(&lease(A, "10.0.0.60", 50)).unwrap();
    b.put_machine_hw(A, &["x".into()], 5).unwrap();
    b.set_config(&format!("inventory:{A}"), r#"{"at":9}"#)
        .unwrap();
    b.take_license(1).unwrap();
    b.set_license_result(1, "activated").unwrap();

    let n = b.step_down(Some(both), "set-aside-1.db", "{}").unwrap();
    assert_eq!(n, 3);
    assert_eq!(b.mode(), Mode::Follows);
    assert_eq!(b.get_config("cluster", ""), "{}");
    let l = b.asides().unwrap();
    assert_eq!((l.len(), l[0].list.len()), (1, 3));
    assert_eq!(l[0].file, "set-aside-1.db");
    let g = l[0].list.iter().find(|m| m.key == "groups").unwrap();
    assert_eq!(g.who.as_deref(), Some("bob"));
    assert_eq!(g.row.as_ref().unwrap()["value"], "[\"b\"]");
    let t = l[0].list.iter().find(|m| m.key == "dns_upstream").unwrap();
    assert_eq!(t.row, None);

    assert!(follow(&a, &b), "all of the other's data");
    deliver(&a, &b);
    assert_eq!(b.get_config("groups", ""), "[\"a\"]");
    let l = b.asides().unwrap();
    let left: Vec<_> = l[0].list.iter().map(|m| &*m.key).collect();
    assert_eq!(left, ["groups"], "the rest is as on the other server");
    // What the PCs told it is on the new primary.
    assert_eq!(a.leases().unwrap()[0].expires, 50);
    assert_eq!(a.machine_hw().unwrap()[0].1, ["x"]);
    assert_eq!(a.get_config(&format!("inventory:{A}"), ""), r#"{"at":9}"#);
    let m = &a.machines().unwrap()[0];
    assert_eq!(m.license_state.as_deref(), Some("sent"));
    assert_eq!(m.license_result.as_deref(), Some("activated"));

    // Done by hand on the primary: no need to say it is done.
    a.set_config("groups", "[\"b\"]").unwrap();
    follow(&a, &b);
    assert_eq!(b.asides().unwrap(), []);
}

#[test]
fn a_list_that_is_done_goes() {
    let (a, b) = apart();
    let both = a.head().unwrap();
    b.set_config("groups", "[\"b\"]").unwrap();
    b.step_down(Some(both), "f", "{}").unwrap();
    let id = b.asides().unwrap()[0].id;
    b.aside_done(id + 1).unwrap();
    assert_eq!(b.asides().unwrap().len(), 1);
    b.aside_done(id).unwrap();
    assert_eq!(b.asides().unwrap(), []);
    // Nothing changed: no list.
    b.turn(Mode::Leads, "{}").unwrap();
    assert_eq!(b.step_down(Some(b.head().unwrap()), "f", "{}").unwrap(), 0);
    assert_eq!(b.asides().unwrap(), []);
}

/// What waited for the old primary goes to the third server through the new one's journal.
#[test]
fn a_new_primary_passes_on_what_waited() {
    let (a, b) = with_pc();
    let c = open();
    c.set_mode(Mode::Follows).unwrap();
    follow(&a, &c);
    a.set_config("boot_once", r#"{"1":{"what":"shell","until":9}}"#)
        .unwrap();
    follow(&a, &b);
    follow(&a, &c);
    b.put_lease(&lease(A, "10.0.0.60", 50)).unwrap();
    b.put_lease(&lease(B, "10.0.0.61", 50)).unwrap();
    b.delete_lease(B).unwrap();
    b.put_machine_hw(A, &["x".into()], 5).unwrap();
    b.set_config(&format!("inventory:{A}"), r#"{"at":9}"#)
        .unwrap();
    b.take_license(1).unwrap();
    assert!(b.once_used(1, 9).unwrap());
    b.turn(Mode::Leads, "{\"x\":1}").unwrap();
    assert_eq!(b.get_config("cluster", ""), "{\"x\":1}");
    assert_eq!(b.outbox(1 << 20).unwrap().1, []);
    assert!(auto(&b).iter().rev().take(5).all(|(_, x)| *x));
    assert!(!follow(&b, &c), "it goes on from where the old one was");
    assert_eq!(tables(&b), tables(&c));
    assert_eq!(c.leases().unwrap()[0].expires, 50);
    assert_eq!(c.get_config("boot_once", ""), "{}");
}

/// A primary that has just started changes nothing until it knows that it still is one; what PCs tell it meanwhile is
/// not lost.
#[test]
fn a_primary_that_waits_goes_on_with_its_history() {
    let (a, b) = pair();
    a.add_machine(A, None, None).unwrap();
    follow(&a, &b);
    let was = a.head().unwrap();
    a.set_mode(Mode::Follows).unwrap();
    assert!(a.set_config("groups", "[]").is_err());
    a.put_lease(&lease(A, "10.0.0.50", 5)).unwrap();
    assert_eq!(a.head().unwrap(), was);
    a.set_mode(Mode::Leads).unwrap();
    assert!(!follow(&a, &b));
    assert_eq!(tables(&a), tables(&b));
    assert_eq!(b.leases().unwrap().len(), 1);
}

/// A newer secondary tells what this version has not heard of: the rest arrives, and nothing waits behind it for ever.
#[test]
fn a_report_of_a_later_version_does_not_hold_up_the_rest() {
    #[derive(serde::Deserialize)]
    struct Of(#[serde(deserialize_with = "known")] Vec<Report>);
    let Of(l) = serde_json::from_str(
        r#"[{"later_thing":{"mac":"x"}},{"released":{"mac":"m","ip":null,"expires":5}}]"#,
    )
    .unwrap();
    let mac = "m".to_string();
    assert_eq!(
        l,
        [Report::Released {
            mac,
            ip: None,
            expires: 5
        }]
    );
}

/// The PC's network card was exchanged on the primary while the word that it has its key was still on the way.
#[test]
fn a_key_is_not_given_twice_after_a_new_network_card() {
    let a = open();
    let pc = |mac: &str| Machine {
        mac: mac.into(),
        ..Default::default()
    };
    let id = a.add_machine_row(&pc("aa:00:00:00:00:01")).unwrap();
    a.set_license(id, Some("KEY")).unwrap();
    let new = Machine {
        id,
        ..pc("aa:00:00:00:00:09")
    };
    a.update_machine(&new).unwrap();
    let sent = |machine| Report::License {
        mac: "aa:00:00:00:00:01".into(),
        generation: 1,
        machine,
    };
    let state = || a.machines().unwrap()[0].license_state.clone();
    a.take_reports(&[sent(Some(id + 1))]).unwrap();
    assert_eq!(state().as_deref(), Some("armed"));
    a.take_reports(&[sent(Some(id))]).unwrap();
    assert_eq!(state().as_deref(), Some("sent"));
}

/// On the side that gives way a PC used up its one-time boot: the other side hears of it.
#[test]
fn a_one_time_boot_that_was_used_up_is_told() {
    let a = open();
    a.set_mode(Mode::Leads).unwrap();
    a.set_config(
        "boot_once",
        r#"{"3":{"until":50},"4":{"until":60},"5":{"until":70}}"#,
    )
    .unwrap();
    let common = a.head().unwrap();
    a.set_config("boot_once", r#"{"3":{"until":50},"4":{"until":60}}"#)
        .unwrap(); // an administrator took that one back
    assert!(a.once_used(3, 50).unwrap());
    a.step_down(Some(common), "", "{}").unwrap();
    let l = a.outbox(1 << 20).unwrap().1;
    let used = Report::OnceUsed {
        machine: 3,
        until: 50,
    };
    assert_eq!(l, [used]);
}
