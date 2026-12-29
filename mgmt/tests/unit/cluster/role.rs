use super::*;

/// A primary that does not know whether it still is one: no DHCP, no changes, and it does not say that it is one. The
/// other server answers the PCs meanwhile, and not any more once somebody says it is the primary.
#[test]
fn a_primary_in_doubt_does_nothing() {
    if !super::super::tests::alone("cluster::role::tests::a_primary_in_doubt_does_nothing") {
        return;
    }
    use super::super::tests::{beat_from_x, in_a_cluster};
    use super::super::{answers_dhcp, before_change, leads_others, refuses, secondary};
    in_a_cluster(|| {
        let set = |f: fn(&mut Live)| f(LIVE.lock().as_mut().unwrap());
        assert!(answers_dhcp() && leads_others() && !secondary());
        assert_eq!(refuses("/api/machines"), None);
        set(|l| l.sure = false);
        assert!(!answers_dhcp() && !leads_others() && secondary());
        assert!(refuses("/api/machines").unwrap().contains("a few seconds"));
        assert_eq!(refuses("/api/cluster/leave"), None);
        let st = files::tests::state();
        assert_eq!(before_change(&st), None);

        // The same from the other side: "x" is the primary here.
        set(|l| l.cluster.primary = "x".into());
        copies::set_mode(&st, Mode::Leads).unwrap(); // any copy of the data
        beat_from_x(1, |b| b.primary = true);
        assert!(!answers_dhcp());
        beat_from_x(2, |_| ());
        assert!(answers_dhcp(), "it is there, but no primary");
        beat_from_x(3, |b| {
            b.primary = true;
            b.term = 2;
        });
        assert!(!answers_dhcp());
        assert!(refuses("/api/machines").unwrap().contains("10.0.0.2"));
    });
}

/// Whose list of servers counts.
#[test]
fn only_a_primarys_own_list_is_news() {
    use super::super::news;
    let m = |id: &str| super::super::Member {
        id: id.into(),
        name: id.into(),
        addr: "10.0.0.1".parse().unwrap(),
        link: None,
        weight: 1,
        cert: String::new(),
    };
    let mut a = Cluster::new("c".into(), "k".into(), m("a"));
    a.members.extend([m("b"), m("c")]);
    a.term = 5;
    let of = |me: &str, primary: &str, term| Cluster {
        me: me.into(),
        primary: primary.into(),
        term,
        ..a.clone()
    };
    let mut c = of("c", "a", 5);
    let asked = |c: &mut Cluster, from: &str, primary: &str, term| {
        news(c, from, &of(from, primary, term).list(), None)
    };
    assert_eq!(asked(&mut c, "a", "a", 5), Followed::Same);
    assert_eq!(asked(&mut c, "b", "b", 4), Followed::Same, "an earlier one");
    assert_eq!(asked(&mut c, "b", "a", 5), Followed::Same, "no later one");
    assert_eq!(c.primary, "a");
    // The role went on to one that c may not even know: another server tells it.
    let mut d = c.clone();
    assert_eq!(asked(&mut d, "a", "b", 6), Followed::Changed);
    assert_eq!((d.primary.as_str(), d.term), ("b", 6));
    assert_eq!(asked(&mut c, "b", "b", 6), Followed::Changed);
    assert_eq!((c.primary.as_str(), c.term), ("b", 6));
    // A primary compares first (`meet`).
    let mut a = of("a", "a", 5);
    assert_eq!(asked(&mut a, "b", "b", 6), Followed::Same);
}
