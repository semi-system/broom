use super::*;
use crate::cluster::state::Member;

fn list(primary: &Identity) -> List {
    let cert = crate::pwproof::hex(&primary.sha);
    List {
        primary: cert[..16].into(),
        term: 3,
        since: 0,
        rev: 9,
        members: vec![Member {
            id: cert[..16].into(),
            name: "one".into(),
            addr: "10.0.0.1".parse().unwrap(),
            link: None,
            weight: 100,
            cert,
        }],
        gone: Vec::new(),
    }
}

#[test]
fn only_the_primarys_own_word_counts() {
    let (a, b) = (Identity::make("a").unwrap(), Identity::make("b").unwrap());
    let l = list(&a);
    let s = seal(&a, &l).unwrap();
    let known = |i: &Identity| {
        let cert = crate::pwproof::hex(&i.sha);
        move |_: &str| Some(cert.clone())
    };
    assert_eq!(s.open(known(&a)), Some(l.clone()));
    assert_eq!(s.open(known(&b)), None, "another certificate than it had");
    assert_eq!(s.open(|_| None), None, "nobody knows that primary");
    // Signed by another one, or changed on the way.
    assert_eq!(seal(&b, &l).unwrap().open(known(&a)), None);
    let more = Seal {
        list: s.list.replace("\"rev\":9", "\"rev\":99"),
        ..s.clone()
    };
    assert_eq!(more.open(known(&a)), None);
    let mix = Seal {
        cert: seal(&b, &l).unwrap().cert,
        ..s
    };
    assert_eq!(mix.open(known(&a)), None);
}
