use super::super::tests::{alone, in_a_cluster};
use super::*;

fn addrs(l: Option<Vec<Ipv4Addr>>) -> Vec<u8> {
    l.unwrap().iter().map(|a| a.octets()[3]).collect()
}

/// Server "me" (10.0.0.1, the primary, the heavier one) and server "x" (10.0.0.2).
#[test]
fn a_pc_is_sent_to_its_own_server_first() {
    if !alone("cluster::tell::tests::a_pc_is_sent_to_its_own_server_first") {
        return;
    }
    let st = super::super::files::tests::state();
    const PC: &str = "02:00:00:00:00:a1";
    assert_eq!(order_for(&st, PC), None, "one server: as before");
    let m = crate::db::Machine {
        mac: PC.to_uppercase(),
        grp: Some("Row1".into()),
        ..Default::default()
    };
    let id = st.db.add_machine_row(&m).unwrap();
    let home = |pc: Option<&str>, group: Option<&str>, server: Option<&str>| {
        let own = |s: Option<&str>| s.map(String::from);
        let b = HomeBody {
            pc: own(pc),
            group: own(group),
            server: own(server),
        };
        set_home(&st, b)
    };
    in_a_cluster(|| {
        assert_eq!(addrs(order_for(&st, PC)), [1, 2], "by weight");
        home(None, Some("row1"), Some("x")).unwrap();
        assert_eq!(addrs(order_for(&st, PC)), [2, 1], "its group's server");
        home(Some(PC), None, Some("me")).unwrap();
        assert_eq!(addrs(order_for(&st, PC)), [1, 2], "its own one counts more");
        home(Some(PC), None, None).unwrap();
        assert_eq!(addrs(order_for(&st, PC)), [2, 1]);
        assert_eq!(
            addrs(order_for(&st, "02:00:00:00:00:ff")),
            [1, 2],
            "a new PC: only the primary can add it"
        );
        for (pc, group, server) in [
            (Some(PC), None, Some("nobody")),
            (Some("02:00:00:00:00:ff"), None, Some("x")),
            (Some("no mac"), None, Some("x")),
            (Some(PC), Some("row1"), Some("x")),
            (None, None, Some("x")),
        ] {
            assert!(
                home(pc, group, server).is_err(),
                "{pc:?} {group:?} {server:?}"
            );
        }
        // Capture at its next start: an administrator's work is done on the primary.
        let once = serde_json::json!({ id.to_string(): {"what": "capture", "until": u32::MAX} });
        st.db.set_config("boot_once", &once.to_string()).unwrap();
        assert_eq!(addrs(order_for(&st, PC)), [1, 2]);
    });
}

/// The PC's own set-up is on one server only: that one comes first, until the other has it too.
#[test]
fn a_pc_moves_to_a_new_server_when_its_set_up_is_there() {
    if !alone("cluster::tell::tests::a_pc_moves_to_a_new_server_when_its_set_up_is_there") {
        return;
    }
    let st = super::super::files::tests::state();
    const PC: &str = "02:00:00:00:00:a1";
    let m = crate::db::Machine {
        mac: PC.into(),
        ip: Some("10.0.0.101".into()),
        grp: Some("Row1".into()),
        ..Default::default()
    };
    st.db.add_machine_row(&m).unwrap();
    let g = r#"[{"name": "w11", "size_gb": 64, "groups": ["Row1"]}]"#;
    st.db.set_config("diskless_goldens", g).unwrap();
    assert_eq!(crate::diskless::goldens(&st).len(), 1);
    let own = Own {
        bases: vec![Base {
            golden: "w11".into(),
            mac: "0200000000a1".into(),
            ver: 1,
            id: "v1".into(),
            state: BaseState::default(),
            files: Vec::new(),
        }],
        ..Own::default()
    };
    in_a_cluster(|| {
        files::tests::have("w11", &[("me", 1), ("x", 1)]);
        assert_eq!(addrs(order_for(&st, PC)), [1, 2]);
        put("x", own.clone());
        assert_eq!(addrs(order_for(&st, PC)), [2, 1], "it is there");
        put("me", own.clone());
        assert_eq!(addrs(order_for(&st, PC)), [1, 2]);
        // Set up on the other one while this one was away, and not started since: it is kept there.
        put("me", Own::default());
        let done = vec![("w11".into(), "0200000000a1".into(), 1)];
        put(
            "x",
            Own {
                done,
                ..Own::default()
            },
        );
        assert_eq!(addrs(order_for(&st, PC)), [2, 1]);
        put("me", own.clone());
        // A new version that has not reached the PC's own server.
        files::tests::have("w11", &[("me", 1), ("x", 2)]);
        assert_eq!(addrs(order_for(&st, PC)), [2, 1]);
    });
}

/// "Connected here or there" is what lets a PC resolve names (dns.rs).
#[test]
fn an_agent_of_another_server_counts() {
    if !alone("cluster::tell::tests::an_agent_of_another_server_counts") {
        return;
    }
    let own = |mac: &str| Own {
        agents: vec![mac.into()],
        ..Own::default()
    };
    in_a_cluster(|| {
        put("me", own("a"));
        put("x", own("b"));
        let keep = Duration::from_secs(60);
        assert!(agent_elsewhere("b", keep));
        assert!(
            !agent_elsewhere("a", keep),
            "this server knows its own by itself"
        );
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            !agent_elsewhere("b", Duration::from_millis(10)),
            "a server that says nothing any more"
        );
    });
    assert!(
        !agent_elsewhere("b", Duration::from_secs(60)),
        "in no cluster"
    );
}

/// The rest of the range is not to be used while another server may give it out without this one knowing.
#[test]
fn the_whole_range_only_when_both_hear_each_other() {
    if !alone("cluster::tell::tests::the_whole_range_only_when_both_hear_each_other") {
        return;
    }
    in_a_cluster(|| {
        let part = || {
            pool_part(Ipv4Addr::new(10, 0, 0, 100), Ipv4Addr::new(10, 0, 0, 199))
                .unwrap()
                .1
        };
        assert!(!part(), "not heard yet");
        super::super::tests::beat_from_x(1, |b| b.hears = false);
        assert!(!part(), "it does not hear this one: it may answer too");
        super::super::tests::beat_from_x(2, |b| b.hears = true);
        assert!(part());
    });
}

#[test]
fn a_groups_server_goes_with_its_name() {
    let st = super::super::files::tests::state();
    let set = |v: serde_json::Value| st.db.set_config(HOMES, &v.to_string()).unwrap();
    let groups = || serde_json::json!(homes(&st).groups);
    set(serde_json::json!({"groups": {"Row1": "a", "vip": "b"}}));
    rename_group(&st, "row1", Some("front")).unwrap();
    assert_eq!(groups(), serde_json::json!({"front": "a", "vip": "b"}));
    rename_group(&st, "front", Some("VIP")).unwrap();
    assert_eq!(groups(), serde_json::json!({"vip": "b"}), "it had one");
    rename_group(&st, "nobody", Some("x")).unwrap();
    rename_group(&st, "vip", None).unwrap();
    assert_eq!(groups(), serde_json::json!({}));
}
