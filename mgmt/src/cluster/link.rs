// cluster/link.rs — requests between the servers of a cluster: TLS 1.3 on TCP, both sides with a certificate of their
// own, known to the other by its SHA-256 since the joining (names, issuers and dates mean nothing here). One request and
// its answer per connection: 4 bytes of length, then JSON.
use axum::extract::ws::Message;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::sync::mpsc::{Receiver, Sender};
use tokio_rustls::rustls::{self, pki_types::ServerName};

use super::copy::{self, Mine, Part};
use super::files::{Have, Item, Kind, What};
use super::seal::Seal;
use super::state::List;
use crate::db::{Dump, Entry, Head, Report};
use crate::vnc::Screen;

/// Longest request of a caller that is not in the cluster (yet): any host of the LAN can be one.
const MAX: usize = 256 << 10;
/// Longest request of a member: what PCs reported to it.
pub const MAX_MEMBER: usize = 4 << 20;
/// Longest answer: all shared data. Only the server that was asked for sends one.
const MAX_ANSWER: usize = 512 << 20;
/// For the connection, its handshake and the request.
const TIMEOUT: Duration = Duration::from_secs(10);
/// The primary holds the question for the next change this long when there is none.
pub const HOLD: Duration = Duration::from_secs(5);
/// For the rest of an answer that has begun.
const TRANSFER: Duration = Duration::from_secs(120);

/// The certificate this server shows the others, made anew for each cluster it joins.
#[derive(Clone)]
pub struct Identity {
    cert_pem: String,
    key_pem: String,
    key: rustls::sign::CertifiedKey,
    /// The certificate's SHA-256.
    pub sha: [u8; 32],
}

impl Identity {
    pub fn make(name: &str) -> Result<Identity, String> {
        let (cert, key, _) = crate::tls::self_signed(&[name.to_string()], crate::now_secs())?;
        Identity::of(cert, key)
    }

    fn of(cert_pem: String, key_pem: String) -> Result<Identity, String> {
        let (key, sha) = crate::tls::certified(&cert_pem, &key_pem)?;
        Ok(Identity {
            sha: crate::tls::parse_fingerprint(&sha).ok_or("certificate fingerprint")?,
            cert_pem,
            key_pem,
            key,
        })
    }

    /// The certificate (DER), and its key to sign with.
    pub fn parts(&self) -> (&[u8], &dyn rustls::sign::SigningKey) {
        let cert = self.key.cert.first().map_or(&[][..], |c| c.as_ref());
        (cert, &*self.key.key)
    }

    pub fn save(&self, dir: &Path) -> Result<(), String> {
        let e = |e: std::io::Error| format!("{}: {e}", dir.display());
        crate::tls::private_dir(dir).map_err(e)?;
        crate::tls::write_private(&dir.join("cert.pem"), self.cert_pem.as_bytes()).map_err(e)?;
        crate::tls::write_private(&dir.join("key.pem"), self.key_pem.as_bytes()).map_err(e)
    }

    pub fn load(dir: &Path) -> Result<Identity, String> {
        let read = |n: &str| {
            let p = dir.join(n);
            std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))
        };
        Identity::of(read("cert.pem")?, read("key.pem")?)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Ask {
    /// From a server that is not in the cluster yet.
    Join {
        proto: u32,
        /// join::proof, in hex.
        proof: String,
        name: String,
        addr: Ipv4Addr,
    },
    /// The member list.
    List,
    /// The last list the server asked got from a primary, as that one signed it.
    Seal,
    /// The caller leaves the cluster.
    Leave,
    /// What follows this change of the shared data: the last one the caller has.
    Changes(Head),
    /// What PCs told the caller.
    Reports(#[serde(deserialize_with = "crate::db::repl::known")] Vec<Report>),
    /// The disks and images the primary has; `have`: what the caller has.
    Things { have: Vec<Have> },
    /// A piece of one file of them.
    Part { what: What, mine: Mine },
    /// One disk or image as the server asked has it: `Things` with nothing or that in its list.
    Thing { kind: Kind, name: String },
    /// What only the server asked can say: the PCs' bases and agents it has.
    Own,
    /// Give the agents of these PCs (MAC) their commands: they are connected to the server asked.
    Tell(Vec<(String, String)>),
    /// The screen of the PC whose agent is connected to the server asked: after `Ok` the connection is that (`frames`).
    /// `start`: the viewer's first command. `thumb`: a small picture that gives way to somebody who controls the PC.
    Screen {
        mac: String,
        start: String,
        thumb: bool,
    },
    /// From a primary to one of a higher rank: the numbers of its journal, to be compared.
    Meet {
        trail: Vec<(i64, i64)>,
        /// What it has (`files::as_it_is`).
        #[serde(default)]
        disks: Vec<Item>,
        /// Its list of servers: who joined there, and who was removed.
        #[serde(default)]
        seal: Option<Seal>,
    },
    /// From the primary: be it, with this term. `head`: its last change.
    Lead { term: u64, head: Head },
    /// The administrator has seen list `id` of what was set aside on the server asked.
    AsideDone { id: i64 },
    /// From the primary: install this release of Broom.
    Update { tag: String },
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Joined {
        proof: String,
        cluster: String,
        key: String,
        list: List,
        seal: Option<Seal>,
    },
    List(List, Option<Seal>),
    /// One of each primary that the server asked followed, oldest first.
    Seal(Vec<Seal>),
    /// The caller is not in the primary's list. `gone`: it was removed; else the primary missed that it joined.
    NotMember {
        gone: bool,
    },
    Ok,
    /// None: nothing new for now.
    Changes(Vec<Entry>),
    /// All shared data: the caller's is too old, or another history.
    Copy(Dump),
    Things {
        list: Vec<Item>,
        /// What each server has.
        have: HashMap<String, Vec<Have>>,
    },
    /// Its bytes come behind the JSON.
    Part(Part),
    Own(Box<super::tell::Own>),
    /// Which of the agents got theirs.
    Told(Vec<bool>),
    Met {
        /// The last change both have.
        common: Option<Head>,
        /// Things an administrator changed there after it.
        changes: usize,
        disks: Vec<Item>,
        list: List,
        seal: Option<Seal>,
        /// The caller lost the role because it crashed again and again, not long ago: it does not take it back yet.
        #[serde(default)]
        failing: bool,
    },
    No {
        why: String,
    },
}

/// What a caller gets: an answer, or a PC's screen.
pub enum Reply {
    Say(Answer),
    Screen(Screen),
}

impl From<Answer> for Reply {
    fn from(a: Answer) -> Reply {
        Reply::Say(a)
    }
}

/// Takes a caller with any certificate, but it must have one and hold its key: whose it is, is for the request to say.
#[derive(Debug)]
struct AnyCaller(Arc<rustls::crypto::CryptoProvider>);

impl rustls::server::danger::ClientCertVerifier for AnyCaller {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        Ok(rustls::server::danger::ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &rustls::pki_types::CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Err(rustls::Error::General("TLS 1.3 only".into()))
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

async fn send<T: Serialize>(s: &mut (impl AsyncWrite + Unpin), v: &T) -> Result<(), String> {
    let body = serde_json::to_vec(v).map_err(|e| e.to_string())?;
    let mut out = (body.len() as u32).to_be_bytes().to_vec();
    out.extend(body);
    s.write_all(&out).await.map_err(|e| e.to_string())?;
    s.flush().await.map_err(|e| e.to_string())
}

/// The length of what comes, at most `max`.
async fn length(s: &mut (impl AsyncRead + Unpin), max: usize) -> Result<usize, String> {
    let n = s.read_u32().await.map_err(|e| e.to_string())? as usize;
    if n > max {
        return Err(format!("{n} bytes: too long"));
    }
    Ok(n)
}

async fn body<T: DeserializeOwned>(
    s: &mut (impl AsyncRead + Unpin),
    n: usize,
) -> Result<T, String> {
    // Grows with what really arrives, not with what was announced.
    let mut body = Vec::new();
    let got = s.take(n as u64).read_to_end(&mut body).await;
    if got.map_err(|e| e.to_string())? != n {
        return Err("the connection was cut".into());
    }
    serde_json::from_slice(&body).map_err(|e| e.to_string())
}

/// `f`, but not for longer than `max`.
async fn within<T>(max: Duration, f: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(max, f)
        .await
        .unwrap_or_else(|_| Err("no answer".into()))
}

type Client = tokio_rustls::client::TlsStream<TcpStream>;

async fn connect(
    me: &Identity,
    to: SocketAddr,
    pin: Option<[u8; 32]>,
) -> Result<(Client, [u8; 32]), String> {
    let (cfg, seen) = crate::tls::pinned_client_as(pin, me.key.clone());
    let tcp = TcpStream::connect(to).await.map_err(|e| e.to_string())?;
    let _ = tcp.set_nodelay(true);
    let r = tokio_rustls::TlsConnector::from(cfg)
        .connect(ServerName::from(to.ip()), tcp)
        .await;
    let theirs = *seen.lock();
    match (r, theirs) {
        (Ok(s), Some(sha)) => Ok((s, sha)),
        (Err(_), Some(sha)) if pin.is_some_and(|p| p != sha) => {
            Err("another server than the one of this cluster answers there".into())
        }
        (Err(e), _) => Err(e.to_string()),
        (Ok(_), None) => Err("no certificate".into()),
    }
}

// ---------- a PC's screen ----------

/// Each side says that it is there this often, and gives the other one up after three times that without a sign of it.
const SIGN: Duration = Duration::from_secs(5);
/// The longest an agent can send (vnc.rs).
const MAX_FRAME: usize = 16 << 20;
/// Screens passed on at the same time.
static SCREENS: Semaphore = Semaphore::const_new(256);
/// They are opened a few at a time from each server: a wall of them must not use up the connections one may have, and
/// one that hangs must not hold up those of the others.
static OPENING: parking_lot::Mutex<Option<HashMap<SocketAddr, Arc<Semaphore>>>> =
    parking_lot::Mutex::new(None);

fn opening(at: SocketAddr) -> Arc<Semaphore> {
    let mut g = OPENING.lock();
    let of = g.get_or_insert_default().entry(at);
    of.or_insert_with(|| Arc::new(Semaphore::new(4))).clone()
}

const THERE: u8 = 0;
const PICTURE: u8 = 1;
const COMMAND: u8 = 2;

/// Pass pictures and commands on, both ways, until one side ends it or is not heard any more. A frame is its kind, 4
/// bytes of length, and its bytes.
async fn frames<S: AsyncRead + AsyncWrite>(
    s: S,
    mut out: Receiver<Message>,
    into: Sender<Message>,
    every: Duration,
) {
    let (mut rx, mut tx) = tokio::io::split(s);
    let write = async {
        let mut sign = tokio::time::interval(every);
        loop {
            let m = tokio::select! {
                m = out.recv() => match m { Some(m) => m, None => return },
                _ = sign.tick() => Message::Ping(Default::default()),
            };
            let (kind, b): (u8, &[u8]) = match &m {
                Message::Binary(b) => (PICTURE, b),
                Message::Text(t) => (COMMAND, t.as_bytes()),
                _ => (THERE, &[]),
            };
            let mut head = [kind, 0, 0, 0, 0];
            head[1..].copy_from_slice(&(b.len() as u32).to_be_bytes());
            let all = async {
                tx.write_all(&head).await?;
                tx.write_all(b).await?;
                tx.flush().await
            };
            if all.await.is_err() {
                return;
            }
        }
    };
    let read = async {
        loop {
            let one = async {
                let kind = rx.read_u8().await.map_err(|e| e.to_string())?;
                let n = length(&mut rx, MAX_FRAME).await?;
                let mut b = Vec::new();
                let got = (&mut rx).take(n as u64).read_to_end(&mut b).await;
                match got.is_ok_and(|g| g == n) {
                    true => Ok((kind, b)),
                    false => Err("the connection was cut".to_string()),
                }
            };
            let Ok((kind, b)) = within(every * 3, one).await else {
                return;
            };
            let m = match kind {
                PICTURE => Message::Binary(b.into()),
                COMMAND => match String::from_utf8(b) {
                    Ok(t) => Message::Text(t.into()),
                    Err(_) => return,
                },
                _ => continue,
            };
            if into.send(m).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        _ = write => {}
        _ = read => {}
    }
}

/// The screen of a PC whose agent is connected to the server at `to` (`ask`: an Ask::Screen).
pub async fn screen(
    me: &Identity,
    to: SocketAddr,
    pin: [u8; 32],
    ask: Ask,
) -> Result<Screen, String> {
    let turn = opening(to);
    let _one = turn.acquire().await.map_err(|e| e.to_string())?;
    let r = within(TIMEOUT, async {
        let (mut s, _) = connect(me, to, Some(pin)).await?;
        send(&mut s, &ask).await?;
        let n = length(&mut s, MAX).await?;
        match body(&mut s, n).await? {
            Answer::Ok => Ok(s),
            Answer::No { why } => Err(why),
            a => Err(format!("{a:?}")),
        }
    });
    let s = r.await.map_err(|e| format!("{to}: {e}"))?;
    let (up, out) = tokio::sync::mpsc::channel(crate::vnc::QUEUE);
    let (into, down) = tokio::sync::mpsc::channel(crate::vnc::QUEUE);
    tokio::spawn(frames(s, out, into, SIGN));
    Ok(Screen::new(down, up))
}

/// Ask the server at `to`: its answer and its certificate's SHA-256, which is `pin` when one is given. `ask` gets that
/// SHA-256 before anything is sent.
pub async fn call(
    me: &Identity,
    to: SocketAddr,
    pin: Option<[u8; 32]>,
    ask: impl FnOnce([u8; 32]) -> Ask,
) -> Result<(Answer, [u8; 32]), String> {
    let all = async {
        let (mut s, theirs) = within(TIMEOUT, async {
            let (mut s, theirs) = connect(me, to, pin).await?;
            send(&mut s, &ask(theirs)).await?;
            Ok((s, theirs))
        })
        .await?;
        // A server that dies meanwhile is noticed soon; a long answer has its time.
        let n = within(HOLD + TIMEOUT, length(&mut s, MAX_ANSWER)).await?;
        let mut a = within(TRANSFER, body(&mut s, n)).await?;
        if let Answer::Part(p) = &mut a {
            if p.len as u64 > copy::PIECE * copy::BLOCK {
                return Err("a piece that is too long".into());
            }
            p.bytes = vec![0; p.len];
            within(TRANSFER, async {
                let r = s.read_exact(&mut p.bytes).await;
                r.map(|_| ()).map_err(|e| e.to_string())
            })
            .await?;
        }
        let _ = s.shutdown().await;
        Ok::<_, String>((a, theirs))
    };
    all.await.map_err(|e| format!("{to}: {e}"))
}

/// Answer the servers that call on `l`, for ever. `member`: is this the SHA-256 of a member's certificate; `server`: is
/// this the address of one. `answer` gets the caller's certificate.
pub fn serve<F: Future<Output = impl Into<Reply> + Send> + Send + 'static>(
    l: TcpListener,
    me: &Identity,
    member: impl Fn([u8; 32]) -> bool + Send + Sync + 'static,
    server: impl Fn(std::net::IpAddr) -> bool + Send + Sync + 'static,
    answer: impl Fn([u8; 32], Ask) -> F + Send + Sync + 'static,
) -> Result<impl Future<Output = ()> + Send + 'static, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let cfg = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| e.to_string())?
        .with_client_cert_verifier(Arc::new(AnyCaller(provider)))
        .with_cert_resolver(Arc::new(rustls::sign::SingleCertAndKey::from(
            me.key.clone(),
        )));
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(cfg));
    let (answer, member) = (Arc::new(answer), Arc::new(member));
    // Any host of the LAN can connect: a few at a time each, before a certificate is even looked at. The other servers
    // are counted apart, so that nobody can keep them out.
    let caps = crate::conncap::Caps::new("cluster", 16, 256);
    let strangers = crate::conncap::Caps::new("cluster, other hosts", 4, 64);
    Ok(async move {
        loop {
            let Ok((tcp, peer)) = l.accept().await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let caps = if server(peer.ip()) { &caps } else { &strangers };
            let Some(held) = caps.admit(peer.ip()) else {
                continue;
            };
            let (tls, answer, member) = (tls.clone(), answer.clone(), member.clone());
            tokio::spawn(async move {
                let mut held = Some(held);
                let one = async {
                    let (mut s, who, ask) = within(TIMEOUT, async {
                        let mut s = tls.accept(tcp).await.map_err(|e| e.to_string())?;
                        let who = s
                            .get_ref()
                            .1
                            .peer_certificates()
                            .and_then(|c| c.first())
                            .map(|c| <sha2::Sha256 as sha2::Digest>::digest(c.as_ref()).into())
                            .ok_or("no certificate")?;
                        let max = if member(who) { MAX_MEMBER } else { MAX };
                        let n = length(&mut s, max).await?;
                        let ask: Ask = body(&mut s, n).await?;
                        Ok((s, who, ask))
                    })
                    .await?;
                    let a = match answer(who, ask).await.into() {
                        Reply::Say(a) => a,
                        Reply::Screen(_) if !member(who) => return Err("not a member".into()),
                        Reply::Screen(mut screen) => {
                            let _one = SCREENS.try_acquire().map_err(|e| e.to_string())?;
                            within(TIMEOUT, send(&mut s, &Answer::Ok)).await?;
                            held.take();
                            let (_, none) = tokio::sync::mpsc::channel(1);
                            let down = std::mem::replace(&mut screen.down, none);
                            frames(s, down, screen.up.clone(), SIGN).await;
                            return Ok(());
                        }
                    };
                    within(TRANSFER, async {
                        send(&mut s, &a).await?;
                        if let Answer::Part(p) = &a {
                            s.write_all(&p.bytes).await.map_err(|e| e.to_string())?;
                        }
                        Ok(())
                    })
                    .await?;
                    let _ = tokio::time::timeout(TIMEOUT, s.shutdown()).await;
                    Ok::<_, String>(())
                };
                if let Err(e) = one.await {
                    tracing::debug!("cluster: request from {}: {e}", peer.ip());
                }
                drop(held);
            });
        }
    })
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/link.rs"]
mod tests;
