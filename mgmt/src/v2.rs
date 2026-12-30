//! Access policies for v2 management routes.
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
    routing::{MethodFilter, MethodRouter, on},
};
use broom_api_v2::{CreateMachine, Error, Machine, Machines};

#[derive(Clone, Copy)]
enum Access {
    Public,
    #[allow(dead_code)] // Reserved for operations available to every signed-in caller.
    Authenticated,
    Require(Permission),
}

#[derive(Clone)]
struct Caller {
    audit: serde_json::Value,
    name: String,
    key: Option<String>,
    principal: Principal,
}

fn authenticate(
    st: &SharedState,
    req: &Request,
    event: &mut serde_json::Value,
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
        keys::authenticate(st, req, token, event)?
    } else {
        let who = auth::session_token(req.headers())
            .and_then(|token| auth::who(st, &token))
            .ok_or(Error::Unauthorized)?;
        Caller {
            audit: Default::default(),
            name: who.name.clone(),
            key: None,
            principal: Principal::from(&who),
        }
    };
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
    if crate::tls::requires_upgrade(&st, &req) {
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
    let started = std::time::Instant::now();
    let tracked = req.headers().contains_key(header::AUTHORIZATION)
        || req.uri().path().starts_with(keys::COLLECTION);
    let mut event = serde_json::json!({"requestId":auth::random_token(),"timestamp":keys::now(),"sourceIp":peer,"route":route,"method":method.as_str(),"permission":permission,"action":"request","authResult":"failed","authorizationResult":"skipped"});
    if let Some(id) = req
        .uri()
        .path()
        .strip_prefix("/api/v2/api-keys/")
        .and_then(|p| p.split('/').next())
        .filter(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        event["targetKeyId"] = id.into();
    }
    let outcome = async {
        let mut caller = authenticate(&st, &req, &mut event)?;
        event["actor"] = caller.name.clone().into();
        event["apiKeyId"] = caller.key.clone().into();
        event["authResult"] = "success".into();
        if permission.is_some_and(|p| !caller.principal.can(p)) {
            event["authorizationResult"] = "denied".into();
            return Err(Error::Forbidden);
        }
        event["authorizationResult"] = "allowed".into();
        if let Some(id) = &caller.key {
            keys::record_use(&st, id)?;
        }
        caller.audit = event.clone();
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
    .await;
    let response = outcome.unwrap_or_else(|err| {
        tracing::warn!(?peer,?route,%method,?err,"v2 access denied");
        err.into_response()
    });
    if tracked {
        if !response.status().is_success() {
            event["reason"] = response.status().canonical_reason().into();
        }
        event["statusCode"] = response.status().as_u16().into();
        event["durationMs"] = (started.elapsed().as_millis() as u64).into();
        event["result"] = if response.status().is_success() {
            "success"
        } else {
            "failure"
        }
        .into();
        if let Err(error) = st.db.audit(&event) {
            tracing::warn!(%error,"API key request audit failed");
        }
    }
    Ok(response)
}

pub(crate) fn start_cleanup(st: SharedState) {
    let days = std::env::var("BROOM_API_AUDIT_RETENTION_DAYS").map_or(90, |s| retention(&s));
    tokio::spawn(async move {
        loop {
            let cutoff = time::OffsetDateTime::now_utc().unix_timestamp() - days * 86400;
            loop {
                match st.db.prune_audit(cutoff) {
                    Ok(500) => tokio::task::yield_now().await,
                    Ok(_) => break,
                    Err(error) => {
                        tracing::warn!(%error,"API key audit cleanup failed");
                        break;
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
        }
    });
}
fn retention(value: &str) -> i64 {
    value
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .map(i64::from)
        .unwrap_or_else(|| {
            tracing::warn!("Invalid BROOM_API_AUDIT_RETENTION_DAYS, using 90");
            90
        })
}
pub(crate) fn routes(st: SharedState) -> Router<SharedState> {
    register_routes(st, |_, _, _| {})
}

fn register_routes(
    st: SharedState,
    mut describe: impl FnMut(&str, &Method, Access),
) -> Router<SharedState> {
    let permission = |id| {
        Access::Require(
            auth::permissions::CATALOG
                .iter()
                .find(|e| e.id == id)
                .expect("registered v2 permission")
                .permission,
        )
    };
    let mut protect = |path: &str, method: &Method, id, route: MethodRouter| {
        let access = permission(id);
        describe(path, method, access);
        route.layer(middleware::from_fn_with_state((st.clone(), access), guard))
    };
    let machines = broom_api_v2::routes(Inventory(st.clone()), &mut protect);
    let mut keys = Router::new();
    macro_rules! register_key {
        ($method:ident, $path:expr, $permission:literal, $handler:ident) => {{
            let method = Method::$method;
            let filter = MethodFilter::try_from(method.clone()).expect("supported HTTP method");
            let route = on(filter, keys::$handler).with_state(st.clone());
            keys = keys.route($path, protect($path, &method, $permission, route));
        }};
    }
    register_key!(GET, "/api/v2/api-keys/audit", "api-keys:audit", audit);
    register_key!(
        POST,
        "/api/v2/api-keys/batch-revoke",
        "api-keys:revoke",
        batch
    );
    register_key!(
        POST,
        "/api/v2/api-keys/{keyId}/rotate",
        "api-keys:rotate",
        rotate
    );
    register_key!(GET, keys::COLLECTION, "api-keys:read", list);
    register_key!(POST, keys::COLLECTION, "api-keys:create", issue);
    register_key!(GET, keys::ITEM, "api-keys:read", read);
    register_key!(PATCH, keys::ITEM, "api-keys:update", update);
    register_key!(POST, keys::REVOKE, "api-keys:revoke", revoke);

    crate::health::routes(|path, route| {
        describe(path, &Method::GET, Access::Public);
        route.layer(middleware::from_fn_with_state(
            (st.clone(), Access::Public),
            guard,
        ))
    })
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

#[cfg(test)]
#[path = "../tests/unit/v2_docs.rs"]
mod docs;
