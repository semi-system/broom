// cluster/ask.rs — ask another server of the cluster something (link.rs), at whichever of its addresses answers.
use super::beat::Link;
use super::link::{self, Answer, Ask, Identity};
use super::{LIVE, PORT};
use crate::SharedState;

pub(super) async fn blocking<R: Send + 'static>(
    st: &SharedState,
    f: impl FnOnce(&SharedState) -> Result<R, String> + Send + 'static,
) -> Result<R, String> {
    let st = st.clone();
    tokio::task::spawn_blocking(move || f(&st))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
}

/// Ask the primary (`ask_member`).
pub(super) async fn ask(
    me: &Identity,
    what: impl FnOnce() -> Ask,
) -> Result<(Answer, bool), String> {
    let p = {
        let g = LIVE.lock();
        let c = &g.as_ref().ok_or(super::NOT_IN)?.cluster;
        if c.role() == super::Role::Primary {
            return Err("this server is the primary".into());
        }
        c.primary.clone()
    };
    ask_member(me, &p, what).await
}

/// Ask server `id`, at the first of its addresses that answers. → its answer, and whether it came over the direct
/// cable.
pub(super) async fn ask_member(
    me: &Identity,
    id: &str,
    what: impl FnOnce() -> Ask,
) -> Result<(Answer, bool), String> {
    let (pin, to, cable) = {
        let g = LIVE.lock();
        let l = g.as_ref().ok_or(super::NOT_IN)?;
        let (pin, to) = super::member_at(l, id).ok_or("that server is not in the list")?;
        (pin, to, l.cluster.member(id).and_then(|m| m.link))
    };
    let what = what();
    let mut wrong = String::new();
    for a in to {
        let ask = what.clone();
        match link::call(me, (a, PORT).into(), Some(pin), |_| ask).await {
            Ok((answer, _)) => return Ok((answer, Some(a) == cable)),
            Err(e) => wrong = e,
        }
    }
    Err(wrong)
}

/// The addresses of server `m` as seen from here, the best first: the direct cable while it is heard there, where its
/// packets say it is, where the list says it is, the direct cable all the same.
pub(super) fn addresses(l: &super::Live, m: &super::Member) -> Vec<std::net::Ipv4Addr> {
    let own_link = l.cluster.member(&l.cluster.me).and_then(|x| x.link);
    let direct = m.link.filter(|_| own_link.is_some());
    let mut to = Vec::new();
    for a in [
        direct.filter(|_| l.peers.over(&m.id, Link::Direct)),
        l.peers.last(&m.id).map(|b| b.addr),
        Some(m.addr),
        direct,
    ]
    .into_iter()
    .flatten()
    {
        if !to.contains(&a) {
            to.push(a);
        }
    }
    to
}
