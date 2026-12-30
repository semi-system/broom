use super::*;
use std::collections::BTreeMap;

fn base(golden: &str, mac: &str, ver: u64, id: &str, host: &str) -> Base {
    Base {
        golden: golden.into(),
        mac: mac.into(),
        ver,
        id: id.into(),
        state: BaseState {
            host: Some(host.into()),
            ..BaseState::default()
        },
        files: Vec::new(),
    }
}

const PC: &str = "0200000000a1";

/// A PC's set-up is fetched from a server that has a good one, on the same version of the same disk as here.
#[test]
fn a_base_is_taken_only_when_it_is_right() {
    let own = |bases| tell::Own {
        bases,
        ..tell::Own::default()
    };
    let ids: BTreeMap<u64, String> =
        [(3, "v3".into()), (4, "v4".into()), (5, String::new())].into();
    let look = |b: Base| {
        let theirs = [
            ("s1".to_string(), own(vec![])),
            ("s2".to_string(), own(vec![b])),
        ];
        let fits = |ver, s: &BaseState| ver == 4 && s.host.as_deref() == Some("pc01");
        pick(&theirs, "w11", PC, &ids, fits).map(|(from, _)| from)
    };
    assert_eq!(
        look(base("w11", PC, 4, "v4", "pc01")).as_deref(),
        Some("s2")
    );
    for (b, why) in [
        (base("w10", PC, 4, "v4", "pc01"), "another golden"),
        (base("w11", "0200000000a2", 4, "v4", "pc01"), "another PC"),
        (
            base("w11", PC, 4, "other", "pc01"),
            "another disk of that name",
        ),
        (base("w11", PC, 3, "v3", "pc01"), "an old version"),
        (base("w11", PC, 5, "", "pc01"), "a version nobody can name"),
        (base("w11", PC, 6, "v6", "pc01"), "a version not here yet"),
        (
            base("w11", PC, 4, "v4", "old"),
            "its name before it was changed",
        ),
    ] {
        assert_eq!(look(b), None, "{why}");
    }
}

/// Another server asks for a base by name: nothing else can be read that way.
#[test]
fn only_a_bases_two_files_are_given_out() {
    let st = super::super::files::tests::state();
    let p = place(&st, &format!("w11/{PC}"), "base.ovl").unwrap();
    assert!(p.ends_with(format!("w11/{PC}/base.ovl")), "{p:?}");
    for (name, path) in [
        ("w11", "base.ovl"),
        ("../w11/0200000000a1", "base.ovl"),
        ("w11/..", "base.ovl"),
        ("w11/0200000000a1/..", "base.ovl"),
        ("w11/0200000000a1", "session.ovl"),
        ("w11/0200000000a1", "../base.ovl"),
        ("w11/02:00:00:00:00:a1", "base.ovl"),
    ] {
        assert!(place(&st, name, path).is_err(), "{name} {path}");
    }
}

#[test]
fn a_base_goes_when_both_that_keep_it_have_it() {
    let own = |b: &[Base]| tell::Own {
        bases: b.to_vec(),
        ..Default::default()
    };
    let b = base("w11", "aa", 1, "x", "pc");
    let l = |x: &[Base], y: &[Base]| vec![("x".to_string(), own(x)), ("y".to_string(), own(y))];
    let one = std::slice::from_ref(&b);
    let both = l(one, one);
    let spare = |me, keep: &[&str], l: &[_]| is_spare(me, keep, l, "w11", "aa");
    assert!(spare("me", &["x", "y"], &both));
    assert!(!spare("x", &["x", "y"], &both), "it is one of them");
    assert!(!spare("me", &["x", "y"], &l(one, &[])));
    assert!(!spare("me", &["x", "y"], &both[..1]), "one is off");
    assert!(!spare("me", &["x"], &both), "it is the only one there is");
}
