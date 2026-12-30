use super::*;
use axum::http::Method;

#[test]
fn host_header() {
    for ok in [
        "10.0.0.12",
        "10.0.0.12:80",
        "192.168.1.5",
        "[::1]:80",
        "[fe80::1]",
        "localhost:8080",
        "broom",
        "BROOM.local",
    ] {
        assert!(host_allowed(ok, "broom"), "{ok}");
    }
    for bad in [
        "evil.example.com",
        "evil.example.com:80",
        "10.0.0.12.nip.io",
        "broomx",
    ] {
        assert!(!host_allowed(bad, "broom"), "{bad}");
    }
    assert!(
        !host_allowed("anything", ""),
        "no hostname known → only IPs / localhost"
    );
}

#[test]
fn public_paths() {
    let pub_get = |p| is_public(&Method::GET, p);
    let pub_post = |p| is_public(&Method::POST, p);
    assert!(
        pub_get("/login") && pub_get("/login.js") && pub_get("/logo.svg"),
        "the standalone sign-in page + its script and logo are public"
    );
    assert!(
        pub_get("/app.css")
            && pub_get("/bootstrap.min.css")
            && !pub_get("/bootstrap.bundle.min.js"),
        "its stylesheets too; the app's scripts are not"
    );
    assert!(pub_get("/boot.ipxe") && pub_get("/tftp/broom/x/vmlinuz") && pub_get("/api/bootlog"));
    assert!(pub_get("/route.ipxe"));
    assert!(pub_post("/api/license") && pub_post("/api/auth/login") && pub_post("/api/booted"));
    assert!(
        pub_post("/api/diskless/client/boot-cards"),
        "a maintenance session's guard reports without an account (its address says who it is)"
    );
    assert!(!pub_get("/api/golden-chunk"), "delta chunks are gone");
    assert!(
        pub_get("/broom-prep-win") && !pub_post("/api/images/base-mode"),
        "prep script open, admin APIs not"
    );
    // guarded now: the app shell + its fragments (login is a separate page)
    assert!(!pub_get("/") && !pub_get("/machines") && !pub_get("/ui/images"));
    assert!(!pub_get("/api/status") && !pub_get("/api/images") && !pub_post("/api/images/delete"));
    assert!(!pub_post("/api/dhcp") && !pub_post("/api/machines/import") && !pub_get("/api/events"));
    assert!(
        !pub_post("/api/password"),
        "changing the password needs a session"
    );
}

#[test]
fn throttle_per_ip() {
    let mut f = Fails::new();
    let ip: IpAddr = "10.0.0.5".parse().unwrap();
    let other: IpAddr = "10.0.0.6".parse().unwrap();
    for _ in 0..4 {
        record(&mut f, ip, "eve", false, 100);
        assert_eq!(locked_for(&f, ip, "eve", 100), 0, "first tries are free");
    }
    record(&mut f, ip, "eve", false, 100);
    assert_eq!(locked_for(&f, ip, "eve", 100), 1, "5th failure locks 1 s");
    record(&mut f, ip, "eve", false, 101);
    assert_eq!(locked_for(&f, ip, "eve", 101), 2, "then doubles");
    assert_eq!(locked_for(&f, ip, "eve", 103), 0, "lock expires");
    assert_eq!(locked_for(&f, other, "eve", 101), 0, "other IPs unaffected");
    for _ in 0..30 {
        record(&mut f, ip, "eve", false, 200);
    }
    assert_eq!(locked_for(&f, ip, "eve", 200), MAX_LOCK_SECS, "capped");
    record(&mut f, ip, "eve", true, 1000);
    assert!(f.is_empty(), "success forgets them");
    record(&mut f, ip, "eve", false, 0);
    record(&mut f, other, "eve", false, 10_000);
    assert!(!f.contains_key(&(ip, "eve".into())), "idle entries dropped");
}

/// Somebody with an account of their own signs in to it between guesses at the owner's: that does not start the count again.
#[test]
fn throttle_per_account() {
    let mut f = Fails::new();
    let ip: IpAddr = "10.0.0.5".parse().unwrap();
    for _ in 0..5 {
        record(&mut f, ip, "admin", false, 100);
        record(&mut f, ip, "staff", true, 100);
    }
    assert_eq!(locked_for(&f, ip, "admin", 100), 1);
    assert_eq!(locked_for(&f, ip, "staff", 100), 0, "that one can work on");
    // Made-up names do not fill the memory, nor give more tries.
    for n in 0..2 * FAILS_MAX {
        record(&mut f, ip, &format!("u{n}"), false, 100);
    }
    assert!(f.len() <= FAILS_MAX + 1);
    assert!(locked_for(&f, ip, "another", 100) > 0);
    assert_eq!(locked_for(&f, ip, "admin", 100), 1);
}

/// Open handshakes: one client can't fill the table (its own oldest goes), a full table drops its oldest instead of
/// refusing everyone; IPv6 counts per /64, IPv4-mapped per IPv4 address.
#[test]
fn handshakes_per_client() {
    let ip = |s: &str| hs_source(s.parse().unwrap());
    let p = |from, until| Pending {
        user: "admin".into(),
        cnonce: String::new(),
        snonce: String::new(),
        until,
        from,
    };
    let mut m = HashMap::new();
    let a = ip("10.0.0.5");
    for i in 0..=HS_PER_SOURCE as u64 {
        admit(&mut m, format!("a{i}"), p(a, 100 + i));
    }
    assert_eq!(m.len(), HS_PER_SOURCE);
    assert!(
        !m.contains_key("a0") && m.contains_key("a8"),
        "its own oldest went"
    );
    admit(&mut m, "b".into(), p(ip("10.0.0.6"), 1));
    assert!(
        m.contains_key("b") && m.len() == HS_PER_SOURCE + 1,
        "another client unaffected"
    );

    let mut m = HashMap::new();
    for i in 0..HS_MAX as u64 {
        admit(
            &mut m,
            format!("{i}"),
            p(IpAddr::from([10, 1, (i >> 8) as u8, i as u8]), 100 + i),
        );
    }
    admit(&mut m, "new".into(), p(ip("10.2.0.1"), 9999));
    assert_eq!(m.len(), HS_MAX);
    assert!(
        m.contains_key("new") && !m.contains_key("0"),
        "full: the oldest of all went"
    );

    assert_eq!(ip("2001:db8::1"), ip("2001:db8::ffff:2"), "one /64");
    assert_ne!(ip("2001:db8::1"), ip("2001:db8:0:1::1"));
    assert_ne!(
        ip("::ffff:10.0.0.1"),
        ip("::ffff:10.0.0.2"),
        "IPv4-mapped: per address"
    );
    assert_eq!(ip("::ffff:10.0.0.1"), ip("10.0.0.1"));
}

#[test]
fn setup_token_compare() {
    assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", ""));
}

/// What the guard lets the built-in staff role do (its table, `needs`, with staff's permissions).
fn staff_may(m: &Method, path: &str) -> bool {
    allowed(
        &Role::Staff,
        &perms_of(&Role::Staff, &Default::default()),
        &needs(m, path),
    )
}

/// Staff: every page, but of the changes only Wake / games Save, Discard / their own password / logout.
#[test]
fn staff_rights() {
    for p in [
        "/api/status",
        "/api/machines/detail",
        "/api/vnc/view",
        "/api/logs",
        "/api/games",
    ] {
        assert!(staff_may(&Method::GET, p), "GET {p}");
    }
    for p in [
        "/api/machines/export.csv",
        "/api/machines/inventory.csv",
        "/api/images/export-file",
        "/api/users",
    ] {
        assert!(!staff_may(&Method::GET, p), "GET {p}");
    }
    for p in [
        "/api/wake",
        "/api/games/update",
        "/api/games/save",
        "/api/games/discard",
        "/api/password",
        "/api/auth/logout",
    ] {
        assert!(staff_may(&Method::POST, p), "POST {p}");
    }
    for p in [
        "/api/images/delete",
        "/api/volumes/format",
        "/api/dhcp",
        "/api/users",
        "/api/disks/broom",
        "/api/machines/update",
    ] {
        assert!(!staff_may(&Method::POST, p), "POST {p}");
    }
    assert!(!staff_may(&Method::PUT, "/api/images/upload-chunk"));
    assert!(name_ok("thu-ngan") && name_ok("admin_2"));
    assert!(!name_ok("Admin") && !name_ok("a.b") && !name_ok("") && !name_ok(&"x".repeat(33)));
}

/// Roles: the built-in staff role is exactly what staff could do before roles existed — none of the VM, golden
/// maintenance, version or restart / shut-down rights; a role the owner makes gets what it was given and nothing
/// else; and what is not a permission (accounts, roles, settings, images, machines…) stays the owner's whatever a
/// role holds. All of it decided by the guard's table, for every request.
#[test]
fn roles_and_permissions() {
    use std::collections::BTreeMap;
    let get = Method::GET;
    let post = Method::POST;
    let all: Perms = PERMS.iter().map(|(p, _)| *p).collect();
    let none = Perms::new();
    let may = |role: &Role, perms: &Perms, m: &Method, p: &str| allowed(role, perms, &needs(m, p));

    // Built-in staff: Remote, Wake, Games — and none of what the diskless work added.
    let staff = perms_of(&Role::Staff, &BTreeMap::new());
    assert_eq!(
        staff,
        [Perm::Remote, Perm::Wake, Perm::Games]
            .into_iter()
            .collect()
    );
    for p in [
        "/api/vm/start",
        "/api/vm/stop",
        "/api/versions/pin",
        "/api/diskless/maint",
        "/api/diskless/save",
        "/api/diskless/discard",
        "/api/diskless/refresh",
        "/api/onboard/start",
        "/api/onboard/cancel",
        "/api/onboard/retry",
    ] {
        assert!(!may(&Role::Staff, &staff, &post, p), "staff POST {p}");
        assert!(may(&Role::Owner, &none, &post, p), "owner POST {p}");
    }
    assert!(
        !may(&Role::Staff, &staff, &get, "/api/vm/console"),
        "the VM's screen"
    );
    assert!(!may(&Role::Staff, &staff, &get, "/vm-console"));
    assert!(
        may(&Role::Staff, &staff, &get, "/api/vm"),
        "its state: looking"
    );
    // /api/power passes the guard with Wake (turning on); restart / shut down need Power in the handler.
    assert!(may(&Role::Staff, &staff, &post, "/api/power"));
    assert_eq!(crate::power::needed_for("on"), Perm::Wake);
    for a in ["restart", "shutdown", "cancel"] {
        assert_eq!(crate::power::needed_for(a), Perm::Power, "{a}");
    }
    // The VM: games disks only → Vm or Maintain; keeping Windows changes → Maintain alone.
    assert_eq!(
        crate::vmmaint::needed_for(false),
        [Perm::Vm, Perm::Maintain]
    );
    assert_eq!(crate::vmmaint::needed_for(true), [Perm::Maintain]);

    // A role the owner made: what it was given, nothing else.
    let mut custom = BTreeMap::new();
    custom.insert(
        "night".to_string(),
        [Perm::Power, Perm::Wake].into_iter().collect::<Perms>(),
    );
    custom.insert("looker".to_string(), Perms::new());
    let night = Role::Custom("night".into());
    let np = perms_of(&night, &custom);
    assert!(may(&night, &np, &post, "/api/power") && may(&night, &np, &post, "/api/wake"));
    assert!(!may(&night, &np, &get, "/api/vnc/view"), "no Remote");
    assert!(!may(&night, &np, &post, "/api/games/save"));
    assert!(
        !may(&night, &np, &post, "/api/games/update"),
        "a games disk's update PC is picked by who may save its update"
    );
    assert!(may(&night, &np, &get, "/api/status") && may(&night, &np, &post, "/api/password"));
    let looker = Role::Custom("looker".into());
    let lp = perms_of(&looker, &custom);
    assert!(
        may(&looker, &lp, &get, "/api/machines/detail") && !may(&looker, &lp, &post, "/api/wake")
    );
    // A role that no longer exists: no permission (the account can look).
    let gone = Role::Custom("gone".into());
    assert!(perms_of(&gone, &custom).is_empty());

    // Not permissions at all: the owner's, even for a role holding every permission.
    let every = Role::Custom("every".into());
    for p in [
        "/api/users",
        "/api/users/delete",
        "/api/roles",
        "/api/roles/delete",
        "/api/config/tls",
        "/api/dhcp",
        "/api/diskless/golden",
        "/api/diskless/golden/delete",
        "/api/diskless/volume",
        "/api/diskless/room",
        "/api/versions/drop-oldest",
        "/api/versions/keep-free",
        "/api/images/delete",
        "/api/machines/update",
        "/api/machines/display",
        "/api/groups/set",
        "/api/vnc/rekey",
        "/api/volumes/format",
        "/api/some/route/added/later",
    ] {
        assert!(!may(&every, &all, &post, p), "POST {p}: owner only");
        assert!(may(&Role::Owner, &none, &post, p));
    }
    for p in [
        "/api/users",
        "/api/roles",
        "/api/machines/export.csv",
        "/api/machines/inventory.csv",
        "/api/diskless/hook/out",
    ] {
        assert!(!may(&every, &all, &get, p), "GET {p}: owner only");
    }
    assert!(!may(
        &every,
        &all,
        &Method::PUT,
        "/api/diskless/iso/upload-chunk"
    ));
    assert!(!may(&every, &all, &Method::DELETE, "/api/anything"));

    // A refusal says what is missing.
    let msg = denied(&Role::Staff, &needs(&post, "/api/versions/pin"));
    assert!(
        msg.contains("staff") && msg.contains("version each group boots"),
        "{msg}"
    );
    assert!(denied(&Role::Staff, &Need::Owner).starts_with("owner only"));

    // Roles as stored and sent: their names; the two built-in names are never a custom role's.
    assert_eq!(serde_json::to_string(&Role::Owner).unwrap(), "\"owner\"");
    assert_eq!(
        serde_json::from_str::<Role>("\"staff\"").unwrap(),
        Role::Staff
    );
    assert_eq!(serde_json::from_str::<Role>("\"night\"").unwrap(), night);
    assert_eq!(serde_json::to_string(&night).unwrap(), "\"night\"");
    assert!(serde_json::from_str::<Role>("\"Bad Role\"").is_err());
    assert!(serde_json::from_str::<Role>("\"\"").is_err());
    assert!(crate::users::role_name_ok("night-shift"));
    for n in ["owner", "staff", "Night", "a b", ""] {
        assert!(!crate::users::role_name_ok(n), "{n:?}");
    }
    assert_eq!(
        serde_json::to_string(&Perm::Maintain).unwrap(),
        "\"maintain\""
    );
}

/// An open screen (a machine's Remote view, the maintenance VM's console) is checked again while it is open: it ends
/// when the session is gone, and also when the role lost the permission it was opened with.
#[test]
fn an_open_screen_ends_with_its_permission() {
    let remote = Need::Perm(&[Perm::Remote]);
    let keeps = Need::Perm(&[Perm::Maintain]);
    let tech = |perms: &[Perm]| Who {
        name: "t".into(),
        role: Role::Custom("tech".into()),
        perms: perms.iter().copied().collect(),
    };
    assert!(still_allowed(Some(&tech(&[Perm::Remote])), &remote));
    assert!(
        !still_allowed(Some(&tech(&[Perm::Wake])), &remote),
        "the role no longer has Remote"
    );
    assert!(!still_allowed(None, &remote), "the session is gone");
    // The VM that keeps Windows changes: Vm alone was never enough, and Maintain taken away ends it.
    assert!(still_allowed(Some(&tech(&[Perm::Maintain])), &keeps));
    assert!(!still_allowed(Some(&tech(&[Perm::Vm])), &keeps));
    // The owner always; the events stream of any account as long as its session lives.
    let owner = Who {
        name: "o".into(),
        role: Role::Owner,
        perms: Perms::new(),
    };
    assert!(still_allowed(Some(&owner), &keeps) && still_allowed(Some(&tech(&[])), &Need::Any));
}

/// The confirm page of an address change is opened on the new address, where there is no session yet.
#[test]
fn address_confirm_is_public_the_rest_is_not() {
    assert!(is_public(&Method::GET, "/net-confirm") && is_public(&Method::GET, "/net-confirm.js"));
    assert!(is_public(&Method::POST, "/api/hostnet/confirm"));
    assert!(
        !is_public(&Method::POST, "/api/hostnet/apply") && !is_public(&Method::GET, "/api/hostnet")
    );
    assert!(matches!(
        needs(&Method::POST, "/api/hostnet/apply"),
        Need::Owner
    ));
}

#[test]
fn permission_catalog_has_unique_canonical_ids() {
    let mut ids = std::collections::BTreeSet::new();
    let mut values = Permissions::new();
    for entry in permissions::CATALOG {
        assert!(ids.insert(entry.id), "duplicate ID {}", entry.id);
        assert!(
            values.insert(entry.permission),
            "duplicate permission {}",
            entry.id
        );
        assert!(!entry.description.is_empty());
        let value = serde_json::to_value(entry.permission).unwrap();
        assert_eq!(value, entry.id);
        assert_eq!(
            serde_json::from_value::<Permission>(value).unwrap(),
            entry.permission
        );
    }
    for invalid in [
        "wake",
        "power",
        "machines:control",
        "games:wake",
        "vm:delete",
        "machines:*",
    ] {
        assert!(serde_json::from_value::<Permission>(serde_json::json!(invalid)).is_err());
    }
}

#[test]
fn v2_key_grants_are_explicit_independent_and_validated() {
    use permissions::{ApiKeyGrants, Principal};
    let wake = Permission::Machines(MachineAction::Wake);
    let power = Permission::Machines(MachineAction::Power);
    let empty = Principal::ApiKey(ApiKeyGrants::default());
    assert!(!empty.can(Permission::MACHINES_READ));
    for (id, allowed, denied) in [
        ("machines:wake", wake, power),
        ("machines:power", power, wake),
    ] {
        let grants: ApiKeyGrants = serde_json::from_value(serde_json::json!([id])).unwrap();
        assert_eq!(
            serde_json::to_value(&grants).unwrap(),
            serde_json::json!([id])
        );
        let key = Principal::ApiKey(grants);
        assert!(key.can(allowed));
        assert!(!key.can(denied));
        assert!(!key.can(Permission::MACHINES_READ));
    }
    for invalid in [
        r#"["machines:read","machines:read"]"#,
        r#"["wake"]"#,
        "null",
    ] {
        assert!(
            serde_json::from_str::<ApiKeyGrants>(invalid).is_err(),
            "{invalid}"
        );
    }
}

#[test]
fn built_in_roles_preserve_access() {
    let account = |role| {
        permissions::Principal::from(&Who {
            name: "test".into(),
            perms: perms_of(&role, &Default::default()),
            role,
        })
    };
    let staff = account(Role::Staff);
    let expected = [
        "machines:read",
        "remote:view",
        "machines:wake",
        "games:set-update-machine",
        "games:save",
        "games:discard",
    ];
    assert_eq!(effective_grants(&staff), expected.into_iter().collect());
    let owner = account(Role::Owner);
    assert!(
        permissions::CATALOG
            .iter()
            .all(|entry| owner.can(entry.permission))
    );
}

fn effective_grants(account: &permissions::Principal) -> std::collections::BTreeSet<&'static str> {
    permissions::CATALOG
        .iter()
        .filter(|entry| account.can(entry.permission))
        .map(|entry| entry.id)
        .collect()
}

#[test]
fn legacy_mapping_matches_v1_for_all_roles() {
    // Keep the expected IDs independent of the production mapping.
    let cases: &[(&str, &[&str])] = &[
        ("remote", &["remote:view"]),
        ("wake", &["machines:wake"]),
        ("power", &["machines:power"]),
        (
            "games",
            &["games:set-update-machine", "games:save", "games:discard"],
        ),
        ("vm", &["vm:start", "vm:stop", "vm:console"]),
        (
            "maintain",
            &[
                "vm:start",
                "vm:stop",
                "vm:console",
                "diskless:maint",
                "diskless:save",
                "diskless:discard",
                "diskless:rebuild",
                "onboard:start",
                "onboard:cancel",
                "onboard:retry",
            ],
        ),
        ("versions", &["versions:pin"]),
    ];
    assert_eq!(cases.len(), PERMS.len());
    let all: Perms = serde_json::from_value(serde_json::json!(
        cases.iter().map(|(id, _)| id).collect::<Vec<_>>()
    ))
    .unwrap();
    assert_eq!(all, PERMS.map(|(perm, _)| perm).into_iter().collect());
    for mask in 0..(1usize << cases.len()) {
        let mut stored = Vec::new();
        let mut expected = std::collections::BTreeSet::from(["machines:read"]);
        for (bit, &(legacy, grants)) in cases.iter().enumerate() {
            if mask & (1 << bit) != 0 {
                stored.push(legacy);
                expected.extend(grants.iter().copied());
            }
        }
        let account = permissions::Principal::from(&Who {
            name: "test".into(),
            role: Role::Custom("operator".into()),
            perms: serde_json::from_value(serde_json::json!(stored)).unwrap(),
        });
        assert_eq!(effective_grants(&account), expected, "role {stored:?}");

        let maintain = stored.contains(&"maintain");
        let vm = stored.contains(&"vm") || maintain;
        for action in [VmAction::Start, VmAction::Stop, VmAction::Console] {
            assert_eq!(
                account.can_use_vm(action, false),
                vm,
                "{stored:?} {action:?} discard"
            );
            assert_eq!(
                account.can_use_vm(action, true),
                maintain,
                "{stored:?} {action:?} keep"
            );
        }
    }
}

#[test]
fn legacy_ids_are_only_accepted_at_the_account_boundary() {
    for (perm, _) in PERMS {
        let stored = serde_json::json!([perm]);
        let perms: Perms = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(perms, Perms::from([perm]));
        assert!(serde_json::from_value::<permissions::ApiKeyGrants>(stored).is_err());
    }
    assert!(serde_json::from_str::<Perms>(r#"["unknown"]"#).is_err());
}

#[test]
fn admin_covers_exactly_one_resource() {
    for admin in permissions::CATALOG {
        let Some(resource) = admin.id.strip_suffix(":admin") else {
            continue;
        };
        let account = permissions::Principal::Account(Permissions::from([admin.permission]));
        for entry in permissions::CATALOG {
            assert_eq!(
                account.can(entry.permission),
                entry.id.split_once(':').unwrap().0 == resource,
                "{} checking {}",
                admin.id,
                entry.id
            );
        }
    }
}

#[test]
fn a_password_that_was_given_counts_for_a_while() {
    let all = std::collections::BTreeMap::from([("s".to_string(), 100)]);
    assert!(super::gave_it(&all, "s", 99));
    assert!(!super::gave_it(&all, "s", 100));
    assert!(!super::gave_it(&all, "other", 1));
}
