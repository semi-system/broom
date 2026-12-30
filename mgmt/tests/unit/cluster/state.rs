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
    assert!(!b.gone.contains(&c.me), "not removed: it was not known");
    assert!(!b.catch_up(&old));
    assert!(b.catch_up(&new) && b.members.len() == 3);
    assert_eq!(b.primary, of(2).id);
    // And when it removes that one, the old word does not bring it back: it is told that it was removed.
    b.remove(&of(3).id).unwrap();
    assert!(!b.catch_up(&new) && b.members.len() == 2);
}

mod signed {
    use super::super::super::{link::Identity, seal::seal};
    use super::*;

    fn m(n: u8, cert: String) -> Member {
        Member {
            id: cert[..16].to_string(),
            cert,
            ..server(n)
        }
    }

    fn of(n: u8) -> Member {
        m(n, crate::pwproof::hex(&[n; 32]))
    }

    /// Server a, its cluster with b and c, and b's copy of that.
    fn abc() -> (Identity, Cluster, Cluster) {
        let a = Identity::make("a").unwrap();
        let mut first = Cluster::new("c".into(), "k".into(), m(1, crate::pwproof::hex(&a.sha)));
        first.admit(of(2)).unwrap();
        first.admit(of(3)).unwrap();
        let b = Cluster {
            me: of(2).id,
            ..first.clone()
        };
        (a, first, b)
    }

    /// c was installed anew and joined again at its address while b was off; a died; b leads.
    #[test]
    fn a_server_that_was_installed_anew_takes_its_old_place() {
        let (a, mut first, mut b) = abc();
        first.edit(&of(3).id, 40, None, lan).unwrap();
        let again = Member {
            addr: of(3).addr,
            ..of(33)
        };
        first.admit(again.clone()).unwrap();
        b.lead(2, 9);
        assert!(b.catch_up(&seal(&a, &first.list()).unwrap()));
        assert!(b.member(&of(3).id).is_none() && b.members.len() == 3);
        assert_eq!(b.member(&again.id).unwrap().weight, 40);
        assert_eq!(b.gone, [of(3).id]);
    }

    /// Nobody removed c: whoever leads by now, and with whatever term, it is not told so, and its word gets it in.
    #[test]
    fn only_a_removed_server_is_told_so() {
        let (a, first, mut b) = abc();
        b.members.pop(); // it was off when c joined
        b.rev -= 1;
        let word = seal(&a, &first.list()).unwrap();
        b.lead(2, 9);
        b.edit(&of(2).id, 77, None, lan).unwrap();
        // The role went back to a, which had taken b's list.
        let mut a = Cluster {
            me: first.me.clone(),
            ..b.clone()
        };
        a.lead(3, 10);
        for mut p in [b, a] {
            assert!(!p.gone.contains(&of(3).id));
            assert!(p.catch_up(&word) && p.member(&of(3).id).is_some());
            assert!(!p.catch_up(&word), "once");
        }
    }

    /// b leads and its administrator removes c, which is off and has a later list than b had.
    #[test]
    fn an_old_word_does_not_bring_a_removed_server_back() {
        let (a, mut first, mut b) = abc();
        first.edit(&of(3).id, 40, None, lan).unwrap();
        let word = seal(&a, &first.list()).unwrap();
        b.lead(2, 9);
        b.remove(&of(3).id).unwrap();
        assert!(!b.catch_up(&word) && b.member(&of(3).id).is_none());
        // One that joins again is a member like any other.
        b.admit(of(3)).unwrap();
        assert!(b.gone.is_empty());
    }

    /// a led, then c, which joined under a; b was off all the time and does not know c, nor d, which joined under c.
    #[test]
    fn every_primarys_word_is_shown() {
        let (a, mut first, mut b) = abc();
        first.gone.clear();
        let c = Identity::make("c").unwrap();
        let new = Member {
            addr: Ipv4Addr::new(10, 0, 0, 9),
            ..m(9, crate::pwproof::hex(&c.sha))
        };
        first.admit(new.clone()).unwrap();
        let mut d = Cluster {
            me: of(4).id,
            ..first.clone()
        };
        let mut second = Cluster {
            me: new.id.clone(),
            ..first.clone()
        };
        first
            .admit(Member {
                addr: Ipv4Addr::new(10, 0, 0, 8),
                ..of(4)
            })
            .unwrap();
        d.follow(&first.list(), Some(seal(&a, &first.list()).unwrap()));
        d.follow(&first.list(), Some(seal(&a, &first.list()).unwrap()));
        second.follow(&first.list(), None);
        second.lead(2, 9);
        second.admit(of(5)).unwrap();
        d.follow(&second.list(), Some(seal(&c, &second.list()).unwrap()));
        assert_eq!(d.words().len(), 2, "one of each");
        b.lead(3, 10);
        assert!(!b.catch_up(&d.words()[1]), "of one that b does not know");
        for w in d.words() {
            assert!(b.catch_up(&w));
        }
        for id in [&new.id, &of(4).id, &of(5).id] {
            assert!(b.member(id).is_some());
        }
    }

    /// A list from before this server joined says nothing about it.
    #[test]
    fn a_list_from_before_is_not_followed() {
        let (_, first, mut b) = abc();
        let mut old = first.list();
        old.members.retain(|m| m.id != b.me);
        assert_eq!(b.follow(&old, None), Followed::Unknown);
        assert_eq!(b.members.len(), 3);
        old.gone.push(b.me.clone());
        assert_eq!(b.follow(&old, None), Followed::Gone);
    }
}
