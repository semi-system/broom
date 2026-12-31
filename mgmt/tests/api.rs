// The web admin's HTTP contract: first-run setup, sessions and the login throttle, the Host check, security headers,
// and the input checks of the main forms (network, images, machines).
mod common;

use common::clients::Http;
use common::*;
use serde_json::json;

#[test]
fn v2_docs_when_enabled() {
    sandbox("v2_docs_when_enabled", || {
        let home = Home::new("v2-docs");
        let _srv = Server::start_bin(
            &home,
            std::path::Path::new(env!("CARGO_BIN_EXE_bootrom-mgmt")),
            &[],
            &[("BROOM_API_DOCS", "1")],
        );
        let anon = Http::new();
        assert_eq!(
            anon.get("/api/v2/health/database").json(),
            json!({"status":"ok"})
        );
        let nav = anon.request("GET", "/v2/docs", &[("Accept", "text/html")], b"");
        assert_eq!((nav.status, nav.header("location")), (303, Some("/login")));
        assert_eq!(anon.get("/v2/docs/openapi.yaml").status, 401);
        let module = "/v2/docs/spec/api-keys.yaml";
        assert_eq!(anon.get(module).status, 401);
        let owner = admin(&home);
        assert_eq!(
            owner.get(module).text(),
            include_str!("../../api/v2/spec/api-keys.yaml")
        );
        let page = owner.get("/v2/docs");
        assert_eq!(page.status, 200);
        assert!(
            page.text()
                .contains("data-spec-url=\"/v2/docs/openapi.yaml\"")
        );
        assert_eq!(owner.get("/api-docs/init.js").status, 200);
        let spec = owner.get("/v2/docs/openapi.yaml");
        assert_eq!(spec.status, 200);
        assert_eq!(spec.header("content-type"), Some("application/yaml"));
        let doc: serde_json::Value = serde_yaml_ng::from_str(&spec.text()).unwrap();
        assert_eq!(
            doc["paths"]["/api/v2/api-keys"]["post"]["operationId"],
            "createApiKey"
        );
    });
}

#[test]
fn api_contract() {
    sandbox("api_contract", || {
        let home = Home::new("api");
        let _srv = Server::start(&home);
        let anon = Http::new();

        // First run: no password yet; setting it needs the token from the server log.
        let st = anon.get("/api/auth/status").json();
        assert_eq!(
            (st["configured"].as_bool(), st["authed"].as_bool()),
            (Some(false), Some(false))
        );
        assert_eq!(
            anon.post(
                "/api/auth/setup",
                &json!({"user": "admin", "cred": pw::seal(&pw::setup_key("nope"), "admin", PASSWORD)})
            )
            .status,
            403
        );
        assert_eq!(
            anon.post(
                "/api/auth/hello",
                &json!({"user": "admin", "cnonce": "00112233445566778899aabbccddeeff"})
            )
            .status,
            409,
            "nothing to log in to"
        );
        let h = admin(&home);
        assert_eq!(
            anon.post(
                "/api/auth/setup",
                &json!({"user": "admin", "cred": pw::seal(&pw::setup_key("x"), "admin", PASSWORD)})
            )
            .status,
            409
        );
        assert_eq!(h.get("/api/auth/status").json()["authed"], true);

        // Sessions: data needs one, boot endpoints don't; a page navigation is sent to /login.
        assert_eq!(anon.get("/api/status").status, 401);
        assert_eq!(h.get("/api/status").status, 200);
        assert_eq!(anon.get("/boot.ipxe").status, 200);
        let nav = anon.request("GET", "/machines", &[("Accept", "text/html")], b"");
        assert_eq!((nav.status, nav.header("location")), (303, Some("/login")));

        // Common network-card drivers, on a server without internet: refused with the reason, nothing half added.
        assert_eq!(anon.post("/api/drivers/nic-common", &json!({})).status, 401);
        let r = h.post("/api/drivers/nic-common", &json!({}));
        assert_eq!(r.status, 400);
        assert!(r.text().contains("nic-realtek: download"), "{}", r.text());
        assert_eq!(h.get("/api/drivers").json(), json!([]));

        // The API: its OpenAPI document and the Swagger UI page over it — for a signed-in account, like every page.
        assert_eq!(anon.get("/api/openapi.json").status, 401);
        let doc = h.get("/api/openapi.json");
        assert_eq!(doc.status, 200);
        let doc = doc.json();
        assert!(doc["paths"]["/api/status"]["get"].is_object());
        assert_eq!(
            doc["paths"]["/boot.ipxe"]["get"]["x-broom-access"],
            "public"
        );
        assert_eq!(doc["paths"]["/api/users"]["get"]["x-broom-access"], "owner");
        assert!(doc["paths"].get("/api/v2/health").is_none());
        assert_eq!(h.get("/v2/docs").status, 404);
        assert_eq!(h.get("/v2/docs/openapi.yaml").status, 404);
        let nav = anon.request("GET", "/api-docs", &[("Accept", "text/html")], b"");
        assert_eq!((nav.status, nav.header("location")), (303, Some("/login")));
        let page = h.get("/api-docs");
        assert_eq!(page.status, 200);
        assert!(page.text().contains("/api-docs/swagger-ui-bundle.js"));
        for (f, ctype) in [
            ("swagger-ui.css", "text/css"),
            ("swagger-ui-bundle.js", "text/javascript"),
            ("init.js", "text/javascript"),
        ] {
            let r = h.get(&format!("/api-docs/{f}"));
            assert_eq!(r.status, 200, "{f}");
            assert!(
                r.header("content-type")
                    .is_some_and(|c| c.starts_with(ctype)),
                "{f}"
            );
            assert!(!r.body.is_empty(), "{f}");
        }
        assert_eq!(h.get("/api-docs/nope.js").status, 404);
        let forged = Http {
            cookie: Some("broom_session=99999999999.00ff".into()),
            ..Http::new()
        };
        let health = anon.get("/api/v2/health");
        assert_eq!(health.header("cache-control"), Some("no-store"));
        let report = health.json();
        match report["status"].as_str() {
            Some("ok" | "degraded") => assert_eq!(health.status, 200),
            Some("unavailable") => assert_eq!(health.status, 503),
            _ => panic!("invalid health report: {report}"),
        }
        let components = report["components"].as_object().unwrap();
        assert_eq!(components.len(), 9);
        assert_eq!(components["cluster"], "disabled");
        for (name, status) in components {
            let part = anon.get(&format!("/api/v2/health/{name}"));
            assert_eq!(part.header("cache-control"), Some("no-store"));
            assert_eq!(part.status, if status == "unavailable" { 503 } else { 200 });
            assert_eq!(part.json(), json!({"status": status}));
        }
        assert_eq!(report["components"]["database"], "ok");
        assert_eq!(report["components"]["https"], "disabled");
        let forged_health = forged.get("/api/v2/health");
        assert_eq!(forged_health.status, health.status);
        assert_eq!(forged_health.json(), report);
        let wrong_host = anon.request("GET", "/api/v2/health", &[("Host", "other.example")], b"");
        assert_eq!(wrong_host.status, 421);
        assert_eq!(
            forged.get("/api/status").status,
            401,
            "unknown session refused"
        );

        // DNS rebinding: a foreign Host name is refused even with a session; IP literals and localhost pass.
        assert_eq!(
            h.request("GET", "/api/status", &[("Host", "evil.example")], b"")
                .status,
            421
        );
        assert_eq!(
            h.request("GET", "/api/status", &[("Host", "localhost:80")], b"")
                .status,
            200
        );

        let r = anon.get("/login");
        assert!(
            r.header("content-security-policy")
                .is_some_and(|c| c.contains("script-src 'self'"))
        );
        assert_eq!(r.header("x-frame-options"), Some("DENY"));

        // Network: refused unless complete and real; nothing saved on a refusal.
        let net = |v: serde_json::Value| h.post("/api/dhcp", &v).status;
        assert_eq!(
            net(json!({"mode": "full", "iface": "nope0"})),
            400,
            "unknown interface"
        );
        assert_eq!(
            net(json!({"mode": "full", "iface": SRV_IF, "server_ip": SRV})),
            400,
            "no gateway/DNS"
        );
        assert_eq!(net(json!({"server_ip": "10.0.0.1\nx"})), 400, "injection");
        assert_eq!(
            net(json!({"mode": "off", "server_ip": "192.0.2.7"})),
            400,
            "not our address"
        );
        assert_eq!(
            h.get("/api/dhcp").json()["server_ip"]
                .as_str()
                .unwrap_or(""),
            "",
            "nothing saved"
        );
        configure_network(&h);
        assert_eq!(h.get("/api/dhcp").json()["server_ip"], SRV);

        // Images: name + os checked, listed, deleted.
        let img = |v: serde_json::Value| h.post("/api/images", &v);
        assert_eq!(img(json!({"name": "../x", "os": "linux"})).status, 400);
        assert_eq!(img(json!({"name": "a", "os": "dos"})).status, 400);
        let id = img(json!({"name": "web1", "os": "windows"})).json()["id"]
            .as_i64()
            .unwrap();
        assert_eq!(
            img(json!({"name": "web1", "os": "windows"})).status,
            400,
            "duplicate name"
        );
        assert!(h.get("/api/images").text().contains("\"web1\""));
        assert_eq!(
            h.post("/api/images/upload-done", &json!({"name": "web1"}))
                .status,
            400,
            "no upload started"
        );
        assert_eq!(h.post("/api/images/delete", &json!({"id": id})).status, 200);
        assert!(!h.get("/api/images").text().contains("\"web1\""));

        // Machines: MAC normalized, duplicates and bad hostnames refused, CSV export.
        let add = |v: serde_json::Value| h.post("/api/machines", &v).status;
        assert_eq!(
            add(json!({"mac": "52-54-00-AA-BB-CC", "hostname": "pc-a"})),
            200
        );
        assert_eq!(add(json!({"mac": "52:54:00:aa:bb:cc"})), 400, "same MAC");
        assert_eq!(add(json!({"mac": "zz:54:00:aa:bb:cd"})), 400, "bad MAC");
        assert_eq!(
            add(json!({"mac": "52:54:00:aa:bb:cd", "hostname": "<b>"})),
            400,
            "bad hostname"
        );
        let csv = h.get("/api/machines/export.csv").text();
        assert!(
            csv.contains("52:54:00:aa:bb:cc") && csv.contains("pc-a"),
            "{csv}"
        );

        // Accounts (users.rs) and sessions (auth.rs): staff rights, an owner always left, a session ends on logout (a
        // copy of its cookie too), on a password reset and with its account; a role change applies at once. Passwords
        // never cross the network: a new one comes sealed with the owner's session key, signing in is the handshake.
        let as_user =
            |u: &str, p: &str| pw::sign_in(u, p).unwrap_or_else(|s| panic!("login {u}: {s}"));
        let sk = h.sk.unwrap();
        let set = |v: serde_json::Value| h.post("/api/users", &v).status;
        let cred = |name: &str, p: &str| pw::seal(&sk, name, p);
        assert_eq!(
            set(json!({"name": "staff1", "role": "staff"})),
            400,
            "a new account needs a password"
        );
        assert_eq!(
            set(
                json!({"name": "staff1", "role": "staff", "cred": pw::seal(&[9u8; 32], "staff1", "x-x-x-x-x")})
            ),
            400,
            "sealed with another key"
        );
        assert_eq!(
            set(json!({"name": "staff1", "role": "staff", "cred": cred("staff2", "staff-pass-1")})),
            400,
            "sealed for another account"
        );
        assert_eq!(
            set(
                json!({"name": "Bad Name", "role": "staff", "cred": cred("bad name", "long-enough")})
            ),
            400
        );
        assert_eq!(
            set(json!({"name": "staff1", "role": "staff", "cred": cred("staff1", "staff-pass-1")})),
            200
        );
        assert_eq!(
            pw::sign_in("staff1", "wrong-pass").err(),
            Some(401),
            "wrong password"
        );
        let s = as_user("staff1", "staff-pass-1");
        assert_eq!(s.get("/api/status").status, 200, "staff can look");
        assert_eq!(s.get("/api/users").status, 403, "not at the accounts");
        assert_eq!(
            s.post("/api/users", &json!({"name": "x", "role": "owner"}))
                .status,
            403
        );
        assert_eq!(
            s.post("/api/images", &json!({"name": "s", "os": "linux"}))
                .status,
            403
        );
        let copy = Http {
            cookie: s.cookie.clone(),
            ..Http::new()
        };
        assert_eq!(s.post("/api/auth/logout", &json!({})).status, 200);
        assert_eq!(copy.get("/api/status").status, 401, "ended on the server");
        let s = as_user("staff1", "staff-pass-1");
        // Their own password: a fresh handshake with the current one, the new one sealed with its key.
        let a = s
            .post(
                "/api/auth/hello",
                &json!({"user": "staff1", "cnonce": "0123456789abcdef0123456789abcdef"}),
            )
            .json();
        let (c, st, _) = pw::keys(
            "staff-pass-1",
            &pw::unhex(a["salt"].as_str().unwrap()),
            a["iter"].as_u64().unwrap() as u32,
        );
        let t = format!(
            "broom-login|staff1|0123456789abcdef0123456789abcdef|{}",
            a["snonce"].as_str().unwrap()
        );
        let proof = pw::hex(&std::array::from_fn::<u8, 32, _>(|i| {
            c[i] ^ pw::mac(&st, t.as_bytes())[i]
        }));
        let hsk = pw::mac(&c, format!("session|{t}").as_bytes());
        assert_eq!(
            s.post(
                "/api/password",
                &json!({"hs": a["hs"], "proof": proof, "cred": pw::seal(&hsk, "staff1", "staff-pass-own")})
            )
            .status,
            200
        );
        let s = as_user("staff1", "staff-pass-own");
        assert_eq!(
            set(json!({"name": "staff1", "role": "staff", "cred": cred("staff1", "staff-pass-2")})),
            200
        );
        assert_eq!(s.get("/api/status").status, 401, "password reset");
        let s = as_user("staff1", "staff-pass-2");
        assert_eq!(
            set(json!({"name": "admin", "role": "staff"})),
            400,
            "an owner must be left"
        );
        assert_eq!(
            h.post("/api/users/delete", &json!({"name": "admin"}))
                .status,
            400,
            "not yourself"
        );
        assert_eq!(
            set(json!({"name": "admin", "role": "owner", "cred": cred("admin", "new-admin-pass")})),
            400,
            "your own password: Change password, not a reset that ends your session"
        );
        assert_eq!(h.get("/api/status").status, 200, "still signed in");
        assert_eq!(set(json!({"name": "staff1", "role": "owner"})), 200);
        assert_eq!(s.get("/api/users").status, 200, "now an owner");
        assert_eq!(
            h.post("/api/users/delete", &json!({"name": "staff1"}))
                .status,
            200
        );
        assert_eq!(s.get("/api/status").status, 401, "account deleted");
        assert_eq!(h.get("/api/status").status, 200);

        // Roles (users.rs / auth.rs): what a role allows is decided by the server for every request — these calls go
        // straight to the API, no page in between. Built-in staff: none of the VM / golden / version / restart rights.
        assert_eq!(
            set(json!({"name": "st", "role": "staff", "cred": cred("st", "staff-pass-9")})),
            200
        );
        let st = as_user("st", "staff-pass-9");
        assert_eq!(
            st.get("/api/auth/status").json()["perms"],
            json!(["remote", "wake", "games"])
        );
        for (path, body) in [
            (
                "/api/vm/start",
                json!({"golden": "w11", "games": [], "keep": false}),
            ),
            (
                "/api/vm/start",
                json!({"golden": "w11", "games": [], "keep": true}),
            ),
            ("/api/vm/stop", json!({"force": true})),
            (
                "/api/versions/pin",
                json!({"kind": "golden", "name": "w11", "group": "g", "ver": 1}),
            ),
            ("/api/diskless/save", json!({"name": "w11"})),
            (
                "/api/diskless/maint",
                json!({"name": "w11", "machine": null}),
            ),
            ("/api/onboard/start", json!({"golden": "w11", "machine": 1})),
            ("/api/power", json!({"action": "restart", "ids": []})),
            ("/api/power", json!({"action": "shutdown", "ids": []})),
            ("/api/roles", json!({"name": "mine", "perms": ["maintain"]})),
            ("/api/diskless/room", json!({"pc_gb": 0, "free_pct": 0})),
            ("/api/diskless/windows", json!({"block_update": false})),
            ("/api/versions/keep-free", json!({"keep": true})),
        ] {
            let r = st.post(path, &body);
            assert_eq!(r.status, 403, "staff POST {path} {body}: {}", r.text());
        }
        assert_eq!(st.get("/api/vm/console").status, 403, "the VM's screen");
        assert_eq!(st.get("/api/roles").status, 403);
        // …and what staff always could: turning machines on passes (nothing selected: a plain answer, not 403).
        assert_ne!(
            st.post("/api/power", &json!({"action": "on", "ids": []}))
                .status,
            403
        );
        assert_eq!(st.get("/api/vm").status, 200, "looking at the VM's state");

        // Windows on the machines (Diskless page): everything on until the owner turns one off; staff changed nothing.
        let win = || h.get("/api/diskless").json()["windows"].clone();
        let all_on = json!({"block_update": true, "block_browser_update": true, "block_driver_search": true,
                            "games_first": true, "defender_skip_games": false, "firewall_off": false,
                            "uac_no_prompt": false, "game_mode": false});
        assert_eq!(win(), all_on);
        let mut one_off = all_on.clone();
        one_off["block_browser_update"] = json!(false);
        assert_eq!(h.post("/api/diskless/windows", &one_off).status, 200);
        assert_eq!(win(), one_off);
        assert_eq!(h.post("/api/diskless/windows", &all_on).status, 200);
        assert_eq!(win(), all_on);
        // Defender and the games drives: told to broom-games.ps1 with its list, as a header.
        let skip = || {
            anon.get("/api/games/for")
                .header("x-broom-defender-skip")
                .map(str::to_string)
        };
        assert_eq!(skip().as_deref(), Some("0"));
        let mut defender = all_on.clone();
        defender["defender_skip_games"] = json!(true);
        assert_eq!(h.post("/api/diskless/windows", &defender).status, 200);
        assert_eq!(skip().as_deref(), Some("1"));
        assert_eq!(h.post("/api/diskless/windows", &all_on).status, 200);

        // The Maintenance page is one of the app's pages, and what its lists and the Machines page's pick from.
        assert!(
            h.get("/ui/maintenance")
                .text()
                .contains("id=\"page-maintenance\"")
        );
        assert_eq!(
            h.get("/api/machines/modes").json(),
            json!({"modes": {}}),
            "no machine has sent its hardware list"
        );
        // The network-boot driver guard reports from a maintenance session only: anyone else changes nothing.
        assert_eq!(
            anon.post(
                "/api/diskless/client/boot-cards",
                &json!({"start": true, "ok": ["rt640x64"]})
            )
            .status,
            403
        );
        // A games disk's update PC is picked by who may save its update (no such disk here: a plain answer, not 403).
        assert_ne!(
            st.post("/api/games/update", &json!({"name": "nope", "id": null}))
                .status,
            403
        );

        // A role the owner makes: its permissions, and nothing else; built-in names and unknown roles refused.
        let role = |v: serde_json::Value| h.post("/api/roles", &v);
        assert_eq!(
            role(json!({"name": "owner", "perms": []})).status,
            400,
            "built in"
        );
        assert_eq!(
            role(json!({"name": "staff", "perms": ["power"]})).status,
            400,
            "built in"
        );
        assert_eq!(
            role(json!({"name": "night", "perms": ["bogus"]})).status,
            422,
            "no such permission"
        );
        assert_eq!(
            set(json!({"name": "nt", "role": "night", "cred": cred("nt", "night-pass-9")})),
            400,
            "a role that does not exist yet"
        );
        assert_eq!(
            role(json!({"name": "night", "perms": ["power", "versions"]})).status,
            200
        );
        assert_eq!(
            set(json!({"name": "nt", "role": "night", "cred": cred("nt", "night-pass-9")})),
            200
        );
        let nt = as_user("nt", "night-pass-9");
        assert_eq!(
            nt.get("/api/auth/status").json(),
            json!({"configured": true, "authed": true, "user": "nt", "role": "night", "perms": ["power", "versions"], "primary": null})
        );
        // Power: restart yes (not 403), turning on no (it has no Wake); versions yes; the rest no.
        assert_ne!(
            nt.post("/api/power", &json!({"action": "restart", "ids": []}))
                .status,
            403
        );
        assert_eq!(
            nt.post("/api/power", &json!({"action": "on", "ids": []}))
                .status,
            403
        );
        assert_eq!(
            nt.post("/api/wake", &json!({"mac": "52:54:00:aa:bb:cc"}))
                .status,
            403
        );
        assert_ne!(
            nt.post(
                "/api/versions/pin",
                &json!({"kind": "golden", "name": "nope", "group": "g", "ver": null})
            )
            .status,
            403
        );
        assert_eq!(nt.get("/api/vnc/view").status, 403, "no Remote");
        assert_eq!(
            nt.post("/api/games/save", &json!({"name": "x"})).status,
            403
        );
        assert_eq!(
            nt.post(
                "/api/vm/start",
                &json!({"golden": "w11", "games": [], "keep": false})
            )
            .status,
            403
        );
        assert_eq!(
            nt.post("/api/users", &json!({"name": "x", "role": "owner"}))
                .status,
            403
        );
        assert_eq!(nt.get("/api/status").status, 200, "looking");
        // A change of the role counts at the account's next request, with no new sign-in.
        assert_eq!(role(json!({"name": "night", "perms": ["vm"]})).status, 200);
        assert_eq!(
            nt.post("/api/power", &json!({"action": "restart", "ids": []}))
                .status,
            403
        );
        // The VM for games disks: allowed now (it fails for another reason here, not 403); keeping Windows
        // changes stays Maintain's.
        assert_ne!(
            nt.post(
                "/api/vm/start",
                &json!({"golden": "w11", "games": [], "keep": false})
            )
            .status,
            403
        );
        assert_eq!(
            nt.post(
                "/api/vm/start",
                &json!({"golden": "w11", "games": [], "keep": true})
            )
            .status,
            403
        );
        // The roles as the owner sees them; one in use cannot be deleted.
        let ro = h.get("/api/roles").json();
        let names: Vec<&str> = ro["roles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["owner", "staff", "night"]);
        assert_eq!(ro["roles"][1]["perms"], json!(["remote", "wake", "games"]));
        assert_eq!(
            ro["roles"][2],
            json!({"name": "night", "builtin": false, "perms": ["vm"], "users": 1})
        );
        assert_eq!(ro["perms"].as_array().unwrap().len(), 7);
        assert_eq!(
            h.post("/api/roles/delete", &json!({"name": "night"}))
                .status,
            400,
            "in use"
        );
        assert_eq!(
            h.post("/api/roles/delete", &json!({"name": "staff"}))
                .status,
            400,
            "built in"
        );
        for u in ["nt", "st"] {
            assert_eq!(h.post("/api/users/delete", &json!({"name": u})).status, 200);
        }
        assert_eq!(
            h.post("/api/roles/delete", &json!({"name": "night"}))
                .status,
            200
        );
        assert_eq!(nt.get("/api/status").status, 401);

        // Login throttle: 5 free wrong proofs, then this IP is locked out (1 s, doubling) → 429.
        let wrong = || pw::sign_in("admin", "wrong-pass").err();
        for _ in 0..4 {
            assert_eq!(wrong(), Some(401));
        }
        assert!(
            (0..4).any(|_| wrong() == Some(429)),
            "locked out after 5 wrong passwords"
        );
    });
}

/// HTTPS for the web admin (tls.rs): a self-signed certificate made at first start; on plain HTTP the admin pages are
/// sent to https://, the admin API refused, the machines' paths served; the session cookie is Secure; an uploaded
/// certificate takes over at once (no restart), a bad one is refused; a new self-signed one on request; HTTPS can be
/// turned off for the admin pages.
#[test]
fn https_admin() {
    sandbox("https_admin", || {
        let home = Home::new("https");
        let _srv = Server::start_with(&home, &["--https-port", "443"]);
        let anon = Http::new();

        // What the capture tool reads first (public, plain HTTP): where HTTPS listens — and nothing to trust: no
        // certificate is handed out over plain HTTP (the old path for it is gone).
        let t = anon.get("/api/tls/port").json();
        assert_eq!(t, json!({"port": 443}));
        assert_ne!(anon.get("/api/tls/cert").status, 200);
        let cert = std::fs::read_to_string(home.0.join("tls/cert.pem")).unwrap();
        assert!(cert.starts_with("-----BEGIN CERTIFICATE-----"));

        // Plain HTTP: pages → https://, the sign-in API refused, the machines' paths served.
        let nav = anon.request("GET", "/machines?x=1", &[("Accept", "text/html")], b"");
        assert_eq!(
            (nav.status, nav.header("location")),
            (308, Some(format!("https://{SRV}/machines?x=1").as_str()))
        );
        assert_eq!(
            anon.get("/login").header("location"),
            Some(format!("https://{SRV}/login").as_str())
        );
        let hello = json!({"user": "admin", "cnonce": "00112233445566778899aabbccddeeff"});
        assert_eq!(anon.post("/api/auth/hello", &hello).status, 403);
        assert_eq!(anon.get("/boot.ipxe").status, 200);
        let script = anon.get("/broom-diskless.ps1");
        assert_eq!(script.status, 200);
        assert!(
            script.text().contains("broom\\base-hook.ps1"),
            "a machine building its base runs the golden's own hook"
        );
        assert!(
            script
                .text()
                .contains(r"$qos = 'SYSTEM\CurrentControlSet\Services\Psched'")
                && script.text().contains("DelayForNetworkAtBoot 3"),
            "Windows does not wait 40 s for the network at every boot; a delay of 0 makes it hang"
        );

        // HTTPS, trusting exactly that certificate (by the server's IP): sign in there; the cookie is Secure.
        let tls = Http::tls(&cert);
        let h = admin_via(&home, &tls);
        assert_eq!(h.get("/api/auth/status").json()["authed"], true);
        let r = tls.post("/api/auth/hello", &hello);
        assert_eq!(r.status, 200, "{}", r.text());
        let r = h.get("/login");
        assert!(
            r.header("content-security-policy").is_some(),
            "security headers on HTTPS too"
        );

        // That session on plain HTTP: not served (a browser would not even send it: Secure).
        let leaked = Http {
            cookie: h.cookie.clone(),
            ..Http::new()
        };
        assert_eq!(leaked.get("/api/status").status, 308);
        assert_eq!(
            leaked
                .post("/api/power", &json!({"action": "restart", "ids": []}))
                .status,
            403
        );
        // …and no header opens it (the capture tool once said "I cannot check the certificate" this way).
        let tool = leaked.request("GET", "/api/status", &[("X-Broom-Tool", "capture")], b"");
        assert_eq!(tool.status, 308);
        let tool = leaked.request(
            "POST",
            "/api/auth/hello",
            &[
                ("X-Broom-Tool", "capture"),
                ("Content-Type", "application/json"),
            ],
            hello.to_string().as_bytes(),
        );
        assert_eq!(tool.status, 403);

        let v2_machines = "/api/v2/machines";
        let issue_key = |grants: serde_json::Value| {
            let r = h.post(
                "/api/v2/api-keys",
                &json!({
                    "name": "transport test",
                    "grants": grants,
                    "allowedCidrs": [format!("{CLI}/32")],
                    "expiresAt": null
                }),
            );
            assert_eq!(r.status, 201, "{}", r.text());
            r.json()["apiKey"].as_str().unwrap().to_owned()
        };
        let token = issue_key(json!(["machines:read"]));
        let limited_token = issue_key(json!([]));
        let key_request = |client: &Http, token: &str| {
            client.request(
                "GET",
                v2_machines,
                &[("Authorization", &format!("Bearer {token}"))],
                b"",
            )
        };
        assert_eq!(h.get(v2_machines).status, 200);
        assert_eq!(key_request(&tls, &token).status, 200);
        assert_eq!(key_request(&anon, &token).json()["code"], "https_required");
        let spoofed = leaked.request("GET", v2_machines, &[("X-Forwarded-Proto", "https")], b"");
        assert_eq!(spoofed.status, 403);
        assert_eq!(spoofed.json()["code"], "https_required");
        assert!(matches!(anon.get("/api/v2/health").status, 200 | 503));

        // The System page's view: a self-signed certificate, its fingerprint, its end (≤ 825 days away).
        let c = h.get("/api/config/tls").json();
        assert_eq!(
            (
                c["kind"].as_str(),
                c["https"].as_bool(),
                c["listening"].as_bool()
            ),
            (Some("self-signed"), Some(true), Some(true))
        );
        let fp = |pem: &str| {
            use sha2::Digest;
            use tokio_rustls::rustls::pki_types::{CertificateDer, pem::PemObject};
            let der = CertificateDer::from_pem_slice(pem.as_bytes()).unwrap();
            sha2::Sha256::digest(der.as_ref())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        };
        assert_eq!(c["sha256"].as_str(), Some(fp(&cert).as_str()));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let until = c["until"].as_u64().unwrap();
        assert!(
            until > now + 800 * 86400 && until <= now + 825 * 86400,
            "{c}"
        );
        assert!(
            c["names"].as_array().unwrap().iter().any(|n| n == SRV),
            "made for the server's address: {c}"
        );

        // Your own certificate (made here for the server's address): in use at once, the old one no longer served.
        let mut p = rcgen::CertificateParams::new(vec![SRV.to_string()]).unwrap();
        p.distinguished_name
            .push(rcgen::DnType::CommonName, "venue test");
        let k = rcgen::KeyPair::generate().unwrap();
        let mine = p.self_signed(&k).unwrap();
        let (mine_pem, mine_key) = (mine.pem(), k.serialize_pem());
        let other_key = rcgen::KeyPair::generate().unwrap().serialize_pem();
        let r = h.post(
            "/api/config/tls",
            &json!({"cert": mine_pem, "key": other_key}),
        );
        assert_eq!(r.status, 400, "a key of another certificate: {}", r.text());
        assert_eq!(
            h.post("/api/config/tls", &json!({"cert": mine_pem})).status,
            400,
            "the key too"
        );
        let r = h.post(
            "/api/config/tls",
            &json!({"cert": mine_pem, "key": mine_key}),
        );
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(r.json()["kind"], "uploaded");
        assert_eq!(r.json()["sha256"].as_str(), Some(fp(&mine_pem).as_str()));
        let h2 = Http {
            cookie: h.cookie.clone(),
            ..Http::tls(&mine_pem)
        };
        assert_eq!(
            h2.get("/api/status").status,
            200,
            "the new one serves, same session"
        );
        let old = tls.handshake();
        assert!(old.is_err(), "the old certificate is gone: {old:?}");
        assert_eq!(anon.get("/api/tls/port").json(), json!({"port": 443}));
        assert!(std::fs::read_to_string(home.0.join("tls/cert.pem")).unwrap() == mine_pem);
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(home.0.join("tls/key.pem"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode, 0o600, "the key: root only");

        // A new self-signed certificate on request: a new fingerprint, pinned again by the tool.
        let r = h2.post("/api/config/tls", &json!({"self_signed": true}));
        assert_eq!(r.status, 200, "{}", r.text());
        let again = std::fs::read_to_string(home.0.join("tls/cert.pem")).unwrap();
        assert_ne!(fp(&again), fp(&cert));
        let h3 = Http {
            cookie: h.cookie.clone(),
            ..Http::tls(&again)
        };
        assert_eq!(h3.get("/api/status").status, 200);

        // HTTPS off for the admin pages: plain HTTP serves them again (the tool is told port 0); back on.
        assert_eq!(
            h3.post("/api/config/tls", &json!({"https": false})).status,
            200
        );
        assert_eq!(leaked.get("/api/status").status, 200);
        assert_eq!(leaked.get(v2_machines).status, 200);
        assert_eq!(key_request(&anon, &token).status, 200);
        assert_eq!(anon.get(v2_machines).status, 401);
        assert_eq!(
            key_request(&anon, &limited_token).json()["code"],
            "forbidden"
        );
        assert!(matches!(anon.get("/api/v2/health").status, 200 | 503));
        assert_eq!(anon.get("/api/tls/port").json()["port"], 0);
        assert_eq!(
            leaked
                .post("/api/config/tls", &json!({"https": true}))
                .status,
            200
        );
        assert_eq!(leaked.get("/api/status").status, 308);

        assert_eq!(leaked.get(v2_machines).json()["code"], "https_required");

        // Signing out over HTTPS clears a Secure cookie.
        let out = h3.post("/api/auth/logout", &json!({}));
        let sc = out.header("set-cookie").unwrap_or("");
        assert!(sc.contains("; Secure") && sc.contains("HttpOnly"), "{sc}");
    });
}

/// What needs no sign-in is open to every host on the boot LAN, so what the server holds for it is bounded: a
/// request body past 256 KB is refused (declared or not), and one address cannot hold more than its share of
/// connections — the next one is closed at once, and a place is free again when one ends.
#[test]
fn open_requests_are_bounded() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;
    sandbox("open_requests_are_bounded", || {
        let home = Home::new("open");
        let _srv = Server::start(&home);
        let raw = |head: &str, body: &[u8]| -> String {
            let mut s = TcpStream::connect((SRV, 80)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
            s.write_all(head.as_bytes()).unwrap();
            let _ = s.write_all(body); // the server may answer and close before all of it is sent
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        };
        let path = "/api/drivers/for?mac=02:00:00:00:00:09";
        // A machine's real request (its hardware IDs: a few kilobytes) is answered.
        let ids = "PCI\\VEN_10EC&DEV_8126\r\n".repeat(200);
        let ok = raw(
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {SRV}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                ids.len()
            ),
            ids.as_bytes(),
        );
        assert!(ok.starts_with("HTTP/1.1 200"), "{ok}");
        // Declared too large: refused before any of it is read.
        let big = raw(
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {SRV}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                300 << 10
            ),
            b"",
        );
        assert!(big.starts_with("HTTP/1.1 413"), "{big}");
        // Not declared (chunked): refused once it passes the limit.
        let chunk = format!("{:x}\r\n{}\r\n", 60 << 10, "x".repeat(60 << 10));
        let chunked = raw(
            &format!(
                "POST {path} HTTP/1.1\r\nHost: {SRV}\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n"
            ),
            format!("{}0\r\n\r\n", chunk.repeat(5)).as_bytes(),
        );
        assert!(
            chunked.starts_with("HTTP/1.1 413"),
            "{}",
            &chunked[..chunked.len().min(200)]
        );

        // One address: 256 connections held open, the next is closed as it arrives.
        let held: Vec<TcpStream> = (0..256)
            .map(|_| TcpStream::connect((SRV, 80)).unwrap())
            .collect();
        std::thread::sleep(Duration::from_millis(500));
        let closed = |s: &mut TcpStream| {
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let _ = s
                .write_all(format!("GET /api/tls/port HTTP/1.1\r\nHost: {SRV}\r\n\r\n").as_bytes());
            let mut b = [0u8; 16];
            !matches!(s.read(&mut b), Ok(n) if n > 0)
        };
        let mut over = TcpStream::connect((SRV, 80)).unwrap();
        assert!(
            closed(&mut over),
            "the 257th connection of one address is not served"
        );
        assert!(
            home.log().contains("at most 256 per address"),
            "and the log says why"
        );
        drop(held);
        std::thread::sleep(Duration::from_millis(500));
        let mut again = TcpStream::connect((SRV, 80)).unwrap();
        assert!(!closed(&mut again), "places are free again");
    });
}

/// Settings → Update (update.rs): who may use it, what it refuses, and its settings round trip. The GitHub side is
/// covered by tests/unit/update.rs (a fake release server) — this one never reaches the internet.
#[test]
fn update_api_contract() {
    sandbox("update_api_contract", || {
        let home = Home::new("update_api");
        let _srv = Server::start(&home);
        let anon = Http::new();
        let h = admin(&home);
        assert_eq!(anon.get("/api/update/status").status, 401);

        let sk = h.sk.unwrap();
        assert_eq!(
            h.post(
                "/api/users",
                &json!({"name": "staff1", "role": "staff", "cred": pw::seal(&sk, "staff1", "staff-pass-1")})
            )
            .status,
            200
        );
        let s = pw::sign_in("staff1", "staff-pass-1").unwrap();
        assert_eq!(s.get("/api/update/status").status, 200, "staff can look");
        for p in ["check", "apply", "settings", "dismiss"] {
            assert_eq!(
                s.post(&format!("/api/update/{p}"), &json!({})).status,
                403,
                "staff may not {p}"
            );
        }

        let st = h.get("/api/update/status").json();
        assert_eq!(st["auto"], false);
        assert!(st["runtime"]["kind"].is_string(), "{st}");
        assert!(st["activity"].is_array() && st["busy"] == false, "{st}");

        // A tag is checked before it goes anywhere.
        for bad in [
            "../x",
            "latest",
            "2026-12-13T00-51-49Z/..",
            "2026-12-13T00:51:49Z",
        ] {
            assert_eq!(
                h.post("/api/update/apply", &json!({"tag": bad})).status,
                400,
                "{bad}"
            );
        }

        // Settings: auto on/off, a schedule that must lie ahead, and cleared again.
        assert_eq!(
            h.post("/api/update/settings", &json!({"auto": true}))
                .status,
            200
        );
        assert_eq!(h.get("/api/update/status").json()["auto"], true);
        let now = h.get("/api/update/status").json()["now"].as_u64().unwrap();
        assert_eq!(
            h.post("/api/update/settings", &json!({"at": now - 10}))
                .status,
            400,
            "a time that has passed"
        );
        assert_eq!(
            h.post("/api/update/settings", &json!({"at": now + 7200}))
                .status,
            200
        );
        assert_eq!(h.get("/api/update/status").json()["at"], now + 7200);
        assert_eq!(
            h.post("/api/update/settings", &json!({"clear_at": true}))
                .status,
            200
        );
        assert!(h.get("/api/update/status").json()["at"].is_null());
        assert_eq!(
            h.post("/api/update/settings", &json!({"auto": false}))
                .status,
            200
        );
    });
}

/// A diskless golden from a disk image (diskless.rs: its own upload API, used by the Diskless page and Capture): the
/// upload becomes a NEW golden once its disk is whole; a name on the list, or a disk without partitions, is refused.
#[test]
fn diskless_golden_from_an_upload() {
    sandbox("diskless_golden_from_an_upload", || {
        let home = Home::new("dlupload");
        let _srv = Server::start(&home);
        let h = admin(&home);

        // A 40 MiB disk with an MBR: one partition from 1 MiB (type 0x07), the rest of it data.
        let mut disk = vec![0u8; 40 << 20];
        let e = &mut disk[446..462];
        e[4] = 0x07;
        e[8..12].copy_from_slice(&2048u32.to_le_bytes());
        e[12..16].copy_from_slice(&((38u32 << 20) / 512).to_le_bytes());
        disk[510] = 0x55;
        disk[511] = 0xAA;
        disk[(1 << 20)..(1 << 20) + 9].copy_from_slice(b"broom-it!");
        let upload = |name: &str, data: &[u8]| {
            let r = h.post("/api/diskless/golden/upload-start", &json!({"name": name}));
            if r.status != 200 {
                return r;
            }
            let total = data.len();
            for (i, chunk) in data.chunks(8 << 20).enumerate() {
                let path = format!(
                    "/api/diskless/golden/upload-chunk?name={name}&file=disk.img&offset={}&total={total}",
                    i * (8 << 20)
                );
                let r = h.put(&path, chunk);
                assert_eq!(r.status, 200, "chunk {i}: {}", r.text());
            }
            h.post(
                "/api/diskless/golden/upload-done",
                &json!({"name": name, "os": "windows", "groups": []}),
            )
        };
        let job = |name: &str| {
            let t = std::time::Instant::now();
            loop {
                let s = h
                    .get(&format!("/api/diskless/golden/job?name={name}"))
                    .json()["status"]
                    .as_str()
                    .unwrap_or("")
                    .to_string();
                if s.starts_with('✓') || s.starts_with('✗') {
                    return s;
                }
                assert!(t.elapsed().as_secs() < 120, "{name}: still {s}");
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        };
        let listed = |name: &str| {
            h.get("/api/diskless").json()["goldens"]
                .as_array()
                .unwrap()
                .iter()
                .find(|x| x["golden"]["name"] == name)
                .map(|x| x["golden"].clone())
        };

        assert_eq!(listed("up1"), None);
        assert_eq!(upload("up1", &disk).status, 200);
        let s = job("up1");
        assert!(s.starts_with('✓'), "{s}");
        let g = listed("up1").expect("the upload joined the list");
        assert_eq!(
            (g["os"].as_str(), g["size_gb"].as_u64()),
            (Some("windows"), Some(1))
        );
        assert_eq!(
            g["iso"],
            serde_json::Value::Null,
            "no installer: it is installed already"
        );

        // Never over a golden on the list (machines may run on it), nor its blank twin made while converting.
        let r = h.post("/api/diskless/golden/upload-start", &json!({"name": "up1"}));
        assert_eq!(r.status, 409, "{}", r.text());
        assert_eq!(
            h.post(
                "/api/diskless/golden/upload-start",
                &json!({"name": "Bad Name"})
            )
            .status,
            400
        );

        // A disk with no partition table is not a disk anything boots: refused, and not listed.
        assert_eq!(upload("up2", &vec![7u8; 4 << 20]).status, 200);
        let s = job("up2");
        assert!(s.starts_with('✗') && s.contains("partition"), "{s}");
        assert_eq!(listed("up2"), None);
        // …and the name is free again for a good one.
        assert_eq!(upload("up2", &disk).status, 200);
        assert!(job("up2").starts_with('✓'));

        // Nothing uploaded: refused before any job.
        assert_eq!(
            h.post("/api/diskless/golden/upload-start", &json!({"name": "up3"}))
                .status,
            200
        );
        assert_eq!(
            h.post("/api/diskless/golden/upload-done", &json!({"name": "up3"}))
                .status,
            400
        );
    });
}

fn public_health(h: &Http, report: &serde_json::Value) {
    let components = report["components"].as_object().unwrap();
    assert_eq!(components.len(), 9);
    assert_eq!(report.as_object().unwrap().len(), 2);
    let mut checks = vec![("/api/v2/health".to_owned(), report.clone())];
    for (name, status) in components {
        checks.push((format!("/api/v2/health/{name}"), json!({"status":status})));
    }
    for (path, body) in checks {
        for method in ["GET", "HEAD"] {
            for headers in [&[][..], &[("Authorization", "Bearer invalid")][..]] {
                let r = h.request(method, &path, headers, b"");
                let expected = if body["status"] == "unavailable" {
                    503
                } else {
                    200
                };
                assert_eq!(r.status, expected, "{method} {path}");
                assert_eq!(r.header("cache-control"), Some("no-store"));
                assert_eq!(r.header("content-type"), Some("application/json"));
                if method == "HEAD" {
                    assert!(r.body.is_empty());
                } else {
                    assert_eq!(r.json(), body);
                }
            }
        }
        assert_eq!(h.post(&path, &json!({})).status, 405);
    }
    assert_eq!(h.get("/api/v2/health/unknown").status, 404);
}

#[test]
fn health_transports() {
    sandbox("health_transports", || {
        let home = Home::new("health-transports");
        let _server = Server::start_with(&home, &["--https-port", "443"]);
        let http = Http::new();
        let tls = Http::tls(&std::fs::read_to_string(home.0.join("tls/cert.pem")).unwrap());
        configure_network(&admin_via(&home, &tls));
        let report = await_health(
            &http,
            "ok",
            &[
                ("https", "ok"),
                ("dhcp", "ok"),
                ("cluster", "disabled"),
                ("iscsi", "disabled"),
            ],
        );
        public_health(&http, &report);
        public_health(&tls, &report);

        // Break a read in the sandbox database without stopping the HTTP
        // listeners. Independent checks must survive the failed settings read.
        let db = rusqlite::Connection::open(home.0.join("bootrom.db")).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        db.execute_batch("ALTER TABLE images RENAME TO missing_images")
            .unwrap();
        let failed = await_health(
            &http,
            "unavailable",
            &[
                ("database", "unavailable"),
                ("storage", "unavailable"),
                ("boot-assets", "unavailable"),
                ("dhcp", "unavailable"),
                ("dns", "unavailable"),
                ("https", "unavailable"),
                ("tftp", "ok"),
                ("iscsi", "ok"),
                ("cluster", "disabled"),
            ],
        );
        public_health(&http, &failed);
        public_health(&tls, &failed);
        db.execute_batch("ALTER TABLE missing_images RENAME TO images")
            .unwrap();
        assert_eq!(await_health(&tls, "ok", &[("database", "ok")]), report);
    });
}

#[test]
fn health_fault_recovery() {
    sandbox("health_fault_recovery", || {
        use std::fs;
        let home = Home::new("health-faults");
        let _server = Server::start(&home);
        let owner = admin(&home);
        configure_network(&owner);
        let dns = owner.post(
            "/api/dns",
            &json!({"mode":"on","resolve":"recursive","upstream":[CLI],"grace_min":0}),
        );
        assert_eq!(dns.status, 200, "{}", dns.text());
        let h = Http::new();
        let healthy = |iscsi| {
            [
                ("dns", "ok"),
                ("storage", "ok"),
                ("boot-assets", "ok"),
                ("iscsi", iscsi),
            ]
        };
        await_health(&h, "ok", &healthy("disabled"));
        let db = rusqlite::Connection::open(home.0.join("bootrom.db")).unwrap();
        db.busy_timeout(std::time::Duration::from_secs(5)).unwrap();
        // Point the probe at an unused loopback address in this private network.
        let set_ip = |ip: &str| {
            assert_eq!(
                db.execute(
                    "UPDATE config SET value=?1 WHERE key='dhcp_server_ip'",
                    [ip]
                )
                .unwrap(),
                1
            );
        };
        set_ip("127.0.0.2");
        await_health(&h, "degraded", &[("dns", "unavailable")]);
        let images = home.0.join("images");
        let offline = home.0.join("offline");
        fs::rename(&images, &offline).unwrap();
        await_health(
            &h,
            "unavailable",
            &[("dns", "unavailable"), ("storage", "unavailable")],
        );
        fs::rename(&offline, &images).unwrap();
        await_health(&h, "degraded", &[("dns", "unavailable"), ("storage", "ok")]);
        // The sandbox gives the server and test a private /run. Disconnect
        // the unused daemon before restoring DNS. DNS recovery guarantees
        // the next healthy snapshot was taken with the socket disconnected.
        let socket = "/run/broom-iscsid.sock";
        let away = "/run/broom-iscsid.sock.away";
        fs::rename(socket, away).unwrap();
        set_ip(SRV);
        await_health(&h, "ok", &healthy("disabled"));
        let boot = home.0.join("tftp/broom/health-test");
        fs::create_dir_all(&boot).unwrap();
        fs::write(boot.join("vmlinuz"), [1]).unwrap();
        fs::write(boot.join("initrd.img"), [1]).unwrap();
        db.execute_batch(
            "INSERT INTO images(name,os,boot_script) VALUES('health-test','linux','boot')",
        )
        .unwrap();
        await_health(
            &h,
            "unavailable",
            &[("iscsi", "unavailable"), ("boot-assets", "ok")],
        );
        fs::rename(away, socket).unwrap();
        await_health(&h, "ok", &healthy("ok"));
        fs::write(boot.join("vmlinuz"), []).unwrap();
        await_health(&h, "unavailable", &[("boot-assets", "unavailable")]);
        fs::write(boot.join("vmlinuz"), [1]).unwrap();
        await_health(&h, "ok", &healthy("ok"));
    });
}
