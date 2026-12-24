// The self-update end to end (update.rs), with real binaries: a server started by hand updates itself from a fake
// GitHub (a local HTTP server), goes back by tag, and heals itself when a new release dies before it has proved itself.
//
// Needs a second build with another version, so it only runs when E2E_NEW_BIN points at one:
//   BROOM_VERSION=2026-12-19T10-00-00Z cargo test --test update_e2e          (builds the "old" one: this test's binary)
//   BROOM_VERSION=2026-12-20T10-00-00Z cargo build --target-dir /tmp/new-bin  (the "new" one)
//   E2E_NEW_BIN=/tmp/new-bin/debug/bootrom-mgmt BROOM_VERSION=2026-12-19T10-00-00Z cargo test --test update_e2e
//
// And two servers: the primary updates both, one after the other (cluster/update.rs).
mod common;

use common::*;
use serde_json::json;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TAG_OLD: &str = "2026-12-19T10-00-00Z";
const TAG_NEW: &str = "2026-12-20T10-00-00Z";

struct Releases {
    latest: String,
    bins: HashMap<String, Vec<u8>>,
}

fn hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

/// A fake GitHub on the client side of the veth pair (the server in netns "srv" reaches it at CLI).
fn serve_releases(rel: Arc<Mutex<Releases>>) -> u16 {
    let l = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let rel = rel.clone();
            std::thread::spawn(move || {
                let mut s = s;
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let base = format!("http://{CLI}:{port}");
                let r = rel.lock().unwrap();
                let release_json = |tag: &str| {
                    json!({"tag_name": tag, "assets": [
                        {"name": "bootrom-mgmt", "browser_download_url": format!("{base}/dl/{tag}/bootrom-mgmt")},
                        {"name": "SHA256SUMS", "browser_download_url": format!("{base}/dl/{tag}/SHA256SUMS")},
                    ]})
                    .to_string()
                    .into_bytes()
                };
                let body = if path == "/releases/latest" {
                    Some(release_json(&r.latest))
                } else if let Some(t) = path.strip_prefix("/releases/tags/") {
                    r.bins.contains_key(t).then(|| release_json(t))
                } else if let Some(rest) = path.strip_prefix("/dl/") {
                    rest.split_once('/').and_then(|(tag, file)| {
                        let b = r.bins.get(tag)?;
                        match file {
                            "bootrom-mgmt" => Some(b.clone()),
                            "SHA256SUMS" => {
                                Some(format!("{}  bootrom-mgmt\n", hex(b)).into_bytes())
                            }
                            _ => None,
                        }
                    })
                } else {
                    None
                };
                let (code, body) = match body {
                    Some(b) => ("200 OK", b),
                    None => ("404 Not Found", b"no".to_vec()),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(&body);
            });
        }
    });
    port
}

fn up() -> bool {
    std::net::TcpStream::connect((SRV, 80)).is_ok()
        && std::panic::catch_unwind(|| {
            common::clients::Http::new().get("/api/tls/port").status == 200
        })
        .unwrap_or(false)
}

/// The server restarts ~0.7 s after the answer; wait for it to be down and up again.
fn wait_restarted() {
    std::thread::sleep(Duration::from_secs(3));
    let t = Instant::now();
    while !up() {
        assert!(
            t.elapsed() < Duration::from_secs(40),
            "the server did not come back"
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn status() -> serde_json::Value {
    login().get("/api/update/status").json()
}

/// A debug build is ~300 MB (over the updater's 256 MiB cap, and slow): the release binaries are stripped, so are these.
fn stripped(src: &Path, dst: &Path) {
    let st = std::process::Command::new("strip")
        .arg("-o")
        .arg(dst)
        .arg(src)
        .status()
        .expect("strip (binutils)");
    assert!(st.success());
}

fn read(p: &Path) -> Vec<u8> {
    std::fs::read(p).unwrap()
}

/// Both servers' versions as `h` says, the first one's first; None while it does not answer.
fn versions(h: &common::clients::Http) -> Option<(String, String, serde_json::Value)> {
    let c = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let r = h.get("/api/cluster");
        (r.status == 200).then(|| r.json())
    }))
    .ok()??;
    let of = |addr: &str| {
        let l = c["servers"].as_array()?;
        let s = l.iter().find(|s| s["addr"] == addr)?;
        Some(s["version"].as_str().unwrap_or("").to_string())
    };
    Some((of(SRV)?, of(SRV2)?, c))
}

#[test]
fn every_server_of_a_cluster_is_updated() {
    let Some(new_bin) = std::env::var_os("E2E_NEW_BIN") else {
        eprintln!("skipped: E2E_NEW_BIN is not set (see the header of this file)");
        return;
    };
    sandbox("every_server_of_a_cluster_is_updated", move || {
        const BAD: &str = "2026-12-21T10-00-00Z";
        two_servers();
        let homes = [Home::new("up-a"), Home::new("up-b")];
        let bins = homes.each_ref().map(|h| {
            std::fs::create_dir_all(h.0.join("bin")).unwrap();
            let b = h.0.join("bin/bootrom-mgmt");
            stripped(Path::new(env!("CARGO_BIN_EXE_bootrom-mgmt")), &b);
            b
        });
        let new = homes[0].0.join("new");
        stripped(Path::new(&new_bin), &new);
        let rel = Arc::new(Mutex::new(Releases {
            latest: TAG_NEW.into(),
            bins: HashMap::from([
                (TAG_NEW.to_string(), read(&new)),
                (BAD.to_string(), read(&new)),
            ]),
        }));
        let api = format!("http://{CLI}:{}", serve_releases(rel.clone()));
        let env = [
            ("BROOM_UPDATE_API", api.as_str()),
            ("BROOM_UPDATE_PROVE_SECS", "4"),
        ];
        let _a = Server::start_bin(&homes[0], &bins[0], &[], &env);
        let mut srv_b = Server::start_bin_second(&homes[1], &bins[1], &env);
        let a = admin(&homes[0]);
        configure_network(&a);
        let b = admin_via(&homes[1], &common::clients::Http::at(SRV2));
        let own =
            json!({"mode": "off", "iface": SRV_IF, "server_ip": SRV2, "netmask": "255.255.255.0"});
        assert_eq!(b.post("/api/dhcp", &own).status, 200);
        let code = a.post("/api/cluster/invite", &json!({})).json()["code"].clone();
        let r = b.post("/api/cluster/join", &json!({"addr": SRV, "code": code}));
        assert_eq!(r.status, 200, "{}", r.text());
        // Until both hear each other.
        let t = Instant::now();
        let first = loop {
            if let Some((x, y, c)) = versions(&a)
                && y == TAG_OLD
                && c["servers"][1]["state"] == "live"
                && c["servers"][1]["behind"] == 0
            {
                assert_eq!(x, TAG_OLD);
                break c;
            }
            assert!(t.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(200));
        };

        let r = a.post("/api/cluster/update", &json!({}));
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(r.json()["tag"], TAG_NEW);
        let again = a.post("/api/cluster/update", &json!({}));
        assert_eq!(again.status, 400, "{}", again.text());
        // The second one is done before the first one begins.
        let (t, mut between, mut h) = (Instant::now(), false, login());
        let last = loop {
            assert!(t.elapsed() < Duration::from_secs(120), "{:?}", versions(&a));
            std::thread::sleep(Duration::from_millis(200));
            let Some((x, y, c)) = versions(&h) else {
                // It restarts: its sign-ins are gone.
                let again = || pw::sign_in("admin", PASSWORD);
                if let Ok(Ok(n)) = std::panic::catch_unwind(again) {
                    h = n;
                }
                continue;
            };
            // Just started, it has not heard the other one yet: "".
            assert!(x == TAG_OLD || y != TAG_OLD, "the primary is the last one");
            between |= x == TAG_OLD && y == TAG_NEW && c["update"]["tag"] == TAG_NEW;
            if x == TAG_NEW && c["sure"] == true && c["servers"][1]["state"] == "live" {
                break c;
            }
        };
        assert!(between);
        assert_eq!(last["term"], first["term"], "nobody took over");
        assert_eq!(last["role"], "primary");
        assert_eq!(read(&bins[0]), read(&bins[1]));

        // A release that crashes: it ends at the first server that gets it.
        rel.lock().unwrap().latest = BAD.into();
        std::thread::sleep(Duration::from_secs(5)); // the first one has to prove itself too
        let a = login();
        let r = a.post("/api/cluster/update", &json!({"confirm": true}));
        assert_eq!(r.status, 200, "{}", r.text());
        let t = Instant::now();
        let pending = homes[1].0.join("bin/bootrom-mgmt.pending");
        while !std::fs::read_to_string(&pending).is_ok_and(|p| p.contains("\"starts\":1")) {
            assert!(t.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(50));
        }
        srv_b.kill();
        drop(srv_b);
        let _b = Server::start_bin_second(&homes[1], &bins[1], &env);
        let c = loop {
            assert!(t.elapsed() < Duration::from_secs(60), "{:?}", versions(&a));
            std::thread::sleep(Duration::from_millis(500));
            match versions(&a) {
                Some((_, _, c)) if !c["update"]["stopped"].is_null() => break c,
                _ => {}
            }
        };
        let stopped = &c["update"]["stopped"];
        assert_eq!(stopped["server"], c["servers"][1]["id"], "{c}");
        let why = stopped["why"].as_str().unwrap();
        assert!(why.contains("rolled back"), "{why}");
        let (x, y, _) = versions(&a).unwrap();
        assert_eq!((x.as_str(), y.as_str()), (TAG_NEW, TAG_NEW));
        assert!(a.get("/api/notices").text().contains(BAD));
    });
}

#[test]
fn update_e2e() {
    let Some(new_bin) = std::env::var_os("E2E_NEW_BIN") else {
        eprintln!("update_e2e skipped: E2E_NEW_BIN is not set (see the header of this file)");
        return;
    };
    sandbox("update_e2e", move || {
        let home = Home::new("update_e2e");
        let bindir = home.0.join("bin");
        std::fs::create_dir_all(&bindir).unwrap();
        let bin = bindir.join("bootrom-mgmt");
        stripped(Path::new(env!("CARGO_BIN_EXE_bootrom-mgmt")), &bin);
        let old_bytes = read(&bin);
        let new_stripped = home.0.join("new-bootrom-mgmt");
        stripped(Path::new(&new_bin), &new_stripped);
        let new_bytes = read(&new_stripped);
        assert_ne!(old_bytes, new_bytes, "E2E_NEW_BIN must be another build");

        let rel = Arc::new(Mutex::new(Releases {
            latest: TAG_NEW.into(),
            bins: HashMap::from([(TAG_NEW.to_string(), new_bytes.clone())]),
        }));
        let port = serve_releases(rel.clone());
        let api = format!("http://{CLI}:{port}");
        let env = |prove: &'static str| {
            [
                ("BROOM_UPDATE_API", api.clone()),
                ("BROOM_UPDATE_PROVE_SECS", prove.into()),
            ]
        };
        let start = |prove: &'static str| {
            let e = env(prove);
            let pairs: Vec<(&str, &str)> = e.iter().map(|(k, v)| (*k, v.as_str())).collect();
            Server::start_bin(&home, &bin, &[], &pairs)
        };

        // ---- A: update to the latest release, which proves itself after 2 s ----
        let srv = start("2");
        let h = admin(&home);
        let s = h.get("/api/update/status").json();
        assert_eq!(s["version"], TAG_OLD, "{s}");
        assert_eq!(s["runtime"]["kind"], "manual", "started by hand: {s}");
        let s = h.post("/api/update/check", &json!({})).json();
        assert_eq!(s["latest"]["tag"], TAG_NEW);
        assert_eq!(s["latest"]["newer"], true, "{s}");
        let r = h.post("/api/update/apply", &json!({}));
        assert_eq!(r.status, 200, "{}", r.text());
        wait_restarted();
        assert_eq!(status()["version"], TAG_NEW, "the new binary is running");
        assert_eq!(read(&bin), new_bytes);
        assert_eq!(
            read(&bindir.join("bootrom-mgmt.prev")),
            old_bytes,
            "the old one is kept"
        );
        std::thread::sleep(Duration::from_secs(4));
        let s = status();
        assert_eq!(s["result"]["ok"], true, "proved itself: {s}");
        assert!(!bindir.join("bootrom-mgmt.pending").exists());
        drop(srv);

        // ---- B: back to the old release by tag (an older one: it asks to be confirmed, the database is copied) ----
        rel.lock()
            .unwrap()
            .bins
            .insert(TAG_OLD.into(), old_bytes.clone());
        let srv = start("2");
        let h = login();
        let r = h.post("/api/update/apply", &json!({"tag": TAG_OLD}));
        assert_eq!(r.status, 409, "{}", r.text());
        assert_eq!(r.json()["downgrade"], true);
        let r = h.post(
            "/api/update/apply",
            &json!({"tag": TAG_OLD, "confirm": true}),
        );
        assert_eq!(r.status, 200, "{}", r.text());
        wait_restarted();
        assert_eq!(status()["version"], TAG_OLD, "rolled back by tag");
        assert_eq!(read(&bin), old_bytes);
        assert!(
            home.0.join(format!("bootrom.db.before-{TAG_OLD}")).exists(),
            "database copied"
        );
        std::thread::sleep(Duration::from_secs(4));
        drop(srv);

        // ---- C: a new release that dies inside its proving time is rolled back by the next start ----
        let mut srv = start("3600");
        let h = login();
        let r = h.post("/api/update/apply", &json!({}));
        assert_eq!(r.status, 200, "{}", r.text());
        wait_restarted();
        assert_eq!(status()["version"], TAG_NEW);
        srv.kill(); // it "crashes" before the 3600 s are up
        drop(srv);
        let _srv = start("3600"); // what systemd's Restart= would do: start it again from the same path
        let s = status();
        assert_eq!(s["version"], TAG_OLD, "the old binary is back: {s}");
        assert_eq!(read(&bin), old_bytes);
        assert_eq!(
            read(&bindir.join("bootrom-mgmt.failed")),
            new_bytes,
            "the failed one is kept"
        );
        assert_eq!(s["result"]["ok"], false, "{s}");
        assert!(
            s["result"]["msg"].as_str().unwrap().contains("rolled back"),
            "{s}"
        );
        assert!(!bindir.join("bootrom-mgmt.pending").exists());
    });
}
