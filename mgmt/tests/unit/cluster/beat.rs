use super::*;

const KEY: [u8; 32] = [7; 32];

fn beat(id: &str, start: u64, seq: u64, link: Link) -> Beat {
    Beat {
        proto: PROTO,
        cluster: "c1".into(),
        id: id.into(),
        to: String::new(),
        start,
        seq,
        heard: 0,
        link,
        term: 1,
        primary: true,
        weight: 100,
        rev: 3,
        data: crate::db::copies::Head { seq: 8, uid: -5 },
        addr: "10.0.0.11".parse().unwrap(),
        lan: true,
        hears: true,
        pcs: 31,
        room: 60,
        waits: false,
        leaving: false,
        led: false,
        now: 0,
        version: "2026-12-24".into(),
    }
}

fn heard(p: &mut Peers, b: Beat) -> bool {
    p.hear(Packet::Beat(b), 0)
}

/// A server that has listened, and time that passes while it listens.
struct Now(Instant);

impl Now {
    fn new() -> (Now, Peers) {
        let (n, mut p) = (Now(Instant::now()), Peers::default());
        p.listened(n.0);
        (n, p)
    }
    fn pass(&mut self, p: &mut Peers, ms: u64) {
        for _ in 0..ms.div_ceil(100) {
            self.0 += Duration::from_millis(100);
            p.listened(self.0);
        }
    }
}

#[test]
fn sealed_and_opened() {
    let b = beat("a", 5, 9, Link::Direct);
    let raw = seal(&KEY, &b);
    assert!(raw.len() < 1200, "{} bytes", raw.len());
    assert_eq!(open(&KEY, "c1", &raw), Some(Packet::Beat(b)));
}

#[test]
fn another_key_cluster_or_a_changed_byte_is_dropped() {
    let raw = seal(&KEY, &beat("a", 5, 9, Link::Lan));
    assert_eq!(open(&[8; 32], "c1", &raw), None);
    assert_eq!(open(&KEY, "c2", &raw), None);
    for i in [0, 31, 32, raw.len() - 1] {
        let mut x = raw.clone();
        x[i] ^= 1;
        assert_eq!(open(&KEY, "c1", &x), None, "byte {i}");
    }
    for n in [0, 10, 32] {
        assert_eq!(open(&KEY, "c1", &raw[..n]), None, "{n} bytes");
    }
}

#[test]
fn old_and_repeated_packets_are_dropped() {
    let (_, mut p) = Now::new();
    assert!(heard(&mut p, beat("a", 5, 9, Link::Lan)));
    assert!(!heard(&mut p, beat("a", 5, 9, Link::Lan)), "repeated");
    assert!(!heard(&mut p, beat("a", 5, 8, Link::Lan)), "older");
    assert!(
        heard(&mut p, beat("a", 5, 9, Link::Direct)),
        "the other link's copy"
    );
    assert!(heard(&mut p, beat("a", 6, 1, Link::Lan)), "started again");
    assert!(
        !heard(&mut p, beat("a", 5, 10, Link::Lan)),
        "from before the restart"
    );
    assert!(!heard(&mut p, beat("a", 5, 10, Link::Direct)), "that too");
    assert_eq!(
        (p.last("a").unwrap().start, p.started("a"), p.started("b")),
        (6, 6, 0)
    );
}

/// An old packet played again does not keep a dead server alive.
#[test]
fn a_replayed_packet_does_not_count_as_heard() {
    let (mut t, mut p) = Now::new();
    heard(&mut p, beat("a", 5, 9, Link::Lan));
    t.pass(&mut p, 7000);
    heard(&mut p, beat("a", 5, 9, Link::Lan));
    assert_eq!(p.state("a"), State::Silent);
}

#[test]
fn silent_after_six_seconds_on_every_link() {
    let (mut t, mut p) = Now::new();
    assert_eq!(p.state("a"), State::Never);
    heard(&mut p, beat("a", 5, 1, Link::Lan));
    t.pass(&mut p, 3000);
    heard(&mut p, beat("a", 5, 1, Link::Direct));
    t.pass(&mut p, 3500);
    assert_eq!(p.state("a"), State::Live, "still heard on the direct cable");
    assert_eq!(p.ago("a", Link::Lan), Some(Duration::from_millis(6500)));
    t.pass(&mut p, 2400);
    assert_eq!(p.state("a"), State::Live);
    t.pass(&mut p, 100);
    assert_eq!(p.state("a"), State::Silent);
    assert!(heard(&mut p, beat("a", 6, 1, Link::Lan)));
    assert_eq!(p.state("a"), State::Live, "back at once");
}

/// This server hung for a minute: it heard nobody because of itself.
#[test]
fn its_own_hang_makes_nobody_silent() {
    let (mut t, mut p) = Now::new();
    heard(&mut p, beat("a", 5, 1, Link::Lan));
    t.0 += Duration::from_secs(60);
    p.listened(t.0);
    assert_eq!(p.state("a"), State::Live);
    t.pass(&mut p, 5000);
    assert_eq!(
        p.state("a"),
        State::Silent,
        "and now it had the time to be heard"
    );
}

/// After a power cut the other server does not start again: that has to be told too.
#[test]
fn never_heard_is_silent_after_a_minute() {
    let (mut t, mut p) = Now::new();
    let ids = ["a".to_string()];
    t.pass(&mut p, 30_000); // it joined later
    assert!(p.changes(&ids).is_empty(), "never heard is no news");
    t.pass(&mut p, 59_900);
    assert!(p.changes(&ids).is_empty());
    assert_eq!(p.state("a"), State::Never);
    t.pass(&mut p, 100);
    assert_eq!(p.changes(&ids), [("a".into(), State::Never, State::Silent)]);
    assert_eq!(p.ago("a", Link::Lan), None);
}

#[test]
fn lan_down_is_told_at_once() {
    let (_, mut p) = Now::new();
    heard(&mut p, beat("a", 5, 1, Link::Lan));
    let down = Beat {
        lan: false,
        ..beat("a", 5, 2, Link::Direct)
    };
    heard(&mut p, down);
    assert_eq!(p.state("a"), State::LanDown);
}

/// A packet of a later version: read as far as who it is from.
#[test]
fn a_newer_protocol_needs_the_update() {
    let json = serde_json::json!({"proto": PROTO + 1, "cluster": "c1", "id": "a", "version": "2027", "what": [1]});
    let raw = seal_json(&KEY, &serde_json::to_vec(&json).unwrap());
    let got = open(&KEY, "c1", &raw).unwrap();
    assert_eq!(
        got,
        Packet::Newer {
            id: "a".into(),
            version: "2027".into()
        }
    );
    let (mut t, mut p) = Now::new();
    p.hear(got, 0);
    assert_eq!(p.state("a"), State::Newer);
    t.pass(&mut p, 6000);
    assert_eq!(p.state("a"), State::Silent);
    // Fields this version does not know are no reason to drop a packet of its own protocol.
    let mut v = serde_json::to_value(beat("b", 1, 1, Link::Lan)).unwrap();
    v["later"] = 1.into();
    let raw = seal_json(&KEY, &serde_json::to_vec(&v).unwrap());
    assert!(matches!(open(&KEY, "c1", &raw), Some(Packet::Beat(_))));
}

#[test]
fn each_change_is_told_once() {
    let (mut t, mut p) = Now::new();
    let ids = ["a".to_string()];
    assert!(p.changes(&ids).is_empty());
    heard(&mut p, beat("a", 5, 1, Link::Lan));
    assert_eq!(p.changes(&ids), [("a".into(), State::Never, State::Live)]);
    t.pass(&mut p, 3000);
    assert!(p.changes(&ids).is_empty());
    t.pass(&mut p, 3000);
    assert_eq!(p.changes(&ids), [("a".into(), State::Live, State::Silent)]);
    t.pass(&mut p, 60_000);
    assert!(p.changes(&ids).is_empty());
    // A server no longer in the cluster is forgotten.
    assert!(p.changes(&[]).is_empty());
    assert_eq!(p.state("a"), State::Never);
}

/// Packets recorded before this server started: their sender may be dead. Only one that repeats this server's own
/// start number was made after it.
#[test]
fn only_a_packet_that_knows_this_start_counts() {
    let (mut t, mut p) = Now::new();
    let b = |seq, heard| {
        Packet::Beat(Beat {
            heard,
            ..beat("a", 5, seq, Link::Lan)
        })
    };
    assert!(p.hear(b(1, 70), 71));
    assert_eq!(
        (p.state("a"), p.started("a")),
        (State::Never, 5),
        "answered, but not live"
    );
    assert_eq!(p.ago("a", Link::Lan), None);
    t.pass(&mut p, 1000);
    p.hear(b(2, 71), 71);
    assert_eq!(p.state("a"), State::Live);
    for s in 3..12 {
        t.pass(&mut p, 1000);
        p.hear(b(s, 70), 71);
    }
    assert_eq!(p.state("a"), State::Silent);
}

/// A restart that was announced: no PC is sent there from that moment, and it is not called dead.
#[test]
fn leaving_is_known_at_once() {
    let (mut t, mut p) = Now::new();
    heard(&mut p, beat("a", 5, 1, Link::Lan));
    assert!(!p.absent("a"));
    let bye = |seq| Beat {
        leaving: true,
        ..beat("a", 5, seq, Link::Lan)
    };
    heard(&mut p, bye(2));
    t.pass(&mut p, 500);
    heard(&mut p, bye(3));
    assert_eq!((p.state("a"), p.absent("a")), (State::Leaving, true));
    assert_eq!(
        p.quiet("a"),
        Some(Duration::ZERO),
        "still the primary until it is gone"
    );
    t.pass(&mut p, 119_400);
    assert_eq!(p.state("a"), State::Leaving);
    t.pass(&mut p, 100);
    assert_eq!(p.state("a"), State::Silent);
    heard(&mut p, beat("a", 6, 1, Link::Lan));
    assert_eq!((p.state("a"), p.absent("a")), (State::Live, false));
}

/// Who no PC can count on: also a server not heard since this one started, after the usual silence.
#[test]
fn absent_after_six_seconds() {
    let (mut t, mut p) = Now::new();
    p.changes(&["a".to_string()]);
    t.pass(&mut p, 5900);
    assert!(!p.absent("a"));
    t.pass(&mut p, 100);
    assert!(
        p.absent("a"),
        "not heard yet: the power came back here first"
    );
    assert_eq!(p.state("a"), State::Never);
    heard(&mut p, beat("a", 5, 1, Link::Lan));
    assert!(!p.absent("a"));
    t.pass(&mut p, 6000);
    assert!(p.absent("a"));
    assert_eq!(p.quiet("a"), Some(Duration::from_secs(6)));
}

/// Who says that it is the primary, and since when nobody does.
/// Another server hears a primary that this one does not hear: there is one.
#[test]
fn a_primary_heard_by_another_one() {
    let (mut t, mut p) = Now::new();
    p.changes(&["a".to_string(), "c".to_string()]);
    assert!(!p.primary_heard());
    let c = |seq, led| Beat {
        primary: false,
        led,
        ..beat("c", 5, seq, Link::Lan)
    };
    heard(&mut p, c(1, true));
    assert_eq!(p.quiet("c"), Some(Duration::ZERO));
    assert!(!p.primary_heard(), "only what is heard here is passed on");
    t.pass(&mut p, 3000);
    heard(&mut p, c(2, false));
    assert_eq!(p.quiet("c"), Some(Duration::from_secs(3)));
    // One that PCs can reach, for as long as it talks.
    let a = |seq, lan| Beat {
        lan,
        ..beat("a", 5, seq, Link::Lan)
    };
    heard(&mut p, a(1, false));
    assert!(!p.primary_heard());
    heard(&mut p, a(2, true));
    assert!(p.primary_heard());
    t.pass(&mut p, 2500);
    assert!(!p.primary_heard());
}

#[test]
fn the_last_word_of_a_primary() {
    let (mut t, mut p) = Now::new();
    p.changes(&["a".to_string()]);
    assert_eq!((p.claims("a"), p.quiet("a")), (false, None));
    let says = |seq, primary, lan| Beat {
        primary,
        lan,
        ..beat("a", 5, seq, Link::Lan)
    };
    heard(&mut p, says(1, true, true));
    assert_eq!((p.claims("a"), p.quiet("a")), (true, Some(Duration::ZERO)));
    // No PC reaches it: it is one still, but its time runs.
    t.pass(&mut p, 1000);
    heard(&mut p, says(2, true, false));
    assert_eq!(
        (p.claims("a"), p.quiet("a")),
        (true, Some(Duration::from_secs(1)))
    );
    t.pass(&mut p, 1000);
    heard(&mut p, says(3, false, true));
    assert_eq!(
        (p.claims("a"), p.quiet("a")),
        (false, Some(Duration::from_secs(2)))
    );
    // Silent: what it said last is no claim any more.
    heard(&mut p, says(4, true, true));
    t.pass(&mut p, 6000);
    assert!(!p.claims("a"));
    assert_eq!(p.up(), Duration::from_secs(8));
    // Its next start counts anew.
    assert_eq!(p.back("a"), Some(Duration::from_secs(8)));
    heard(&mut p, beat("a", 6, 1, Link::Lan));
    t.pass(&mut p, 500);
    heard(&mut p, beat("a", 6, 2, Link::Lan));
    assert_eq!(p.back("a"), Some(Duration::from_millis(500)));
}

#[test]
fn one_that_crashes_again_and_again_is_told_from_one_that_restarts() {
    let (mut t, mut p) = Now::new();
    let start = |p: &mut Peers, t: &mut Now, n: u64, goodbye: bool| {
        heard(p, beat("a", n, 1, Link::Lan));
        t.pass(p, 5000);
        let leaving = Beat {
            leaving: goodbye,
            ..beat("a", n, 2, Link::Lan)
        };
        heard(p, leaving);
        t.pass(p, 1000);
    };
    for n in 1..=9 {
        start(&mut p, &mut t, n, true);
    }
    assert!(!p.failing("a"), "each one was announced");
    for n in 10..=12 {
        assert!(!p.failing("a"));
        start(&mut p, &mut t, n, false);
    }
    heard(&mut p, beat("a", 13, 1, Link::Lan));
    assert!(p.failing("a"));
    assert!(!p.primary_heard(), "not one that others can count on");
    for n in 2..300 {
        heard(&mut p, beat("a", 13, n, Link::Lan));
        t.pass(&mut p, 1000);
    }
    assert!(!p.failing("a"), "it has been up for five minutes");
    assert!(p.primary_heard() && !p.twin("a"));
}

/// The disk of a server was copied, and both machines run.
#[test]
fn two_servers_of_one_name() {
    let (mut t, mut p) = Now::new();
    // Each one goes above the other's number when it hears of it (`Beat::heard`).
    for n in 0..10 {
        heard(&mut p, beat("a", 100 + n, 2 * n, Link::Lan));
        heard(&mut p, beat("a", 50 + n, 2 * n + 1, Link::Lan));
        t.pass(&mut p, 1000);
    }
    assert!(p.twin("a") && !p.failing("a"));
    t.pass(&mut p, 130_000);
    assert!(!p.twin("a"), "one of them is off");
}

#[test]
fn somebody_was_heard_over_the_pcs_network() {
    let (mut t, mut p) = Now::new();
    heard(&mut p, beat("a", 5, 1, Link::Direct));
    assert!(!p.met(Duration::from_secs(9)));
    heard(&mut p, beat("a", 5, 1, Link::Lan));
    t.pass(&mut p, 5000);
    assert!(p.met(Duration::from_secs(9)) && !p.met(Duration::from_secs(4)));
}
