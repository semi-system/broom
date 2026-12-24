use super::*;

fn m(n: u8, weight: u8) -> Member {
    Member {
        id: format!("s{n}"),
        name: format!("server-{n}"),
        addr: Ipv4Addr::new(10, 0, 0, 10 + n),
        link: None,
        weight,
        cert: String::new(),
    }
}

/// Servers 1, 2 and 3 with weights 100, 50 and 25; `me` asks, server 1 is the primary.
fn three(me: u8) -> Cluster {
    let mut c = Cluster::new("c".into(), "k".into(), m(1, 100));
    c.members = vec![m(1, 100), m(2, 50), m(3, 25)];
    c.me = format!("s{me}");
    c
}

#[test]
fn one_server_answers_dhcp() {
    let who = |gone: &[&str]| -> Vec<u8> {
        (1..=3)
            .filter(|n| !gone.contains(&&*format!("s{n}")))
            .filter(|n| leads(&three(*n), true, |id| gone.contains(&id)))
            .collect()
    };
    assert_eq!(who(&[]), [1]);
    assert_eq!(who(&["s1"]), [2], "the highest weight of the others");
    assert_eq!(who(&["s2"]), [1]);
    assert_eq!(who(&["s1", "s2"]), [3]);
    // Its own cable is out: nobody hears it anyway, and it must not think so of the others.
    assert!(!leads(&three(2), false, |id| id == "s1"));
    // Weight does not take the role from a live primary.
    let mut c = three(2);
    c.members[1].weight = 200;
    assert!(!leads(&c, true, |_| false));
}

#[test]
fn every_server_has_its_part_of_the_pool() {
    let ip = |d| Ipv4Addr::new(10, 0, 0, d);
    let part = |i, n| slice(ip(100), ip(120), i, n);
    assert_eq!(part(0, 1), Some((ip(100), ip(120))));
    assert_eq!(
        (part(0, 2), part(1, 2)),
        (Some((ip(100), ip(109))), Some((ip(110), ip(120))))
    );
    let all: Vec<_> = (0..4).map(|i| part(i, 4).unwrap()).collect();
    assert_eq!((all[0].0, all[3].1), (ip(100), ip(120)));
    for w in all.windows(2) {
        assert_eq!(
            u32::from(w[0].1) + 1,
            u32::from(w[1].0),
            "no gap, no overlap"
        );
    }
    assert_eq!(slice(ip(100), ip(100), 0, 2), None);
    assert_eq!(slice(ip(100), ip(100), 1, 2), Some((ip(100), ip(100))));
    assert_eq!(
        slice(ip(100), ip(99), 0, 2),
        None,
        "a range the wrong way round"
    );
    assert_eq!(part(2, 2), None);
}

fn tries(home: Option<&str>, of: impl Fn(&Member) -> Facts) -> Vec<String> {
    let l = [m(3, 25), m(1, 100), m(2, 50)];
    order(&l, home, of).iter().map(|m| m.id.clone()).collect()
}

/// The table of the design: PC-01 of server 1, PC-10 of server 2.
#[test]
fn a_pc_tries_its_own_server_first() {
    let all = |_: &Member| Facts::default();
    assert_eq!(tries(Some("s1"), all), ["s1", "s2", "s3"]);
    assert_eq!(tries(Some("s2"), all), ["s2", "s1", "s3"]);
    assert_eq!(tries(None, all), ["s1", "s2", "s3"], "none yet: by weight");
    assert_eq!(tries(Some("gone"), all), ["s1", "s2", "s3"]);
}

#[test]
fn a_server_that_cannot_help_comes_later() {
    let but = |id: &'static str, f: Facts| {
        move |m: &Member| match m.id == id {
            true => f,
            false => Facts {
                base: true,
                ..Facts::default()
            },
        }
    };
    let down = Facts {
        absent: true,
        base: true,
        ..Facts::default()
    };
    assert_eq!(tries(Some("s2"), but("s2", down)), ["s1", "s3", "s2"]);
    let bare = Facts {
        lacks: true,
        base: true,
        ..Facts::default()
    };
    assert_eq!(tries(Some("s2"), but("s2", bare)), ["s1", "s3", "s2"]);
    // Its set-up is still on the way there: the PC stays where it has one.
    assert_eq!(
        tries(Some("s2"), but("s2", Facts::default())),
        ["s1", "s3", "s2"]
    );
    // Nobody has it: its own server makes it.
    assert_eq!(tries(Some("s2"), |_| Facts::default()), ["s2", "s1", "s3"]);
    // One that is up without the disk is still asked before one that is down.
    let f = |m: &Member| Facts {
        absent: m.id == "s1",
        lacks: m.id != "s1",
        base: false,
    };
    assert_eq!(tries(None, f), ["s2", "s3", "s1"]);
}

#[test]
fn two_servers_keep_a_set_up() {
    let l = [m(1, 100), m(2, 50), m(3, 25)];
    let ids = |h| -> Vec<String> { keepers(&l, h).iter().map(|m| m.id.clone()).collect() };
    assert_eq!(ids(Some("s1")), ["s1", "s2"]);
    assert_eq!(ids(Some("s3")), ["s3", "s1"]);
    assert_eq!(keepers(&l[..1], Some("s1")).len(), 1);
}

fn pcs(n: usize) -> Vec<(String, Option<String>)> {
    (0..n).map(|i| (format!("pc{i:02}"), None)).collect()
}

fn count(h: &Homes, id: &str) -> usize {
    h.auto.values().filter(|s| *s == id).count()
}

#[test]
fn new_pcs_go_where_there_is_most_room() {
    let all = [m(1, 100), m(2, 50)];
    let ready = |a, b| [("s1".to_string(), a), ("s2".to_string(), b)];
    let mut h = Homes::default();
    h.spread(&pcs(10), &all, &ready(20, 0)[..1]);
    assert_eq!(
        h,
        Homes::default(),
        "one server alone: nothing to share out"
    );
    h.spread(&pcs(9), &all, &ready(20, 20));
    assert_eq!((count(&h, "s1"), count(&h, "s2")), (5, 4));
    // Twice as strong: twice the PCs. Those that have a server keep it.
    let before = h.clone();
    h.spread(&pcs(30), &all, &ready(20, 40));
    assert_eq!((count(&h, "s1"), count(&h, "s2")), (10, 20));
    assert!(before.auto.iter().all(|(m, s)| h.auto[m] == *s));
}

#[test]
fn the_administrators_choice_counts_first() {
    let all = [m(1, 100), m(2, 50)];
    let ready = [("s1".to_string(), 20), ("s2".to_string(), 20)];
    let mut h = Homes::default();
    h.groups.insert("VIP".into(), "s2".into());
    h.pcs.insert("pc00".into(), "s1".into());
    let mut l = pcs(6);
    for p in &mut l[..4] {
        p.1 = Some("vip".into());
    }
    h.spread(&l, &all, &ready);
    let of = |i: usize| h.of(&l[i].0, l[i].1.as_deref()).unwrap();
    assert_eq!(of(0), "s1", "the PC's own");
    assert_eq!((of(1), of(2), of(3)), ("s2", "s2", "s2"), "its group's");
    assert_eq!((of(4), of(5)), ("s1", "s1"), "the rest evens it out");
    // A server that left, a PC that was deleted: forgotten, and the PCs shared out again.
    h.spread(&l[1..], &all[..1], &ready[..1]);
    assert!(h.groups.is_empty() && h.pcs.is_empty());
    assert_eq!(h.of("pc01", Some("VIP")), None);
}

#[test]
fn room_is_the_narrower_of_link_and_memory() {
    assert_eq!(room(Some(1000), 64 << 30), 20);
    assert_eq!(room(Some(10_000), 32 << 30), 64);
    assert_eq!(room(None, 32 << 30), 64);
    assert_eq!(room(Some(10), 1 << 30), 1);
}
