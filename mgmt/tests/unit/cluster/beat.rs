use super::*;

const KEY: [u8; 32] = [7; 32];

fn beat(id: &str, start: u64, seq: u64, link: Link) -> Beat {
    Beat {
        proto: PROTO,
        cluster: "c1".into(),
        id: id.into(),
        start,
        seq,
        link,
        term: 1,
        primary: true,
        weight: 100,
        rev: 3,
        addr: "10.0.0.11".parse().unwrap(),
        lan: true,
        pcs: 31,
        version: "2026-12-24".into(),
    }
}

fn heard(p: &mut Peers, b: Beat, now: Instant) -> bool {
    p.hear(Packet::Beat(b), now)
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
    let (t, mut p) = (Instant::now(), Peers::default());
    assert!(heard(&mut p, beat("a", 5, 9, Link::Lan), t));
    assert!(!heard(&mut p, beat("a", 5, 9, Link::Lan), t), "repeated");
    assert!(!heard(&mut p, beat("a", 5, 8, Link::Lan), t), "older");
    assert!(
        heard(&mut p, beat("a", 5, 9, Link::Direct), t),
        "the other link's copy"
    );
    assert!(
        heard(&mut p, beat("a", 6, 1, Link::Lan), t),
        "started again"
    );
    assert!(
        !heard(&mut p, beat("a", 5, 10, Link::Lan), t),
        "from before the restart"
    );
    assert!(
        !heard(&mut p, beat("a", 5, 10, Link::Direct), t),
        "that too"
    );
    assert_eq!(p.last("a").unwrap().start, 6);
}

/// An old packet played again does not keep a dead server alive.
#[test]
fn a_replayed_packet_does_not_count_as_heard() {
    let (t, mut p) = (Instant::now(), Peers::default());
    heard(&mut p, beat("a", 5, 9, Link::Lan), t);
    let later = t + Duration::from_secs(7);
    heard(&mut p, beat("a", 5, 9, Link::Lan), later);
    assert_eq!(p.state("a", later), State::Silent);
}

#[test]
fn silent_after_six_seconds_on_every_link() {
    let (t, mut p) = (Instant::now(), Peers::default());
    let at = |ms| t + Duration::from_millis(ms);
    assert_eq!(p.state("a", t), State::Never);
    heard(&mut p, beat("a", 5, 1, Link::Lan), t);
    heard(&mut p, beat("a", 5, 1, Link::Direct), at(3000));
    assert_eq!(
        p.state("a", at(6500)),
        State::Live,
        "still heard on the direct cable"
    );
    assert_eq!(
        p.ago("a", Link::Lan, at(6500)),
        Some(Duration::from_millis(6500))
    );
    assert_eq!(p.state("a", at(8999)), State::Live);
    assert_eq!(p.state("a", at(9000)), State::Silent);
    assert!(heard(&mut p, beat("a", 6, 1, Link::Lan), at(20000)));
    assert_eq!(p.state("a", at(20000)), State::Live, "back at once");
}

#[test]
fn lan_down_is_told_at_once() {
    let (t, mut p) = (Instant::now(), Peers::default());
    heard(&mut p, beat("a", 5, 1, Link::Lan), t);
    let down = Beat {
        lan: false,
        ..beat("a", 5, 2, Link::Direct)
    };
    heard(&mut p, down, t);
    assert_eq!(p.state("a", t), State::LanDown);
    // The LAN copy of an older packet arrives late: what it says is out of date.
    assert!(!p.last("a").unwrap().lan);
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
    let (t, mut p) = (Instant::now(), Peers::default());
    p.hear(got, t);
    assert_eq!(p.state("a", t), State::Newer);
    assert_eq!(p.state("a", t + SILENT), State::Silent);
    // Fields this version does not know are no reason to drop a packet of its own protocol.
    let mut v = serde_json::to_value(beat("b", 1, 1, Link::Lan)).unwrap();
    v["later"] = 1.into();
    let raw = seal_json(&KEY, &serde_json::to_vec(&v).unwrap());
    assert!(matches!(open(&KEY, "c1", &raw), Some(Packet::Beat(_))));
}

#[test]
fn each_change_is_told_once() {
    let (t, mut p) = (Instant::now(), Peers::default());
    let ids = ["a".to_string()];
    let at = |s| t + Duration::from_secs(s);
    assert!(p.changes(&ids, t).is_empty(), "never heard is no news");
    heard(&mut p, beat("a", 5, 1, Link::Lan), t);
    assert_eq!(
        p.changes(&ids, t),
        [("a".into(), State::Never, State::Live)]
    );
    assert!(p.changes(&ids, at(3)).is_empty());
    assert_eq!(
        p.changes(&ids, at(6)),
        [("a".into(), State::Live, State::Silent)]
    );
    assert!(p.changes(&ids, at(60)).is_empty());
    // A server no longer in the cluster is forgotten.
    assert!(p.changes(&[], at(61)).is_empty());
    assert_eq!(p.state("a", at(61)), State::Never);
}
