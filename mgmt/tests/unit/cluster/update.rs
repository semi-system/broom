use super::*;

const S: fn(u64) -> Duration = Duration::from_secs;
const OLD: &str = "2026-12-19T10-00-00Z";
const NEW: &str = "2026-12-20T10-00-00Z";
const LATER: &str = "2026-12-21T10-00-00Z";

fn s(id: &str, weight: u8, version: &str) -> Server {
    Server {
        id: id.into(),
        weight,
        version: version.into(),
        there: true,
        proving: false,
        why: None,
    }
}

fn tell(id: &str) -> Do {
    Do::Tell(id.into())
}

#[test]
fn one_after_the_other_and_itself_last() {
    let mut l = vec![s("b", 90, OLD), s("c", 50, OLD), s("d", 70, "dev")];
    assert_eq!(next(&l, NEW, None), tell("c"), "the lowest weight first");
    // It downloads, restarts, and has to show that it stays up.
    assert_eq!(next(&l, NEW, Some(("c", S(5)))), Do::Wait);
    l[1].there = false;
    assert_eq!(next(&l, NEW, Some(("c", S(20)))), Do::Wait);
    l[1] = Server {
        proving: true,
        ..s("c", 50, NEW)
    };
    assert_eq!(next(&l, NEW, Some(("c", S(30)))), Do::Wait);
    l[1].proving = false;
    assert_eq!(next(&l, NEW, Some(("c", S(90)))), tell("d"));
    l[2].version = NEW.into();
    assert_eq!(next(&l, NEW, Some(("d", S(90)))), tell("b"));
    l[0].version = NEW.into();
    assert_eq!(next(&l, NEW, Some(("b", S(90)))), Do::Itself);
    assert_eq!(next(&[], NEW, None), Do::Itself, "the only server");
}

#[test]
fn what_is_passed_over() {
    let off = Server {
        there: false,
        ..s("b", 10, OLD)
    };
    let l = [off, s("c", 50, LATER), s("d", 70, OLD)];
    assert_eq!(next(&l, NEW, None), tell("d"), "off, or later already");
    // The one that was at it left the cluster.
    assert_eq!(next(&l[..2], NEW, Some(("d", S(9)))), Do::Itself);
}

/// Its word counts only when the process that runs now said it: while it downloaded, the old one had nothing to prove,
/// and one that has just started has not looked yet.
#[test]
fn an_earlier_word_proves_nothing() {
    let word = |version: &str, proving, failed: Option<&str>| Said {
        version: version.into(),
        proving,
        failed: failed.map(|why| (NEW.into(), why.into())),
        ..Default::default()
    };
    let seen = |said: Option<&Said>| {
        let mut c = s("c", 50, NEW);
        heard(&mut c, said, NEW);
        (c.proving, c.why)
    };
    assert_eq!(seen(Some(&word(OLD, false, None))), (true, None));
    assert_eq!(seen(Some(&Said::default())), (true, None));
    assert_eq!(seen(None), (true, None));
    assert_eq!(seen(Some(&word(NEW, true, None))), (true, None));
    assert_eq!(seen(Some(&word(NEW, false, None))), (false, None));
    // Rolled back: the old one runs again.
    let mut c = s("c", 50, OLD);
    heard(&mut c, Some(&word(OLD, false, Some("rolled back"))), NEW);
    assert_eq!(c.why.as_deref(), Some("rolled back"));
    // Another release's failure.
    let mut c = s("c", 50, OLD);
    heard(&mut c, Some(&word(OLD, false, Some("rolled back"))), LATER);
    assert_eq!(c.why, None);
}

#[test]
fn a_release_that_does_not_work_stops_there() {
    let bad = Server {
        why: Some("rolled back".into()),
        ..s("c", 50, OLD)
    };
    let l = [s("b", 90, OLD), bad];
    let stop = |why: &str| Do::Stop("c".into(), why.into());
    assert_eq!(next(&l, NEW, Some(("c", S(70)))), stop("rolled back"));
    // What it said of an earlier try does not count.
    assert_eq!(next(&l, NEW, None), tell("c"));
    let gone = [Server {
        there: false,
        ..s("c", 50, OLD)
    }];
    assert_eq!(next(&gone, NEW, Some(("c", S(599)))), Do::Wait);
    assert_eq!(next(&gone, NEW, Some(("c", S(600)))), stop(TOO_LONG));
}
