// Two real servers on one LAN: joining with a one-time code, seeing each other live and dead, leaving. Every server is
// its own process in its own network namespace; a third one is the PCs' side.
mod common;

use common::clients::{ACK, DISCOVER, Dhcp, Http, Iscsi, OFFER, REQUEST};
use common::ws::Agent;
use common::*;

use serde_json::{Value, json};
use std::time::{Duration, Instant};

const MAC: [u8; 6] = [2, 0, 0, 0, 9, 1];

struct Two {
    a: Http,
    b: Http,
    home_a: Home,
    home_b: Home,
    srv_a: Option<Server>,
    srv_b: Option<Server>,
}

/// Both started, signed in, with an address; only the first is a DHCP server.
fn two(test: &str) -> Two {
    two_servers();
    let (home_a, home_b) = (
        Home::new(&format!("{test}-a")),
        Home::new(&format!("{test}-b")),
    );
    let (srv_a, srv_b) = (Server::start(&home_a), Server::start_second(&home_b));
    let (a, b) = (admin(&home_a), admin_via(&home_b, &Http::at(SRV2)));
    configure_network(&a);
    let r = b.post(
        "/api/dhcp",
        &json!({"mode": "off", "iface": SRV_IF, "server_ip": SRV2, "netmask": "255.255.255.0"}),
    );
    assert_eq!(r.status, 200, "{}", r.text());
    Two {
        a,
        b,
        home_a,
        home_b,
        srv_a: Some(srv_a),
        srv_b: Some(srv_b),
    }
}

impl Two {
    fn code(&self) -> String {
        let r = ok(&self.a, "/api/cluster/invite", json!({}));
        assert_eq!(r["seconds"], 600);
        r["code"].as_str().unwrap().to_string()
    }

    fn join(&mut self) {
        let code = self.code();
        ok(
            &self.b,
            "/api/cluster/join",
            json!({"addr": SRV, "code": code}),
        );
        self.sign_in_again();
    }

    /// The second server has the first one's accounts now: signed in with those.
    fn sign_in_again(&mut self) {
        self.copied(10);
        self.b = pw::sign_in_via(Http::at(SRV2), "admin", PASSWORD).unwrap();
    }

    /// Both databases as the servers left them on the disk: nothing is missing on the second.
    fn copied(&self, secs: u64) {
        let (a, b) = (&self.home_a, &self.home_b);
        let t = Instant::now();
        while shared(a) != shared(b) {
            assert!(
                t.elapsed() < Duration::from_secs(secs),
                "{}\n{}",
                differences(&shared(a), &shared(b)),
                b.log()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Everything two servers have in common, a line per row, with the number of the last change.
fn shared(home: &Home) -> Vec<String> {
    let mut db = rusqlite::Connection::open(home.0.join("bootrom.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    let db = db.transaction().unwrap(); // one moment, not several
    let mut out = Vec::new();
    for (what, from) in [
        ("repl", "SELECT seq, uid FROM repl"),
        ("images", "SELECT * FROM images ORDER BY id"),
        ("machines", "SELECT * FROM machines ORDER BY id"),
        ("drivers", "SELECT * FROM drivers ORDER BY id"),
        ("leases", "SELECT * FROM leases ORDER BY mac"),
        ("machine_hw", "SELECT * FROM machine_hw ORDER BY mac"),
        (
            "config",
            "SELECT * FROM config WHERE key NOT IN ('cluster','dhcp_server_ip','dhcp_iface','notices','https','tls_meta',
             'update_note','update_auto','volumes','disk_priority','zram_reserve_mb') ORDER BY key",
        ),
    ] {
        let mut s = db.prepare(from).unwrap();
        let n = s.column_count();
        let mut rows = s.query([]).unwrap();
        while let Some(r) = rows.next().unwrap() {
            let cells: Vec<_> = (0..n)
                .map(|i| r.get::<_, rusqlite::types::Value>(i).unwrap())
                .collect();
            out.push(format!("{what} {cells:?}"));
        }
    }
    out
}

fn differences(a: &[String], b: &[String]) -> String {
    let only = |x: &[String], y: &[String]| {
        let l: Vec<_> = x.iter().filter(|l| !y.contains(l)).cloned().collect();
        l.join("\n")
    };
    format!("first only:\n{}\nsecond only:\n{}", only(a, b), only(b, a))
}

fn add_pc(h: &Http, n: u32) {
    let m = json!({"mac": format!("02:00:00:00:01:{n:02x}"), "hostname": format!("pc{n}")});
    let r = h.post("/api/machines", &m);
    assert_eq!(r.status, 200, "{}", r.text());
}

/// What `h` says how far the server at `addr` is behind.
fn behind(h: &Http, addr: &str) -> Value {
    let c = cluster(h);
    let l = c["servers"].as_array().unwrap();
    l.iter().find(|s| s["addr"] == addr).unwrap()["behind"].clone()
}

fn cluster(h: &Http) -> Value {
    let r = h.get("/api/cluster");
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()
}

/// What `h` says of the server at `addr`.
fn state_of(h: &Http, addr: &str) -> String {
    let c = cluster(h);
    c["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["addr"] == addr)
        .map_or("not a member".into(), |s| {
            s["state"].as_str().unwrap().into()
        })
}

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) -> Duration {
    let t = Instant::now();
    while !f() {
        assert!(
            t.elapsed() < Duration::from_secs(secs),
            "not within {secs} s: {what}"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    t.elapsed()
}

fn port_open(addr: &str) -> bool {
    std::net::TcpStream::connect((addr, 7790)).is_ok()
}

#[test]
fn two_servers_join_and_watch_each_other() {
    sandbox("two_servers_join_and_watch_each_other", || {
        let mut t = two("cluster-join");
        assert_eq!(cluster(&t.a)["in"], false);
        assert!(
            !port_open(SRV) && !port_open(SRV2),
            "a single server opens no port"
        );

        // What cannot work is refused with the reason.
        let code = t.code();
        for (addr, code, why) in [
            (SRV, "0000-0000-0000-0000", "code is not right"),
            (SRV, "0000", "16 characters"),
            (SRV2, code.as_str(), "this server's own"),
            ("10.98.0.1", code.as_str(), "not on this server's network"),
            (CLI, code.as_str(), "10.99.0.2"),
        ] {
            let r =
                t.b.post("/api/cluster/join", &json!({"addr": addr, "code": code}));
            assert_eq!(r.status, 400, "{addr} {code}: {}", r.text());
            assert!(r.text().contains(why), "{addr} {code}: {}", r.text());
        }
        assert_eq!(cluster(&t.b)["in"], false);
        // A secondary without DHCP cannot start a cluster.
        let r = t.b.post("/api/cluster/invite", &json!({}));
        assert!(r.status == 400 && r.text().contains("DHCP"), "{}", r.text());

        // It has a machine of its own: asked first. The code is still good after all that.
        let m = json!({"mac": "02:00:00:00:00:77", "hostname": "own-pc"});
        assert_eq!(t.b.post("/api/machines", &m).status, 200);
        let body = json!({"addr": SRV, "code": code.to_lowercase().replace('-', " ")});
        let r = t.b.post("/api/cluster/join", &body);
        assert_eq!(r.status, 409, "{}", r.text());
        let mut body = body;
        body["replace"] = true.into();
        let r = t.b.post("/api/cluster/join", &body);
        assert_eq!(r.status, 200, "{}\n{}", r.text(), t.home_a.log());

        t.sign_in_again();

        // Both see both.
        for h in [&t.a, &t.b] {
            until("both live", 5, || {
                state_of(h, SRV) == "live" && state_of(h, SRV2) == "live"
            });
        }
        let (a, b) = (cluster(&t.a), cluster(&t.b));
        assert_eq!(
            (&a["role"], &b["role"]),
            (&json!("primary"), &json!("secondary"))
        );
        let weights = |c: &Value| -> Vec<u64> {
            c["servers"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["weight"].as_u64().unwrap())
                .collect()
        };
        assert_eq!((weights(&a), weights(&b)), (vec![100, 50], vec![100, 50]));
        for h in [&t.a, &t.b] {
            let text = h.get("/api/cluster").text();
            assert!(!text.contains("key") && !text.contains("cert"), "{text}");
        }
        // The code was for one server.
        let r =
            t.b.post("/api/cluster/join", &json!({"addr": SRV, "code": code}));
        assert!(r.text().contains("already in a cluster"), "{}", r.text());

        // An edit on the primary reaches the other; the other cannot edit.
        let id = a["servers"][1]["id"].as_str().unwrap().to_string();
        let edit = json!({"id": id, "weight": 70, "link": null});
        assert_eq!(t.b.post("/api/cluster/server", &edit).status, 400);
        let r = t.a.post("/api/cluster/server", &edit);
        assert_eq!(r.status, 200, "{}", r.text());
        until("the new weight on both", 5, || {
            weights(&cluster(&t.b)) == [100, 70]
        });

        // No PC gets a server's address: not by hand, not in a list.
        for ip in [SRV, SRV2] {
            let m = json!({"mac": "02:00:00:00:00:88", "hostname": "pc88", "ip": ip});
            let r = t.a.post("/api/machines", &m);
            assert!(
                r.status == 400 && r.text().contains("server's"),
                "{}",
                r.text()
            );
            let csv = format!("mac,ip,hostname\n02:00:00:00:00:88,{ip},pc88\n");
            let r =
                t.a.request("POST", "/api/machines/import", &[], csv.as_bytes());
            assert!(
                r.status == 400 && r.text().contains("server's"),
                "{}",
                r.text()
            );
        }

        // One DHCP server: the primary. The other cannot be made one by its Network page.
        let r = t.b.post("/api/dhcp", &json!({"mode": "full"}));
        assert!(
            r.status == 400 && r.text().contains("primary"),
            "{}",
            r.text()
        );
        let r = t.a.post("/api/dhcp", &json!({"mode": "off"}));
        assert!(
            r.status == 400 && r.text().contains("Servers"),
            "{}",
            r.text()
        );
        let dhcp = Dhcp::open();
        let o = dhcp.exchange(DISCOVER, MAC, 1, &[]);
        assert_eq!(
            (o.msg_type(), o.siaddr.to_string()),
            (OFFER, SRV.to_string())
        );
        let ip = o.yiaddr.octets();
        let srv: std::net::Ipv4Addr = SRV.parse().unwrap();
        let r = dhcp.exchange(REQUEST, MAC, 1, &[(50, &ip), (54, &srv.octets())]);
        assert_eq!(r.msg_type(), ACK);

        // The primary dies: seen after 6 s, told as a notice. The other one answers the PCs, with the same address.
        t.copied(5);
        t.srv_a.take().unwrap().crash();
        let took = until("the primary's death", 12, || {
            state_of(&t.b, SRV) == "silent"
        });
        assert!(took > Duration::from_millis(4500), "after {took:?}");
        until("a notice", 5, || {
            t.b.get("/api/notices").text().contains("is not answering")
        });
        let o = dhcp.exchange(DISCOVER, MAC, 2, &[]);
        assert_eq!(
            (o.siaddr.to_string(), o.yiaddr.octets()),
            (SRV2.to_string(), ip)
        );
        assert_eq!(cluster(&t.b)["role"], "secondary");

        // Back: live again without anyone doing anything, and still the primary.
        t.srv_a = Some(Server::start(&t.home_a));
        for h in [&t.a, &t.b] {
            until("both live again", 5, || {
                state_of(h, SRV) == "live" && state_of(h, SRV2) == "live"
            });
        }
        assert_eq!(cluster(&t.a)["role"], "primary");
        // It asks first; then the other one leaves the PCs to it.
        until("one server answers", 10, || {
            let l = dhcp.offers(MAC, 40, Duration::from_millis(500));
            l.len() == 1 && l[0].siaddr.to_string() == SRV
        });
        for (n, l) in [[2, 0, 0, 0, 9, 3], MAC].into_iter().enumerate() {
            let l = dhcp.offers(l, 30 + n as u32, Duration::from_secs(1));
            let from: Vec<_> = l.iter().map(|o| o.siaddr.to_string()).collect();
            assert_eq!(from, [SRV], "one server answers");
        }

        // The secondary restarts: still one.
        t.srv_b.take().unwrap().stop();
        t.srv_b = Some(Server::start_second(&t.home_b));
        until("the secondary is back", 5, || {
            state_of(&t.a, SRV2) == "live"
        });
        assert_eq!(cluster(&t.b)["role"], "secondary");
    });
}

#[test]
fn a_removed_server_leaves_by_itself() {
    sandbox("a_removed_server_leaves_by_itself", || {
        let mut t = two("cluster-remove");
        // An address the primary gave out itself would be taken back later: a server needs one of its own.
        let dhcp = Dhcp::open();
        let ip = dhcp.exchange(DISCOVER, MAC, 1, &[]).yiaddr;
        let srv: std::net::Ipv4Addr = SRV.parse().unwrap();
        let r = dhcp.exchange(REQUEST, MAC, 1, &[(50, &ip.octets()), (54, &srv.octets())]);
        assert_eq!(r.msg_type(), ACK);
        sh(&format!("ip -n srv2 addr add {ip}/24 dev {SRV_IF}"));
        let r = t.b.post("/api/dhcp", &json!({"server_ip": ip}));
        assert_eq!(r.status, 200, "{}", r.text());
        let body = json!({"addr": SRV, "code": t.code()});
        let r = t.b.post("/api/cluster/join", &body);
        assert!(
            r.status == 400 && r.text().contains("fixed address"),
            "{}",
            r.text()
        );
        let r = t.b.post("/api/dhcp", &json!({"server_ip": SRV2}));
        assert_eq!(r.status, 200, "{}", r.text());
        sh(&format!("ip -n srv2 addr del {ip}/24 dev {SRV_IF}"));

        // The primary's DHCP server was switched off after the code was made: joining would leave the room without one.
        assert_eq!(t.a.post("/api/dhcp", &json!({"mode": "off"})).status, 200);
        let r = t.b.post("/api/cluster/join", &body);
        assert!(r.status == 400 && r.text().contains("DHCP"), "{}", r.text());
        configure_network(&t.a);

        // The address is a PC's: said with its name, and the code stays good.
        let pc = json!({"mac": "02:00:00:00:00:66", "hostname": "pc66", "ip": SRV2});
        assert_eq!(t.a.post("/api/machines", &pc).status, 200);
        let body = json!({"addr": SRV, "code": t.code()});
        let r = t.b.post("/api/cluster/join", &body);
        assert!(r.status == 400 && r.text().contains("pc66"), "{}", r.text());
        let id = t.a.get("/api/status").json()[0]["id"].clone();
        assert_eq!(
            t.a.post("/api/machines/delete", &json!({"ids": [id]}))
                .status,
            200
        );
        let r = t.b.post("/api/cluster/join", &body);
        assert_eq!(r.status, 200, "{}", r.text());
        t.sign_in_again();
        until("live", 5, || state_of(&t.a, SRV2) == "live");
        t.srv_b.take().unwrap().stop();
        let id = cluster(&t.a)["servers"][1]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let me = cluster(&t.a)["me"].as_str().unwrap().to_string();
        assert_eq!(
            t.a.post("/api/cluster/remove", &json!({"id": me})).status,
            400
        );
        let r = t.a.post("/api/cluster/remove", &json!({"id": id}));
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(cluster(&t.a)["servers"].as_array().unwrap().len(), 1);

        t.srv_b = Some(Server::start_second(&t.home_b));
        until("it leaves", 20, || cluster(&t.b)["in"] == false);
        until("it says why", 3, || {
            t.b.get("/api/notices").text().contains("removed")
        });
        assert_eq!(t.b.get("/api/dhcp").json()["mode"], "off");
        until("its port is closed", 3, || !port_open(SRV2));

        // And joins again, as a new server.
        t.join();
        until("live again", 5, || state_of(&t.a, SRV2) == "live");
        assert_ne!(cluster(&t.a)["servers"][1]["id"], id.as_str());

        // Leaving from its own page, the primary there: gone from both lists at once.
        let r = t.a.post("/api/cluster/leave", &json!({}));
        assert!(
            r.status == 400 && r.text().contains("other servers"),
            "{}",
            r.text()
        );
        assert_eq!(t.b.post("/api/cluster/leave", &json!({})).status, 200);
        assert_eq!(cluster(&t.b)["in"], false);
        assert_eq!(cluster(&t.a)["servers"].as_array().unwrap().len(), 1);
        // The last one ends the cluster and stays the DHCP server.
        assert_eq!(t.a.post("/api/cluster/leave", &json!({})).status, 200);
        assert_eq!(cluster(&t.a)["in"], false);
        assert_eq!(dhcp.exchange(DISCOVER, MAC, 2, &[]).msg_type(), OFFER);
        until("its port is closed", 3, || !port_open(SRV));
    });
}

#[test]
fn a_secondary_outlives_its_primary() {
    sandbox("a_secondary_outlives_its_primary", || {
        let mut t = two("cluster-alone");
        t.join();
        for h in [&t.a, &t.b] {
            until("live", 5, || {
                state_of(h, SRV) == "live" && state_of(h, SRV2) == "live"
            });
        }
        // Its address changes: the primary's list follows, and the servers do not lose each other.
        const MOVED: &str = "10.99.0.4";
        sh(&format!("ip -n srv2 addr add {MOVED}/24 dev {SRV_IF}"));
        let r = t.b.post("/api/dhcp", &json!({"server_ip": MOVED}));
        assert_eq!(r.status, 200, "{}", r.text());
        for h in [&t.a, &t.b] {
            until("the new address", 8, || state_of(h, MOVED) == "live");
        }

        // The secondary's cable is out. Nothing arrives any more: silent on both sides.
        sh(&format!("ip -n srv2 link set {SRV_IF} down"));
        until("silent", 12, || state_of(&t.a, MOVED) == "silent");
        sh(&format!("ip -n srv2 link set {SRV_IF} up"));
        until("live again", 8, || state_of(&t.a, MOVED) == "live");

        // The same with a direct cable between the two: it is still heard, and says itself that no PC reaches it.
        sh("ip -n srv link add d0 type veth peer name d0 netns srv2
            ip -n srv addr add 192.168.250.1/30 dev d0
            ip -n srv2 addr add 192.168.250.2/30 dev d0
            ip -n srv link set d0 up
            ip -n srv2 link set d0 up");
        let c = cluster(&t.a);
        for (s, link) in c["servers"]
            .as_array()
            .unwrap()
            .iter()
            .zip(["192.168.250.1", "192.168.250.2"])
        {
            let edit = json!({"id": s["id"], "weight": s["weight"], "link": link});
            let r = t.a.post("/api/cluster/server", &edit);
            assert_eq!(r.status, 200, "{}", r.text());
        }
        until("heard on the cable", 8, || {
            cluster(&t.a)["servers"][1]["link_ago"].is_u64()
        });
        sh(&format!("ip -n srv2 link set {SRV_IF} down"));
        let took = until("the LAN is down", 5, || state_of(&t.a, MOVED) == "lan_down");
        assert!(
            took < Duration::from_secs(4),
            "told, not waited for: {took:?}"
        );
        until("a notice", 5, || {
            t.a.get("/api/notices")
                .text()
                .contains("cable to the PCs is out")
        });
        sh(&format!("ip -n srv2 link set {SRV_IF} up"));
        until("live again", 8, || state_of(&t.a, MOVED) == "live");

        // The primary gets another address while the secondary is off: they find each other again.
        const MOVED_A: &str = "10.99.0.5";
        t.srv_b.take().unwrap().stop();
        sh(&format!("ip -n srv addr add {MOVED_A}/24 dev {SRV_IF}"));
        let r = t.a.post("/api/dhcp", &json!({"server_ip": MOVED_A}));
        assert_eq!(r.status, 200, "{}", r.text());
        until("its own entry", 8, || state_of(&t.a, MOVED_A) == "live");
        // The first address of a card takes the others with it.
        sh(&format!(
            "ip -n srv addr del {SRV}/24 dev {SRV_IF}
            ip -n srv addr replace {MOVED_A}/24 dev {SRV_IF}"
        ));
        t.srv_b = Some(Server::start_second(&t.home_b));
        until("the primary's new address", 15, || {
            state_of(&t.b, MOVED_A) == "live"
        });

        // The primary is gone for good: the secondary leaves alone, and can be the room's DHCP server.
        t.srv_a.take().unwrap().crash();
        ok(&t.b, "/api/cluster/leave", json!({}));
        assert_eq!(cluster(&t.b)["in"], false);
        let dhcp = Dhcp::open();
        assert!(
            dhcp.silent(MAC, 1, Duration::from_secs(1)),
            "off until told"
        );
        let r = t.b.post(
            "/api/dhcp",
            &json!({"mode": "full", "subnet": "10.99.0.0", "range_start": "10.99.0.100",
                "range_end": "10.99.0.120", "gateway": SRV, "dns": SRV}),
        );
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(
            dhcp.exchange(DISCOVER, MAC, 2, &[]).siaddr.to_string(),
            MOVED
        );
    });
}

/// A disk that stalls holds up everything that needs the database, and the pages with it — not the heartbeat: the
/// server is alive, and must not look dead to the others.
#[test]
fn a_busy_database_does_not_stop_the_heartbeat() {
    sandbox("a_busy_database_does_not_stop_the_heartbeat", || {
        let mut t = two("cluster-busy");
        t.join();
        t.srv_a.take().unwrap().stop();
        let bin = std::path::Path::new(env!("CARGO_BIN_EXE_bootrom-mgmt"));
        t.srv_a = Some(Server::start_bin(
            &t.home_a,
            bin,
            &[],
            &[("TOKIO_WORKER_THREADS", "2")],
        ));
        until("live", 8, || state_of(&t.b, SRV) == "live");
        let db = rusqlite::Connection::open(t.home_a.0.join("bootrom.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        for i in 0..12 {
            let a = t.a.clone();
            std::thread::spawn(move || {
                let m = json!({"mac": format!("02:00:00:00:02:{i:02x}"), "hostname": format!("busy{i}")});
                a.post("/api/machines", &m);
            });
        }
        let end = Instant::now() + Duration::from_secs(11);
        while Instant::now() < end {
            assert_eq!(state_of(&t.b, SRV), "live");
            std::thread::sleep(Duration::from_millis(200));
        }
        db.execute_batch("ROLLBACK").unwrap();
    });
}

/// The files of the cluster are gone (only the database was put back from a backup): the page says so, and leaving and
/// starting again works at once.
#[test]
fn a_cluster_without_its_files_can_be_left_and_made_again() {
    sandbox(
        "a_cluster_without_its_files_can_be_left_and_made_again",
        || {
            let home = Home::new("cluster-files");
            let srv = Server::start(&home);
            let h = admin(&home);
            configure_network(&h);
            assert_eq!(h.post("/api/cluster/invite", &json!({})).status, 200);
            srv.stop();
            std::fs::remove_dir_all(home.0.join("cluster")).unwrap();
            let _srv = Server::start(&home);
            until("the reason on the page", 5, || {
                cluster(&h)["trouble"]
                    .as_str()
                    .is_some_and(|t| t.contains("cert.pem"))
            });
            ok(&h, "/api/cluster/leave", json!({}));
            assert_eq!(h.post("/api/cluster/invite", &json!({})).status, 200);
            std::thread::sleep(Duration::from_secs(6)); // longer than the start's next try
            assert_eq!(cluster(&h)["trouble"], Value::Null);
            assert_eq!(h.post("/api/cluster/invite", &json!({})).status, 200);
        },
    );
}

/// Put back from a backup made before its clock was set right: the start number it goes on with is below the one the
/// other server heard last. It must not be taken for old packets of itself until the end of time.
#[test]
fn a_server_put_back_from_a_backup_is_heard() {
    sandbox("a_server_put_back_from_a_backup_is_heard", || {
        let mut t = two("cluster-backup");
        t.join();
        let start = |t: &Two, n: i64| {
            let db = rusqlite::Connection::open(t.home_b.0.join("bootrom.db")).unwrap();
            let set =
                "UPDATE config SET value = json_set(value, '$.start', ?1) WHERE key = 'cluster'";
            assert_eq!(db.execute(set, [n]).unwrap(), 1);
        };
        for n in [9_000_000_000, 5] {
            t.srv_b.take().unwrap().stop();
            start(&t, n);
            t.srv_b = Some(Server::start_second(&t.home_b));
            // Longer than what was heard before the restart counts for.
            std::thread::sleep(Duration::from_secs(7));
            for h in [&t.a, &t.b] {
                until("heard", 3, || {
                    state_of(h, SRV) == "live" && state_of(h, SRV2) == "live"
                });
            }
        }
    });
}

/// The data of the primary, not the watching: there from the first moment, and every change is on the other server when
/// the administrator has the answer.
#[test]
fn a_secondary_has_the_primarys_data() {
    sandbox("a_secondary_has_the_primarys_data", || {
        let mut t = two("cluster-data");
        add_pc(&t.a, 1);
        let user = |h: &Http, pass: &str| {
            let cred = pw::seal(&h.sk.unwrap(), "staff1", pass);
            let r = h.post(
                "/api/users",
                &json!({"name": "staff1", "role": "staff", "cred": cred}),
            );
            assert_eq!(r.status, 200, "{}", r.text());
        };
        user(&t.a, "staff-pass-1");
        add_pc(&t.b, 99);
        assert_eq!(cluster(&t.b)["keeps"], "before-joining.db");
        // It fails after the primary let it in: the old data is in its file by then, whatever happens next.
        std::fs::write(t.home_b.0.join("cluster"), "in the way").unwrap();
        let body = json!({"addr": SRV, "code": t.code(), "replace": true});
        assert_eq!(t.b.post("/api/cluster/join", &body).status, 500);
        assert!(t.home_b.0.join("before-joining.db").exists());
        std::fs::remove_file(t.home_b.0.join("cluster")).unwrap();
        assert_eq!(cluster(&t.b)["in"], false);
        assert_eq!(cluster(&t.b)["keeps"], "before-joining-2.db");
        user(&t.b, "another-pass-1");
        let old = pw::sign_in_via(Http::at(SRV2), "staff1", "another-pass-1").unwrap();
        assert_eq!(old.get("/api/groups").status, 200);
        let body = json!({"addr": SRV, "code": t.code(), "replace": true});
        let r = t.b.post("/api/cluster/join", &body);
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(r.json()["kept"], "before-joining-2.db");
        t.sign_in_again();
        // The same name, another account: who was signed in is not any more.
        assert_eq!(old.get("/api/groups").status, 401);
        let kept = rusqlite::Connection::open(t.home_b.0.join("before-joining-2.db")).unwrap();
        let own: i64 = kept
            .query_row("SELECT COUNT(*) FROM machines", [], |r| r.get(0))
            .unwrap();
        assert_eq!(own, 1);
        let staff = pw::sign_in_via(Http::at(SRV2), "staff1", "staff-pass-1").unwrap();
        until("live", 5, || {
            state_of(&t.a, SRV2) == "live" && state_of(&t.b, SRV) == "live"
        });

        // Each kind of change, and nothing to wait for after the answer.
        let now = |what: &str, r: common::clients::Resp| {
            assert_eq!(r.status, 200, "{what}: {}", r.text());
            // Broom shares the PCs out by itself, a moment later: that may be on the first server alone just now.
            let asked = |home| {
                let mut l = shared(home);
                l.retain(|r| !r.starts_with("repl [") && !r.starts_with("config [Text(\"homes\")"));
                l
            };
            let (a, b) = (asked(&t.home_a), asked(&t.home_b));
            assert_eq!(a, b, "{what}\n{}", differences(&a, &b));
        };
        let m = json!({"mac": "02:00:00:00:01:02", "hostname": "pc2", "ip": "10.99.0.50"});
        now("a machine", t.a.post("/api/machines", &m));
        let id = t.a.get("/api/status").json()[0]["id"].clone();
        let r = t.a.post("/api/machines/delete", &json!({"ids": [id]}));
        now("one less", r);
        now(
            "a group",
            t.a.post("/api/groups/create", &json!({"name": "row1"})),
        );
        let r = t.a.post("/api/dhcp", &json!({"range_end": "10.99.0.110"}));
        now("a network setting", r);
        assert_eq!(staff.get("/api/groups").status, 200);
        user(&t.a, "staff-pass-2");
        assert_eq!(staff.get("/api/groups").status, 401, "a new password");
        assert!(pw::sign_in_via(Http::at(SRV2), "staff1", "staff-pass-1").is_err());
        assert!(pw::sign_in_via(Http::at(SRV2), "staff1", "staff-pass-2").is_ok());

        // A lease is no administrator's change: it comes a moment later.
        let dhcp = Dhcp::open();
        let ip = dhcp.exchange(DISCOVER, MAC, 1, &[]).yiaddr;
        let srv: std::net::Ipv4Addr = SRV.parse().unwrap();
        let r = dhcp.exchange(REQUEST, MAC, 1, &[(50, &ip.octets()), (54, &srv.octets())]);
        assert_eq!(r.msg_type(), ACK);
        t.copied(2);
        for h in [&t.a, &t.b] {
            until("up to date on the page", 5, || {
                behind(h, SRV) == 0 && behind(h, SRV2) == 0
            });
        }

        // Left: it goes on with what it has, without a DHCP server, and nothing more comes.
        assert_eq!(t.b.post("/api/cluster/leave", &json!({})).status, 200);
        add_pc(&t.b, 7);
        let pcs = |h: &Http| h.get("/api/status").text();
        assert!(pcs(&t.b).contains("pc2") && pcs(&t.b).contains("pc7"));
        assert_eq!(t.b.get("/api/dhcp").json()["mode"], "off");
        assert!(pcs(&t.a).contains("pc2") && !pcs(&t.a).contains("pc7"));
    });
}

#[test]
fn a_secondary_that_was_away_catches_up() {
    sandbox("a_secondary_that_was_away_catches_up", || {
        let mut t = two("cluster-away");
        t.join();
        // Cut off in the middle of changes, a few times.
        for round in 0..3 {
            t.srv_b.take().unwrap().crash();
            for n in 0..10 {
                add_pc(&t.a, round * 10 + n);
            }
            t.srv_b = Some(Server::start_second(&t.home_b));
            t.copied(8);
        }
        let copies = |t: &Two| t.home_b.log().matches("full copy of the primary's").count();
        assert_eq!(copies(&t), 1, "the first one was enough");

        // Away for so long that the primary has forgotten the changes since: all of it again.
        t.srv_b.take().unwrap().stop();
        add_pc(&t.a, 50);
        add_pc(&t.a, 51);
        let db = rusqlite::Connection::open(t.home_a.0.join("bootrom.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        db.execute(
            "DELETE FROM journal WHERE seq < (SELECT MAX(seq) FROM journal)",
            [],
        )
        .unwrap();
        t.srv_b = Some(Server::start_second(&t.home_b));
        t.copied(8);
        assert_eq!(copies(&t), 2);

        // In the cluster since before there was any copying: its own data is kept before the first copy.
        t.srv_b.take().unwrap().stop();
        let own = |file: &str| rusqlite::Connection::open(t.home_b.0.join(file)).unwrap();
        own("bootrom.db")
            .execute_batch(
                "UPDATE repl SET mode=0, seq=0, uid=0; DELETE FROM journal; UPDATE machines SET hostname='own' WHERE id=(SELECT MIN(id) FROM machines);",
            )
            .unwrap();
        t.srv_b = Some(Server::start_second(&t.home_b));
        t.copied(8);
        let n: i64 = own("before-joining-2.db")
            .query_row(
                "SELECT COUNT(*) FROM machines WHERE hostname='own'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(n > 0);

        // The primary put back from a backup, then changed in another way: the secondary follows it back.
        let (db_a, old) = (t.home_a.0.join("bootrom.db"), t.home_a.0.join("old.db"));
        db.execute("VACUUM INTO ?1", [old.to_str().unwrap()])
            .unwrap();
        drop(db);
        add_pc(&t.a, 60);
        t.copied(3);
        t.srv_a.take().unwrap().stop();
        for f in ["bootrom.db-wal", "bootrom.db-shm"] {
            let _ = std::fs::remove_file(t.home_a.0.join(f));
        }
        std::fs::rename(old, db_a).unwrap();
        t.srv_a = Some(Server::start(&t.home_a));
        until("the primary again", 5, || role(&t.a) == "primary");
        add_pc(&t.a, 61);
        t.copied(15);
        let names = t.b.get("/api/status").text();
        assert!(names.contains("pc61") && !names.contains("pc60"), "{names}");
    });
}

#[test]
fn a_dead_secondary_does_not_block_the_admin() {
    sandbox("a_dead_secondary_does_not_block_the_admin", || {
        let mut t = two("cluster-block");
        t.join();
        until("live", 5, || state_of(&t.a, SRV2) == "live");
        // The quickest of three: a wait for the other server is in each of them, a slow disk is not.
        let each = |t: &Two, from: u32| {
            let took = (from..from + 3).map(|n| {
                let at = Instant::now();
                add_pc(&t.a, n);
                at.elapsed()
            });
            let took: Vec<_> = took.collect();
            // 1 s of waiting, and the disk of a busy test machine.
            assert!(took.iter().all(|d| d.as_secs() < 3), "{took:?}");
            took.into_iter().min().unwrap()
        };
        // Its cable is out: not known to be dead for some seconds.
        sh(&format!("ip -n srv2 link set {SRV_IF} down"));
        each(&t, 0);
        until("silent", 12, || state_of(&t.a, SRV2) == "silent");
        let took = each(&t, 10);
        assert!(
            took < Duration::from_secs(1),
            "nobody to wait for: {took:?}"
        );
        assert!(behind(&t.a, SRV2).as_i64().is_some_and(|n| n >= 6));
        sh(&format!("ip -n srv2 link set {SRV_IF} up"));
        t.copied(25);
        t.srv_b.take().unwrap().crash();
        each(&t, 20);
    });
}

/// What PCs tell a secondary while the primary is off, and the secondary restarts too: it arrives.
#[test]
fn reports_reach_the_primary() {
    sandbox("reports_reach_the_primary", || {
        let mut t = two("cluster-reports");
        let pcs = add_pcs(2);
        add_pc(&t.a, 0);
        add_pc(&t.a, 1);
        t.join();
        // From its own card, as it is kept only then; and each PC once, as one more within a minute is not.
        let report = |pc: &Pc, disk: &str| {
            let h = Http {
                from: Some(pc.ip),
                ..Http::at(SRV2)
            };
            let r = h.request(
                "POST",
                &format!("/api/disks/report?mac={}", pc.mac),
                &[],
                format!("{disk} 512000000000 0 sda Some disk\n").as_bytes(),
            );
            assert_eq!(r.status, 200, "{}", r.text());
        };
        let disks = |h: &Http, pc: &Pc| h.get(&format!("/api/disks?mac={}", pc.mac)).text();
        report(&pcs[0], "disk-one");
        assert!(disks(&t.b, &pcs[0]).contains("disk-one"), "here at once");
        until("on the primary", 3, || {
            disks(&t.a, &pcs[0]).contains("disk-one")
        });
        t.copied(3);

        t.srv_a.take().unwrap().stop();
        report(&pcs[1], "disk-two");
        t.srv_b.take().unwrap().crash();
        t.srv_b = Some(Server::start_second(&t.home_b));
        assert!(disks(&t.b, &pcs[1]).contains("disk-two"));
        t.srv_a = Some(Server::start(&t.home_a));
        until("on the primary", 15, || {
            disks(&t.a, &pcs[1]).contains("disk-two")
        });
        t.copied(5);
        assert!(disks(&t.b, &pcs[1]).contains("disk-two"));
    });
}

/// On a secondary everything can be looked at, and only what is this server's own can be changed.
#[test]
fn a_secondary_is_read_only() {
    sandbox("a_secondary_is_read_only", || {
        let mut t = two("cluster-readonly");
        add_pc(&t.a, 1);
        assert_eq!(t.a.get("/api/auth/status").json()["primary"], Value::Null);
        t.join();
        let id = t.b.get("/api/status").json()[0]["id"].clone();
        for (path, body) in [
            (
                "/api/machines",
                json!({"mac": "02:00:00:00:01:05", "hostname": "pc5"}),
            ),
            ("/api/machines/delete", json!({"ids": [id]})),
            ("/api/groups/create", json!({"name": "row1"})),
            ("/api/config/timeout", json!({"timeout": 5})),
            ("/api/users/delete", json!({"name": "admin"})),
            ("/api/password", json!({})),
        ] {
            let r = t.b.post(path, &body);
            assert_eq!(r.status, 409, "{path}: {}", r.text());
            assert!(r.text().contains(SRV), "{path}: {}", r.text());
        }
        assert_eq!(t.b.get("/api/auth/status").json()["primary"], SRV);
        assert_eq!(t.a.get("/api/auth/status").json()["primary"], Value::Null);

        // Its Network page: what it shows can be sent back as it is, with another address of this server.
        const MOVED: &str = "10.99.0.4";
        sh(&format!("ip -n srv2 addr add {MOVED}/24 dev {SRV_IF}"));
        let mut net = t.b.get("/api/dhcp").json();
        assert_eq!(net["mode"], "off", "whatever the primary's says");
        let o = net.as_object_mut().unwrap();
        o.remove("pool_size");
        o.remove("pool_need");
        for (_, v) in o.iter_mut().filter(|(_, v)| v.is_boolean()) {
            *v = json!(if *v == true { "1" } else { "0" });
        }
        net["server_ip"] = MOVED.into();
        let r = t.b.post("/api/dhcp", &net);
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(t.b.get("/api/dhcp").json()["server_ip"], MOVED);
        net["range_end"] = "10.99.0.111".into();
        let r = t.b.post("/api/dhcp", &net);
        assert!(
            r.status == 400 && r.text().contains("primary"),
            "{}",
            r.text()
        );
        // One setting for all servers, whichever is the primary.
        let auto = json!({"auto": true});
        let r = t.b.post("/api/update/settings", &auto);
        assert!(r.status == 400 && r.text().contains(SRV), "{}", r.text());
        ok(&t.a, "/api/update/settings", auto);
        until("the setting on both", 5, || {
            t.b.get("/api/update/status").json()["auto"] == true
        });
        ok(&t.a, "/api/update/settings", json!({"auto": false}));
        // Work that was running here when it joined can be ended here.
        for path in ["/api/vm/stop", "/api/onboard/cancel", "/api/diag/cancel"] {
            let r = t.b.post(path, &json!({}));
            assert!(!r.text().contains("primary"), "{path}: {}", r.text());
        }
        // The rest of its own.
        let r = t.b.post("/api/config/zram-reserve", &json!({"mb": 512}));
        assert_ne!(r.status, 409, "{}", r.text());
        t.copied(3);

        // Out of the cluster it is a whole server again.
        assert_eq!(t.b.post("/api/cluster/leave", &json!({})).status, 200);
        add_pc(&t.b, 5);
        assert_eq!(t.b.get("/api/auth/status").json()["primary"], Value::Null);
    });
}

// ---------- disks ----------

fn ok(h: &Http, path: &str, body: Value) -> Value {
    let mut r = h.post(path, &body);
    // The server has started again since the sign-in.
    if r.status == 428 {
        assert_eq!(pw::again(h, "admin", PASSWORD), 200);
        r = h.post(path, &body);
    }
    assert_eq!(r.status, 200, "{path}: {}", r.text());
    r.json()
}

/// Make primary, on the primary `h`. That the other one has a copy of the data comes with its next heartbeat, up to a
/// second after it said which disks it has: until then this is refused.
fn hand_over(h: &Http, server: &Value) {
    let mut said = String::new();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(10) {
        let r = h.post("/api/cluster/primary", server);
        match r.status {
            200 => return,
            428 => assert_eq!(pw::again(h, "admin", PASSWORD), 200),
            _ => said = r.text(),
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("not handed over: {said}");
}

/// A golden made of a file that is in its folder already.
fn golden(h: &Http, home: &Home, name: &str, disk: &[u8]) {
    let img = home.0.join(format!("goldens/{name}/golden.img"));
    std::fs::create_dir_all(img.parent().unwrap()).unwrap();
    std::fs::write(&img, disk).unwrap();
    ok(
        h,
        "/api/diskless/golden",
        json!({"name": name, "os": "windows", "size_gb": 16, "groups": []}),
    );
}

/// What `h` says of `name` on the server at `addr`.
fn on(h: &Http, name: &str, addr: &str) -> Value {
    let c = cluster(h);
    let server = |s: &&Value| s["addr"] == addr;
    let id = &c["servers"]
        .as_array()
        .unwrap()
        .iter()
        .find(server)
        .unwrap()["id"];
    let l = c["disks"].as_array().unwrap().iter();
    l.filter(|d| d["name"] == name)
        .flat_map(|d| d["on"].as_array().unwrap())
        .find(|o| o["server"] == *id)
        .cloned()
        .unwrap_or_default()
}

fn has(h: &Http, name: &str, addr: &str) -> bool {
    on(h, name, addr)["ok"] == true
}

/// `data` is what the disk `target` of the server at `to` begins with.
fn reads(to: &str, target: &str, data: &[u8]) {
    let mut d =
        Iscsi::login_at(to, target).unwrap_or_else(|e| panic!("{target} at {to}: refused {e:?}"));
    for (i, want) in data.chunks(256 << 10).enumerate() {
        let lba = (i * (256 << 10) / 512) as u32;
        let got = d.read(lba, (want.len() / 512) as u16);
        assert!(got == want, "{target} at {to}: LBA {lba}");
    }
}

/// The first `n` bytes of a disk's file.
fn head(p: &std::path::Path, n: usize) -> Vec<u8> {
    use std::io::Read;
    let mut b = Vec::new();
    let f = std::fs::File::open(p).unwrap();
    f.take(n as u64).read_to_end(&mut b).unwrap();
    b
}

/// What every disk's target name begins with: the same on both servers of a cluster.
fn iqn(home: &Home) -> String {
    let db = rusqlite::Connection::open(home.0.join("bootrom.db")).unwrap();
    db.busy_timeout(Duration::from_secs(5)).unwrap();
    let get = "SELECT value FROM config WHERE key = 'iqn_base'";
    db.query_row(get, [], |r| r.get(0)).unwrap()
}

/// PC `pc` updates the games disk `name`: `data` at its start becomes a new version.
fn save_games(h: &Http, iqn: &str, pc: &Pc, id: i64, name: &str, ver: u64, data: &[u8]) {
    save_games_at((h, SRV), iqn, (pc, id), name, ver, data);
}

/// The same on the server at `to`.
fn save_games_at(
    (h, to): (&Http, &str),
    iqn: &str,
    (pc, id): (&Pc, i64),
    name: &str,
    ver: u64,
    data: &[u8],
) {
    ok(h, "/api/games/update", json!({"name": name, "id": id}));
    let mut d = Iscsi::login_from_to(pc.ip, to, &format!("{iqn}:games-{name}.g{ver}")).unwrap();
    for (i, b) in data.chunks(64 << 10).enumerate() {
        d.write(i as u32 * 128, b);
    }
    drop(d);
    until("the update saved", 10, || {
        h.post("/api/games/save", &json!({"name": name})).status == 200
    });
    ok(h, "/api/games/update", json!({"name": name, "id": null}));
}

/// Everything PCs boot from is on the second server too, under the same names, and follows what is done on the first.
#[test]
fn disks_reach_the_other_server() {
    sandbox("disks_reach_the_other_server", || {
        let mut t = two("cluster-disks");
        let pcs = add_pcs(1);
        let id = ok(
            &t.a,
            "/api/machines",
            json!({"mac": pcs[0].mac, "ip": pcs[0].ip.to_string(), "hostname": "pc01"}),
        )["id"]
            .as_i64()
            .unwrap();
        let iqn = iqn(&t.home_a);
        let w11 = pattern(3 << 20, 7);
        golden(&t.a, &t.home_a, "w11", &w11);
        ok(
            &t.a,
            "/api/games/disk",
            json!({"name": "steam", "size_gb": 1, "letter": "G"}),
        );
        let one = pattern(1 << 20, 3);
        save_games(&t.a, &iqn, &pcs[0], id, "steam", 0, &one);
        let linux = linux_golden(&t.home_a.0);
        publish_golden(&t.a, "ubuntu", &linux);
        let iso = pattern(300_001, 9);
        ok(
            &t.a,
            "/api/diskless/iso/upload-start",
            json!({"name": "setup.iso", "os": "windows"}),
        );
        let n = iso.len();
        let up = format!("/api/diskless/iso/upload-chunk?name=setup.iso&offset=0&total={n}");
        assert_eq!(t.a.put(&up, &iso).status, 200);
        ok(
            &t.a,
            "/api/diskless/iso/upload-done",
            json!({"name": "setup.iso", "os": "windows"}),
        );
        t.join();

        for name in ["w11", "steam", "ubuntu", "setup.iso"] {
            until(&format!("{name} on the second server"), 60, || {
                has(&t.a, name, SRV2)
            });
            assert!(has(&t.b, name, SRV2), "{name}: said on the second one too");
        }
        // A disk of the second server is the first one's, to the byte.
        for v in 0..=1 {
            let data = if v == 1 { &one[..] } else { &[0; 1 << 20][..] };
            reads(SRV2, &format!("{iqn}:games-steam.g{v}"), data);
        }
        let img = t.home_b.0.join("goldens/w11/golden.img");
        assert!(head(&img, w11.len()) == w11, "the golden");
        assert_eq!(
            std::fs::read(t.home_b.0.join("isos/setup.iso")).unwrap(),
            iso
        );
        let files = |h: &Home| {
            let mut l: Vec<_> = ["tftp/broom/ubuntu", "images/ubuntu"]
                .iter()
                .flat_map(|d| std::fs::read_dir(h.0.join(d)).unwrap().flatten())
                .filter(|e| e.path().is_file() && e.file_name() != "image.sha256")
                .map(|e| (e.file_name(), std::fs::read(e.path()).unwrap()))
                .collect();
            l.sort();
            l
        };
        assert!(files(&t.home_a) == files(&t.home_b), "the hybrid image");
        reads(SRV2, &format!("{iqn}:ubuntu.g1"), &linux.disk);

        // Another version, saved while a PC of the second server uses the one before.
        let mut old = Iscsi::login_at(SRV2, &format!("{iqn}:games-steam.g1")).unwrap();
        let two = pattern(1 << 20, 5);
        save_games(&t.a, &iqn, &pcs[0], id, "steam", 1, &two);
        until("the new version", 30, || {
            on(&t.a, "steam", SRV2)["ver"] == 2
        });
        reads(SRV2, &format!("{iqn}:games-steam.g2"), &two);
        assert!(old.read(0, 512) == one[..256 << 10], "it keeps its own");
        drop(old);

        // What was deleted on the first goes here too.
        ok(&t.a, "/api/games/delete", json!({"name": "steam"}));
        ok(
            &t.a,
            "/api/diskless/iso/delete",
            json!({"name": "setup.iso"}),
        );
        until("both gone", 30, || {
            !t.home_b.0.join("games/steam").exists() && !t.home_b.0.join("isos/setup.iso").exists()
        });
        assert!(has(&t.a, "w11", SRV2), "{}", cluster(&t.a)["disks"]);

        // A version made while the second server is off stays on the first until it has it.
        ok(
            &t.a,
            "/api/games/disk",
            json!({"name": "epic", "size_gb": 1, "letter": "H"}),
        );
        until("the new disk", 30, || has(&t.a, "epic", SRV2));
        t.srv_b.take().unwrap().crash();
        save_games(&t.a, &iqn, &pcs[0], id, "epic", 0, &one);
        save_games(&t.a, &iqn, &pcs[0], id, "epic", 1, &two);
        t.srv_b = Some(Server::start_second(&t.home_b));
        until("both versions", 30, || {
            has(&t.a, "epic", SRV2) && on(&t.a, "epic", SRV2)["ver"] == 2
        });
        assert!(t.home_b.0.join("games/epic/layer-1/blocks").exists());
        reads(SRV2, &format!("{iqn}:games-epic.g2"), &two);

        // The first server dead, the second started anew: it serves all of it by itself.
        t.srv_a.take().unwrap().crash();
        t.srv_b.take().unwrap().crash();
        t.srv_b = Some(Server::start_second(&t.home_b));
        until("the image served", 20, || {
            Iscsi::login_at(SRV2, &format!("{iqn}:ubuntu.g1")).is_ok()
        });
        reads(SRV2, &format!("{iqn}:ubuntu.g1"), &linux.disk);
        reads(SRV2, &format!("{iqn}:games-epic.g2"), &two);
    });
}

/// A server killed while it copies a disk: nothing half-made is served, and the copy goes on after the start.
#[test]
fn a_copy_cut_off_goes_on() {
    sandbox("a_copy_cut_off_goes_on", || {
        let mut t = two("cluster-cut");
        // 400 MB, every 8 MB of them another data.
        let mut disk = Vec::with_capacity(400 << 20);
        let piece = pattern(8 << 20, 1);
        for i in 0..50u8 {
            disk.extend(piece.iter().map(|b| b ^ i));
        }
        golden(&t.a, &t.home_a, "w11", &disk);
        t.join();
        let img = t.home_b.0.join("goldens/w11/golden.img");
        let mut cut = 0;
        until("the whole golden", 120, || {
            let o = on(&t.a, "w11", SRV2);
            assert!(o["ok"] != true || img.exists(), "said to be whole: {o}");
            use std::os::unix::fs::MetadataExt;
            let half = std::fs::metadata(img.with_file_name("copy").join("golden.img"));
            if cut < 2 && half.is_ok_and(|m| m.blocks() * 512 > (cut + 1) * (50 << 20)) {
                cut += 1;
                t.srv_b.take().unwrap().crash();
                assert!(!img.exists(), "cut off in the middle");
                t.srv_b = Some(Server::start_second(&t.home_b));
            }
            o["ok"] == true
        });
        assert_eq!(cut, 2, "it was seen copying");
        assert_eq!(std::fs::metadata(&img).unwrap().len(), 16 << 30);
        assert!(head(&img, disk.len()) == disk, "the same data");
        assert!(!img.with_file_name("copy").exists(), "nothing left over");
    });
}

/// A golden and an ISO of the same names as the cluster's: the joining server's own are set aside, not lost.
#[test]
fn what_a_server_had_before_is_kept() {
    sandbox("what_a_server_had_before_is_kept", || {
        let mut t = two("cluster-aside");
        let (theirs, own) = (pattern(1 << 20, 1), pattern(1 << 20, 2));
        golden(&t.a, &t.home_a, "w11", &theirs);
        // Files the database of the second does not know (a server with goldens of its own cannot join): it was in
        // another cluster, or its database is a new one.
        for name in ["w11", "mine"] {
            let d = t.home_b.0.join("goldens").join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("golden.img"), &own).unwrap();
        }
        t.join();
        until("the cluster's golden", 60, || has(&t.a, "w11", SRV2));
        let dir = t.home_b.0.join("goldens");
        assert!(head(&dir.join("w11/golden.img"), 1 << 20) == theirs);
        let kept: Vec<_> = std::fs::read_dir(dir.join(".aside"))
            .unwrap()
            .flatten()
            .map(|e| e.path().join("golden.img"))
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert!(head(&kept[0], 1 << 20) == own, "its own is still there");
        assert!(
            head(&dir.join("mine/golden.img"), 1 << 20) == own,
            "one the cluster does not have stays where it was"
        );
        let n = t.b.get("/api/notices").text();
        assert!(n.contains(".aside"), "said to the admin: {n}");
        until("the files on the page", 10, || {
            let k = cluster(&t.a)["homes"]["kept"].to_string();
            k.contains("goldens/.aside/w11")
        });
    });
}

/// A server that was in the cluster joins again, with a golden of its own besides the cluster's: only its own one is said
/// to be left over, never the one that is used again. "Delete it by hand" about a disk in use is bad advice.
#[test]
fn a_disk_the_cluster_has_is_not_left_over() {
    sandbox("a_disk_the_cluster_has_is_not_left_over", || {
        let mut t = two("cluster-left-over");
        golden(&t.a, &t.home_a, "w11", &pattern(1 << 20, 1));
        t.join();
        until("the cluster's golden", 60, || has(&t.a, "w11", SRV2));
        assert_eq!(t.b.post("/api/cluster/leave", &json!({})).status, 200);
        golden(&t.b, &t.home_b, "mine", &pattern(1 << 20, 2));
        let body = json!({"addr": SRV, "code": t.code(), "replace": true});
        ok(&t.b, "/api/cluster/join", body);
        t.sign_in_again();
        let left = || {
            let n = t.b.get("/api/notices").json();
            let of = |n: &Value| n["text"].as_str().unwrap().to_string();
            let mut l = n.as_array().unwrap().iter().map(of);
            l.find(|t| t.contains("before it joined"))
        };
        until("said to the admin", 15, || left().is_some());
        let n = left().unwrap();
        assert!(n.contains("goldens/mine"), "{n}");
        assert!(!n.contains("goldens/w11"), "{n}");
        assert!(has(&t.a, "w11", SRV2), "used again");
    });
}

/// A disk deleted and made again under the same name, both with a version 1, while a PC of the second server still reads
/// the old one: that PC keeps its own, the page says why the new one waits, and once the PC is gone nothing of the old
/// disk is served any more.
#[test]
fn a_disk_made_again_waits_for_the_pcs() {
    sandbox("a_disk_made_again_waits_for_the_pcs", || {
        let mut t = two("cluster-again");
        let pcs = add_pcs(1);
        let id = ok(
            &t.a,
            "/api/machines",
            json!({"mac": pcs[0].mac, "ip": pcs[0].ip.to_string(), "hostname": "pc01"}),
        )["id"]
            .as_i64()
            .unwrap();
        let iqn = iqn(&t.home_a);
        let disk = json!({"name": "steam", "size_gb": 1, "letter": "G"});
        let (one, two) = (pattern(1 << 20, 3), pattern(1 << 20, 5));
        ok(&t.a, "/api/games/disk", disk.clone());
        save_games(&t.a, &iqn, &pcs[0], id, "steam", 0, &one);
        t.join();
        until("the first disk", 30, || has(&t.a, "steam", SRV2));
        let g1 = format!("{iqn}:games-steam.g1");
        let mut old = Iscsi::login_at(SRV2, &g1).unwrap();

        ok(&t.a, "/api/games/delete", json!({"name": "steam"}));
        ok(&t.a, "/api/games/disk", disk);
        save_games(&t.a, &iqn, &pcs[0], id, "steam", 0, &two);
        until("the reason", 60, || {
            let o = on(&t.a, "steam", SRV2);
            o["why"].as_str().is_some_and(|w| w.contains("still use"))
        });
        assert!(old.read(0, 512) == one[..256 << 10], "it keeps its own");
        drop(old);
        until("the new disk", 60, || has(&t.a, "steam", SRV2));
        reads(SRV2, &g1, &two);
        assert!(!t.home_b.0.join("games/steam/copy").exists());
    });
}

// ---------- a PC starts from another server ----------

/// What PC `pc` gets from the server at `to`: its boot of golden w11, and its disk there.
fn boots(pc: &Pc, to: &'static str) -> Iscsi {
    let http = Http {
        from: Some(pc.ip),
        ..Http::at(to)
    };
    let (mac, ip) = (&pc.mac, pc.ip);
    let menu = http.get(&format!("/boot.ipxe?mac={mac}&ip={ip}")).text();
    assert!(menu.contains("/boot/diskless?golden=w11"), "{menu}");
    let s = http.get(&format!("/boot/diskless?golden=w11&mac={mac}&ip={ip}"));
    assert!(s.text().contains(to), "{}", s.text());
    Iscsi::login_from_to(pc.ip, to, &iqn_of(&s.text())).unwrap()
}

/// The servers `mac` is told to try, in that order, by the one at `from`.
fn tries(from: &'static str, mac: &str) -> Vec<String> {
    let s = Http::at(from).get(&format!("/route.ipxe?mac={mac}")).text();
    let l = s.split("http://").skip(1);
    l.map(|u| u.split('/').next().unwrap().to_string())
        .collect()
}

/// The golden's own script (`text`, installed from one of the servers) at the start of `pc`, whose disk comes from
/// `disk`: what it writes to the journal. Nothing it calls is the real thing: it sets a machine up.
fn guest(home: &Home, pc: &Pc, text: &str, disk: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let d = home.0.join("guest");
    let _ = std::fs::remove_dir_all(&d);
    let (bin, sys) = (
        d.join("bin"),
        d.join("sys/class/iscsi_connection/connection1:0"),
    );
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&sys).unwrap();
    std::fs::write(sys.join("address"), format!("{disk}\n")).unwrap();
    let out = d.join("journal");
    let tool = |name: &str, does: &str| {
        let p = bin.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{does}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };
    tool("logger", &format!("echo \"$*\" >> {}", out.display()));
    tool(
        "curl",
        &format!("exec /usr/bin/curl --interface {} \"$@\"", pc.ip),
    );
    tool("sleep", "exit 0");
    tool("sed", "exec /usr/bin/sed \"$@\"");
    tool("head", "exec /usr/bin/head \"$@\"");
    let script = d.join("broom-diskless.sh");
    std::fs::write(&script, text).unwrap();
    let r = std::process::Command::new("/usr/bin/timeout")
        .args(["20", "/bin/sh"])
        .arg(&script)
        .arg("run")
        .env("PATH", &bin)
        .env("BROOM_SYS", d.join("sys"))
        .output()
        .unwrap();
    let said = std::fs::read_to_string(&out).unwrap_or_default();
    format!("{said}{}", String::from_utf8_lossy(&r.stderr))
}

/// Two PCs, a golden for both, two servers that have it. → the PCs and what the golden begins with.
fn room(t: &mut Two) -> (Vec<Pc>, Vec<u8>) {
    let pcs = add_pcs(2);
    ok(&t.a, "/api/groups/create", json!({"name": "room"}));
    let ids: Vec<i64> = pcs
        .iter()
        .map(|pc| {
            let m = json!({"mac": pc.mac, "ip": pc.ip.to_string(), "hostname": pc.name});
            ok(&t.a, "/api/machines", m)["id"].as_i64().unwrap()
        })
        .collect();
    ok(
        &t.a,
        "/api/groups/set",
        json!({"name": "room", "machines": ids}),
    );
    let w11 = pattern(3 << 20, 7);
    let img = t.home_a.0.join("goldens/w11/golden.img");
    std::fs::create_dir_all(img.parent().unwrap()).unwrap();
    std::fs::write(&img, &w11).unwrap();
    ok(
        &t.a,
        "/api/diskless/golden",
        json!({"name": "w11", "os": "windows", "size_gb": 16, "groups": ["room"]}),
    );
    t.join();
    until("the golden on the second server", 30, || {
        has(&t.a, "w11", SRV2) && has(&t.b, "w11", SRV2)
    });
    (pcs, w11)
}

/// A key for `pc`'s Remote agent, once both servers have it.
fn agent_key(t: &Two, pc: &Pc) -> String {
    ok(&t.a, "/api/vnc/rekey", json!({"mac": pc.mac}));
    let of = |h: &Home| -> Option<String> {
        let db = rusqlite::Connection::open(h.0.join("bootrom.db")).unwrap();
        db.busy_timeout(Duration::from_secs(5)).unwrap();
        let k = format!("agentkey:{}", pc.mac);
        let sql = "SELECT value FROM config WHERE key=?1";
        let v: String = db.query_row(sql, [k], |r| r.get(0)).ok()?;
        serde_json::from_str::<Value>(&v).unwrap()["key"]
            .as_str()
            .map(Into::into)
    };
    let key = of(&t.home_a).unwrap();
    until("the key on both", 15, || {
        of(&t.home_b).as_ref() == Some(&key)
    });
    key
}

/// What `h`'s Machines page says of `pc`.
fn seen(h: &Http, pc: &Pc) -> Value {
    let l = h.get("/api/status").json();
    let mut l = l.as_array().unwrap().iter();
    l.find(|m| m["mac"] == pc.mac.as_str())
        .cloned()
        .unwrap_or_default()
}

/// The primary's pages show a PC that runs from the other server as that one knows it; when that server dies, nothing
/// of it is left.
#[test]
fn the_primary_shows_every_servers_pcs() {
    sandbox("the_primary_shows_every_servers_pcs", || {
        let mut t = two("cl-pcs");
        let (pcs, _) = room(&mut t);
        let (one, two) = (&pcs[0], &pcs[1]);
        let _disk = boots(two, SRV2);
        let mut here = Agent::start(one, SRV, &agent_key(&t, one)).unwrap();
        let mut there = Agent::start(two, SRV2, &agent_key(&t, two)).unwrap();
        here.ws.text(r#"{"t":"metrics","cpu":11,"ram":21}"#);
        there.ws.text(r#"{"t":"metrics","cpu":12,"ram":22}"#);
        let r = Http {
            to: Some(SRV2),
            ..Http::pc(two.ip)
        }
        .post("/api/ssd-low?free=5", &json!({}));
        assert_eq!(r.status, 204, "{}", r.text());
        // On both pages, whoever is the primary.
        for h in [&t.a, &t.b] {
            until("both PCs with their readings", 15, || {
                seen(h, one)["metrics"]["cpu"] == 11 && seen(h, two)["metrics"]["cpu"] == 12
            });
            let s = seen(h, two);
            assert!(s["remote"] == true && s["online"] == true, "{s}");
            assert_eq!(s["ssd_low"][0], 5, "{s}");
            let l = h.get("/api/vnc/agents").json();
            assert_eq!(l.as_array().unwrap().len(), 2, "{l}");
            until("the PC on its disk", 10, || {
                let d = h.get("/api/diskless").json();
                let m = d["goldens"][0]["status"]["machines"].as_array().cloned();
                m.is_some_and(|m| m.iter().any(|m| m["connected"] == true))
            });
        }
        // It starts from the first server now: what the second one says is of the session before.
        std::thread::sleep(Duration::from_secs(1));
        drop(boots(two, SRV));
        until("nothing left of the session before", 10, || {
            let s = seen(&t.a, two);
            s["ssd_low"].is_null() && s["metrics"].is_null()
        });
        t.srv_b.take().unwrap().crash();
        until("its agent gone with the server", 15, || {
            seen(&t.a, two)["remote"] == false
        });
        assert_eq!(seen(&t.a, one)["remote"], true);
        assert_eq!(
            t.a.get("/api/vnc/agents").json().as_array().unwrap().len(),
            1
        );
    });
}

/// A PC's screen on the primary's Remote page while its agent is connected to the other server.
#[test]
fn the_primary_shows_every_servers_screens() {
    use common::ws::{Msg, Ws};
    sandbox("the_primary_shows_every_servers_screens", || {
        let mut t = two("cl-screens");
        let (pcs, _) = room(&mut t);
        let pc = &pcs[1];
        let mut agent = Agent::start(pc, SRV2, &agent_key(&t, pc)).unwrap();
        until("its agent on the primary", 15, || {
            seen(&t.a, pc)["remote"] == true
        });
        let s = Duration::from_secs;
        let watch = |q: &str| Ws::open(&t.a, &format!("/api/vnc/view?host={}{q}", pc.name));
        assert_eq!(
            Ws::open(&Http::at(SRV), "/api/vnc/view?host=pc02").err(),
            Some(401),
            "signed out"
        );
        let mut v = watch("&q=70").unwrap();
        let c = agent.command(10).unwrap();
        assert_eq!((&c["op"], &c["q"]), (&json!("start"), &json!(70)));
        let picture: Vec<u8> = pattern(200_000, 3);
        agent.ws.bin(&picture);
        assert_eq!(v.next(s(5)), Some(Msg::Bin(picture)));
        // The viewer's own commands go on, others do not.
        v.text(r#"{"op":"power","do":"shutdown","delay":0,"msg":""}"#);
        v.text(r#"{"op":"mouse","x":5}"#);
        assert_eq!(agent.command(5).unwrap(), json!({"op": "mouse", "x": 5}));
        // Somebody controls it: said on the primary's wall, and a thumbnail does not push them out.
        until("in use", 10, || {
            t.a.get("/api/vnc/agents").json()[0]["busy"] == true
        });
        assert_eq!(watch("&w=320").err(), Some(409));
        // Another one takes over.
        let v2 = watch("").unwrap();
        assert_eq!(v.next(s(5)), Some(Msg::Closed));
        assert_eq!(agent.command(5).unwrap()["op"], "start");
        v2.close();
        assert_eq!(agent.command(5).unwrap(), json!({"op": "stop"}));
        // The server it is connected to hangs: no picture that stands still for ever.
        let mut v = watch("").unwrap();
        assert_eq!(agent.command(5).unwrap()["op"], "start");
        let b = t.srv_b.as_ref().unwrap();
        b.signal(libc::SIGSTOP);
        let at = Instant::now();
        assert_eq!(v.next(s(25)), Some(Msg::Closed));
        assert!(at.elapsed() < s(20), "{:?}", at.elapsed());
        b.signal(libc::SIGCONT);
    });
}

/// Restart, shut down and a screen mode reach a PC whose agent is connected to the other server; one server that hangs
/// does not hold up the PCs of the others.
#[test]
fn commands_reach_every_servers_pcs() {
    sandbox("commands_reach_every_servers_pcs", || {
        let mut t = two("cl-commands");
        let (pcs, _) = room(&mut t);
        let (one, two) = (&pcs[0], &pcs[1]);
        let mut here = Agent::start(one, SRV, &agent_key(&t, one)).unwrap();
        let mut there = Agent::start(two, SRV2, &agent_key(&t, two)).unwrap();
        until("both agents", 15, || {
            seen(&t.a, one)["remote"] == true && seen(&t.a, two)["remote"] == true
        });
        let ids: Vec<i64> = [one, two]
            .iter()
            .map(|pc| seen(&t.a, pc)["id"].as_i64().unwrap())
            .collect();
        let restart = json!({"action": "restart", "ids": ids, "delay": 7, "msg": "closing"});
        let r = ok(&t.a, "/api/power", restart.clone());
        assert_eq!(r["done"], 2, "{r}");
        for a in [&mut here, &mut there] {
            let c = a.command(5).unwrap();
            let want = json!({"op": "power", "do": "restart", "delay": 7, "msg": "closing"});
            assert_eq!(c, want);
        }
        let mode = json!({"group": "room", "mode": "1920x1080@165"});
        let r = ok(&t.a, "/api/machines/display", mode);
        assert_eq!(r["sent"], 2, "{r}");
        for a in [&mut here, &mut there] {
            assert_eq!(a.command(5).unwrap()["hz"], 165);
        }
        // It hangs: its PC is said not to be reached, soon, and the other one's goes down.
        t.srv_b.as_ref().unwrap().signal(libc::SIGSTOP);
        let at = Instant::now();
        let r = ok(&t.a, "/api/power", restart);
        assert!(at.elapsed() < Duration::from_secs(8), "{:?}", at.elapsed());
        assert_eq!(r["done"], 1, "{r}");
        let two_said = &r["results"].as_array().unwrap()[1];
        assert_eq!(two_said["ok"], false, "{r}");
        assert_eq!(here.command(5).unwrap()["do"], "restart");
        t.srv_b.as_ref().unwrap().signal(libc::SIGCONT);
    });
}

/// PC-01 belongs to the first server, PC-02 to the second. PC-01's server dies: it starts from the other one with the
/// set-up it made on the first, at the address it had, and goes home when that server is back.
#[test]
fn a_pc_goes_to_the_other_server() {
    sandbox("a_pc_goes_to_the_other_server", || {
        let mut t = two("cluster-boot");
        let (pcs, w11) = room(&mut t);
        // Broom shares them out by itself; the administrator's choice counts.
        until("each PC has a server", 5, || {
            let h = cluster(&t.a)["homes"]["homes"].clone();
            h.as_object().is_some_and(|h| h.len() == 2)
        });
        let c = cluster(&t.a);
        let id = |n: usize| c["servers"][n]["id"].clone();
        for (n, pc) in pcs.iter().enumerate() {
            let body = json!({"pc": pc.mac, "server": id(n)});
            ok(&t.a, "/api/cluster/home", body.clone());
            assert_eq!(t.b.post("/api/cluster/home", &body).status, 400);
        }
        t.copied(3);
        for from in [SRV, SRV2] {
            until("both can count on both", 5, || {
                tries(from, &pcs[0].mac) == [SRV, SRV2]
            });
            assert_eq!(tries(from, &pcs[1].mac), [SRV2, SRV]);
        }

        // PC-01 sets itself up on its own server, and keeps that.
        let pc = &pcs[0];
        let setup = pattern(64 << 10, 40);
        let mut d = boots(pc, SRV);
        assert!(d.read(0, 128) == w11[..64 << 10]);
        d.write(0, &setup);
        // The script in a golden from before there were several servers is told from a new one.
        let old = || {
            t.a.get("/api/notices")
                .text()
                .contains("Golden w11 was made")
        };
        let me = Http::pc(pc.ip);
        assert_eq!(me.get("/api/diskless/client?v=2").json()["first"], true);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!old());
        assert_eq!(me.get("/api/diskless/client").json()["first"], true);
        until("said once", 3, old);
        let r = me.request("POST", "/api/diskless/client/base-done", &[], b"done");
        assert_eq!(r.status, 200, "{}", r.text());
        drop(d);
        let mut d = boots(pc, SRV);
        assert!(d.read(0, 128) == setup, "its set-up");
        let game = pattern(64 << 10, 41);
        d.write(128, &game); // gone at its next start
        until("its set-up on the second server too", 40, || {
            cluster(&t.a)["homes"]["bases_twice"] == 1
        });

        // Both are up, and the second one's PC runs from there: what it asks the first one about itself is no answer.
        let script = t.a.get("/broom-diskless.sh").text();
        assert!(script.contains(&format!("SRV='{SRV}'")), "{script}");
        let two = boots(&pcs[1], SRV2);
        let said = guest(&t.home_b, &pcs[1], &script, "10.99.0.77");
        assert!(said.contains(&format!("server {SRV}: role none")), "{said}");
        drop(two);

        // The power cord of the first server.
        let dhcp = Dhcp::open();
        t.srv_a.take().unwrap().crash();
        drop(d);
        let died = Instant::now();
        let o = loop {
            let l = dhcp.offers(pc.mac6, 77, Duration::from_millis(500));
            if let Some(o) = l.into_iter().next() {
                break o;
            }
            assert!(
                died.elapsed() < Duration::from_secs(12),
                "{}",
                t.home_b.log()
            );
        };
        assert_eq!((o.siaddr.to_string(), o.yiaddr), (SRV2.to_string(), pc.ip));
        assert_eq!(tries(SRV2, &pc.mac), [SRV2, SRV]);
        let mut d = boots(pc, SRV2);
        assert!(d.read(0, 128) == setup, "set up on the other server");
        assert!(d.read(128, 128) == w11[64 << 10..128 << 10]);
        // The script in the golden names the server that is dead; this one gives the PC its disk.
        let said = guest(&t.home_b, pc, &script, SRV2);
        assert!(
            said.contains(&format!("server {SRV2}: role diskless, golden w11"))
                && said.contains("first boot: 0"),
            "{said}"
        );
        let log = t.home_b.log();
        let anew = |l: &str| l.contains("first boot on this version") && l.contains(&pc.name);
        assert!(!log.lines().any(anew), "{log}");
        until("a notice", 5, || {
            t.b.get("/api/notices").text().contains("in its place")
        });
        drop(d);

        // Back: the PC's next start is at home.
        t.srv_a = Some(Server::start(&t.home_a));
        until("home again", 10, || {
            tries(SRV, &pc.mac) == [SRV, SRV2] && tries(SRV2, &pc.mac) == [SRV, SRV2]
        });
        until("the primary answers alone", 10, || {
            let l = dhcp.offers(pc.mac6, 79, Duration::from_millis(500));
            l.len() == 1 && l[0].siaddr.to_string() == SRV
        });
        let l = dhcp.offers(pc.mac6, 78, Duration::from_secs(1));
        let from: Vec<_> = l.iter().map(|o| o.siaddr.to_string()).collect();
        assert_eq!(from, [SRV]);
        let mut d = boots(pc, SRV);
        assert!(d.read(0, 128) == setup);
        drop(d);

        // "Set up again" on the primary: the other server's copy is no good either.
        let list = t.a.get("/api/status").json();
        let its = |m: &&Value| m["mac"] == pc.mac.as_str();
        let id = &list.as_array().unwrap().iter().find(its).unwrap()["id"];
        ok(
            &t.a,
            "/api/diskless/rebuild",
            json!({"name": "w11", "id": id}),
        );
        until("no set-up of it anywhere", 10, || {
            cluster(&t.a)["homes"]["bases"] == 0
        });
    });
}

/// The servers do not hear each other, the PCs hear both: both answer, and never give two PCs one address.
#[test]
fn both_answer_when_cut() {
    sandbox("both_answer_when_cut", || {
        let mut t = two("cluster-apart");
        t.join();
        for h in [&t.a, &t.b] {
            until("live", 5, || {
                state_of(h, SRV) == "live" && state_of(h, SRV2) == "live"
            });
        }
        let dhcp = Dhcp::open();
        let take = |mac: [u8; 6], xid: u32, o: &common::clients::DhcpReply| {
            let (ip, srv) = (o.yiaddr.octets(), o.siaddr.octets());
            dhcp.exchange(REQUEST, mac, xid, &[(50, &ip), (54, &srv)])
        };
        let known = dhcp.exchange(DISCOVER, MAC, 1, &[]);
        assert_eq!(take(MAC, 2, &known).msg_type(), ACK);
        t.copied(3);
        apart(true);
        until("cut", 15, || {
            state_of(&t.a, SRV2) == "silent" && state_of(&t.b, SRV) == "silent"
        });
        let l = dhcp.offers(MAC, 3, Duration::from_secs(1));
        assert_eq!(l.len(), 2, "both answer");
        assert!(l.iter().all(|o| o.yiaddr == known.yiaddr), "its address");
        // New PCs, half of them with each server.
        let mut given = vec![known.yiaddr];
        for n in 0..8u8 {
            let mac = [2, 0, 0, 0, 8, n];
            let mut l = dhcp.offers(mac, 100 + n as u32, Duration::from_millis(500));
            l.sort_by_key(|o| o.siaddr);
            assert_eq!(l.len(), 2);
            let r = take(mac, 200 + n as u32, &l[n as usize % 2]);
            assert_eq!(r.msg_type(), ACK);
            assert!(!given.contains(&r.yiaddr), "{} twice", r.yiaddr);
            given.push(r.yiaddr);
        }
        apart(false);
        until("together again", 15, || {
            state_of(&t.a, SRV2) == "live" && state_of(&t.b, SRV) == "live"
        });
        until("one answers", 5, || {
            dhcp.offers(MAC, 4, Duration::from_millis(500)).len() == 1
        });
        t.copied(10);
    });
}

/// A server that is restarted says so: the other one starts the PCs at once, not after the 6 s of a dead one.
#[test]
fn a_restart_is_announced() {
    sandbox("a_restart_is_announced", || {
        let mut t = two("cluster-restart");
        t.join();
        until("live", 5, || state_of(&t.b, SRV) == "live");
        let dhcp = Dhcp::open();
        t.srv_a.take().unwrap().stop();
        let at = Instant::now();
        until("the second one answers", 4, || {
            let l = dhcp.offers(MAC, 5, Duration::from_millis(300));
            l.first().is_some_and(|o| o.siaddr.to_string() == SRV2)
        });
        assert!(at.elapsed() < Duration::from_secs(3));
        assert_eq!(state_of(&t.b, SRV), "leaving");
        assert!(!t.b.get("/api/notices").text().contains("is not answering"));
        t.srv_a = Some(Server::start(&t.home_a));
        until("back", 8, || state_of(&t.b, SRV) == "live");
    });
}

// ---------- a new primary ----------

/// The servers stop hearing each other, or hear each other again. The PCs' side hears both.
fn apart(yes: bool) {
    let on = if yes { "on" } else { "off" };
    sh(&format!(
        "for p in p2 p3; do ip -n sw link set $p type bridge_slave isolated {on}; done"
    ));
}

fn role(h: &Http) -> String {
    let c = cluster(h);
    match c["sure"].as_bool() {
        Some(false) => "asks".into(),
        _ => c["role"].as_str().unwrap_or("none").into(),
    }
}

/// Both servers agree who is the primary: the one at `addr`.
fn led_by(t: &Two, addr: &str, secs: u64) -> Duration {
    until(&format!("{addr} is the primary"), secs, || {
        [&t.a, &t.b].iter().all(|h| {
            let c = cluster(h);
            let l = c["servers"].as_array().unwrap();
            let p: Vec<_> = l.iter().filter(|s| s["primary"] == true).collect();
            let both = l.iter().all(|s| s["state"] == "live");
            both && p.len() == 1 && p[0]["addr"] == addr && c["sure"] == true
        })
    })
}

fn names(h: &Http) -> Vec<String> {
    let l = h.get("/api/status").json();
    let mut l: Vec<_> = (l.as_array().unwrap().iter())
        .filter_map(|m| m["hostname"].as_str().map(String::from)) // others only got an address
        .collect();
    l.sort();
    l
}

/// The primary's power cord: half a minute later the other server takes changes. The first one comes back as a
/// secondary, with them.
#[test]
fn another_server_becomes_the_primary() {
    sandbox("another_server_becomes_the_primary", || {
        let mut t = two("cluster-new");
        t.join();
        add_pc(&t.a, 1);
        led_by(&t, SRV, 5);
        let m = json!({"mac": "02:00:00:00:01:02", "hostname": "pc2"});
        let r = t.b.post("/api/machines", &m);
        assert!(r.status == 409 && r.text().contains(SRV), "{}", r.text());

        t.srv_a.take().unwrap().crash();
        let took = until("a new primary", 45, || role(&t.b) == "primary");
        assert!(took > Duration::from_secs(27), "after {took:?}");
        add_pc(&t.b, 2);
        until("a notice", 3, || {
            let n = t.b.get("/api/notices").text();
            n.contains("This server is the primary now")
        });
        let dhcp = Dhcp::open();
        let o = dhcp.exchange(DISCOVER, MAC, 1, &[]);
        assert_eq!(o.siaddr.to_string(), SRV2);

        // The old one is back: at no moment two that give addresses or take changes.
        t.srv_a = Some(Server::start(&t.home_a));
        let m = json!({"mac": "02:00:00:00:01:03", "hostname": "pc3"});
        until("the first server follows", 15, || {
            let r = t.a.post("/api/machines", &m);
            assert_eq!(r.status, 409, "{}", r.text());
            for o in dhcp.offers([2, 0, 0, 0, 9, 4], 5, Duration::from_millis(300)) {
                assert_eq!(o.siaddr.to_string(), SRV2);
            }
            role(&t.a) == "secondary"
        });
        led_by(&t, SRV2, 5);
        t.copied(10);
        assert_eq!(names(&t.a), ["pc1", "pc2"]);
        assert_eq!(cluster(&t.a)["homes"]["asides"], json!([]));
        assert!(cluster(&t.a)["since"].as_u64().unwrap() > 0);

        // And the other way round.
        t.srv_b.take().unwrap().crash();
        until("the first one again", 45, || role(&t.a) == "primary");
        add_pc(&t.a, 3);
        t.srv_b = Some(Server::start_second(&t.home_b));
        led_by(&t, SRV, 15);
        t.copied(10);
        assert_eq!(names(&t.b), ["pc1", "pc2", "pc3"]);
    });
}

/// The network between them is cut, an administrator works on both. Together again: one primary, and what was changed on
/// the other one is in a list and in a file.
#[test]
fn a_split_sets_one_side_aside() {
    sandbox("a_split_sets_one_side_aside", || {
        let mut t = two("cluster-split");
        t.join();
        add_pc(&t.a, 1);
        led_by(&t, SRV, 5);
        t.copied(3);
        apart(true);
        until("two primaries", 50, || role(&t.b) == "primary");
        assert_eq!(role(&t.a), "primary");
        add_pc(&t.a, 2);
        ok(&t.a, "/api/groups/create", json!({"name": "row1"}));
        add_pc(&t.b, 3);
        apart(false);
        led_by(&t, SRV2, 20);
        t.copied(10);
        assert_eq!(names(&t.a), ["pc1", "pc3"]);
        let lists = || cluster(&t.b)["homes"]["asides"].clone();
        until("the list, on the primary's page", 10, || {
            lists().as_array().is_some_and(|l| l.len() == 1)
        });
        let l = lists();
        let list = &l[0]["list"];
        let changes = list["changes"].as_array().unwrap();
        let what: Vec<_> = (changes.iter())
            .map(|c| (c["who"].clone(), c["name"].clone()))
            .collect();
        assert_eq!(
            what,
            [
                (json!("admin"), json!("pc2")),
                (json!("admin"), json!("groups"))
            ],
            "{l}"
        );
        let file = t.home_a.0.join(list["file"].as_str().unwrap());
        let db = rusqlite::Connection::open(&file).unwrap();
        let n: i64 = db
            .query_row("SELECT COUNT(*) FROM machines", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2, "the first server's data as it was");
        for h in [&t.a, &t.b] {
            let text = h.get("/api/cluster").text();
            assert!(!text.contains("stored") && !text.contains("salt"), "{text}");
        }
        until("a notice", 3, || {
            let n = t.a.get("/api/notices").text();
            n.contains("the list is on the Servers page")
        });
        // Dealt with: gone for good, the file stays.
        let done = json!({"server": l[0]["server"], "id": list["id"]});
        ok(&t.b, "/api/cluster/aside", done);
        assert_eq!(lists(), json!([]));
        std::thread::sleep(Duration::from_secs(4));
        assert_eq!(lists(), json!([]));
        assert!(file.exists());
    });
}

/// The old primary took a change that the new one never got, and nobody did anything on the new one: nothing is lost.
#[test]
fn a_change_only_the_old_primary_had_is_kept() {
    sandbox("a_change_only_the_old_primary_had_is_kept", || {
        let mut t = two("cluster-kept");
        t.join();
        add_pc(&t.a, 1);
        led_by(&t, SRV, 5);
        t.copied(3);
        apart(true);
        until("the other one is silent", 10, || {
            state_of(&t.a, SRV2) == "silent"
        });
        add_pc(&t.a, 2);
        // A PC that only the new one served.
        until("two primaries", 45, || role(&t.b) == "primary");
        t.srv_a.take().unwrap().crash();
        let dhcp = Dhcp::open();
        let o = dhcp.exchange(DISCOVER, MAC, 1, &[]);
        let (ip, srv) = (o.yiaddr.octets(), o.siaddr.octets());
        let r = dhcp.exchange(REQUEST, MAC, 2, &[(50, &ip), (54, &srv)]);
        assert_eq!((r.msg_type(), o.siaddr.to_string()), (ACK, SRV2.into()));
        apart(false);
        t.srv_a = Some(Server::start(&t.home_a));
        led_by(&t, SRV, 20);
        t.copied(10);
        assert_eq!(names(&t.b), ["pc1", "pc2"]);
        assert_eq!(cluster(&t.a)["homes"]["asides"], json!([]));
        until("the PC's address, on both", 5, || {
            let l = shared(&t.home_a);
            l.iter()
                .any(|l| l.starts_with("leases") && l.contains(&o.yiaddr.to_string()))
        });
        t.copied(3);
    });
}

/// From the Servers page, while everything runs.
#[test]
fn the_administrator_chooses_another_primary() {
    sandbox("the_administrator_chooses_another_primary", || {
        let mut t = two("cluster-choose");
        t.join();
        add_pc(&t.a, 1);
        led_by(&t, SRV, 5);
        let id = |n: usize| json!({"id": cluster(&t.a)["servers"][n]["id"]});
        let (first, second) = (id(0), id(1));
        let r = t.b.post("/api/cluster/primary", &second);
        assert_eq!(r.status, 400, "only on the primary: {}", r.text());
        let r = t.a.post("/api/cluster/primary", &first);
        assert_eq!(r.status, 400, "it is the primary: {}", r.text());
        until("handed over", 5, || {
            let r = t.a.post("/api/cluster/primary", &second);
            assert!(r.status == 200 || r.status == 400, "{}", r.text());
            r.status == 200
        });
        assert_eq!(
            (role(&t.a), role(&t.b)),
            ("secondary".into(), "primary".into())
        );
        add_pc(&t.b, 2);
        led_by(&t, SRV2, 5);
        t.copied(5);
        // Not to one that is off. The role stays where it is, and works.
        t.srv_a.take().unwrap().stop();
        until("it is gone", 10, || state_of(&t.b, SRV) != "live");
        let r = t.b.post("/api/cluster/primary", &first);
        assert_eq!(r.status, 400, "{}", r.text());
        add_pc(&t.b, 3);
        t.srv_a = Some(Server::start(&t.home_a));
        led_by(&t, SRV2, 15);
        until("and back", 10, || {
            t.b.post("/api/cluster/primary", &first).status == 200
        });
        led_by(&t, SRV, 5);
        t.copied(5);
        assert_eq!(names(&t.a), ["pc1", "pc2", "pc3"]);
    });
}

/// An update, a crash that systemd repairs: the primary stays the primary.
#[test]
fn a_restart_keeps_the_role() {
    sandbox("a_restart_keeps_the_role", || {
        let mut t = two("cluster-role");
        t.join();
        led_by(&t, SRV, 5);
        t.srv_a.take().unwrap().stop();
        // Longer than a dead one is waited for.
        std::thread::sleep(Duration::from_secs(40));
        assert_eq!(role(&t.b), "secondary");
        t.srv_a = Some(Server::start(&t.home_a));
        let took = led_by(&t, SRV, 10);
        assert!(took < Duration::from_secs(6), "{took:?}");
        add_pc(&t.a, 1);
        t.srv_a.take().unwrap().crash();
        std::thread::sleep(Duration::from_secs(10));
        t.srv_a = Some(Server::start(&t.home_a));
        led_by(&t, SRV, 10);
        add_pc(&t.a, 2);
        // Alone after a power cut: it asks for a moment, and then goes on.
        t.srv_b.take().unwrap().crash();
        t.srv_a.take().unwrap().crash();
        t.srv_a = Some(Server::start(&t.home_a));
        let took = until("the primary again", 20, || role(&t.a) == "primary");
        assert!(took > Duration::from_secs(5), "{took:?}");
        add_pc(&t.a, 3);
    });
}

/// The disks when the role goes over: the new primary's versions reach the old one, and what both made apart is never
/// mixed nor lost.
#[test]
fn disks_follow_the_new_primary() {
    sandbox("disks_follow_the_new_primary", || {
        let mut t = two("cluster-roledisk");
        let pcs = add_pcs(1);
        let m = json!({"mac": pcs[0].mac, "ip": pcs[0].ip.to_string(), "hostname": "pc01"});
        let id = ok(&t.a, "/api/machines", m)["id"].as_i64().unwrap();
        let iqn = iqn(&t.home_a);
        let pc = (&pcs[0], id);
        let steam = json!({"name": "steam", "size_gb": 1, "letter": "G"});
        ok(&t.a, "/api/games/disk", steam);
        let data = |n: u32| pattern(1 << 20, n as _);
        save_games_at((&t.a, SRV), &iqn, pc, "steam", 0, &data(1));
        t.join();
        until("version 1 on both", 30, || {
            on(&t.a, "steam", SRV2)["ver"] == 1 && has(&t.a, "steam", SRV2)
        });
        let server = |t: &Two, n: usize| json!({"id": cluster(&t.a)["servers"][n]["id"]});

        hand_over(&t.a, &server(&t, 1));
        until("it takes an update", 10, || {
            Iscsi::login_at(SRV2, &format!("{iqn}:games-steam.g1")).is_ok()
        });
        save_games_at((&t.b, SRV2), &iqn, pc, "steam", 1, &data(2));
        until("version 2 on the first server", 30, || {
            on(&t.b, "steam", SRV)["ver"] == 2 && has(&t.b, "steam", SRV)
        });
        reads(SRV, &format!("{iqn}:games-steam.g2"), &data(2));
        hand_over(&t.b, &server(&t, 0));
        led_by(&t, SRV, 10);

        // Each makes its own version 3.
        apart(true);
        until("two primaries", 50, || role(&t.b) == "primary");
        save_games_at((&t.a, SRV), &iqn, pc, "steam", 2, &data(3));
        save_games_at((&t.b, SRV2), &iqn, pc, "steam", 2, &data(4));
        apart(false);
        led_by(&t, SRV2, 20);
        until("one version 3", 40, || {
            on(&t.b, "steam", SRV)["ver"] == 3 && has(&t.b, "steam", SRV)
        });
        for to in [SRV, SRV2] {
            reads(to, &format!("{iqn}:games-steam.g3"), &data(4));
            reads(to, &format!("{iqn}:games-steam.g2"), &data(2));
        }
        let n = t.a.get("/api/notices").text();
        assert!(n.contains("only here") && n.contains("steam"), "{n}");
        let aside = t.home_a.0.join("games/steam/aside");
        let kept = std::fs::read_dir(&aside).unwrap().flatten();
        let kept: Vec<_> = kept.map(|e| e.file_name()).collect();
        assert!(!kept.is_empty(), "the first server's version 3");
    });
}

/// Another state of image "ubuntu" (`g`, changed here), published on the server of `h`. `wait`: until it is done.
fn publish_again(h: &Http, g: &mut Golden, wait: bool) {
    let n = g.disk.len();
    g.disk[n - 3_000_000..n - 2_900_000].fill(0x5a);
    ok(h, "/api/images/upload-start", json!({"name": "ubuntu"}));
    for (i, chunk) in g.disk.chunks(8 << 20).enumerate() {
        let at = i * (8 << 20);
        let p =
            format!("/api/images/upload-chunk?name=ubuntu&file=golden.img&offset={at}&total={n}");
        assert_eq!(h.put(&p, chunk).status, 200);
    }
    ok(h, "/api/images/upload-done", json!({"name": "ubuntu"}));
    if wait {
        wait_job(h, "ubuntu");
    }
}

/// Two servers that both have image "ubuntu", the first one the primary.
fn with_image(test: &str, mode: &str) -> (Two, Golden) {
    let mut t = two(test);
    add_pc(&t.a, 1);
    let g = linux_golden(&t.home_a.0);
    let id = publish_golden(&t.a, "ubuntu", &g);
    ok(
        &t.a,
        "/api/images/cache-mode",
        json!({"id": id, "mode": mode}),
    );
    wait_job(&t.a, "ubuntu");
    t.join();
    led_by(&t, SRV, 5);
    until("the image on both", 60, || has(&t.a, "ubuntu", SRV2));
    (t, g)
}

fn image_at(h: &Home) -> Vec<u8> {
    std::fs::read(h.0.join("images/ubuntu/image.img")).unwrap()
}

/// The primary dies right after an image was published again: the new primary has the database's word of it, not its
/// files. The old one comes back: it has what nobody else has, is the primary again, and that is the end of it.
fn image_not_copied(test: &'static str, mode: &'static str) {
    sandbox(test, || {
        let (mut t, mut g) = with_image(&format!("cl-{mode}"), mode);
        std::thread::sleep(Duration::from_secs(3));
        publish_again(&t.a, &mut g, true);
        // The database's part is copied at once, the files some seconds later.
        std::thread::sleep(Duration::from_millis(300));
        t.srv_a.take().unwrap().crash();
        assert!(image_at(&t.home_b) != g.disk, "the test came too late");
        until("a new primary", 50, || role(&t.b) == "primary");
        until("said that it is not whole", 10, || {
            t.b.get("/api/notices").text().contains("ubuntu")
        });
        std::thread::sleep(Duration::from_secs(3));
        assert!(
            !has(&t.b, "ubuntu", SRV2),
            "not offered as if it were whole"
        );
        t.srv_a = Some(Server::start(&t.home_a));
        until("the old primary again", 40, || {
            role(&t.a) == "primary" && role(&t.b) == "secondary"
        });
        until("the image on both", 60, || has(&t.a, "ubuntu", SRV2));
        assert!(image_at(&t.home_a) == g.disk, "the new one is kept");
        assert!(image_at(&t.home_b) == g.disk);
        let term = cluster(&t.a)["term"].clone();
        assert!(term.as_u64().unwrap() <= 3, "{term}");
        std::thread::sleep(Duration::from_secs(5));
        assert_eq!(cluster(&t.a)["term"], term);
        assert_eq!(
            (role(&t.a), role(&t.b)),
            ("primary".into(), "secondary".into())
        );
    });
}

#[test]
fn an_image_not_copied_yet_is_kept() {
    image_not_copied("an_image_not_copied_yet_is_kept", "disk");
}

#[test]
fn an_image_in_ram_not_copied_yet_is_kept() {
    image_not_copied("an_image_in_ram_not_copied_yet_is_kept", "zram");
}

/// While the primary is off, an image is published again on the new one: the old primary's is just older.
#[test]
fn an_older_image_is_only_brought_up_to_date() {
    sandbox("an_older_image_is_only_brought_up_to_date", || {
        let (mut t, mut g) = with_image("cl-newer", "disk");
        t.srv_a.take().unwrap().crash();
        until("a new primary", 50, || role(&t.b) == "primary");
        publish_again(&t.b, &mut g, true);
        t.srv_a = Some(Server::start(&t.home_a));
        until("the later one on both", 60, || {
            image_at(&t.home_a) == g.disk && has(&t.b, "ubuntu", SRV)
        });
        let said = t.a.get("/api/notices").text();
        assert!(!said.contains("ubuntu"), "{said}");
        assert!(!t.home_a.0.join("images/.aside").exists());
    });
}

/// Work on a disk or an image is on the primary only: the role stays until it is done.
#[test]
fn the_role_stays_while_something_is_being_made() {
    sandbox("the_role_stays_while_something_is_being_made", || {
        let (t, mut g) = with_image("cl-job", "disk");
        let id = json!({"id": cluster(&t.a)["servers"][1]["id"]});
        publish_again(&t.a, &mut g, false);
        let r = t.a.post("/api/cluster/primary", &id);
        assert_eq!(r.status, 400, "{}", r.text());
        assert!(r.text().contains("ubuntu"), "{}", r.text());
        let done = wait_job(&t.a, "ubuntu");
        assert!(done.starts_with('✓'), "{done}");
        assert!(image_at(&t.home_a) == g.disk);
        until("the image on both", 60, || has(&t.a, "ubuntu", SRV2));
        until("the other one is the primary", 30, || {
            t.a.post("/api/cluster/primary", &id).status == 200 || role(&t.b) == "primary"
        });
    });
}

/// The new primary lacks an image and a golden, and an administrator changed something there: the old one follows, and
/// the new one gets them from it.
#[test]
fn an_image_only_the_old_primary_has_is_not_lost() {
    sandbox("an_image_only_the_old_primary_has_is_not_lost", || {
        let (mut t, mut g) = with_image("cl-only", "disk");
        std::thread::sleep(Duration::from_secs(3));
        publish_again(&t.a, &mut g, true);
        let disk: Vec<u8> = (0..3u32 << 20).map(|i| (i / 777) as u8).collect();
        golden(&t.a, &t.home_a, "w11", &disk);
        std::thread::sleep(Duration::from_millis(300));
        t.srv_a.take().unwrap().crash();
        let w11 = t.home_b.0.join("goldens/w11/golden.img");
        assert!(image_at(&t.home_b) != g.disk, "the test came too late");
        assert!(!w11.exists(), "the test came too late");
        until("a new primary", 50, || role(&t.b) == "primary");
        assert!(t.b.get("/api/diskless").text().contains("w11"));
        add_pc(&t.b, 7);
        t.srv_a = Some(Server::start(&t.home_a));
        led_by(&t, SRV2, 40);
        for what in ["ubuntu", "w11"] {
            until(what, 60, || has(&t.b, what, SRV) && has(&t.b, what, SRV2));
        }
        assert!(image_at(&t.home_a) == g.disk && image_at(&t.home_b) == g.disk);
        assert!(head(&w11, disk.len()) == disk);
        // The PCs get it there, under the name the database has.
        let iqn = iqn(&t.home_b);
        let at = |n: &u32| Iscsi::login_at(SRV2, &format!("{iqn}:ubuntu.g{n}")).is_ok();
        let n = (1..9).rev().find(at).expect("the image is served");
        reads(SRV2, &format!("{iqn}:ubuntu.g{n}"), &g.disk[..1 << 20]);
        let said = t.a.get("/api/notices").text();
        assert!(!said.contains("aside"), "{said}");
        // And it is one like any other from now on: the role goes back without a question.
        t.copied(10);
        let c = cluster(&t.b);
        let l = c["servers"].as_array().unwrap();
        let id = json!({"id": l.iter().find(|s| s["addr"] == SRV).unwrap()["id"]});
        hand_over(&t.b, &id);
        led_by(&t, SRV, 40);
        assert!(names(&t.a).contains(&"pc7".into()));
    });
}

/// A cable from server to server, besides the PCs' network.
fn direct_cable(t: &Two) {
    sh("ip -n srv link add d0 type veth peer name d0 netns srv2
        ip -n srv addr add 10.77.0.1/24 dev d0
        ip -n srv2 addr add 10.77.0.2/24 dev d0
        ip -n srv link set d0 up
        ip -n srv2 link set d0 up");
    let c = cluster(&t.a);
    let all = c["servers"].as_array().unwrap();
    for (s, link) in all.iter().zip(["10.77.0.1", "10.77.0.2"]) {
        let m = json!({"id": s["id"], "weight": s["weight"], "link": link});
        ok(&t.a, "/api/cluster/server", m);
    }
    std::thread::sleep(Duration::from_secs(4));
}

/// As below, and the primary has an image that the other one could not copy: it does not take the role back while it
/// reaches no PC, or the two would change places for ever.
#[test]
fn a_primary_without_its_cable_does_not_come_back() {
    sandbox("a_primary_without_its_cable_does_not_come_back", || {
        let (t, mut g) = with_image("cl-tofro", "disk");
        direct_cable(&t);
        // The copy cannot be made, as with a full drive.
        let block = t.home_b.0.join("images/ubuntu/copy");
        std::fs::write(&block, b"x").unwrap();
        publish_again(&t.a, &mut g, true);
        std::thread::sleep(Duration::from_secs(2));
        sh(&format!("ip -n srv link set {SRV_IF} down"));
        until("the other one is the primary", 60, || {
            role(&t.b) == "primary"
        });
        let term = cluster(&t.b)["term"].clone();
        for _ in 0..80 {
            let c = cluster(&t.b);
            assert_eq!((&c["role"], &c["term"]), (&json!("primary"), &term), "{c}");
            std::thread::sleep(Duration::from_millis(500));
        }
        // In again: only it was changed, so it is the primary, and the copy goes on.
        sh(&format!("ip -n srv link set {SRV_IF} up"));
        led_by(&t, SRV, 40);
        std::fs::remove_file(block).unwrap();
        until("the image on both", 90, || has(&t.a, "ubuntu", SRV2));
    });
}

/// A primary that crashes again and again, never away for half a minute: another one takes the role, and keeps it.
#[test]
fn a_primary_that_keeps_crashing_is_replaced() {
    sandbox("a_primary_that_keeps_crashing_is_replaced", || {
        let mut t = two("cl-crash");
        t.join();
        led_by(&t, SRV, 5);
        // The other one has listened for long enough to know.
        std::thread::sleep(Duration::from_secs(30));
        for n in 1..=8 {
            if role(&t.b) == "primary" {
                break;
            }
            assert!(n < 8, "still the primary after {n} crashes");
            until("it runs", 15, || role(&t.a) == "primary");
            std::thread::sleep(Duration::from_secs(1));
            t.srv_a.take().unwrap().crash();
            t.srv_a = Some(Server::start(&t.home_a));
            std::thread::sleep(Duration::from_secs(2));
        }
        led_by(&t, SRV2, 20);
        let said = t.b.get("/api/notices").text();
        assert!(said.contains("keeps crashing"), "{said}");
        add_pc(&t.b, 7);
        t.copied(20);
    });
}

/// The PC took the other server's offer, and the primary is back before it asked for the address: that one still
/// gives it.
#[test]
fn an_offer_is_kept() {
    sandbox("an_offer_is_kept", || {
        let mut t = two("cl-offer");
        t.join();
        led_by(&t, SRV, 5);
        let dhcp = Dhcp::open();
        t.srv_a.take().unwrap().crash();
        until("the other one answers", 15, || {
            let l = dhcp.offers(MAC, 1, Duration::from_millis(300));
            l.iter().any(|o| o.siaddr.to_string() == SRV2)
        });
        let ip = dhcp.exchange(DISCOVER, MAC, 2, &[]).yiaddr.octets();
        t.srv_a = Some(Server::start(&t.home_a));
        until("the primary answers alone", 15, || {
            let l = dhcp.offers([2, 0, 0, 0, 9, 7], 3, Duration::from_millis(300));
            l.len() == 1 && l[0].siaddr.to_string() == SRV
        });
        let from: std::net::Ipv4Addr = SRV2.parse().unwrap();
        let r = dhcp.exchange(REQUEST, MAC, 2, &[(50, &ip), (54, &from.octets())]);
        assert_eq!((r.msg_type(), r.yiaddr.octets()), (ACK, ip));
    });
}

/// Both servers get new addresses while neither hears the other, and there is no direct cable.
#[test]
fn both_servers_move_at_once() {
    sandbox("both_servers_move_at_once", || {
        let mut t = two("cl-moved");
        t.join();
        led_by(&t, SRV, 5);
        t.srv_a.take().unwrap().stop();
        t.srv_b.take().unwrap().stop();
        const NEW: [&str; 2] = ["10.99.0.4", "10.99.0.5"];
        for (home, new) in [&t.home_a, &t.home_b].into_iter().zip(NEW) {
            let db = rusqlite::Connection::open(home.0.join("bootrom.db")).unwrap();
            let set = "UPDATE config SET value=?1 WHERE key='dhcp_server_ip'";
            assert_eq!(db.execute(set, [new]).unwrap(), 1);
        }
        sh(&format!(
            "ip -n srv addr del {SRV}/24 dev {SRV_IF}; ip -n srv2 addr del {SRV2}/24 dev {SRV_IF}
             ip -n srv addr add {}/24 dev {SRV_IF}; ip -n srv2 addr add {}/24 dev {SRV_IF}",
            NEW[0], NEW[1]
        ));
        let _servers = [
            Server::start_moved(&t.home_a, "srv", NEW[0]),
            Server::start_moved(&t.home_b, "srv2", NEW[1]),
        ];
        let sign = |at| pw::sign_in_via(Http::at(at), "admin", PASSWORD).unwrap();
        (t.a, t.b) = (sign(NEW[0]), sign(NEW[1]));
        until("they hear each other", 30, || {
            state_of(&t.a, NEW[1]) == "live" && state_of(&t.b, NEW[0]) == "live"
        });
        assert_eq!(role(&t.a), "primary");
        add_pc(&t.a, 3);
        t.copied(10);
    });
}

/// A server left while the primary was off, and somebody turned its DHCP server on: both say that there are two.
#[test]
fn two_dhcp_servers_are_noticed() {
    sandbox("two_dhcp_servers_are_noticed", || {
        let mut t = two("cl-dhcp");
        t.join();
        led_by(&t, SRV, 5);
        t.srv_a.take().unwrap().stop();
        ok(&t.b, "/api/cluster/leave", json!({}));
        let on = json!({"mode": "full", "iface": SRV_IF, "server_ip": SRV2, "netmask": "255.255.255.0",
            "range_start": "10.99.0.100", "range_end": "10.99.0.200", "lease": "12h"});
        ok(&t.b, "/api/dhcp", on);
        // The first one's network card got its address by DHCP: the client's port is taken there.
        let mut client = std::process::Command::new("ip")
            .args(["netns", "exec", "srv", "perl", "-MIO::Socket::INET", "-e"])
            .arg("$s=IO::Socket::INET->new(LocalPort=>68,Proto=>'udp') or die; sleep 99")
            .spawn()
            .unwrap();
        t.srv_a = Some(Server::start(&t.home_a));
        t.a = login();
        for (h, other) in [(&t.a, SRV2), (&t.b, SRV)] {
            until("two DHCP servers", 40, || {
                let said = h.get("/api/notices").text();
                said.contains("Another DHCP server") && said.contains(other)
            });
        }
        let leases = shared(&t.home_a)
            .into_iter()
            .filter(|l| l.starts_with("leases"));
        assert_eq!(leases.count(), 0, "the question took no address");
        client.kill().unwrap();
        client.wait().unwrap();
    });
}

/// The primary's cable to the PCs is out, and the two servers still hear each other over the direct one.
#[test]
fn a_primary_without_its_cable_is_replaced() {
    sandbox("a_primary_without_its_cable_is_replaced", || {
        let mut t = two("cl-cable");
        t.join();
        led_by(&t, SRV, 5);
        direct_cable(&t);
        sh(&format!("ip -n srv link set {SRV_IF} down"));
        until("its cable is out", 10, || state_of(&t.b, SRV) == "lan_down");
        until("the other one is the primary", 45, || {
            role(&t.b) == "primary"
        });
        add_pc(&t.b, 7);
        // It follows, over the direct cable, and stays a secondary when its own is in again.
        sh(&format!("ip -n srv link set {SRV_IF} up"));
        until("the change on both", 40, || {
            names(&t.a).contains(&"pc7".into())
        });
        assert_eq!(
            (role(&t.a), role(&t.b)),
            ("secondary".into(), "primary".into())
        );
    });
}

/// Three servers on one LAN, joined, the first one the primary.
struct Three {
    h: [Http; 3],
    home: [Home; 3],
    srv: [Option<Server>; 3],
}

const THREE: [&str; 3] = [SRV, SRV2, SRV3];

impl Three {
    fn new(test: &str) -> Three {
        two_servers();
        third_server();
        let home = ["a", "b", "c"].map(|x| Home::new(&format!("{test}-{x}")));
        let srv = [0, 1, 2].map(|n| Some(Server::start_at(THREE[n], &home[n])));
        let h = [0, 1, 2].map(|n| admin_via(&home[n], &Http::at(THREE[n])));
        configure_network(&h[0]);
        for n in [1, 2] {
            let own = json!({"mode": "off", "iface": SRV_IF, "server_ip": THREE[n], "netmask": "255.255.255.0"});
            ok(&h[n], "/api/dhcp", own);
            let code = ok(&h[0], "/api/cluster/invite", json!({}))["code"].clone();
            let to = json!({"addr": SRV, "code": code});
            ok(&h[n], "/api/cluster/join", to);
        }
        let mut t = Three { h, home, srv };
        t.same(15);
        for n in [1, 2] {
            t.sign_in(n);
        }
        t.led_by(0, &[0, 1, 2], 10);
        until("all hear each other", 15, || {
            t.h.iter().all(|h| {
                let c = cluster(h);
                let l = c["servers"].as_array().unwrap();
                l.len() == 3 && l.iter().all(|s| s["state"] == "live")
            })
        });
        t
    }

    /// The id of server `n`, as the first one knows it.
    fn id(&self, n: usize) -> Value {
        let c = cluster(&self.h[0]);
        let mut l = c["servers"].as_array().unwrap().iter();
        l.find(|s| s["addr"] == THREE[n]).unwrap()["id"].clone()
    }
    /// The third one, which is in no cluster, joins the first one's.
    fn join_third(&mut self) {
        let code = ok(&self.h[0], "/api/cluster/invite", json!({}))["code"].clone();
        let join = json!({"addr": SRV, "code": code, "replace": true});
        ok(&self.h[2], "/api/cluster/join", join);
        self.sign_in(2);
    }
    /// It is taken out first: a new server, at the same address.
    fn join_third_again(&mut self) {
        ok(&self.h[0], "/api/cluster/remove", json!({"id": self.id(2)}));
        until("the third one is out", 25, || {
            cluster(&self.h[2])["in"] == false
        });
        self.join_third();
    }
    fn sign_in(&mut self, n: usize) {
        self.h[n] = pw::sign_in_via(Http::at(THREE[n]), "admin", PASSWORD).unwrap();
    }

    fn crash(&mut self, n: usize) {
        self.srv[n].take().unwrap().crash();
    }

    fn start(&mut self, n: usize) {
        self.srv[n] = Some(Server::start_at(THREE[n], &self.home[n]));
    }

    /// The servers `of` agree that `n` is the primary.
    fn led_by(&self, n: usize, of: &[usize], secs: u64) {
        until(&format!("{} is the primary", THREE[n]), secs, || {
            of.iter().all(|&i| {
                let c = cluster(&self.h[i]);
                let l = c["servers"].as_array().unwrap();
                let lead = |s: &&Value| s["primary"] == true;
                c["sure"] == true && l.iter().find(lead).unwrap()["addr"] == THREE[n]
            })
        });
    }

    /// The data of all three is the same.
    fn same(&self, secs: u64) {
        let of = |n: usize| shared(&self.home[n]);
        let t = Instant::now();
        while of(0) != of(1) || of(0) != of(2) {
            let (a, b, c) = (of(0), of(1), of(2));
            let d = format!("{}\n{}", differences(&a, &b), differences(&a, &c));
            assert!(t.elapsed() < Duration::from_secs(secs), "{d}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Port `p` of the switch is out of the PCs' network; the server's own card notices nothing.
fn unplugged(p: &str, yes: bool) {
    let to = if yes { "nomaster" } else { "master lan" };
    sh(&format!("ip -n sw link set {p} {to}"));
}

/// Two of three die, one after the other: the next one takes over each time, and at no moment two answer the PCs.
#[test]
fn the_last_of_three_goes_on() {
    sandbox("the_last_of_three_goes_on", || {
        let mut t = Three::new("three-last");
        let disk: Vec<u8> = (0..3u32 << 20).map(|i| (i / 555) as u8).collect();
        golden(&t.h[0], &t.home[0], "w11", &disk);
        for n in 1..=6 {
            add_pc(&t.h[0], n);
        }
        until("the golden on all", 60, || {
            THREE.iter().all(|a| has(&t.h[0], "w11", a))
        });
        until("the PCs are shared out", 10, || {
            let h = cluster(&t.h[0])["homes"]["homes"].clone();
            h.as_object().is_some_and(|h| h.len() == 3)
        });
        // Every server names all three, each PC's own one first.
        t.same(5);
        for n in 1..=6 {
            let mac = format!("02:00:00:00:01:{n:02x}");
            let l = tries(SRV, &mac);
            assert_eq!(l.len(), 3, "{l:?}");
            assert_eq!((&l, &l), (&tries(SRV2, &mac), &tries(SRV3, &mac)));
        }
        let dhcp = Dhcp::open();
        let alone = |who: &str| {
            until("one server answers", 15, || {
                let l = dhcp.offers(MAC, 9, Duration::from_millis(400));
                l.len() == 1 && l[0].siaddr.to_string() == who
            });
        };
        alone(SRV);
        t.crash(0);
        alone(SRV2);
        t.led_by(1, &[1, 2], 60);
        add_pc(&t.h[1], 7);
        until("the third one has it", 5, || {
            names(&t.h[2]).contains(&"pc7".into())
        });
        let first = tries(SRV3, "02:00:00:00:01:01");
        assert_eq!(first.last().map(String::as_str), Some(SRV), "it is down");
        t.crash(1);
        alone(SRV3);
        t.led_by(2, &[2], 60);
        add_pc(&t.h[2], 8);
        // They come back, the older primary first: both follow.
        t.start(0);
        t.start(1);
        t.led_by(2, &[0, 1, 2], 40);
        t.same(15);
        assert_eq!(names(&t.h[0]).len(), 8);
        alone(SRV3);
        assert_eq!(cluster(&t.h[2])["homes"]["asides"], json!([]));
    });
}

/// The primary is cut off from the other two. They go on; it gives way when it is back.
#[test]
fn two_of_three_go_on_without_the_primary() {
    sandbox("two_of_three_go_on_without_the_primary", || {
        let t = Three::new("three-cut");
        add_pc(&t.h[0], 1);
        t.same(5);
        unplugged("p2", true);
        t.led_by(1, &[1, 2], 60);
        add_pc(&t.h[1], 2);
        unplugged("p2", false);
        t.led_by(1, &[0, 1, 2], 40);
        t.same(15);
        assert_eq!(names(&t.h[0]), ["pc1", "pc2"]);
        // And on purpose, to the one that was never the primary.
        let c = cluster(&t.h[1]);
        let l = c["servers"].as_array().unwrap();
        let id = &l.iter().find(|s| s["addr"] == SRV3).unwrap()["id"];
        ok(&t.h[1], "/api/cluster/primary", json!({"id": id}));
        t.led_by(2, &[0, 1, 2], 20);
        add_pc(&t.h[2], 3);
        t.same(10);
    });
}

/// The second server is cut off while something is changed; then the other two die, and it is the only one. What it
/// never heard of is not lost without a word when the third one comes back.
#[test]
fn a_change_only_the_third_one_knows_is_listed() {
    sandbox("a_change_only_the_third_one_knows_is_listed", || {
        let mut t = Three::new("three-third");
        add_pc(&t.h[0], 1);
        t.same(5);
        unplugged("p3", true);
        add_pc(&t.h[0], 2);
        until("the third one has it", 5, || {
            names(&t.h[2]).contains(&"pc2".into())
        });
        t.crash(0);
        t.crash(2);
        // The first one's machine is off as a whole: nothing on its way is sent again.
        sh(&format!("ip -n srv link set {SRV_IF} down"));
        unplugged("p3", false);
        t.led_by(1, &[1], 90);
        add_pc(&t.h[1], 3);
        t.start(2);
        t.led_by(1, &[1, 2], 40);
        until("the third one follows", 15, || {
            names(&t.h[2]) == ["pc1", "pc3"]
        });
        until("the change is in the list", 15, || {
            let l = cluster(&t.h[1])["homes"]["asides"].clone();
            let l = l.as_array().unwrap();
            l.len() == 1 && l[0]["list"]["changes"][0]["name"] == "pc2"
        });
    });
}

/// The second server is off while a third one joins, and the primary dies before it is back: it learns of the third one
/// all the same. Neither throws the other out, and one of them leads.
#[test]
fn a_server_that_joined_meanwhile_is_not_thrown_out() {
    sandbox("a_server_that_joined_meanwhile_is_not_thrown_out", || {
        let mut t = Three::new("three-new");
        let id = |t: &Three, n: usize| {
            let c = cluster(&t.h[0]);
            let l = c["servers"].as_array().unwrap();
            l.iter().find(|s| s["addr"] == THREE[n]).unwrap()["id"].clone()
        };
        // Out, and in again while the second one is off.
        ok(&t.h[0], "/api/cluster/remove", json!({"id": id(&t, 2)}));
        until("the third one is out", 25, || {
            cluster(&t.h[2])["in"] == false
        });
        until("the second one knows", 10, || {
            cluster(&t.h[1])["servers"].as_array().unwrap().len() == 2
        });
        t.srv[1].take().unwrap().stop();
        let code = ok(&t.h[0], "/api/cluster/invite", json!({}))["code"].clone();
        let to = json!({"addr": SRV, "code": code, "replace": true});
        ok(&t.h[2], "/api/cluster/join", to);
        t.sign_in(2);
        t.crash(0);
        t.start(1);
        until("both know each other", 60, || {
            [1, 2].iter().all(|&n| {
                let c = cluster(&t.h[n]);
                let l = c["servers"].as_array().unwrap();
                let live = l.iter().filter(|s| s["state"] == "live").count();
                l.len() == 3 && live == 2
            })
        });
        // The one or the other, as neither saw the primary for long.
        let lead = || [1, 2].into_iter().find(|&n| role(&t.h[n]) == "primary");
        until("one of them leads", 100, || lead().is_some());
        let n = lead().unwrap();
        t.led_by(n, &[1, 2], 20);
        add_pc(&t.h[n], 4);
        until("the other one follows", 15, || {
            names(&t.h[3 - n]).contains(&"pc4".into())
        });
        std::thread::sleep(Duration::from_secs(5));
        t.led_by(n, &[1, 2], 5);
    });
}

/// The third server is installed anew and joins again while the second one is off; the first one dies, and the second
/// one leads with its old list. Nobody removed the new one: it takes the place of what it was.
#[test]
fn a_server_installed_anew_stays_with_a_primary_that_missed_it() {
    sandbox(
        "a_server_installed_anew_stays_with_a_primary_that_missed_it",
        || {
            let mut t = Three::new("cl-anew");
            t.crash(1);
            t.join_third_again();
            t.crash(2);
            t.crash(0);
            t.start(1);
            until("the second one leads", 120, || role(&t.h[1]) == "primary");
            t.start(2);
            t.led_by(1, &[1, 2], 60);
            let c = cluster(&t.h[1]);
            assert_eq!(c["servers"].as_array().unwrap().len(), 3);
        },
    );
}

/// The third one joined while the second one was off, and is off itself while the second one leads, changes the list
/// and gives the role back. The primary's list does not have it then, and it is still no stranger.
#[test]
fn a_server_that_two_primaries_missed_is_not_thrown_out() {
    sandbox(
        "a_server_that_two_primaries_missed_is_not_thrown_out",
        || {
            let mut t = Three::new("cl-missed2");
            ok(&t.h[0], "/api/cluster/remove", json!({"id": t.id(2)}));
            until("the third one is out", 25, || {
                cluster(&t.h[2])["in"] == false
            });
            until("the second one knows", 10, || {
                cluster(&t.h[1])["servers"].as_array().unwrap().len() == 2
            });
            t.srv[1].take().unwrap().stop();
            t.join_third();
            t.srv[2].take().unwrap().stop();
            t.crash(0);
            t.start(1);
            until("the second one leads", 120, || role(&t.h[1]) == "primary");
            t.start(0);
            until("the first one follows", 60, || role(&t.h[0]) == "secondary");
            t.sign_in(1);
            let first = cluster(&t.h[1])["servers"].clone();
            let first = first.as_array().unwrap().iter().find(|s| s["addr"] == SRV);
            let id = json!({"id": first.unwrap()["id"]});
            until("the first one has the role again", 60, || {
                t.h[1].post("/api/cluster/primary", &id).status == 200
            });
            t.start(2);
            t.led_by(0, &[0, 1, 2], 60);
        },
    );
}

/// The first one removes the third one, and dies before the second one hears of it. Once it is back, the new primary
/// knows it too.
#[test]
fn a_removal_that_the_next_primary_missed_still_counts() {
    sandbox(
        "a_removal_that_the_next_primary_missed_still_counts",
        || {
            let mut t = Three::new("cl-removed");
            t.crash(1);
            t.crash(2);
            ok(&t.h[0], "/api/cluster/remove", json!({"id": t.id(2)}));
            t.crash(0);
            t.start(1);
            until("the second one leads", 120, || role(&t.h[1]) == "primary");
            let n = |t: &Three| cluster(&t.h[1])["servers"].as_array().unwrap().len();
            assert_eq!(n(&t), 3);
            t.start(0);
            until("it hears of it", 60, || n(&t) == 2);
            t.start(2);
            until("the third one leaves", 60, || {
                cluster(&t.h[2])["in"] == false
            });
            t.led_by(1, &[0, 1], 30);
        },
    );
}

/// The new primary has nothing of a disk. One server has an older version of it, another one the last Save.
#[test]
fn a_new_primary_gets_the_last_save_not_an_older_one() {
    sandbox("a_new_primary_gets_the_last_save_not_an_older_one", || {
        let mut t = Three::new("cl-latest");
        let pcs = add_pcs(1);
        let m = json!({"mac": pcs[0].mac, "ip": pcs[0].ip.to_string(), "hostname": "pc01"});
        let id = ok(&t.h[0], "/api/machines", m)["id"].as_i64().unwrap();
        let iqn = iqn(&t.home[0]);
        t.same(5);
        t.srv[1].take().unwrap().stop();
        t.srv[2].take().unwrap().stop();
        let steam = json!({"name": "steam", "size_gb": 1, "letter": "G"});
        ok(&t.h[0], "/api/games/disk", steam);
        // Enough that the copy takes a while.
        sh(&format!(
            "head -c 700M /dev/urandom | dd of={}/games/steam/games.img bs=1M conv=notrunc status=none iflag=fullblock",
            t.home[0].0.display()
        ));
        t.start(2);
        until("version 0 on the third one", 90, || {
            has(&t.h[0], "steam", SRV3)
        });
        t.srv[2].take().unwrap().stop();
        let new = pattern(1 << 20, 7);
        save_games_at((&t.h[0], SRV), &iqn, (&pcs[0], id), "steam", 0, &new);
        // The second one gets the data, and the first one dies while the disk is on its way.
        t.start(1);
        until("the data is on the second one", 20, || {
            shared(&t.home[0]) == shared(&t.home[1])
        });
        t.crash(0);
        t.led_by(1, &[1], 120);
        add_pc(&t.h[1], 5); // so that the first one follows
        t.start(2);
        t.start(0);
        t.led_by(1, &[0, 1, 2], 60);
        for a in THREE {
            until("the last Save everywhere", 120, || {
                on(&t.h[1], "steam", a)["ver"] == 1 && has(&t.h[1], "steam", a)
            });
        }
        assert_eq!(cluster(&t.h[1])["homes"]["kept"], json!([]));
    });
}

/// Servers in and out only with the owner's password: a browser that was left signed in is not enough.
#[test]
fn the_password_is_asked_for_again() {
    sandbox("the_password_is_asked_for_again", || {
        let mut t = two("cl-again");
        // Just signed in: that was the password.
        t.join();
        led_by(&t, SRV, 5);
        t.srv_a.take().unwrap().stop();
        t.srv_a = Some(Server::start(&t.home_a));
        led_by(&t, SRV, 20);
        let id = json!({"id": cluster(&t.a)["servers"][1]["id"]});
        for path in ["invite", "remove", "primary", "server", "leave", "update"] {
            let r = t.a.post(&format!("/api/cluster/{path}"), &id);
            assert_eq!(r.status, 428, "{path}: {}", r.text());
        }
        // Nor by way of an owner's account made here; staff cannot do any of it.
        let user = |name: &str, role: &str| {
            let cred = pw::seal(&t.a.sk.unwrap(), name, "their-own-pass");
            let r = json!({"name": name, "role": role, "cred": cred});
            t.a.post("/api/users", &r).status
        };
        assert_eq!((user("eve", "owner"), user("eve", "staff")), (428, 200));
        let up = json!({"name": "eve", "role": "owner"});
        assert_eq!(t.a.post("/api/users", &up).status, 428);
        assert_eq!(cluster(&t.a)["servers"].as_array().unwrap().len(), 2);
        // Everything else goes on as before.
        add_pc(&t.a, 1);
        assert_eq!(pw::again(&t.a, "admin", "not this one"), 403);
        assert_eq!(t.a.post("/api/cluster/remove", &id).status, 428);
        assert_eq!(pw::again(&t.a, "admin", PASSWORD), 200);
        assert_eq!(t.a.post("/api/cluster/remove", &id).status, 200);
    });
}

/// A PC on the servers' LAN, as firmware sees it: QEMU, its network card on the switch. `uefi`: OVMF's two files.
struct Firmware(std::process::Child);

impl Firmware {
    fn on(pc: &Pc, uefi: Option<(&str, &str)>, home: &Home) -> Firmware {
        let card = format!(
            "virtio-net-pci,netdev=n,mac={},romfile=,bootindex=0",
            pc.mac
        );
        let mut q = std::process::Command::new("ip");
        q.args(["netns", "exec", "sw", "qemu-system-x86_64", "-m", "512"])
            .args(["-display", "none", "-monitor", "none", "-no-reboot"])
            .arg("-serial")
            .arg(format!("file:{}", home.0.join("screen.log").display()))
            .args(["-debugcon"])
            .arg(format!("file:{}", home.0.join("bios.log").display()))
            .args(["-global", "isa-debugcon.iobase=0x402"])
            .args(["-accel", "kvm", "-accel", "tcg"])
            .args(["-netdev", "tap,id=n,ifname=pcfw,script=no,downscript=no"]);
        match uefi {
            Some((code, vars)) => {
                let own = home.0.join("vars.fd");
                std::fs::copy(vars, &own).unwrap();
                let flash = |f: &str, ro| format!("if=pflash,format=raw,file={f}{ro}");
                q.args(["-drive", &flash(code, ",readonly=on")])
                    .args(["-drive", &flash(own.to_str().unwrap(), "")])
                    // Without random numbers this firmware does no network boot.
                    .args(["-machine", "q35,smm=on", "-device", "virtio-rng-pci"])
                    .args(["-global", "driver=cfi.pflash01,property=secure,value=on"])
                    .args(["-device", &card]);
            }
            // The card's own PXE ROM starts undionly.kpxe.
            None => {
                q.args(["-boot", "n", "-device"])
                    .arg(format!("e1000,netdev=n,mac={}", pc.mac));
            }
        }
        let out = std::fs::File::create(home.0.join("qemu.log")).unwrap();
        q.stdout(out.try_clone().unwrap()).stderr(out);
        Firmware(q.spawn().unwrap())
    }
}

impl Drop for Firmware {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The real loaders in a real firmware: a PC starts from its own server, and from the other one once that is dead.
/// Only with QEMU: BROOM_FIRMWARE=bios, or the paths of OVMF_CODE and OVMF_VARS with a ':' between. With OVMF's
/// Secure Boot files (…secboot.fd and …ms.fd, Microsoft's keys) the PC takes only the signed iPXE.
#[test]
fn a_pcs_firmware_starts_from_the_server_that_is_left() {
    let Ok(f) = std::env::var("BROOM_FIRMWARE") else {
        eprintln!("skipped: BROOM_FIRMWARE is not set (see above)");
        return;
    };
    sandbox(
        "a_pcs_firmware_starts_from_the_server_that_is_left",
        move || {
            let mut t = two("cl-firmware");
            let (pcs, _) = room(&mut t);
            let pc = &pcs[0];
            sh("ip netns exec sw ip tuntap add pcfw mode tap
            ip -n sw link set pcfw master lan up");
            let uefi = f.split_once(':');
            if f.contains("secboot") {
                let own = json!({"mode": "full", "ipxe_signed": "1"});
                ok(&t.a, "/api/dhcp", own);
                until("both know it", 20, || {
                    shared(&t.home_a) == shared(&t.home_b)
                });
            }
            let starts = |home: &Home| {
                let log = home.log();
                let l = log.lines().filter(|l| l.contains(&pc.name));
                l.filter(|l| l.contains("diskless") || l.contains("golden"))
                    .count()
            };
            for (home, who) in [(0, "its own"), (1, "the other one")] {
                if home == 1 {
                    t.srv_a.take().unwrap().crash();
                }
                let home = if home == 0 { &t.home_a } else { &t.home_b };
                let before = starts(home);
                let fw = Firmware::on(pc, uefi, home);
                let t = Instant::now();
                while starts(home) == before {
                    if t.elapsed() > Duration::from_secs(240) {
                        // Nobody can look at its screen in CI.
                        for f in ["qemu.log", "bios.log", "screen.log", "server.log"] {
                            let l = std::fs::read(home.0.join(f)).unwrap_or_default();
                            let l = String::from_utf8_lossy(&l);
                            let l: Vec<&str> = l.lines().rev().take(60).collect();
                            eprintln!("--- {f}");
                            l.iter().rev().for_each(|l| eprintln!("{l}"));
                        }
                        panic!("the PC did not start from {who}");
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                eprintln!("from {who} after {:?}", t.elapsed());
                drop(fw);
            }
        },
    );
}

#[test]
fn health_standby_and_peer_recovery() {
    sandbox("health_standby_and_peer_recovery", || {
        let mut t = two("health-peers");
        let a = Http::new();
        let b = Http::at(SRV2);
        await_health(&b, "ok", &[("dhcp", "disabled"), ("cluster", "disabled")]);
        t.join();
        let both = [("dhcp", "ok"), ("cluster", "ok")];
        await_health(&a, "ok", &both);
        await_health(&b, "ok", &both);
        t.srv_b.take().unwrap().crash();
        await_health(
            &a,
            "degraded",
            &[("dhcp", "ok"), ("cluster", "unavailable")],
        );
        t.srv_b = Some(Server::start_second(&t.home_b));
        await_health(&a, "ok", &both);
        await_health(&b, "ok", &both);
    });
}
