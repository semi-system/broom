// cluster/join.rs — the one-time code that lets a server into the cluster. The two servers have never met, so neither
// can check the other's certificate; the code, carried by the administrator from one page to the other, is what both
// know. It is never sent: each side sends a MAC made with it over BOTH certificates of the connection. A machine in
// the middle holds two connections with a certificate of its own in each, so a proof it passes on does not fit; and 80
// random bits cannot be found from a proof by trying.
use sha2::Sha256;
use std::time::{Duration, Instant};

/// How long a code is good for.
pub const VALID_S: u64 = 600;
/// No I, L, O, U: read aloud or copied from a screen, nothing looks like something else.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const LEN: usize = 16;

/// "7K2M-9QXD-4T0B-HN5R"
pub fn new_code() -> String {
    let r = crate::auth::random32();
    let c: Vec<char> = r[..LEN]
        .iter()
        .map(|b| ALPHABET[usize::from(b & 31)] as char)
        .collect();
    c.chunks(4)
        .map(|g| g.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// The code as typed (any case, with or without '-' and spaces) → its 16 characters.
pub fn normal(typed: &str) -> Option<String> {
    let c: String = typed
        .chars()
        .filter(|c| !matches!(c, '-' | ' '))
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    (c.len() == LEN && c.bytes().all(|b| ALPHABET.contains(&b))).then_some(c)
}

/// Who made a proof: one sent back to its sender is not an answer.
#[derive(Clone, Copy)]
pub enum Side {
    Joiner,
    Primary,
}

fn mac(code: &str, who: Side, joiner: &[u8; 32], primary: &[u8; 32]) -> hmac::Hmac<Sha256> {
    use hmac::{KeyInit, Mac};
    let mut h = hmac::Hmac::<Sha256>::new_from_slice(code.as_bytes()).expect("any key length");
    h.update(match who {
        Side::Joiner => b"broom-join|joiner|".as_slice(),
        Side::Primary => b"broom-join|primary|".as_slice(),
    });
    h.update(joiner);
    h.update(primary);
    h
}

/// `joiner`, `primary`: the SHA-256 of their certificates.
pub fn proof(code: &str, who: Side, joiner: &[u8; 32], primary: &[u8; 32]) -> [u8; 32] {
    use hmac::Mac;
    mac(code, who, joiner, primary)
        .finalize()
        .into_bytes()
        .into()
}

/// Is `got` that proof (compared in constant time).
pub fn proves(
    code: &str,
    who: Side,
    got: &[u8],
    joiner: &[u8; 32],
    primary: &[u8; 32],
) -> bool {
    use hmac::Mac;
    mac(code, who, joiner, primary).verify_slice(got).is_ok()
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    Wrong,
    Expired,
}

/// The code the primary waits for. In memory only: a restart ends it.
pub struct Invite {
    code: String,
    made: Instant,
}

impl Invite {
    /// `code`: `normal`.
    pub fn new(code: String, now: Instant) -> Invite {
        Invite { code, made: now }
    }

    /// Seconds left.
    pub fn left(&self, now: Instant) -> u64 {
        Duration::from_secs(VALID_S)
            .saturating_sub(now.duration_since(self.made))
            .as_secs()
    }

    pub fn check(
        &self,
        now: Instant,
        got: &[u8],
        joiner: &[u8; 32],
        primary: &[u8; 32],
    ) -> Result<(), Refused> {
        if self.left(now) == 0 {
            return Err(Refused::Expired);
        }
        if !proves(&self.code, Side::Joiner, got, joiner, primary) {
            return Err(Refused::Wrong);
        }
        Ok(())
    }

    /// The primary's own proof, for the answer.
    pub fn answer(&self, joiner: &[u8; 32], primary: &[u8; 32]) -> [u8; 32] {
        proof(&self.code, Side::Primary, joiner, primary)
    }
}

#[cfg(test)]
#[path = "../../tests/unit/cluster/join.rs"]
mod tests;
