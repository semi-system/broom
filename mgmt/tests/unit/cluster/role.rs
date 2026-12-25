use super::*;
use crate::db::Mine;
use serde_json::json;

/// The page shows what was changed, by whom, and nothing secret.
#[test]
fn what_was_set_aside_is_shown_without_secrets() {
    let one = |tbl: &str, key: &str, row: serde_json::Value| Mine {
        at: 5,
        who: Some("an".into()),
        tbl: tbl.into(),
        key: key.into(),
        row: row.as_object().cloned(),
    };
    let config = |key: &str, value: &str| one("config", key, json!({"key": key, "value": value}));
    let users = r#"[{"name":"an","role":"owner","pw":{"salt":"5a17","stored":"beef"}}]"#;
    let list = vec![
        one(
            "machines",
            "7",
            json!({"id": 7, "mac": "02:00:00:00:00:07", "hostname": "pc7", "license_key": "AAAAA-BBBBB", "ip": null}),
        ),
        one(
            "machines",
            "8",
            json!({"mac": "02:00:00:00:00:08", "hostname": null}),
        ),
        one("images", "3", serde_json::Value::Null),
        config("users", users),
        config("guest_password", "hunter2"),
        config("boot_timeout", "9"),
        config("groups", &format!("[\"{}\"]", "x".repeat(900))),
    ];
    let s = shown(Aside {
        id: 4,
        at: 6,
        file: "set-aside.db".into(),
        list,
    });
    assert_eq!((s.id, s.at, s.n, &*s.file), (4, 6, 7, "set-aside.db"));
    let names: Vec<_> = s.changes.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "pc7",
            "02:00:00:00:00:08",
            "3",
            "users",
            "guest_password",
            "boot_timeout",
            "groups"
        ]
    );
    assert_eq!(s.changes[0].who.as_deref(), Some("an"));
    assert!(
        s.changes[0]
            .now
            .as_ref()
            .unwrap()
            .contains("02:00:00:00:00:07")
    );
    assert_eq!(s.changes[2].now, None, "deleted");
    assert!(s.changes[3].now.as_ref().unwrap().contains("owner"));
    assert_eq!(s.changes[5].now.as_deref(), Some("9"));
    let all = serde_json::to_string(&s).unwrap();
    for secret in ["AAAAA", "5a17", "beef", "hunter2"] {
        assert!(!all.contains(secret), "{secret}: {all}");
    }
    assert!(all.len() < 3000, "{}", all.len());

    let many = Aside {
        id: 1,
        at: 1,
        file: String::new(),
        list: vec![config("boot_timeout", "1"); 1000],
    };
    let s = shown(many);
    assert_eq!((s.n, s.changes.len()), (1000, SHOWN));
}

/// A primary that does not know whether it still is one: no DHCP, no changes, and it does not say that it is one. The
/// other server answers the PCs meanwhile, and not any more once somebody says it is the primary.
#[test]
fn a_primary_in_doubt_does_nothing() {
    if !super::super::tests::alone("cluster::role::tests::a_primary_in_doubt_does_nothing") {
        return;
    }
    use super::super::tests::{beat_from_x, in_a_cluster};
    use super::super::{answers_dhcp, before_change, leads_others, refuses, secondary};
    in_a_cluster(|| {
        let set = |f: fn(&mut Live)| f(LIVE.lock().as_mut().unwrap());
        assert!(answers_dhcp() && leads_others() && !secondary());
        assert_eq!(refuses("/api/machines"), None);
        set(|l| l.sure = false);
        assert!(!answers_dhcp() && !leads_others() && secondary());
        assert!(refuses("/api/machines").unwrap().contains("a few seconds"));
        assert_eq!(refuses("/api/cluster/leave"), None);
        let st = files::tests::state();
        assert_eq!(before_change(&st), None);

        // The same from the other side: "x" is the primary here.
        set(|l| l.cluster.primary = "x".into());
        st.db.set_mode(Mode::Leads).unwrap(); // any copy of the data
        data::note_head(&st);
        beat_from_x(1, |b| b.primary = true);
        assert!(!answers_dhcp());
        beat_from_x(2, |_| ());
        assert!(answers_dhcp(), "it is there, but no primary");
        beat_from_x(3, |b| {
            b.primary = true;
            b.term = 2;
        });
        assert!(!answers_dhcp());
        assert!(refuses("/api/machines").unwrap().contains("10.0.0.2"));
    });
}

/// Whose list of servers counts.
#[test]
fn only_a_primarys_own_list_is_news() {
    use super::super::news;
    let m = |id: &str| super::super::Member {
        id: id.into(),
        name: id.into(),
        addr: "10.0.0.1".parse().unwrap(),
        link: None,
        weight: 1,
        cert: String::new(),
    };
    let mut a = Cluster::new("c".into(), "k".into(), m("a"));
    a.members.extend([m("b"), m("c")]);
    a.term = 5;
    let of = |me: &str, primary: &str, term| Cluster {
        me: me.into(),
        primary: primary.into(),
        term,
        ..a.clone()
    };
    let mut c = of("c", "a", 5);
    let asked = |c: &mut Cluster, from: &str, primary: &str, term| {
        news(c, from, &of(from, primary, term).list(), None)
    };
    assert_eq!(asked(&mut c, "a", "a", 5), Followed::Same);
    assert_eq!(asked(&mut c, "b", "b", 4), Followed::Same, "an earlier one");
    assert_eq!(asked(&mut c, "b", "a", 5), Followed::Same, "no later one");
    assert_eq!(c.primary, "a");
    // The role went on to one that c may not even know: another server tells it.
    let mut d = c.clone();
    assert_eq!(asked(&mut d, "a", "b", 6), Followed::Changed);
    assert_eq!((d.primary.as_str(), d.term), ("b", 6));
    assert_eq!(asked(&mut c, "b", "b", 6), Followed::Changed);
    assert_eq!((c.primary.as_str(), c.term), ("b", 6));
    // A primary compares first (`meet`).
    let mut a = of("a", "a", 5);
    assert_eq!(asked(&mut a, "b", "b", 6), Followed::Same);
}
