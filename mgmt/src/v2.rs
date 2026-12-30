//! Management v2 has its own access policies. Only the TLS listener inserts Https.
mod keys;
use crate::{
    SharedState,
    auth::{
        self,
        permissions::{Permission, Principal},
    },
    cluster,
};
use axum::{
    Router,
    extract::{Request, State},
    http::{Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, patch, post},
};
use broom_api_v2::{CreateMachine, Error, Machine, Machines};

#[derive(Clone, Copy)]
pub(crate) struct Https;

#[derive(Clone, Copy)]
enum Access {
    Public,
    #[allow(dead_code)] // Reserved for operations available to every signed-in caller.
    Authenticated,
    Require(Permission),
}

#[derive(Clone)]
struct Caller {
    name: String,
    key: Option<String>,
    principal: Principal,
}

fn authenticate(
    st: &SharedState,
    req: &Request,
    permission: Option<Permission>,
) -> Result<Caller, Error> {
    let mut headers = req.headers().get_all(header::AUTHORIZATION).iter();
    let caller = if let Some(value) = headers.next() {
        if headers.next().is_some() {
            return Err(Error::Unauthorized);
        }
        let (scheme, token) = value
            .to_str()
            .ok()
            .and_then(|s| s.split_once(' '))
            .ok_or(Error::Unauthorized)?;
        if !scheme.eq_ignore_ascii_case("Bearer") {
            return Err(Error::Unauthorized);
        }
        keys::authenticate(st, req, token)?
    } else {
        let who = auth::session_token(req.headers())
            .and_then(|token| auth::who(st, &token))
            .ok_or(Error::Unauthorized)?;
        Caller {
            name: who.name.clone(),
            key: None,
            principal: Principal::from(&who),
        }
    };
    if permission.is_some_and(|p| !caller.principal.can(p)) {
        return Err(Error::Forbidden);
    }
    if let Some(id) = &caller.key {
        keys::record_use(st, id)?;
    }
    Ok(caller)
}

async fn guard(
    State((st, access)): State<(SharedState, Access)>,
    mut req: Request,
    next: Next,
) -> Result<Response, Error> {
    if !auth::host_ok(&req) {
        return Ok((StatusCode::MISDIRECTED_REQUEST, "bad Host").into_response());
    }
    let permission = match access {
        Access::Public => return Ok(next.run(req).await),
        Access::Authenticated => None,
        Access::Require(p) => Some(p),
    };
    if req.extensions().get::<Https>().is_none() {
        return Err(Error::HttpsRequired);
    }
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        .map(|v| v.0.ip());
    let method = req.method().clone();
    let route = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map(|p| p.as_str().to_owned());
    let caller = authenticate(&st, &req, permission)
        .inspect_err(|err| tracing::warn!(?peer,?route,%method,?err,"v2 access denied"))?;
    let actor = caller.name.clone();
    req.extensions_mut().insert(caller);
    let response = if matches!(method, Method::GET | Method::HEAD) {
        next.run(req).await
    } else if cluster::refuses(req.uri().path()).is_some() {
        Error::Conflict.into_response()
    } else {
        let before = cluster::before_change(&st);
        let response = next.run(req).await;
        cluster::settle(&st, before, &actor).await;
        response
    };
    tracing::info!(?peer,?route,%actor,%method,status=response.status().as_u16(),"v2 request");
    Ok(response)
}

pub(crate) fn routes(st: SharedState) -> Router<SharedState> {
    let protect = |id: &'static str, route: MethodRouter| {
        let p = auth::permissions::CATALOG
            .iter()
            .find(|e| e.id == id)
            .expect("registered v2 permission")
            .permission;
        route.layer(middleware::from_fn_with_state(
            (st.clone(), Access::Require(p)),
            guard,
        ))
    };
    let machines = broom_api_v2::routes(Inventory(st.clone()), protect);
    let keys = Router::new()
        .route(
            keys::COLLECTION,
            protect("api-keys:read", get(keys::list).with_state(st.clone())).merge(protect(
                "api-keys:create",
                post(keys::issue).with_state(st.clone()),
            )),
        )
        .route(
            keys::ITEM,
            protect("api-keys:read", get(keys::read).with_state(st.clone())).merge(protect(
                "api-keys:update",
                patch(keys::update).with_state(st.clone()),
            )),
        )
        .route(
            keys::REVOKE,
            protect("api-keys:revoke", post(keys::revoke).with_state(st.clone())),
        );
    crate::health::routes()
        .route_layer(middleware::from_fn_with_state((st, Access::Public), guard))
        .merge(machines.merge(keys).with_state(()))
}

#[derive(Clone)]
struct Inventory(SharedState);
fn registration(m: crate::db::Machine) -> Result<Machine, Error> {
    Ok(Machine {
        id: m.id,
        mac: m.mac,
        hostname: m.hostname,
        ip: m
            .ip
            .map(|ip| ip.parse())
            .transpose()
            .map_err(|_| Error::InternalError)?,
    })
}
impl Machines for Inventory {
    async fn list(&self, after: i64, count: usize) -> Result<Vec<Machine>, Error> {
        let mut all = self.0.db.machines().map_err(|_| Error::InternalError)?;
        all.sort_unstable_by_key(|m| m.id);
        all.into_iter()
            .filter(|m| m.id > after)
            .take(count)
            .map(registration)
            .collect()
    }
    async fn find(&self, id: i64) -> Result<Option<Machine>, Error> {
        self.0
            .db
            .machines()
            .map_err(|_| Error::InternalError)?
            .into_iter()
            .find(|m| m.id == id)
            .map(registration)
            .transpose()
    }
    async fn create(&self, input: CreateMachine) -> Result<Machine, Error> {
        let id = crate::machines::register(
            &self.0,
            input.mac,
            input.ip.map(|ip| ip.to_string()),
            input.hostname,
        )
        .map_err(|(code, _)| {
            if code.is_server_error() {
                Error::InternalError
            } else {
                Error::Conflict
            }
        })?;
        self.find(id).await?.ok_or(Error::InternalError)
    }
}

#[cfg(test)]
#[path = "../tests/unit/v2.rs"]
mod tests;
