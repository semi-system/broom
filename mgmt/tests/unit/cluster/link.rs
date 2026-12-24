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
        |_, ask| {
            std::future::ready(match ask {
                Ask::Reports(l) => Answer::No {
                    why: format!("{}{}", l.len(), "x".repeat(MAX_MEMBER * 2)),
                },
                _ => Answer::Ok,
            })
        },
    );
    tokio::spawn(f.unwrap());
    let long = |n: usize| {
        Ask::Reports(vec![Report::Config {
            key: "inventory:x".into(),
            value: "y".repeat(n),
        }])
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
