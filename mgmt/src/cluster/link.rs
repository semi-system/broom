// cluster/link.rs — requests between the servers of a cluster: TLS 1.3 on TCP, both sides with a certificate of their
// own, known to the other by its SHA-256 since the joining (names, issuers and dates mean nothing here). One request and
// its answer per connection: 4 bytes of length, then JSON.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::rustls::{self, pki_types::ServerName};

use super::copy::{self, Mine, Part};
use super::files::{Have, Item, What};
use super::state::List;
use crate::db::{Dump, Entry, Head, Report};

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
    /// The caller leaves the cluster.
    Leave,
    /// What follows this change of the shared data: the last one the caller has.
    Changes(Head),
    /// What PCs told the caller.
    Reports(Vec<Report>),
    /// The disks and images the primary has; `have`: what the caller has.
    Things { have: Vec<Have> },
    /// A piece of one file of them.
    Part { what: What, mine: Mine },
    /// What only the server asked can say: the PCs' bases and agents it has.
    Own,
    /// Give the agents of these PCs (MAC) their commands: they are connected to the server asked.
    Tell(Vec<(String, String)>),
    /// From a primary to one of a higher rank: the numbers of its journal, to be compared.
    Meet { trail: Vec<(i64, i64)> },
    /// From the primary: be it, with this term. `head`: its last change.
    Lead { term: u64, head: Head },
    /// The administrator has seen list `id` of what was set aside on the server asked.
    AsideDone { id: i64 },
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Joined {
        proof: String,
        cluster: String,
        key: String,
        list: List,
    },
    List(List),
    /// The primary does not know the caller (any more).
    NotMember,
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
    Own(super::tell::Own),
    /// Which of the agents got theirs.
    Told(Vec<bool>),
    Met {
        /// The last change both have.
        common: Option<Head>,
        /// Things an administrator changed there after it.
        changes: usize,
        disks: Vec<Item>,
        list: List,
    },
    No {
        why: String,
    },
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

/// Answer the servers that call on `l`, for ever. `member`: is this the SHA-256 of a member's certificate. `answer` gets
/// the caller's.
pub fn serve<F: Future<Output = Answer> + Send + 'static>(
    l: TcpListener,
    me: &Identity,
    member: impl Fn([u8; 32]) -> bool + Send + Sync + 'static,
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
    // Any host of the LAN can connect: a few at a time each, before a certificate is even looked at.
    let caps = crate::conncap::Caps::new("cluster", 16, 256);
    Ok(async move {
        loop {
            let Ok((tcp, peer)) = l.accept().await else {
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            };
            let Some(held) = caps.admit(peer.ip()) else {
                continue;
            };
            let (tls, answer, member) = (tls.clone(), answer.clone(), member.clone());
            tokio::spawn(async move {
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
                    let a = answer(who, ask).await;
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
