use super::*;

fn ip(s: &str) -> Ipv4Addr {
    s.parse().unwrap()
}

fn server(n: u8) -> Member {
    Member {
        id: format!("id{n}"),
        name: format!("SRV-{n}"),
        addr: Ipv4Addr::new(10, 0, 0, 10 + n),
        link: None,
        weight: 0,
        cert: format!("{n:064x}"),
    }
}

fn cluster(n: u8) -> Cluster {
    let mut c = Cluster::new("c1".into(), "00".repeat(32), server(1));
    for i in 2..=n {
        c.admit(server(i)).unwrap();
    }
    c
}

/// The LAN of these tests.
fn lan(a: Ipv4Addr) -> bool {
    a.octets()[..3] == [10, 0, 0]
}

#[test]
fn a_new_cluster_has_one_primary_of_weight_100() {
    let c = cluster(1);
    assert_eq!((c.role(), c.term, c.rev), (Role::Primary, 1, 1));
    assert_eq!(c.members.len(), 1);
    assert_eq!(c.members[0].weight, 100);
    assert_eq!(c.others().count(), 0);
}

#[test]
fn weights_halve_and_stay_unique() {
    let c = cluster(9);
    let w: Vec<u8> = c.members.iter().map(|m| m.weight).collect();
    assert_eq!(w, [100, 50, 25, 12, 6, 3, 1, 254, 253]);
}

#[test]
fn a_server_at_a_known_address_takes_that_place() {
    let mut c = cluster(3);
    c.edit("id2", 70, Some(ip("192.168.9.2")), lan).unwrap();
    let again = Member {
        id: "new".into(),
        ..server(2)
    };
    c.admit(again).unwrap();
    assert_eq!(c.members.len(), 3);
    assert!(c.member("id2").is_none());
    let m = c.member("new").unwrap();
    assert_eq!((m.weight, m.link), (70, Some(ip("192.168.9.2"))));
    let mine = Member {
        id: "x".into(),
        ..server(1)
    };
    assert!(c.admit(mine).unwrap_err().contains("this server's own"));
}

#[test]
fn edit_refuses_what_cannot_work() {
    let mut c = cluster(3);
    let before = c.clone();
    for (weight, link, why) in [
        (0, None, "1 to 254"),
        (255, None, "1 to 254"),
        (100, None, "SRV-1"),
        (50, Some("10.0.0.13"), "SRV-3"),
        (50, Some("10.0.0.99"), "same network"),
        (50, Some("0.0.0.0"), "not an address"),
        (50, Some("127.0.0.1"), "not an address"),
    ] {
        let e = c.edit("id2", weight, link.map(ip), lan).unwrap_err();
        assert!(e.contains(why), "{weight} {link:?}: {e}");
    }
    assert_eq!(c, before, "nothing changed");
    c.edit("id3", 7, Some(ip("192.168.9.3")), lan).unwrap();
    let e = c.edit("id2", 50, Some(ip("192.168.9.3")), lan).unwrap_err();
    assert!(e.contains("SRV-3"), "{e}");
    c.edit("id3", 7, Some(ip("192.168.9.3")), lan)
        .expect("its own values again");
    assert!(c.edit("nobody", 9, None, lan).is_err());
}

#[test]
fn the_primary_cannot_be_removed() {
    let mut c = cluster(2);
    assert!(c.remove("id1").is_err());
    assert_eq!(c.remove("id2").unwrap().name, "SRV-2");
    assert!(c.remove("id2").is_err(), "gone already");
    assert_eq!(c.members.len(), 1);
}

#[test]
fn every_edit_raises_rev() {
    let mut c = cluster(1);
    let mut last = c.rev;
    let mut up = |c: &Cluster| {
        assert!(c.rev > last, "{} after {last}", c.rev);
        last = c.rev;
    };
    c.admit(server(2)).unwrap();
    up(&c);
    c.edit("id2", 9, None, lan).unwrap();
    up(&c);
    assert!(c.moved("id2", ip("10.0.0.40")).unwrap());
    up(&c);
    c.remove("id2").unwrap();
    up(&c);
}

#[test]
fn a_moved_server_keeps_its_place() {
    let mut c = cluster(3);
    let rev = c.rev;
    assert!(!c.moved("id2", ip("10.0.0.12")).unwrap(), "same address");
    assert_eq!(c.rev, rev);
    assert!(c.moved("id2", ip("10.0.0.13")).is_err(), "SRV-3 is there");
    assert!(c.moved("id2", ip("10.0.0.77")).unwrap());
    assert_eq!(c.member("id2").unwrap().addr, ip("10.0.0.77"));
}

#[test]
fn a_secondary_follows_the_primarys_list() {
    let mut p = cluster(3);
    let mut s = Cluster {
        me: "id2".into(),
        start: 9,
        ..p.clone()
    };
    assert_eq!(s.role(), Role::Secondary);
    assert_eq!(s.follow(&p.list(), None), Followed::Same);
    p.edit("id2", 77, None, lan).unwrap();
    assert_eq!(s.follow(&p.list(), None), Followed::Changed);
    assert_eq!(s.member("id2").unwrap().weight, 77);
    assert_eq!((s.me.as_str(), s.start), ("id2", 9), "its own stay");
    p.remove("id2").unwrap();
    let before = s.clone();
    assert_eq!(s.follow(&p.list(), None), Followed::Gone);
    assert_eq!(s, before);
}

/// The primary's list counts also when its number is lower: it came back from a backup.
#[test]
fn a_restored_primary_is_followed_too() {
    let mut p = cluster(3);
    let old = p.clone();
    p.edit("id3", 60, None, lan).unwrap();
    let mut s = Cluster {
        me: "id2".into(),
        ..p
    };
    assert_eq!(s.follow(&old.list(), None), Followed::Changed);
    assert_eq!(s.member("id3").unwrap().weight, 25);
}

#[test]
fn start_never_goes_back() {
    let mut c = cluster(1);
    c.start = 500;
    assert_eq!(c.next_start(100), 501, "the clock went back");
    assert_eq!(c.next_start(900), 900, "a restored backup catches up");
    assert_eq!(c.next_start(900), 901);
}

/// Server b took the role with a list from before c joined; c shows it the first primary's word.
#[test]
fn a_list_that_was_missed() {
    use super::super::{link::Identity, seal::seal};
    let a = Identity::make("a").unwrap();
    let who = |sha: [u8; 32]| crate::pwproof::hex(&sha);
    let m = |n: u8, cert: String| Member {
        id: cert[..16].to_string(),
        name: format!("s{n}"),
        addr: std::net::Ipv4Addr::new(10, 0, 0, n),
        link: None,
        weight: 0,
        cert,
    };
    let of = |n: u8| m(n, who([n; 32]));
    let mut first = Cluster::new("c".into(), "k".into(), m(1, who(a.sha)));
    first.admit(of(2)).unwrap();
    let mut b = Cluster {
        me: of(2).id,
        ..first.clone()
    };
    let old = seal(&a, &first.list()).unwrap();
    first.admit(of(3)).unwrap();
    let new = seal(&a, &first.list()).unwrap();
    // As a secondary it just takes the later list.
    let mut s = b.clone();
    assert!(s.catch_up(&new) && s.member(&of(3).id).is_some());
    assert!(!s.catch_up(&new) && !s.catch_up(&old));
    // As the new primary it takes who is missing, once.
    b.lead(2, 9);
    let c = Cluster {
        me: of(3).id,
        ..first.clone()
    };
    assert!(c.missed(b.term, b.base), "not removed: it was not known");
    assert!(!b.catch_up(&old));
    assert!(b.catch_up(&new) && b.members.len() == 3);
    assert_eq!(b.primary, of(2).id);
    assert!(!c.missed(b.term, b.base));
    // And when it removes that one, the old word does not bring it back.
    b.remove(&of(3).id).unwrap();
    assert!(!b.catch_up(&new) && b.members.len() == 2);
}
