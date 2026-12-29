use super::*;

fn offer(from: [u8; 4], xid: u32) -> Packet {
    Packet {
        op: 2,
        opts: vec![(53, vec![2]), (54, from.to_vec())],
        ..question(xid)
    }
}

#[test]
fn only_another_servers_answer_counts() {
    let me = Ipv4Addr::new(10, 0, 0, 1);
    let of = |p: Packet| stranger(&dhcp::build(&p), 7, me);
    let router = Ipv4Addr::new(10, 0, 0, 254);
    assert_eq!(of(offer(router.octets(), 7)), Some(router));
    assert_eq!(of(offer([10, 0, 0, 1], 7)), None, "its own");
    assert_eq!(
        of(offer(router.octets(), 8)),
        None,
        "somebody else's answer"
    );
    assert_eq!(of(question(7)), None);
    assert_eq!(stranger(b"nonsense", 7, me), None);
}

#[test]
fn whose_question_it_is() {
    ASKED.store(7, Ordering::Relaxed);
    assert_eq!(of(&question(7)), Of::Own);
    assert_eq!(of(&question(8)), Of::Another);
    let mut pc = question(7);
    pc.chaddr[5] = 1;
    assert_eq!(of(&pc), Of::Nobody);
}

#[test]
fn the_answer_is_behind_two_headers() {
    let mut p = vec![0; 28];
    p[0] = 0x45;
    p.extend(b"dhcp");
    assert_eq!(inside(&p), Some(&b"dhcp"[..]));
    p[0] = 0x46; // with an option
    p.extend(b"1234");
    assert_eq!(inside(&p), Some(&b"1234"[..]));
    assert_eq!(inside(&p[..20]), None);
    assert_eq!(inside(&[]), None);
}
