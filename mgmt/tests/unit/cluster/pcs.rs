use super::*;
use crate::iscsid::games::VerInfo;

fn pc(mac: &str) -> Pc {
    Pc {
        mac: mac.into(),
        ..Pc::default()
    }
}

fn agent(host: &str, since: u64) -> Option<Agent> {
    Some(Agent {
        host: host.into(),
        grp: None,
        busy: false,
        since,
    })
}

fn reading(cpu: u8, at: u64) -> Option<Metrics> {
    let m: Metrics = serde_json::from_str(&format!("{{\"cpu\":{cpu},\"ram\":1}}")).unwrap();
    Some(Metrics { at, ..m })
}

/// Of two servers the one that heard of the PC last counts.
#[test]
fn the_newest_word_counts() {
    let a = Pc {
        agent: agent("old", 100),
        metrics: reading(1, 200),
        pxe: Some(90),
        ip: Some("10.0.0.7".into()),
        ..pc("a")
    };
    let b = Pc {
        agent: agent("new", 300),
        metrics: reading(2, 310),
        pxe: Some(290),
        ip: Some("10.0.0.8".into()),
        ..pc("a")
    };
    for l in [vec![a.clone(), b.clone()], vec![b.clone(), a.clone()]] {
        let all = together(l);
        assert_eq!(all.len(), 1);
        assert_eq!(all["a"], b);
    }
    // What only one of them knows is kept.
    let c = Pc {
        pxe: Some(400),
        ..pc("a")
    };
    let all = together([b.clone(), c, pc("c")]);
    assert_eq!(all["a"].agent, b.agent);
    assert_eq!(all["a"].ip, b.ip);
    assert_eq!(all["a"].pxe, Some(400));
    assert!(all.contains_key("c"));
}

/// The PC started from another server since: what the one before it still says is of the session before.
#[test]
fn a_start_elsewhere_ends_what_was_said_before() {
    let before = Pc {
        pxe: Some(100),
        metrics: reading(9, 150),
        not_reset: Some(120),
        ssd_low: Some((5, 130)),
        ..pc("a")
    };
    let same = together([before.clone()]);
    assert_eq!(same["a"], before);
    let there = Pc {
        pxe: Some(200),
        ..pc("a")
    };
    let all = together([before, there]);
    let a = &all["a"];
    assert_eq!((a.not_reset, a.ssd_low), (None, None));
    assert_eq!(a.metrics, None);
    assert_eq!(a.pxe, Some(200));
}

/// Two servers' clocks differ: what goes over is how long ago it was.
#[test]
fn times_go_over_as_ages() {
    let p = Pc {
        agent: agent("h", 900),
        metrics: reading(1, 990),
        pxe: Some(800),
        ip: None,
        not_reset: Some(850),
        ssd_low: Some((7, 1000)),
        ..pc("a")
    };
    let sent = p.clone().sent(1000);
    let json = serde_json::to_string(&sent).unwrap();
    let got: Pc = serde_json::from_str(&json).unwrap();
    let here = got.here(5000);
    assert_eq!(here.agent, agent("h", 4900));
    assert_eq!(here.metrics, reading(1, 4990));
    assert_eq!(here.pxe, Some(4800));
    assert_eq!(here.not_reset, Some(4850));
    assert_eq!(here.ssd_low, Some((7, 5000)));
    // Nonsense does not wrap around.
    let odd = Pc {
        pxe: Some(u64::MAX),
        ..pc("a")
    };
    assert_eq!(odd.here(5000).pxe, Some(0));
}

fn disk(ver: u64, vers: &[(u64, usize)]) -> games::Info {
    games::Info {
        name: "win".into(),
        ver,
        sessions: vers.iter().map(|v| v.1).sum(),
        old_sessions: 0,
        versions: vers
            .iter()
            .map(|&(ver, sessions)| VerInfo {
                ver,
                bytes: 1,
                saved: 0,
                sessions,
            })
            .collect(),
        ..games::Info::default()
    }
}

fn machine(mac: &str, connected: bool, bytes: u64) -> MachineInfo {
    MachineInfo {
        mac: mac.into(),
        ip: String::new(),
        base_ver: None,
        base_bytes: 0,
        session_ver: Some(2),
        session_bytes: bytes,
        connected,
        refused: false,
    }
}

/// A disk's sessions are those on every server; a PC that runs from another one is shown as it runs there.
#[test]
fn sessions_of_every_server_are_counted() {
    let mut own = vec![golden::Info {
        disk: disk(2, &[(1, 1), (2, 2)]),
        machines: vec![machine("a", true, 1), machine("b", false, 2)],
        games: false,
    }];
    let there = golden::Info {
        disk: disk(2, &[(1, 0), (2, 3)]),
        machines: vec![
            machine("a", false, 7),
            machine("b", true, 8),
            machine("c", true, 9),
        ],
        games: false,
    };
    let said = Use::of(&[there], &[disk(5, &[(5, 4)])]);
    assert_eq!(said.len(), 2);
    add_goldens(&mut own, &said);
    let o = &own[0];
    assert_eq!(o.disk.sessions, 6);
    let by: Vec<_> = o.disk.versions.iter().map(|v| v.sessions).collect();
    assert_eq!(by, [1, 5]);
    let on: Vec<_> = o
        .machines
        .iter()
        .map(|m| (&*m.mac, m.connected, m.session_bytes))
        .collect();
    assert_eq!(on, [("a", true, 1), ("b", true, 8), ("c", true, 9)]);
    let mut own = vec![disk(5, &[(5, 1)])];
    add_games(&mut own, &said);
    assert_eq!((own[0].sessions, own[0].versions[0].sessions), (5, 5));
}

/// Nothing to say of a disk nobody uses.
#[test]
fn an_unused_disk_is_not_told() {
    let idle = golden::Info {
        disk: disk(1, &[(1, 0)]),
        machines: vec![machine("a", false, 7)],
        games: false,
    };
    assert_eq!(Use::of(&[idle], &[disk(1, &[(1, 0)])]), []);
}
