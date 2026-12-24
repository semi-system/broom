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
use std::ffi::{OsStr, OsString};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const TAG_OLD: &str = "2026-12-19T10-00-00Z";
const TAG_NEW: &str = "2026-12-20T10-00-00Z";

struct Releases {
    /// How long a download takes.
    slow: Duration,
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
                if path.ends_with("/bootrom-mgmt") {
                    let slow = rel.lock().unwrap().slow;
                    std::thread::sleep(slow);
                }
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

/// Two servers that run the old release, and a pretend GitHub that has the new one.
struct Pair {
    homes: [Home; 2],
    bins: [PathBuf; 2],
    rel: Arc<Mutex<Releases>>,
    api: String,
    prove: &'static str,
}

impl Pair {
    fn new(name: &str, new_bin: &OsStr, prove: &'static str) -> Pair {
        two_servers();
        let homes = ["a", "b"].map(|x| Home::new(&format!("{name}-{x}")));
        let bins = homes.each_ref().map(|h| {
            std::fs::create_dir_all(h.0.join("bin")).unwrap();
            let b = h.0.join("bin/bootrom-mgmt");
            stripped(Path::new(env!("CARGO_BIN_EXE_bootrom-mgmt")), &b);
            b
        });
        let new = homes[0].0.join("new");
        stripped(Path::new(new_bin), &new);
        let rel = Arc::new(Mutex::new(Releases {
            slow: Duration::ZERO,
            latest: TAG_NEW.into(),
            bins: HashMap::from([(TAG_NEW.to_string(), read(&new))]),
        }));
        let api = format!("http://{CLI}:{}", serve_releases(rel.clone()));
        Pair {
            homes,
            bins,
            rel,
            api,
            prove,
        }
    }

    fn start(&self, n: usize) -> Server {
        let env = [
            ("BROOM_UPDATE_API", self.api.as_str()),
            ("BROOM_UPDATE_PROVE_SECS", self.prove),
        ];
        match n {
            0 => Server::start_bin(&self.homes[0], &self.bins[0], &[], &env),
            _ => Server::start_bin_second(&self.homes[1], &self.bins[1], &env),
        }
    }

    /// Both in one cluster, until they hear each other: the first one's admin, and what it says.
    fn join(&self) -> (common::clients::Http, serde_json::Value) {
        let a = admin(&self.homes[0]);
        configure_network(&a);
        let b = admin_via(&self.homes[1], &common::clients::Http::at(SRV2));
        let own =
            json!({"mode": "off", "iface": SRV_IF, "server_ip": SRV2, "netmask": "255.255.255.0"});
        assert_eq!(b.post("/api/dhcp", &own).status, 200);
        let code = a.post("/api/cluster/invite", &json!({})).json()["code"].clone();
        let r = b.post("/api/cluster/join", &json!({"addr": SRV, "code": code}));
        assert_eq!(r.status, 200, "{}", r.text());
        let t = Instant::now();
        loop {
            if let Some((x, y, c)) = versions(&a)
                && y == TAG_OLD
                && c["servers"][1]["state"] == "live"
                && c["servers"][1]["behind"] == 0
            {
                assert_eq!(x, TAG_OLD);
                return (a, c);
            }
            assert!(t.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// Server `n` has a release that has not shown yet that it stays up.
    fn pending(&self, n: usize) -> Option<String> {
        std::fs::read_to_string(self.homes[n].0.join("bin/bootrom-mgmt.pending")).ok()
    }

    /// Until the new release runs there.
    fn begins(&self, n: usize, secs: u64) {
        let t = Instant::now();
        while !self.pending(n).is_some_and(|p| p.contains("\"starts\":1")) {
            assert!(t.elapsed() < Duration::from_secs(secs), "server {n}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

fn new_bin() -> Option<OsString> {
    let b = std::env::var_os("E2E_NEW_BIN");
    if b.is_none() {
        eprintln!("skipped: E2E_NEW_BIN is not set (see the header of this file)");
    }
    b
}

/// Over a real line a download takes a while: the primary still waits until the other server has shown that it stays
/// up. Meanwhile nobody updates one of the two by hand.
#[test]
fn the_next_server_waits_for_the_proof() {
    let Some(new_bin) = new_bin() else { return };
    sandbox("the_next_server_waits_for_the_proof", move || {
        let p = Pair::new("up-slow", &new_bin, "25");
        let _servers = [p.start(0), p.start(1)];
        let (a, _) = p.join();
        p.rel.lock().unwrap().slow = Duration::from_secs(12);
        assert_eq!(a.post("/api/cluster/update", &json!({})).status, 200);
        std::thread::sleep(Duration::from_secs(5));
        let own = json!({"confirm": true});
        let r = a.post("/api/update/apply", &own);
        assert_eq!(r.status, 423, "{}", r.text());
        let b = pw::sign_in_via(common::clients::Http::at(SRV2), "admin", PASSWORD).unwrap();
        let r = b.post("/api/update/apply", &own);
        assert_eq!(r.status, 423, "{}", r.text());
        p.begins(1, 40);
        let t = Instant::now();
        let first = p.homes[0].0.join("bin/bootrom-mgmt.new");
        while !first.exists() && p.pending(0).is_none() {
            assert!(t.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(p.pending(1).is_none(), "begun after {:?}", t.elapsed());
        assert!(t.elapsed() > Duration::from_secs(20), "{:?}", t.elapsed());
    });
}

/// The automatic update, and a release that does not stay up on the primary: once is enough.
#[test]
fn a_release_that_was_rolled_back_stays_away() {
    let Some(new_bin) = new_bin() else { return };
    sandbox("a_release_that_was_rolled_back_stays_away", move || {
        let p = Pair::new("up-auto", &new_bin, "6");
        let (a, _b) = (p.start(0), p.start(1));
        let (h, _) = p.join();
        let r = h.post("/api/update/settings", &json!({"auto": true}));
        assert_eq!(r.status, 200, "{}", r.text());
        p.begins(0, 150);
        a.crash();
        let _a = p.start(0);
        let h = login();
        assert_eq!(h.get("/api/update/status").json()["version"], TAG_OLD);
        assert_eq!(h.post("/api/update/dismiss", &json!({})).status, 200);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(130) {
            assert!(p.pending(0).is_none(), "again after {:?}", t.elapsed());
            std::thread::sleep(Duration::from_millis(200));
        }
        // Somebody who wants it gets it.
        let r = h.post("/api/cluster/update", &json!({"confirm": true}));
        assert_eq!(r.status, 200, "{}", r.text());
        p.begins(0, 30);
    });
}

#[test]
fn every_server_of_a_cluster_is_updated() {
    let Some(new_bin) = new_bin() else { return };
    sandbox("every_server_of_a_cluster_is_updated", move || {
        const BAD: &str = "2026-12-21T10-00-00Z";
        let p = Pair::new("up", &new_bin, "4");
        let (bins, rel) = (&p.bins, &p.rel);
        let (_a, mut srv_b) = (p.start(0), p.start(1));
        let (a, first) = p.join();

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
        {
            let mut r = rel.lock().unwrap();
            let new = r.bins[TAG_NEW].clone();
            r.bins.insert(BAD.into(), new);
            r.latest = BAD.into();
        }
        std::thread::sleep(Duration::from_secs(5)); // the first one has to prove itself too
        let a = login();
        let r = a.post("/api/cluster/update", &json!({"confirm": true}));
        assert_eq!(r.status, 200, "{}", r.text());
        let t = Instant::now();
        p.begins(1, 20);
        srv_b.kill();
        drop(srv_b);
        let _b = p.start(1);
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
    let Some(new_bin) = new_bin() else { return };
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
            slow: Duration::ZERO,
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
