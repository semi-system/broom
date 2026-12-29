use super::*;

const A: [u8; 32] = [1; 32];
const B: [u8; 32] = [2; 32];
const MITM: [u8; 32] = [3; 32];

#[test]
fn a_code_is_16_clear_characters() {
    let c = new_code();
    assert_eq!(c.len(), 19, "{c}");
    assert_eq!(c.matches('-').count(), 3);
    assert!(!c.contains(['I', 'L', 'O', 'U']), "{c}");
    assert_eq!(normal(&c).unwrap(), c.replace('-', ""));
    assert_ne!(c, new_code());
}

#[test]
fn typed_loosely_is_the_same_code() {
    let want = Some("0123456789ABCDEF".to_string());
    for t in [
        "0123-4567-89AB-CDEF",
        " o i23 4567 89ab cdef ",
        "0l23456789abcdef",
    ] {
        assert_eq!(normal(t), want, "{t}");
    }
    for t in [
        "",
        "0123-4567-89AB",
        "0123-4567-89AB-CDEF-0",
        "0123-4567-89AB-CDE!",
    ] {
        assert_eq!(normal(t), None, "{t}");
    }
}

#[test]
fn a_proof_fits_only_its_side_and_certificates() {
    let code = "0123456789ABCDEF";
    let i = Invite::new(code.into(), Instant::now());
    let now = Instant::now();
    let good = proof(code, Side::Joiner, &A, &B);
    assert_eq!(i.check(now, &good, &A, &B), Ok(()));
    // Passed on by a machine in the middle: each side saw its certificate, not the other's.
    assert_eq!(i.check(now, &good, &MITM, &B), Err(Refused::Wrong));
    assert_eq!(
        i.check(now, &proof(code, Side::Joiner, &A, &MITM), &MITM, &B),
        Err(Refused::Wrong)
    );
    assert_ne!(
        good,
        proof(code, Side::Primary, &A, &B),
        "not sent back as an answer"
    );
}

#[test]
fn an_invite_ends_after_ten_minutes() {
    let t = Instant::now();
    let code = "0123456789ABCDEF";
    let i = Invite::new(code.into(), t);
    let p = proof(code, Side::Joiner, &A, &B);
    let at = |s| t + Duration::from_secs(s);
    assert_eq!(i.left(t), 600);
    assert_eq!(i.check(at(599), &p, &A, &B), Ok(()));
    assert_eq!(i.check(at(600), &p, &A, &B), Err(Refused::Expired));
    assert_eq!(i.left(at(700)), 0);
}

#[test]
fn a_wrong_code_does_not_use_it_up() {
    let i = Invite::new("0123456789ABCDEF".into(), Instant::now());
    let now = Instant::now();
    let wrong = proof("0123456789ABCDEG", Side::Joiner, &A, &B);
    assert_eq!(i.check(now, &wrong, &A, &B), Err(Refused::Wrong));
    let good = proof("0123456789ABCDEF", Side::Joiner, &A, &B);
    assert_eq!(i.check(now, &good, &A, &B), Ok(()));
}
