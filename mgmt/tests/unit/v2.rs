use super::*;
use axum::{
    body::{Body, to_bytes},
    extract::ConnectInfo,
};
use serde_json::{Value, json};
use tower::ServiceExt;

pub(super) fn state() -> crate::SharedState {
    database(":memory:")
}
fn database(path: &str) -> crate::SharedState {
    std::sync::Arc::new(crate::AppState {
        db: crate::db::open(path).unwrap(),
        health: Default::default(),
        jobs: Default::default(),
        job_tx: tokio::sync::broadcast::channel(8).0,
        versions_lock: Default::default(),
        net: Default::default(),
        pxe_seen: Default::default(),
        pxe_ip: Default::default(),
        not_reset: Default::default(),
        ssd_low: Default::default(),
    })
}
fn app(st: SharedState) -> Router {
    let mut users = vec![];
    for (name, role) in [("owner", auth::Role::Owner), ("member", auth::Role::Staff)] {
        users.push(auth::new_user(
            name,
            role,
            crate::pwproof::Verifier {
                salt: String::new(),
                iter: 1,
                stored: String::new(),
                server: String::new(),
            },
        ));
        st.db
            .put_session(
                &blake3::hash(name.as_bytes()).to_hex(),
                name,
                "",
                i64::MAX,
                0,
            )
            .unwrap();
    }
    st.db
        .set_config("users", &serde_json::to_string(&users).unwrap())
        .unwrap();
    routes(st.clone()).with_state(st)
}
async fn send(
    app: &Router,
    method: &str,
    path: &str,
    identity: &str,
    body: Value,
    code: u16,
) -> Value {
    let mut builder = Request::builder()
        .uri(path)
        .method(method)
        .header("Content-Type", "application/json")
        .header("X-Forwarded-Proto", "https")
        .extension(ConnectInfo(
            "127.0.0.1:9999".parse::<std::net::SocketAddr>().unwrap(),
        ));
    if identity != "http" {
        builder = builder.extension(Https);
    }
    if !identity.is_empty() {
        builder = builder.header(
            "cookie",
            if identity == "member" {
                "broom_session=member"
            } else {
                "broom_session=owner"
            },
        );
        if !matches!(identity, "member" | "owner" | "http") {
            builder = builder.header("Authorization", format!("Bearer {identity}"));
        }
    }
    let response = app
        .clone()
        .oneshot(builder.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = to_bytes(response.into_body(), 1 << 20).await.unwrap();
    assert_eq!(status, code, "{method} {path}: {bytes:?}");
    if path == "/api/machines" && code == 400 {
        // The legacy endpoint describes conflicts in plain text.
        assert!(!bytes.is_empty());
        return Value::String(String::from_utf8(bytes.to_vec()).unwrap());
    }
    if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    }
}
const MACHINES: &str = "/api/v2/machines";
const KEYS: &str = "/api/v2/api-keys";
#[tokio::test]
async fn transport_and_identity() {
    let a = app(state());
    for path in [MACHINES, KEYS, "/api/v2/machines/1"] {
        assert_eq!(
            send(&a, "GET", path, "http", Value::Null, 403).await["code"],
            "https_required"
        );
        send(&a, "GET", path, "", Value::Null, 401).await;
        send(&a, "GET", path, "invalid", Value::Null, 401).await;
    }
    send(&a, "GET", MACHINES, "member", Value::Null, 200).await;
    send(&a, "POST", MACHINES, "member", Value::Null, 403).await;
    send(&a, "GET", KEYS, "member", Value::Null, 403).await;
    for path in ["/api/v2/health", "/api/v2/health/database"] {
        for method in ["GET", "HEAD"] {
            let response = a
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .method(method)
                        .header("authorization", "Bearer invalid")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert!(matches!(response.status().as_u16(), 200 | 503));
        }
    }
    send(
        &a,
        "GET",
        "/api/v2/health/unknown",
        "http",
        Value::Null,
        404,
    )
    .await;
    send(&a, "POST", "/api/v2/health", "http", Value::Null, 405).await;
}
fn key(grants: Value) -> Value {
    json!({"name":"test","grants":grants,"allowedCidrs":["127.0.0.1/32"],"expiresAt":"2099-01-01T00:00:00Z"})
}
#[tokio::test]
async fn delegated_grants_and_revocation() {
    let st = state();
    let a = app(st.clone());
    let rights = json!([
        "machines:read",
        "api-keys:read",
        "api-keys:create",
        "api-keys:update",
        "api-keys:revoke"
    ]);
    let root = send(&a, "POST", KEYS, "owner", key(rights.clone()), 201).await;
    let token = root["apiKey"].as_str().unwrap();
    assert!(!st.db.get_config("v2_api_keys", "").contains(token));
    let path = format!("{KEYS}/{}", root["key"]["id"].as_str().unwrap());
    send(&a, "GET", MACHINES, token, Value::Null, 200).await;
    send(&a, "POST", MACHINES, token, Value::Null, 403).await;
    send(
        &a,
        "PATCH",
        &path,
        token,
        json!({"grants":["machines:admin"]}),
        403,
    )
    .await;
    for (field, value) in [
        ("grants", json!(["machines:power"])),
        ("allowedCidrs", json!(["0.0.0.0/0"])),
        ("expiresAt", Value::Null),
    ] {
        let mut bad = key(json!([]));
        bad[field] = value;
        send(&a, "POST", KEYS, token, bad, 403).await;
    }
    let child = send(&a, "POST", KEYS, token, key(rights), 201).await;
    let second = child["apiKey"].as_str().unwrap();
    send(&a, "GET", &path, second, Value::Null, 404).await;
    let leaf = send(&a, "POST", KEYS, second, key(json!(["machines:read"])), 201).await;
    let third = leaf["apiKey"].as_str().unwrap();
    send(&a, "GET", MACHINES, third, Value::Null, 200).await;
    let list = send(&a, "GET", KEYS, second, Value::Null, 200).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 2);
    assert!(!list.to_string().contains("digest"));
    send(
        &a,
        "POST",
        &format!("{path}/revoke"),
        token,
        Value::Null,
        204,
    )
    .await;
    for id in [token, second, third] {
        send(&a, "GET", MACHINES, id, Value::Null, 401).await;
    }
}
#[tokio::test]
async fn scopes_and_machine_registration() {
    let a = app(state());
    let mut p = key(json!(["machines:admin", "api-keys:create"]));
    p["allowedCidrs"] = json!(["::1/128"]);
    let denied = send(&a, "POST", KEYS, "owner", p.clone(), 201).await;
    send(
        &a,
        "GET",
        MACHINES,
        denied["apiKey"].as_str().unwrap(),
        Value::Null,
        403,
    )
    .await;
    p["allowedCidrs"] = json!(["127.0.0.0/8"]);
    let root = send(&a, "POST", KEYS, "owner", p, 201).await;
    let token = root["apiKey"].as_str().unwrap();
    let leaf = send(
        &a,
        "POST",
        KEYS,
        token,
        key(json!(["machines:create"])),
        201,
    )
    .await;
    let child = leaf["apiKey"].as_str().unwrap();
    let body = json!({"mac":"02:00:00:00:00:42"});
    let m = send(&a, "POST", MACHINES, child, body.clone(), 201).await;
    send(&a, "POST", MACHINES, child, body, 409).await;
    send(
        &a,
        "GET",
        &format!("{MACHINES}/{}", m["id"]),
        token,
        Value::Null,
        200,
    )
    .await;
    send(
        &a,
        "PATCH",
        &format!("{KEYS}/{}", root["key"]["id"].as_str().unwrap()),
        "owner",
        json!({"grants":[]}),
        200,
    )
    .await;
    send(&a, "POST", MACHINES, child, Value::Null, 401).await;
}

#[tokio::test]
async fn v1_cookie_and_machine_compatibility() {
    let st = state();
    let v2 = app(st.clone());
    let both = auth::routes()
        .merge(crate::machines::routes())
        .layer(middleware::from_fn_with_state(st.clone(), auth::guard))
        .layer(middleware::from_fn_with_state(
            st.clone(),
            crate::tls::http_side,
        ))
        .with_state(st)
        .merge(v2);
    let status = send(&both, "GET", "/api/auth/status", "member", Value::Null, 200).await;
    assert_eq!(status["role"], "staff");
    assert_eq!(status["authed"], true);
    let machine = json!({"mac":"02:00:00:00:00:73"});
    let uri = "/api/machines";
    let v1 = send(&both, "POST", uri, "owner", machine.clone(), 200).await;
    assert_eq!(v1["ok"], true);
    send(&both, "POST", uri, "owner", machine, 400).await;
    let v2 = send(&both, "GET", MACHINES, "member", Value::Null, 200).await;
    assert_eq!(v2["items"][0]["id"], v1["id"]);
    let issued = send(
        &both,
        "POST",
        KEYS,
        "owner",
        key(json!(["machines:admin"])),
        201,
    )
    .await;
    let req = Request::post(uri)
        .header(
            "Authorization",
            format!("Bearer {}", issued["apiKey"].as_str().unwrap()),
        )
        .extension(Https)
        .body(Body::empty())
        .unwrap();
    assert_eq!(both.oneshot(req).await.unwrap().status(), 401);
}

#[tokio::test]
async fn persistent_key_and_expiry() {
    let path = std::env::temp_dir().join(format!("broom-{}.db", auth::random_token()));
    let open = || database(path.to_str().unwrap());
    let issued = send(
        &app(open()),
        "POST",
        KEYS,
        "owner",
        key(json!(["machines:read"])),
        201,
    )
    .await;
    let token = issued["apiKey"].as_str().unwrap();
    let id = issued["key"]["id"].as_str().unwrap();
    let st = open();
    let a = routes(st.clone()).with_state(st.clone());
    send(&a, "GET", MACHINES, token, Value::Null, 200).await;
    let info = send(
        &a,
        "GET",
        &format!("{KEYS}/{id}"),
        "owner",
        Value::Null,
        200,
    )
    .await;
    assert!(info["lastUsedAt"].is_string());
    let mut stored: Value = serde_json::from_str(&st.db.get_config("v2_api_keys", "")).unwrap();
    stored[id]["policy"]["expiresAt"] = json!("2000-01-01T00:00:00Z");
    st.db
        .set_config("v2_api_keys", &stored.to_string())
        .unwrap();
    send(&a, "GET", MACHINES, token, Value::Null, 401).await;
    drop(a);
    drop(st);
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn permissions_match_contract() {
    let doc: Value = serde_yaml_ng::from_str(include_str!("../../../api/v2/openapi.yaml")).unwrap();
    let a = app(state());
    let empty = send(&a, "POST", KEYS, "owner", key(json!([])), 201).await;
    for (path, methods) in doc["paths"].as_object().unwrap() {
        for (method, op) in methods.as_object().unwrap() {
            if method == "parameters" {
                continue;
            }
            let method = method.to_uppercase();
            if op["security"] == json!([]) {
                assert!(path.starts_with("/api/v2/health"));
                for verb in ["GET", "HEAD"] {
                    let response = a
                        .clone()
                        .oneshot(
                            Request::builder()
                                .method(verb)
                                .uri(path)
                                .body(Body::empty())
                                .unwrap(),
                        )
                        .await
                        .unwrap();
                    assert!(matches!(response.status().as_u16(), 200 | 503));
                }
                continue;
            }
            let permission = op["x-broom-permission"].as_str().unwrap();
            let issued = send(&a, "POST", KEYS, "owner", key(json!([permission])), 201).await;
            let id = issued["key"]["id"].as_str().unwrap();
            let uri = path.replace("{id}", "1").replace("{keyId}", id);
            send(
                &a,
                &method,
                &uri,
                empty["apiKey"].as_str().unwrap(),
                Value::Null,
                403,
            )
            .await;
            let expected = match (method.as_str(), path.as_str()) {
                ("GET", "/api/v2/machines/{id}") => 404,
                ("GET", _) => 200,
                ("POST", s) if s.ends_with("/revoke") => 204,
                _ => 400,
            };
            send(
                &a,
                &method,
                &uri,
                issued["apiKey"].as_str().unwrap(),
                Value::Null,
                expected,
            )
            .await;
        }
    }
}
