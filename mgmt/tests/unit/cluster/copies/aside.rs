use super::*;
use crate::db::copies::Mine;
use serde_json::json;
use std::time::Duration;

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
    tidy_in(&d, &["set-aside-12.db".into()]);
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
