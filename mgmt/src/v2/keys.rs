//! Replicated credentials with server-local usage timestamps. Mutations check delegation inside the same DB update.
use super::{Caller, Error, Principal, SharedState, auth};
use auth::permissions::ApiKeyGrants;
use axum::{
    Extension, Json,
    extract::{ConnectInfo, Path, Request, State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, net::SocketAddr};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub(super) const COLLECTION: &str = "/api/v2/api-keys";
pub(super) const ITEM: &str = "/api/v2/api-keys/{keyId}";
pub(super) const REVOKE: &str = "/api/v2/api-keys/{keyId}/revoke";
const STORE: &str = "v2_api_keys";
type Keys = BTreeMap<String, Key>;
type Input = Result<Json<Value>, JsonRejection>;

#[derive(Clone, Serialize, Deserialize)]
struct Key {
    digest: String,
    created_by: String,
    parent: Option<String>,
    created_at: String,
    revoked_at: Option<String>,
    policy: Policy,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Policy {
    name: String,
    #[serde(default)]
    grants: ApiKeyGrants,
    allowed_cidrs: Vec<IpNet>,
    expires_at: Option<String>,
}

pub(super) fn now() -> String {
    OffsetDateTime::now_utc()
        .format(&Rfc3339)
        .expect("UTC timestamp")
}

fn expiry(policy: &Policy) -> Result<Option<OffsetDateTime>, Error> {
    policy
        .expires_at
        .as_ref()
        .map(|s| OffsetDateTime::parse(s, &Rfc3339).map_err(|_| Error::InvalidRequest))
        .transpose()
}

impl Policy {
    fn permits(&self, child: &Self) -> bool {
        child.grants.0.iter().all(|p| p.granted_by(&self.grants.0))
            && child
                .allowed_cidrs
                .iter()
                .all(|net| self.allowed_cidrs.iter().any(|p| p.contains(net)))
            && match (expiry(self), expiry(child)) {
                (Ok(None), Ok(_)) => true,
                (Ok(Some(a)), Ok(Some(b))) => b <= a,
                _ => false,
            }
    }
}

fn input_error(e: JsonRejection) -> Error {
    match e.status() {
        StatusCode::UNSUPPORTED_MEDIA_TYPE => Error::UnsupportedMediaType,
        StatusCode::PAYLOAD_TOO_LARGE => Error::TooLarge,
        _ => Error::InvalidRequest,
    }
}
fn policy(body: Input, previous: Option<&Policy>) -> Result<Policy, Error> {
    let Json(mut value) = body.map_err(input_error)?;
    let fields = value
        .as_object_mut()
        .filter(|v| !v.is_empty())
        .ok_or(Error::InvalidRequest)?;
    if let Some(prev) = previous {
        let mut merged = serde_json::to_value(prev).map_err(|_| Error::InternalError)?;
        merged.as_object_mut().unwrap().append(fields);
        value = merged;
    } else if !fields.contains_key("expiresAt") {
        return Err(Error::InvalidRequest);
    }
    let p: Policy = serde_json::from_value(value).map_err(|_| Error::InvalidRequest)?;
    if p.name.trim().is_empty()
        || p.allowed_cidrs.is_empty()
        || expiry(&p)?.is_some_and(|t| t <= OffsetDateTime::now_utc())
    {
        return Err(Error::InvalidRequest);
    }
    Ok(p)
}

// Fail closed for a broken chain. Each edge must still satisfy its issuer's policy.
fn status(keys: &Keys, id: &str) -> &'static str {
    let mut current = keys.get(id);
    let mut expired = false;
    for _ in 0..keys.len() {
        let Some(k) = current else { break };
        if k.revoked_at.is_some() {
            return "revoked";
        }
        match expiry(&k.policy) {
            Ok(Some(t)) if t <= OffsetDateTime::now_utc() => expired = true,
            Err(_) => return "revoked",
            _ => {}
        }
        let Some(parent) = &k.parent else {
            return if expired { "expired" } else { "active" };
        };
        current = keys.get(parent);
        if !current.is_some_and(|p| p.policy.permits(&k.policy)) {
            return "revoked";
        }
    }
    "revoked"
}

fn visible(keys: &Keys, id: &str, caller: &Caller) -> bool {
    let Some(root) = &caller.key else { return true };
    let mut cursor = id;
    for _ in 0..keys.len() {
        if cursor == root {
            return true;
        }
        let Some(parent) = keys.get(cursor).and_then(|k| k.parent.as_deref()) else {
            return false;
        };
        cursor = parent;
    }
    false
}

fn last_use(st: &SharedState, id: &str) -> Option<String> {
    st.db
        .get_config(&format!("v2_key_usage:{id}"), "")
        .parse::<i128>()
        .ok()
        .and_then(|t| OffsetDateTime::from_unix_timestamp_nanos(t).ok())
        .and_then(|t| t.format(&Rfc3339).ok())
}

fn metadata(keys: &Keys, id: &str, last_used: Option<String>) -> Value {
    let k = &keys[id];
    json!({
        "id": id,
        "name": k.policy.name,
        "grants": k.policy.grants,
        "allowedCidrs": k.policy.allowed_cidrs,
        "expiresAt": k.policy.expires_at,
        "createdBy": k.created_by,
        "parentKeyId": k.parent,
        "createdAt": k.created_at,
        "lastUsedAt": last_used,
        "revokedAt": k.revoked_at,
        "status": status(keys, id)
    })
}

fn load(st: &SharedState) -> Result<Keys, Error> {
    serde_json::from_str(&st.db.get_config(STORE, "{}")).map_err(|_| Error::InternalError)
}

pub(super) fn authenticate(
    st: &SharedState,
    req: &Request,
    token: &str,
    event: &mut Value,
) -> Result<Caller, Error> {
    let (id, secret) = token
        .strip_prefix("broom_v2_")
        .and_then(|s| s.split_once('.'))
        .ok_or(Error::Unauthorized)?;
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .ok_or(Error::Forbidden)?
        .0
        .ip()
        .to_canonical();
    let mut raw = [0u8; 32];
    if secret.len() != 43 || URL_SAFE_NO_PAD.decode_slice(secret, &mut raw) != Ok(32) {
        return Err(Error::Unauthorized);
    }
    let keys = load(st)?;
    let k = keys.get(id).ok_or(Error::Unauthorized)?;
    if !auth::same(&k.digest, blake3::hash(&raw).to_hex().as_str()) || status(&keys, id) != "active"
    {
        return Err(Error::Unauthorized);
    }
    event["apiKeyId"] = id.into();
    event["authResult"] = "success".into();
    event["authorizationResult"] = "cidrDenied".into();
    if !k.policy.allowed_cidrs.iter().any(|n| n.contains(&peer)) {
        return Err(Error::Forbidden);
    }
    Ok(Caller {
        audit: Default::default(),
        name: format!("api-key:{id}"),
        key: Some(id.into()),
        principal: Principal::ApiKey(k.policy.grants.clone()),
    })
}

pub(super) fn record_use(st: &SharedState, id: &str) -> Result<(), Error> {
    let t = OffsetDateTime::now_utc().unix_timestamp_nanos();
    st.db
        .update_config_auto(&format!("v2_key_usage:{id}"), "0", &mut |old| {
            Ok((old.parse::<i128>().unwrap_or(0) < t).then(|| t.to_string()))
        })
        .map_err(|_| Error::InternalError)
}

fn authorize_grants(keys: &Keys, c: &Caller, p: &Policy) -> Result<(), Error> {
    if !p.grants.0.iter().all(|g| c.principal.can(*g))
        || c.key.as_ref().is_some_and(|id| !keys[id].policy.permits(p))
    {
        return Err(Error::Forbidden);
    }
    Ok(())
}

fn edit<T>(
    st: &SharedState,
    c: &Caller,
    f: impl FnOnce(&mut Keys) -> Result<T, Error>,
) -> Result<T, Error> {
    let mut result = None;
    let mut events = Vec::new();
    let mut operation = Some(f);
    st.db
        .edit_keys(&mut |raw| {
            let mut keys: Keys = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            let before: Keys = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            let changed = (|| {
                if let Some(id) = &c.key {
                    if status(&keys, id) != "active" {
                        return Err(Error::Unauthorized);
                    }
                    if let Principal::ApiKey(old) = &c.principal
                        && old.0 != keys[id].policy.grants.0
                    {
                        return Err(Error::Forbidden);
                    }
                }
                operation.take().unwrap()(&mut keys)
            })();
            let ok = changed.is_ok();
            result = Some(changed);
            if !ok {
                return Ok(None);
            }
            for (id, key) in &keys {
                let old = before.get(id);
                let mut changes = json!({});
                let action = if let Some(prev) = old {
                    if prev.revoked_at != key.revoked_at {
                        "revoke"
                    } else {
                        let a = json!(prev.policy);
                        let b = json!(key.policy);
                        for (field, value) in b.as_object().unwrap() {
                            if a[field] != *value {
                                changes[field] = json!({"from":a[field],"to":value});
                            }
                        }
                        if changes == json!({}) {
                            continue;
                        }
                        "update"
                    }
                } else {
                    "issue"
                };
                let mut event = c.audit.clone();
                event["action"] = action.into();
                event["targetKeyId"] = id.clone().into();
                event["changes"] = changes;
                event["result"] = "success".into();
                events.push(event);
            }
            if events.is_empty() {
                return Ok(None);
            }
            Ok(Some((
                serde_json::to_string(&keys).map_err(|e| e.to_string())?,
                events.clone(),
            )))
        })
        .map_err(|error| {
            tracing::error!(%error,"API key transaction failed");
            Error::InternalError
        })?;
    for event in events {
        tracing::info!(actor=%c.name,peer=%event["sourceIp"],key_id=%event["targetKeyId"],action=%event["action"],request_id=%event["requestId"],"API key change");
    }
    result.unwrap()
}

fn lookup<'a>(keys: &'a Keys, id: &str, c: &Caller) -> Result<&'a Key, Error> {
    if id.len() != 32
        || !id
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
    {
        return Err(Error::InvalidRequest);
    }
    keys.get(id)
        .filter(|_| visible(keys, id, c))
        .ok_or(Error::NotFound)
}

pub(super) async fn list(
    State(st): State<SharedState>,
    Extension(c): Extension<Caller>,
) -> Result<Json<Value>, Error> {
    let keys = load(&st)?;
    let items: Vec<_> = keys
        .keys()
        .filter(|id| visible(&keys, id, &c))
        .map(|id| metadata(&keys, id, last_use(&st, id)))
        .collect();
    Ok(Json(json!({"items":items})))
}

pub(super) async fn read(
    State(st): State<SharedState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Error> {
    let keys = load(&st)?;
    lookup(&keys, &id, &c)?;
    Ok(Json(metadata(&keys, &id, last_use(&st, &id))))
}

pub(super) async fn issue(
    State(st): State<SharedState>,
    Extension(c): Extension<Caller>,
    body: Input,
) -> Result<Response, Error> {
    mint(&st, &c, Ok(policy(body, None)?))
}
pub(super) async fn rotate(
    State(st): State<SharedState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<Response, Error> {
    mint(&st, &c, Err(id))
}
fn mint(st: &SharedState, c: &Caller, source: Result<Policy, String>) -> Result<Response, Error> {
    let id = auth::random_token();
    let secret = auth::random32();
    let token = format!("broom_v2_{id}.{}", URL_SAFE_NO_PAD.encode(secret));
    let key = edit(st, c, |keys| {
        let (policy, parent) = match source {
            Ok(policy) => (policy, c.key.clone()),
            Err(old) => {
                let prev = lookup(keys, &old, c)?;
                if status(keys, &old) != "active" {
                    return Err(Error::Conflict);
                }
                let copy = (prev.policy.clone(), prev.parent.clone());
                keys.get_mut(&old).unwrap().revoked_at = Some(now());
                copy
            }
        };
        authorize_grants(keys, c, &policy)?;
        if keys.contains_key(&id) {
            return Err(Error::Conflict);
        }
        keys.insert(
            id.clone(),
            Key {
                digest: blake3::hash(&secret).to_hex().to_string(),
                created_by: c.name.clone(),
                parent,
                created_at: now(),
                revoked_at: None,
                policy,
            },
        );
        Ok(metadata(keys, &id, None))
    })?;

    Ok((
        StatusCode::CREATED,
        [
            (header::LOCATION, format!("{COLLECTION}/{id}")),
            (header::CACHE_CONTROL, "no-store".into()),
        ],
        Json(json!({"key":key,"apiKey":token})),
    )
        .into_response())
}

pub(super) async fn update(
    State(st): State<SharedState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
    body: Input,
) -> Result<Json<Value>, Error> {
    let used = last_use(&st, &id);
    edit(&st, &c, |keys| {
        let k = lookup(keys, &id, &c)?;
        if status(keys, &id) != "active" {
            return Err(Error::Conflict);
        }
        let p = policy(body, Some(&k.policy))?;
        authorize_grants(keys, &c, &p)?;
        if let Some(parent) = &k.parent
            && !keys[parent].policy.permits(&p)
        {
            return Err(Error::Forbidden);
        }
        keys.get_mut(&id).unwrap().policy = p;
        // Permanently invalidate branches that no longer fit the new policy.
        let invalid: Vec<_> = keys
            .iter()
            .filter(|(_, v)| {
                v.parent.as_deref() == Some(&id) && !keys[&id].policy.permits(&v.policy)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for child in invalid {
            keys.get_mut(&child)
                .unwrap()
                .revoked_at
                .get_or_insert_with(now);
        }
        Ok(Json(metadata(keys, &id, used)))
    })
}

pub(super) async fn revoke(
    State(st): State<SharedState>,
    Extension(c): Extension<Caller>,
    Path(id): Path<String>,
) -> Result<StatusCode, Error> {
    edit(&st, &c, |keys| {
        lookup(keys, &id, &c)?;
        keys.get_mut(&id)
            .unwrap()
            .revoked_at
            .get_or_insert_with(now);
        Ok(StatusCode::NO_CONTENT)
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Filter {
    key_id: Option<String>,
    actor: Option<String>,
    action: Option<String>,
    result: Option<String>,
    status_code: Option<u16>,
    from: Option<String>,
    to: Option<String>,
    limit: Option<usize>,
    cursor: Option<i64>,
}
pub(super) async fn audit(
    State(st): State<SharedState>,
    Extension(c): Extension<Caller>,
    query: Result<axum::extract::Query<Filter>, axum::extract::rejection::QueryRejection>,
) -> Result<Json<Value>, Error> {
    let axum::extract::Query(q) = query.map_err(|_| Error::InvalidRequest)?;
    let parse = |s: &str| OffsetDateTime::parse(s, &Rfc3339).map_err(|_| Error::InvalidRequest);
    let from = q.from.as_deref().map(parse).transpose()?;
    let to = q.to.as_deref().map(parse).transpose()?;
    let mut cursor = q.cursor.unwrap_or(i64::MAX);
    let limit = q.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) || cursor <= 0 || matches!((from,to),(Some(a),Some(b)) if a>b) {
        return Err(Error::InvalidRequest);
    }
    let keys = load(&st)?;
    let mut items = Vec::new();
    loop {
        let rows = st.db.audit_page(cursor).map_err(|_| Error::InternalError)?;
        let done = rows.len() < 256;
        for (id, mut row) in rows {
            cursor = id;
            let ids = [row["apiKeyId"].as_str(), row["targetKeyId"].as_str()];
            if c.key.is_some()
                && (ids == [None, None] || ids.iter().flatten().any(|i| !visible(&keys, i, &c)))
            {
                continue;
            }
            if q.key_id
                .as_ref()
                .is_some_and(|k| !ids.contains(&Some(k.as_str())))
                || q.actor.as_ref().is_some_and(|v| row["actor"] != *v)
                || q.action.as_ref().is_some_and(|v| row["action"] != *v)
                || q.result.as_ref().is_some_and(|v| row["result"] != *v)
                || q.status_code.is_some_and(|v| row["statusCode"] != v)
            {
                continue;
            }
            let at = parse(row["timestamp"].as_str().unwrap_or_default())
                .map_err(|_| Error::InternalError)?;
            if from.is_some_and(|v| at < v) || to.is_some_and(|v| at > v) {
                continue;
            }
            row["id"] = id.into();
            items.push(row);
            if items.len() == limit {
                return Ok(Json(json!({"items":items,"nextCursor":cursor})));
            }
        }
        if done {
            break;
        }
        tokio::task::yield_now().await;
    }
    Ok(Json(json!({"items":items,"nextCursor":null})))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Batch {
    key_ids: Vec<String>,
}
pub(super) async fn batch(
    State(st): State<SharedState>,
    Extension(c): Extension<Caller>,
    body: Result<Json<Batch>, JsonRejection>,
) -> Result<Json<Value>, Error> {
    let Json(Batch { key_ids }) = body.map_err(input_error)?;
    if !(1..=100).contains(&key_ids.len())
        || key_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len()
            != key_ids.len()
    {
        return Err(Error::InvalidRequest);
    }
    edit(&st, &c, |keys| {
        for id in &key_ids {
            lookup(keys, id, &c)?;
        }
        let mut revoked = 0;
        for id in &key_ids {
            let key = keys.get_mut(id).unwrap();
            if key.revoked_at.is_none() {
                key.revoked_at = Some(now());
                revoked += 1;
            }
        }
        Ok(Json(
            json!({"revoked":revoked,"alreadyRevoked":key_ids.len()-revoked}),
        ))
    })
}
