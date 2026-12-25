use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

fn identity(name: &str) -> Identity {
    Identity::make(name).unwrap()
}

type Seen = Arc<parking_lot::Mutex<Vec<([u8; 32], Ask)>>>;

/// A server on 127.0.0.1 that answers Ok and notes what it was asked, by whom.
async fn server(me: &Identity) -> (SocketAddr, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (at, seen) = (l.local_addr().unwrap(), Seen::default());
    let s = seen.clone();
    let f = serve(
        l,
        me,
        |_| false,
        |_| false,
        move |who, ask| {
            s.lock().push((who, ask));
            std::future::ready(Answer::Ok)
        },
    );
    tokio::spawn(f.unwrap());
    (at, seen)
}

async fn receive<T: DeserializeOwned>(s: &mut (impl AsyncRead + Unpin)) -> Result<T, String> {
    let n = length(s, MAX).await?;
    body(s, n).await
}

/// What PCs reported may be long: only from a member.
#[tokio::test]
async fn long_requests_are_for_members() {
    let (a, b, c) = (identity("a"), identity("b"), identity("c"));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (at, member) = (l.local_addr().unwrap(), a.sha);
    let f = serve(
        l,
        &b,
        move |who| who == member,
        |_| false,
        |_, ask| {
            std::future::ready(match ask {
                Ask::Copies(copies::Ask::Reports(l)) => Answer::No {
                    why: format!("{}{}", l.len(), "x".repeat(MAX_MEMBER * 2)),
                },
                _ => Answer::Ok,
            })
        },
    );
    tokio::spawn(f.unwrap());
    let long = |n: usize| {
        Ask::Copies(copies::Ask::Reports(vec![
            crate::db::copies::Report::Config {
                key: "inventory:x".into(),
                value: "y".repeat(n),
            },
        ]))
    };
    // Its answer is longer than any request, and arrives whole.
    let (r, _) = call(&a, at, Some(b.sha), |_| long(MAX * 2)).await.unwrap();
    let Answer::No { why } = r else { panic!() };
    assert_eq!(why.len(), MAX_MEMBER * 2 + 1);
    assert!(call(&c, at, Some(b.sha), |_| long(MAX * 2)).await.is_err());
    assert!(call(&c, at, Some(b.sha), |_| long(9)).await.is_ok());
    assert!(
        call(&a, at, Some(b.sha), |_| long(MAX_MEMBER))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn both_sides_see_each_others_certificate() {
    let (a, b) = (identity("a"), identity("b"));
    let (at, seen) = server(&b).await;
    let mut told = None;
    let (ans, sha) = call(&a, at, None, |theirs| {
        told = Some(theirs);
        Ask::List
    })
    .await
    .unwrap();
    assert_eq!((ans, sha, told), (Answer::Ok, b.sha, Some(b.sha)));
    assert_eq!(*seen.lock(), [(a.sha, Ask::List)]);
    call(&a, at, Some(b.sha), |_| Ask::Leave).await.unwrap();
}

#[tokio::test]
async fn another_certificate_than_the_pinned_one_is_refused() {
    let (a, b) = (identity("a"), identity("b"));
    let (at, seen) = server(&b).await;
    let e = call(&a, at, Some(a.sha), |_| Ask::List).await.unwrap_err();
    assert!(e.contains("another server"), "{e}");
    assert!(seen.lock().is_empty(), "nothing was asked");
}

#[tokio::test]
async fn a_client_without_a_certificate_is_refused() {
    let b = identity("b");
    let (at, seen) = server(&b).await;
    let (cfg, _) = crate::tls::pinned_client(None);
    let tcp = TcpStream::connect(at).await.unwrap();
    let name = ServerName::from(at.ip());
    if let Ok(mut s) = tokio_rustls::TlsConnector::from(cfg)
        .connect(name, tcp)
        .await
    {
        // TLS 1.3: the client learns of the refusal with its first read.
        let _ = send(&mut s, &Ask::List).await;
        assert!(receive::<Answer>(&mut s).await.is_err());
    }
    assert!(seen.lock().is_empty());
}

#[tokio::test]
async fn an_oversized_or_senseless_request_is_refused() {
    let (a, b) = (identity("a"), identity("b"));
    let (at, seen) = server(&b).await;
    for raw in [
        (MAX as u32 + 1).to_be_bytes().to_vec(),
        [2u32.to_be_bytes().as_slice(), b"{}"].concat(),
    ] {
        let mut s = connect(&a, at, None).await.unwrap().0;
        s.write_all(&raw).await.unwrap();
        assert!(receive::<Answer>(&mut s).await.is_err());
    }
    assert!(seen.lock().is_empty());
}

#[tokio::test]
async fn a_silent_client_does_not_block_others() {
    let (a, b) = (identity("a"), identity("b"));
    let (at, _) = server(&b).await;
    let mut idle = Vec::new();
    for _ in 0..4 {
        idle.push(TcpStream::connect(at).await.unwrap()); // no TLS hello
    }
    let t = Instant::now();
    call(&a, at, Some(b.sha), |_| Ask::List).await.unwrap();
    assert!(t.elapsed() < Duration::from_secs(5));
}

/// Nobody listening, or a host that never answers: an error in words, and soon.
#[tokio::test]
async fn no_answer_is_an_error() {
    let a = identity("a");
    let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = free.local_addr().unwrap();
    drop(free);
    let e = call(&a, at, None, |_| Ask::List).await.unwrap_err();
    assert!(e.contains(&at.to_string()), "{e}");
}

#[test]
fn an_identity_is_kept_private_and_read_back() {
    use std::os::unix::fs::PermissionsExt;
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let d = std::env::temp_dir().join(format!("broom-identity-{}-{n}", std::process::id()));
    let a = identity("a");
    a.save(&d).unwrap();
    assert_eq!(Identity::load(&d).unwrap().sha, a.sha);
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&d), mode(&d.join("key.pem"))), (0o700, 0o600));
    std::fs::remove_dir_all(&d).unwrap();
    assert!(Identity::load(&d).is_err());
}

const TENTH: Duration = Duration::from_millis(100);

/// Both ends of a screen that is passed on: what one side of `frames` gets to send, and what came out of it.
fn end<S: AsyncRead + AsyncWrite + Send + Unpin + 'static>(
    s: S,
) -> (
    Sender<Message>,
    Receiver<Message>,
    tokio::task::JoinHandle<()>,
) {
    let (to, out) = tokio::sync::mpsc::channel(16);
    let (into, from) = tokio::sync::mpsc::channel(16);
    (to, from, tokio::spawn(frames(s, out, into, TENTH)))
}

#[tokio::test]
async fn a_screen_goes_both_ways() {
    let (a, b) = tokio::io::duplex(1 << 16);
    let (to_a, mut from_a, _) = end(a);
    let (to_b, mut from_b, b) = end(b);
    let picture = Message::Binary(vec![7; 300_000].into());
    to_a.send(picture.clone()).await.unwrap();
    assert_eq!(from_b.recv().await, Some(picture));
    let cmd = Message::Text("{\"op\":\"ack\"}".into());
    to_b.send(cmd.clone()).await.unwrap();
    assert_eq!(from_a.recv().await, Some(cmd));
    // One side goes: so does the other.
    drop(to_a);
    assert_eq!(from_b.recv().await, None);
    b.await.unwrap();
}

#[tokio::test]
async fn a_screen_ends_when_the_other_side_is_silent() {
    // Both there and nothing to show: it stays.
    let (a, b) = tokio::io::duplex(1 << 16);
    let (_to_a, _from_a, a) = end(a);
    let (_to_b, _from_b, b) = end(b);
    tokio::time::sleep(TENTH * 10).await;
    assert!(!a.is_finished() && !b.is_finished());
    // The other side hangs.
    let (c, _hangs) = tokio::io::duplex(1 << 16);
    let (_to_c, mut from_c, _) = end(c);
    let end = tokio::time::timeout(TENTH * 50, from_c.recv()).await;
    assert_eq!(end, Ok(None));
}

#[tokio::test]
async fn a_frame_that_is_too_long_ends_it() {
    let (a, mut b) = tokio::io::duplex(1 << 16);
    let (_to, mut from, _) = end(a);
    b.write_all(&[1, 0xff, 0xff, 0xff, 0xff]).await.unwrap();
    assert_eq!(from.recv().await, None);
}

/// A screen does not count as one of the few connections a server may have, and only a member gets one.
#[tokio::test]
async fn screens_leave_room_for_requests() {
    let (a, b, c) = (identity("a"), identity("b"), identity("c"));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (at, member) = (l.local_addr().unwrap(), a.sha);
    let f = serve(
        l,
        &b,
        move |who| who == member,
        |_| false,
        move |_, ask| async move {
            if !matches!(ask, Ask::Screen { .. }) {
                return Reply::Say(Answer::Ok);
            }
            // An agent that shows what it is told.
            let (up, mut told) = tokio::sync::mpsc::channel(16);
            let (show, down) = tokio::sync::mpsc::channel(16);
            tokio::spawn(async move {
                while let Some(m) = told.recv().await {
                    let _ = show.send(m).await;
                }
            });
            Reply::Screen(Screen::new(down, up))
        },
    );
    tokio::spawn(f.unwrap());
    let ask = || Ask::Screen {
        mac: "m".into(),
        start: "{}".into(),
        thumb: true,
    };
    let mut open = Vec::new();
    for i in 0..40 {
        let mut s = screen(&a, at, b.sha, ask()).await.unwrap();
        let hello = Message::Text(format!("{i}").into());
        s.up.send(hello.clone()).await.unwrap();
        assert_eq!(s.down.recv().await, Some(hello));
        open.push(s);
    }
    assert_eq!(
        call(&a, at, Some(b.sha), |_| Ask::List).await.unwrap().0,
        Answer::Ok
    );
    assert!(screen(&c, at, b.sha, ask()).await.is_err(), "a stranger");
}

/// Any host of the PCs' network can hold connections open: the other servers get theirs all the same.
#[tokio::test]
async fn strangers_do_not_use_up_the_servers_connections() {
    let (a, b) = (identity("a"), identity("b"));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = l.local_addr().unwrap();
    let ok = |_, _| std::future::ready(Answer::Ok);
    let server = |ip: std::net::IpAddr| ip == Ipv4Addr::LOCALHOST;
    tokio::spawn(serve(l, &b, |_| false, server, ok).unwrap());
    let mut held = Vec::new();
    for n in 0..300u32 {
        let s = tokio::net::TcpSocket::new_v4().unwrap();
        let from = Ipv4Addr::new(127, 0, 1, (n % 200) as u8 + 1);
        s.bind((from, 0).into()).unwrap();
        held.push(s.connect(at).await.unwrap());
    }
    assert!(call(&a, at, Some(b.sha), |_| Ask::List).await.is_ok());
}
