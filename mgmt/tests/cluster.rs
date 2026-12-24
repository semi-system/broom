// Two real servers on one LAN: joining with a one-time code, seeing each other live and dead, leaving. Every server is
// its own process in its own network namespace; a third one is the PCs' side.
mod common;

use common::clients::{ACK, DISCOVER, Dhcp, Http, OFFER, REQUEST};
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
        let r = self.a.post("/api/cluster/invite", &json!({}));
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(r.json()["seconds"], 600);
        r.json()["code"].as_str().unwrap().to_string()
    }

    fn join(&self) {
        let code = self.code();
        let r = self
            .b
            .post("/api/cluster/join", &json!({"addr": SRV, "code": code}));
        assert_eq!(r.status, 200, "{}\n{}", r.text(), self.home_a.log());
    }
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

        // The primary dies: seen after 6 s, told as a notice, and nobody else becomes a DHCP server.
        t.srv_a.take().unwrap().crash();
        let took = until("the primary's death", 12, || {
            state_of(&t.b, SRV) == "silent"
        });
        assert!(took > Duration::from_millis(4500), "after {took:?}");
        until("a notice", 5, || {
            t.b.get("/api/notices").text().contains("is not answering")
        });
        assert!(dhcp.silent([2, 0, 0, 0, 9, 2], 2, Duration::from_secs(2)));
        assert_eq!(cluster(&t.b)["role"], "secondary");

        // Back: live again without anyone doing anything, and still the primary.
        t.srv_a = Some(Server::start(&t.home_a));
        for h in [&t.a, &t.b] {
            until("both live again", 5, || {
                state_of(h, SRV) == "live" && state_of(h, SRV2) == "live"
            });
        }
        assert_eq!(cluster(&t.a)["role"], "primary");
        assert_eq!(dhcp.exchange(DISCOVER, MAC, 3, &[]).siaddr.to_string(), SRV);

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
        let r = t.b.post("/api/cluster/leave", &json!({}));
        assert_eq!(r.status, 200, "{}", r.text());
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
            assert_eq!(h.post("/api/cluster/leave", &json!({})).status, 200);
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
