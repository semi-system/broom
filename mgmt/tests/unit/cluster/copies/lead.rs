use super::*;

const S: fn(u64) -> Duration = Duration::from_secs;

/// Server b (weight 50), a secondary of a, up for an hour, in step with the others.
fn view(others: Vec<Other>) -> View {
    View {
        me: "b".into(),
        weight: 50,
        primary: "a".into(),
        term: 3,
        sure: false,
        seq: 10,
        copy: true,
        lan: S(3600),
        met: true,
        up: S(3600),
        others,
    }
}

fn a() -> Other {
    Other {
        id: "a".into(),
        weight: 100,
        state: State::Live,
        claims: true,
        term: 3,
        seq: 10,
        copy: true,
        quiet: Some(S(0)),
        back: Some(S(3600)),
        failing: false,
    }
}

/// a, dead for `s` seconds.
fn dead(s: u64) -> Other {
    Other {
        state: State::Silent,
        claims: false,
        quiet: Some(S(s)),
        ..a()
    }
}

fn c() -> Other {
    Other {
        id: "c".into(),
        weight: 25,
        claims: false,
        quiet: None,
        ..a()
    }
}

#[test]
fn a_dead_primary_is_replaced_after_half_a_minute() {
    assert_eq!(next(&view(vec![a(), c()])), Do::Nothing);
    assert_eq!(next(&view(vec![dead(29), c()])), Do::Nothing);
    assert_eq!(next(&view(vec![dead(30), c()])), Do::Promote(4));
    // Two servers.
    assert_eq!(next(&view(vec![dead(30)])), Do::Promote(4));
    // Its cable to the PCs is out: it says so itself over the direct one, is the primary still, and serves nobody.
    let out = |s| Other {
        state: State::LanDown,
        claims: true,
        quiet: Some(S(s)),
        ..a()
    };
    assert_eq!(next(&view(vec![out(29)])), Do::Nothing);
    assert_eq!(next(&view(vec![out(30)])), Do::Promote(4));
    assert_eq!(next(&view(vec![out(30), c()])), Do::Promote(4));
    // It is there, but is no primary for that long.
    let lost = Other {
        claims: false,
        quiet: Some(S(30)),
        ..a()
    };
    assert_eq!(next(&view(vec![lost])), Do::Promote(4));
}

/// The primary was away for a while and is just back: it asks the others first, and is let ask.
#[test]
fn a_primary_that_comes_back_has_its_time() {
    let back = |quiet: Option<u64>, s| Other {
        claims: false,
        quiet: quiet.map(S),
        back: Some(S(s)),
        ..a()
    };
    for quiet in [Some(40), Some(300), None] {
        assert_eq!(next(&view(vec![back(quiet, 1), c()])), Do::Nothing);
        assert_eq!(next(&view(vec![back(quiet, 29), c()])), Do::Nothing);
        assert_eq!(next(&view(vec![back(quiet, 30), c()])), Do::Promote(4));
    }
    // Another server that starts meanwhile holds nothing up.
    let new = Other {
        back: Some(S(1)),
        ..c()
    };
    assert_eq!(next(&view(vec![dead(30), new])), Do::Promote(4));
}

#[test]
fn who_never_takes_over() {
    let of = |f: fn(&mut View)| {
        let mut v = view(vec![dead(300), c()]);
        f(&mut v);
        next(&v)
    };
    assert_eq!(of(|_| {}), Do::Promote(4));
    assert_eq!(of(|v| v.copy = false), Do::Nothing, "no copy of the data");
    assert_eq!(of(|v| v.lan = S(0)), Do::Nothing, "its own cable is out");
    assert_eq!(of(|v| v.lan = S(29)), Do::Nothing, "it was out just now");
    // The primary announced a restart: Silent only after two minutes (beat.rs).
    assert_eq!(of(|v| v.others[0].state = State::Leaving), Do::Nothing);
    // After a power cut the primary's machine may take longer to start.
    assert_eq!(of(|v| v.others[0].state = State::Never), Do::Nothing);
    // What runs there is not understood here.
    assert_eq!(of(|v| v.others[0].state = State::Newer), Do::Nothing);
    assert_eq!(of(|v| v.others[1].state = State::Newer), Do::Nothing);
}

#[test]
fn the_best_of_those_left_takes_over() {
    let with = |c: Other, s| next(&view(vec![dead(s), c]));
    let c = c();
    let heavier = Other {
        weight: 60,
        ..c.clone()
    };
    assert_eq!(with(heavier.clone(), 30), Do::Nothing);
    // A change that this server never got counts more than the weight.
    let newer = Other {
        seq: 11,
        ..c.clone()
    };
    assert_eq!(with(newer.clone(), 30), Do::Nothing);
    let older = Other {
        seq: 9,
        ..heavier.clone()
    };
    assert_eq!(with(older, 30), Do::Promote(4));
    let later = Other {
        term: 4,
        seq: 2,
        ..c
    };
    assert_eq!(with(later.clone(), 30), Do::Nothing);
    // The better one does nothing: not for ever.
    assert_eq!(with(newer.clone(), 90), Do::Promote(4));
    assert_eq!(with(later, 90), Do::Promote(5));
    // It cannot: down, no cable, no data.
    for f in [
        |o: &mut Other| o.state = State::Silent,
        |o: &mut Other| o.state = State::LanDown,
        |o: &mut Other| o.copy = false,
    ] {
        let mut o = newer.clone();
        f(&mut o);
        assert_eq!(with(o, 30), Do::Promote(4));
    }
}

/// A third server became the primary and died a moment ago: its time counts, not that of the first one.
#[test]
fn the_last_primary_counts() {
    let was = Other {
        term: 4,
        state: State::Silent,
        quiet: Some(S(12)),
        ..c()
    };
    assert_eq!(next(&view(vec![dead(300), was.clone()])), Do::Nothing);
    let is = Other {
        claims: true,
        state: State::Live,
        quiet: Some(S(0)),
        ..was
    };
    assert_eq!(next(&view(vec![dead(300), is])), Do::Nothing);
}

fn primary(sure: bool, up: u64, others: Vec<Other>) -> Do {
    next(&View {
        primary: "b".into(),
        sure,
        up: S(up),
        lan: S(up),
        ..view(others)
    })
}

#[test]
fn a_primary_that_starts_asks_first() {
    let never = Other {
        state: State::Never,
        claims: false,
        term: 0,
        quiet: None,
        ..a()
    };
    let there = Other {
        claims: false,
        quiet: None,
        ..a()
    };
    assert_eq!(primary(false, 1, vec![never.clone()]), Do::Nothing);
    assert_eq!(primary(false, 10, vec![never.clone()]), Do::Sure);
    assert_eq!(primary(false, 1, vec![there.clone()]), Do::Sure);
    assert_eq!(primary(false, 1, vec![there, never]), Do::Nothing);
    // Another one is the primary now.
    let new = Other { term: 4, ..a() };
    assert_eq!(primary(false, 1, vec![new.clone()]), Do::Meet("a".into()));
    // It was, and is gone: not taken back as if nothing had been.
    let gone = Other {
        state: State::Silent,
        claims: false,
        quiet: Some(S(5)),
        ..new
    };
    assert_eq!(primary(false, 12, vec![gone.clone()]), Do::Nothing);
    let gone = Other {
        quiet: Some(S(31)),
        ..gone
    };
    assert_eq!(primary(false, 40, vec![gone]), Do::Promote(5));
}

/// A server that was the primary starts again, and hears one that follows a later primary: that one is let answer.
#[test]
fn a_primary_that_hears_of_a_later_one_waits_for_it() {
    let knows = |back| Other {
        term: 4,
        claims: false,
        quiet: None,
        back: Some(S(back)),
        ..c()
    };
    let later = |state, quiet| Other {
        state,
        claims: false,
        term: 0,
        quiet,
        back: None,
        ..a()
    };
    let start = |o, back| primary(false, 45, vec![o, knows(back)]);
    let silent = later(State::Silent, None);
    assert_eq!(start(silent.clone(), 1), Do::Nothing);
    assert_eq!(start(silent.clone(), 29), Do::Nothing);
    // The other one knows as much as it does itself, and does nothing for longer still.
    assert_eq!(primary(false, 100, vec![silent, knows(90)]), Do::Promote(5));
    // Not heard yet: it may be that one.
    assert_eq!(start(later(State::Never, None), 40), Do::Nothing);
    assert_eq!(start(later(State::Leaving, Some(S(40))), 40), Do::Nothing);
}

#[test]
fn the_lower_one_gives_way() {
    let sure = |o: Other| primary(true, 3600, vec![o]);
    // The same term: both took over at the same moment.
    assert_eq!(sure(a()), Do::Meet("a".into()), "it is the heavier one");
    let light = Other { weight: 25, ..a() };
    assert_eq!(sure(light.clone()), Do::Nothing);
    let later = Other {
        term: 4,
        ..light.clone()
    };
    assert_eq!(sure(later.clone()), Do::Meet("a".into()));
    // Its cable to the PCs is out, but it is still the later one.
    let out = Other {
        state: State::LanDown,
        ..later.clone()
    };
    assert_eq!(sure(out), Do::Meet("a".into()));
    // One that only follows a later primary, which is not heard here.
    let knows = Other {
        claims: false,
        quiet: None,
        ..later
    };
    assert_eq!(sure(knows), Do::Doubt);
    // Nobody: all is as it was, also with all others dead.
    assert_eq!(sure(dead(300)), Do::Nothing);
}

/// The table of the design.
#[test]
fn who_leads_when_two_meet() {
    use Outcome::*;
    for (common, mine, theirs, then) in [
        (true, 0, 0, Follow),
        (true, 0, 3, Follow),
        (true, 2, 0, Lead),
        (true, 2, 3, Follow),
        (false, 2, 0, Follow),
        (false, 0, 0, Follow),
    ] {
        assert_eq!(
            outcome(common, mine, theirs, true),
            then,
            "{common} {mine} {theirs}"
        );
        // One that reaches no PC never takes the role: it would lose it again at once.
        let then = if then == Lead { Wait } else { then };
        assert_eq!(outcome(common, mine, theirs, false), then);
    }
}

/// Both count the same things. If one took the role because of them, the other must not take it back for the same.
#[test]
fn two_that_meet_do_not_both_lead() {
    for (x, y) in [(0, 0), (0, 2), (2, 0), (1, 1)] {
        let both = [outcome(true, x, y, true), outcome(true, y, x, true)];
        assert_ne!(both, [Outcome::Lead, Outcome::Lead], "{x} {y}");
    }
}

/// Every pair of servers, whatever they think: never both give way, never both stay.
#[test]
fn of_two_primaries_one_gives_way() {
    for (t1, w1) in [(3, 50), (4, 50), (3, 100)] {
        for (t2, w2) in [(3, 25), (4, 25), (3, 75)] {
            let one = |me: &str, t, w, other: Other| {
                next(&View {
                    me: me.into(),
                    primary: me.into(),
                    term: t,
                    weight: w,
                    sure: true,
                    ..view(vec![other])
                })
            };
            let o = |id: &str, term, weight| Other {
                id: id.into(),
                term,
                weight,
                ..a()
            };
            let x = one("x", t1, w1, o("y", t2, w2));
            let y = one("y", t2, w2, o("x", t1, w1));
            let gives = |d: &Do| matches!(d, Do::Meet(_));
            assert!(gives(&x) != gives(&y), "{t1} {w1} {t2} {w2}: {x:?} {y:?}");
        }
    }
}

/// It is never away for half a minute, and says that it is the primary between two crashes.
#[test]
fn a_primary_that_keeps_crashing_is_not_waited_for() {
    let bad = Other {
        failing: true,
        back: Some(S(1)),
        ..a()
    };
    assert_eq!(next(&view(vec![bad.clone()])), Do::Promote(4));
    let now = Other {
        claims: false,
        ..bad.clone()
    };
    assert_eq!(next(&view(vec![now])), Do::Promote(4));
    // Another one is the primary already, or was a moment ago.
    let is = |claims, quiet| Other {
        claims,
        quiet: Some(S(quiet)),
        ..c()
    };
    assert_eq!(next(&view(vec![bad.clone(), is(true, 0)])), Do::Nothing);
    assert_eq!(next(&view(vec![bad.clone(), is(false, 9)])), Do::Nothing);
    // One that crashes is no better candidate.
    let c = Other {
        failing: true,
        seq: 99,
        ..c()
    };
    assert_eq!(next(&view(vec![dead(30), c])), Do::Promote(4));
}

/// A switch that looks for loops carries nothing for up to a minute after a cable was put in.
#[test]
fn a_cable_just_put_in_proves_nothing() {
    let of = |lan, met| {
        next(&View {
            lan: S(lan),
            met,
            ..view(vec![dead(300)])
        })
    };
    assert_eq!(of(59, false), Do::Nothing);
    assert_eq!(of(60, false), Do::Promote(4));
    assert_eq!(of(30, true), Do::Promote(4), "it works: somebody was heard");
}
