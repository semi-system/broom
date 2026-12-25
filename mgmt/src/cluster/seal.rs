// cluster/seal.rs — the list of servers, signed by the primary that made it. Each server keeps the last one it got.
// A server that was off, or cut off, while another one joined does not know that one; if the primary dies then, it would
// take the role with its old list and throw the new server out, or both would take it. With the primary's own word any
// server can show the other what it missed, and nobody has to be believed that is not known.
use serde::{Deserialize, Serialize};
use tokio_rustls::rustls::{self, SignatureScheme, pki_types::CertificateDer};

use super::link::Identity;
use super::state::List;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Seal {
    /// The List as JSON: what is signed.
    list: String,
    /// The primary's certificate (DER) and its signature, in hex.
    cert: String,
    sig: String,
}

/// No other thing this key signs begins like this.
const WHAT: &str = "broom: the list of servers 2026-12\n";

fn message(list: &str) -> Vec<u8> {
    [WHAT.as_bytes(), list.as_bytes()].concat()
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    let two = |i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok();
    (0..s.len()).step_by(2).map(two).collect()
}

/// `list` with the word of its primary, this server.
pub fn seal(me: &Identity, list: &List) -> Result<Seal, String> {
    let list = serde_json::to_string(list).map_err(|e| e.to_string())?;
    let (cert, key) = me.parts();
    let signer = key
        .choose_scheme(&[SignatureScheme::ECDSA_NISTP256_SHA256])
        .ok_or("the certificate's key cannot sign")?;
    let sig = signer.sign(&message(&list)).map_err(|e| e.to_string())?;
    Ok(Seal {
        cert: crate::pwproof::hex(cert),
        sig: crate::pwproof::hex(&sig),
        list,
    })
}

impl Seal {
    /// The list, when its primary has really signed it. `cert_of`: the SHA-256 (hex) of the certificate that server has
    /// in this server's own list.
    pub fn open(&self, cert_of: impl Fn(&str) -> Option<String>) -> Option<List> {
        use sha2::Digest;
        let list: List = serde_json::from_str(&self.list).ok()?;
        let cert = unhex(&self.cert)?;
        let sha: [u8; 32] = sha2::Sha256::digest(&cert).into();
        if cert_of(&list.primary)? != crate::pwproof::hex(&sha) {
            return None;
        }
        let der = CertificateDer::from(cert);
        let cert = webpki::EndEntityCert::try_from(&der).ok()?;
        let algs = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        let (_, algs) =
            (algs.mapping.iter()).find(|(s, _)| *s == SignatureScheme::ECDSA_NISTP256_SHA256)?;
        let (msg, sig) = (message(&self.list), unhex(&self.sig)?);
        let good = |a: &&dyn rustls::pki_types::SignatureVerificationAlgorithm| {
            cert.verify_signature(*a, &msg, &sig).is_ok()
        };
        algs.iter().any(good).then_some(list)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/seal.rs"]
mod tests;
