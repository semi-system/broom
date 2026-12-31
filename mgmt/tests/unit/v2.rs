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
        builder = builder.extension(crate::tls::Https);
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
    let (parts, body) = response.into_parts();
    let bytes = to_bytes(body, 1 << 20).await.unwrap();
    assert_eq!(status, code, "{method} {path}: {bytes:?}");
    if path == "/api/machines" && code == 400 {
        // The legacy endpoint describes conflicts in plain text.
        assert!(!bytes.is_empty());
        return Value::String(String::from_utf8(bytes.to_vec()).unwrap());
    }
    if status == 204 {
        assert!(bytes.is_empty());
    }
    if bytes.is_empty() {
        return Value::Null;
    }
    let result: Value = serde_json::from_slice(&bytes).unwrap();
    if path == KEYS && status == 201 {
        let id = result["key"]["id"].as_str().unwrap();
        assert_eq!(parts.headers["cache-control"], "no-store");
        assert_eq!(parts.headers["location"], format!("{KEYS}/{id}"));
    }
    result
}
const MACHINES: &str = "/api/v2/machines";
const KEYS: &str = "/api/v2/api-keys";
#[tokio::test]
async fn transport_and_identity() {
    let a = app(state());
    for path in [MACHINES, KEYS, "/api/v2/machines/1"] {
        send(&a, "GET", path, "", Value::Null, 401).await;
        send(&a, "GET", path, "invalid", Value::Null, 401).await;
    }
    send(&a, "GET", MACHINES, "http", Value::Null, 200).await;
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
        .extension(crate::tls::Https)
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
    let path_key = format!("{KEYS}/{id}");
    let expired = send(&a, "GET", &path_key, "owner", Value::Null, 200).await;
    assert_eq!(expired["status"], "expired");
    send(
        &a,
        "PATCH",
        &path_key,
        "owner",
        json!({"expiresAt":null}),
        409,
    )
    .await;
    drop(a);
    drop(st);
    std::fs::remove_file(path).unwrap();
}

#[tokio::test]
async fn permissions_match_contract() {
    let doc: Value = super::docs::contract();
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
                ("POST", s) if s.ends_with("/rotate") => 201,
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

#[tokio::test]
async fn key_defaults_and_metadata_after_revocation() {
    let a = app(state());
    let body = json!({"name":"sync","allowedCidrs":["127.0.0.1/32"],"expiresAt":null});
    let issued = send(&a, "POST", KEYS, "owner", body, 201).await;
    let meta = &issued["key"];
    let path = format!("{KEYS}/{}", meta["id"].as_str().unwrap());
    assert_eq!(meta["grants"], json!([]));
    assert_eq!(meta["status"], "active");
    assert_eq!(meta["createdBy"], "owner");
    assert_eq!(meta["parentKeyId"], Value::Null);
    assert!(meta.get("apiKey").is_none() && meta.get("digest").is_none());
    send(
        &a,
        "GET",
        MACHINES,
        issued["apiKey"].as_str().unwrap(),
        Value::Null,
        403,
    )
    .await;
    assert_eq!(
        send(&a, "GET", &path, "owner", Value::Null, 200).await,
        *meta
    );
    let revoke = format!("{path}/revoke");
    send(&a, "POST", &revoke, "owner", Value::Null, 204).await;
    let revoked = send(&a, "GET", &path, "owner", Value::Null, 200).await;
    assert_eq!(revoked["status"], "revoked");
    assert!(revoked["revokedAt"].is_string());
    send(&a, "POST", &revoke, "owner", Value::Null, 204).await;
    send(&a, "PATCH", &path, "owner", json!({"name":"changed"}), 409).await;
    assert_eq!(
        send(&a, "GET", KEYS, "owner", Value::Null, 200).await,
        json!({"items":[revoked]})
    );
}

#[tokio::test]
async fn key_validation_and_atomic_patch() {
    let a = app(state());
    let valid = key(json!(["machines:read"]));
    for field in ["name", "allowedCidrs", "expiresAt"] {
        let mut missing = valid.clone();
        missing.as_object_mut().unwrap().remove(field);
        send(&a, "POST", KEYS, "owner", missing, 400).await;
    }
    let issued = send(&a, "POST", KEYS, "owner", valid.clone(), 201).await;
    let path = format!("{KEYS}/{}", issued["key"]["id"].as_str().unwrap());
    for invalid in [
        json!({"name":"  "}),
        json!({"allowedCidrs":[]}),
        json!({"allowedCidrs":["127.0.0.1/33"]}),
        json!({"grants":["machines:read","machines:read"]}),
        json!({"grants":["unknown"]}),
        json!({"expiresAt":"2000-01-01T00:00:00Z"}),
        json!({"expiresAt":"2099-01-01T00:00:00"}),
        json!({"status":"active"}),
    ] {
        let mut body = valid.clone();
        body.as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        send(&a, "POST", KEYS, "owner", body, 400).await;
        send(&a, "PATCH", &path, "owner", invalid, 400).await;
    }
    for patch in [json!({}), json!({"name":"changed","grants":null})] {
        send(&a, "PATCH", &path, "owner", patch, 400).await;
    }
    assert_eq!(
        send(&a, "GET", KEYS, "owner", Value::Null, 200).await,
        json!({"items":[issued["key"]]})
    );
    let patch = json!({"expiresAt":null,"allowedCidrs":["::1/128"]});
    let updated = send(&a, "PATCH", &path, "owner", patch.clone(), 200).await;
    let mut expected = issued["key"].clone();
    expected["expiresAt"] = Value::Null;
    expected["allowedCidrs"] = patch["allowedCidrs"].clone();
    assert_eq!(updated, expected);
    send(
        &a,
        "GET",
        MACHINES,
        issued["apiKey"].as_str().unwrap(),
        Value::Null,
        403,
    )
    .await;
}

#[tokio::test]
async fn key_item_errors_and_delegation_boundaries() {
    let a = app(state());
    let rights = json!([
        "api-keys:create",
        "api-keys:update",
        "api-keys:revoke",
        "api-keys:read"
    ]);
    let root = send(&a, "POST", KEYS, "owner", key(rights.clone()), 201).await;
    let token = root["apiKey"].as_str().unwrap();
    let child = send(&a, "POST", KEYS, token, key(rights), 201).await;
    let child_token = child["apiKey"].as_str().unwrap();
    let parent_id = root["key"]["id"].as_str().unwrap();
    assert_eq!(child["key"]["parentKeyId"], parent_id);
    for (id, code) in [
        ("bad", 400),
        ("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA", 400),
        ("00000000000000000000000000000000", 404),
        (parent_id, 404),
    ] {
        let path = format!("{KEYS}/{id}");
        send(&a, "GET", &path, child_token, Value::Null, code).await;
        send(
            &a,
            "PATCH",
            &path,
            child_token,
            json!({"name":"changed"}),
            code,
        )
        .await;
        send(
            &a,
            "POST",
            &format!("{path}/revoke"),
            child_token,
            Value::Null,
            code,
        )
        .await;
    }
    let path = format!("{KEYS}/{}", child["key"]["id"].as_str().unwrap());
    for patch in [
        json!({"expiresAt":null}),
        json!({"allowedCidrs":["127.0.0.0/8"]}),
        json!({"grants":["machines:read"]}),
    ] {
        send(&a, "PATCH", &path, "owner", patch, 403).await;
    }
    let parent = format!("{KEYS}/{parent_id}");
    send(&a, "PATCH", &parent, "owner", json!({"grants":[]}), 200).await;
    send(
        &a,
        "PATCH",
        &parent,
        "owner",
        json!({"grants":root["key"]["grants"]}),
        200,
    )
    .await;
    send(&a, "GET", KEYS, child_token, Value::Null, 401).await;
    assert_eq!(
        send(&a, "GET", &path, "owner", Value::Null, 200).await["status"],
        "revoked"
    );
}

#[tokio::test]
async fn key_request_body_errors() {
    let a = app(state());
    let issued = send(&a, "POST", KEYS, "owner", key(json!([])), 201).await;
    let path = format!("{KEYS}/{}", issued["key"]["id"].as_str().unwrap());
    let oversized = " ".repeat((2 << 20) + 1);
    for (method, uri) in [("POST", KEYS), ("PATCH", path.as_str())] {
        for (content_type, body, status) in [
            ("text/plain", "{}", 415),
            ("application/json", "{", 400),
            ("application/json", oversized.as_str(), 413),
        ] {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header("cookie", "broom_session=owner")
                .header("content-type", content_type)
                .extension(crate::tls::Https)
                .body(Body::from(body.to_owned()))
                .unwrap();
            assert_eq!(a.clone().oneshot(request).await.unwrap().status(), status);
        }
    }
}

#[tokio::test]
async fn key_bearer_and_direct_ipv6_peer() {
    let a = app(state());
    let mut policy = key(json!(["machines:read"]));
    policy["allowedCidrs"] = json!(["2001:db8::/64"]);
    let issued = send(&a, "POST", KEYS, "owner", policy, 201).await;
    let token = issued["apiKey"].as_str().unwrap();
    let (prefix, secret) = token.split_once('.').unwrap();
    assert_eq!(secret.len(), 43);
    let replacement = if secret.starts_with('A') { "B" } else { "A" };
    let wrong = format!("{prefix}.{replacement}{}", &secret[1..]);
    let allowed = "[2001:db8::7]:1234";
    for (peer, credential, duplicate, status) in [
        (allowed, token, false, 200),
        ("[2001:db8:0:1::7]:1234", token, false, 403),
        (allowed, wrong.as_str(), false, 401),
        (allowed, token, true, 401),
    ] {
        let mut request = Request::get(MACHINES)
            .extension(crate::tls::Https)
            .extension(ConnectInfo(peer.parse::<std::net::SocketAddr>().unwrap()))
            .header("cookie", "broom_session=owner")
            .header("x-forwarded-for", "2001:db8::7")
            .header("authorization", format!("Bearer {credential}"));
        if duplicate {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let response = a
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), status);
    }
}

#[tokio::test]
async fn swagger_serves_referenced_yaml_only_with_a_session() {
    let st = state();
    let _app = app(st.clone());
    let docs = crate::apidocs::v2_routes(true)
        .layer(middleware::from_fn_with_state(st.clone(), auth::guard))
        .with_state(st.clone());
    let disabled = crate::apidocs::v2_routes(false).with_state(st);
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../api/v2");
    let page = docs
        .clone()
        .oneshot(
            Request::get("/v2/docs")
                .header("cookie", "broom_session=owner")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(page.status(), 200);
    let html = to_bytes(page.into_body(), 1 << 20).await.unwrap();
    assert!(
        std::str::from_utf8(&html)
            .unwrap()
            .contains(r#"data-spec-url="/v2/docs/openapi.yaml""#)
    );

    // Enumerate the sources independently of the build script and the entry's formatting.
    let mut files = vec![dir.join("openapi.yaml"), dir.join("openapi.json")];
    for folder in ["spec", "spec/common"] {
        for entry in std::fs::read_dir(dir.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_some_and(|ext| ext == "yaml") {
                files.push(path);
            }
        }
    }
    for file in files {
        let relative = file
            .strip_prefix(&dir)
            .unwrap()
            .to_str()
            .unwrap()
            .replace('\\', "/");
        let url = format!("/v2/docs/{relative}");
        for (router, session, status) in [
            (&disabled, true, 404),
            (&docs, false, 401),
            (&docs, true, 200),
        ] {
            let mut request = Request::get(&url);
            if session {
                request = request.header("cookie", "broom_session=owner");
            }
            let response = router
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), status, "{url}");
            if status == 200 {
                assert_eq!(response.headers()["cache-control"], "no-store", "{url}");
                let is_json = relative == "openapi.json";
                assert_eq!(
                    response.headers()["content-type"],
                    if is_json {
                        "application/json"
                    } else {
                        "application/yaml"
                    }
                );
                let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
                if is_json {
                    assert_eq!(
                        serde_json::from_slice::<Value>(&body).unwrap(),
                        super::docs::contract()
                    );
                } else if relative == "openapi.yaml" {
                    let doc: Value = serde_yaml_ng::from_slice(&body).unwrap();
                    assert_eq!(doc, super::docs::contract());
                } else {
                    assert_eq!(body.as_ref(), std::fs::read(&file).unwrap());
                }
            }
        }
    }
}

#[tokio::test]
async fn health_tracks_listener_exit_and_replacement() {
    let st = state();
    let a = app(st.clone());
    st.db.set_config("dhcp_mode", "full").unwrap();
    let running = || tokio::spawn(std::future::pending::<()>());
    st.net.lock().extend([running(), running()]);
    for (index, name) in ["tftp", "dhcp"].into_iter().enumerate() {
        let path = format!("/api/v2/health/{name}");
        for (status, code) in [("ok", 200), ("unavailable", 503), ("ok", 200)] {
            if code == 503 {
                st.net.lock()[index].abort();
                while !st.net.lock()[index].is_finished() {
                    tokio::task::yield_now().await;
                }
            } else if st.net.lock()[index].is_finished() {
                st.net.lock()[index] = running();
            }
            let response = a
                .clone()
                .oneshot(Request::get(&path).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status().as_u16(), code, "{name}");
            let bytes = to_bytes(response.into_body(), 128).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(&bytes).unwrap(),
                json!({"status":status})
            );
            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_secs(5)).await;
            tokio::time::resume();
        }
    }
}

#[tokio::test]
async fn rotate_batch_and_audit() {
    let a = app(state());
    let old = send(
        &a,
        "POST",
        KEYS,
        "owner",
        key(json!([
            "api-keys:rotate",
            "api-keys:create",
            "machines:read"
        ])),
        201,
    )
    .await;
    let token = old["apiKey"].as_str().unwrap();
    let child = send(&a, "POST", KEYS, token, key(json!(["machines:read"])), 201).await;
    let id = old["key"]["id"].as_str().unwrap();
    let url = format!("{KEYS}/{id}/rotate");
    let new = send(&a, "POST", &url, token, Value::Null, 201).await;
    for field in ["grants", "expiresAt", "allowedCidrs", "name", "parentKeyId"] {
        assert_eq!(new["key"][field], old["key"][field]);
    }
    assert_ne!(new["key"]["id"], old["key"]["id"]);
    send(&a, "POST", &url, "owner", Value::Null, 409).await;
    for t in [token, child["apiKey"].as_str().unwrap()] {
        send(&a, "GET", MACHINES, t, Value::Null, 401).await;
    }
    let next = &new["key"]["id"];
    let batch = format!("{KEYS}/batch-revoke");
    for ids in [json!([]), json!([next, next]), json!([next, "bad"])] {
        send(&a, "POST", &batch, "owner", json!({"keyIds":ids}), 400).await;
    }
    send(
        &a,
        "POST",
        &batch,
        "owner",
        json!({"keyIds":[next,"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"]}),
        404,
    )
    .await;
    send(
        &a,
        "GET",
        MACHINES,
        new["apiKey"].as_str().unwrap(),
        Value::Null,
        200,
    )
    .await;
    for count in [1, 0] {
        let r = send(
            &a,
            "POST",
            &batch,
            "owner",
            json!({"keyIds":[id,next]}),
            200,
        )
        .await;
        assert_eq!(r, json!({"revoked":count,"alreadyRevoked":2-count}));
    }
    let logs = send(
        &a,
        "GET",
        &format!("{KEYS}/audit"),
        "owner",
        Value::Null,
        200,
    )
    .await;
    assert!(!logs.to_string().contains("broom_v2_"));
    let events = logs["items"].as_array().unwrap();
    assert!(
        events
            .iter()
            .any(|v| v["statusCode"] == 401 && v["authResult"] == "failed")
    );
    assert!(
        events
            .iter()
            .any(|v| v["statusCode"] == 200 && v["apiKeyId"] == *next)
    );
    let r = send(
        &a,
        "GET",
        &format!("{KEYS}/audit?limit=1&keyId={id}"),
        "owner",
        Value::Null,
        200,
    )
    .await;
    let page = send(
        &a,
        "GET",
        &format!("{KEYS}/audit?keyId={id}&cursor={}", r["nextCursor"]),
        "owner",
        Value::Null,
        200,
    )
    .await;
    assert!(!page["items"].as_array().unwrap().is_empty());
    assert_ne!(page["items"][0]["id"], r["items"][0]["id"]);
}

#[tokio::test]
async fn audit_failure_rolls_back_management_only() {
    let path = std::env::temp_dir().join(format!("{}.db", auth::random_token()));
    let a = app(database(path.to_str().unwrap()));
    let old = send(
        &a,
        "POST",
        KEYS,
        "owner",
        key(json!(["machines:read"])),
        201,
    )
    .await;
    let id = old["key"]["id"].as_str().unwrap();
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TRIGGER fail_audit BEFORE INSERT ON api_key_audit BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
    for op in ["rotate", "revoke"] {
        send(
            &a,
            "POST",
            &format!("{KEYS}/{id}/{op}"),
            "owner",
            Value::Null,
            500,
        )
        .await;
    }
    send(
        &a,
        "PATCH",
        &format!("{KEYS}/{id}"),
        "owner",
        json!({"name":"changed"}),
        500,
    )
    .await;
    send(&a, "POST", KEYS, "owner", key(json!([])), 500).await;
    send(
        &a,
        "POST",
        &format!("{KEYS}/batch-revoke"),
        "owner",
        json!({"keyIds":[id]}),
        500,
    )
    .await;
    send(
        &a,
        "GET",
        MACHINES,
        old["apiKey"].as_str().unwrap(),
        Value::Null,
        200,
    )
    .await;
    let list = send(&a, "GET", KEYS, "owner", Value::Null, 200).await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(list["items"][0]["name"], "test");
    drop((conn, a));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn audit_retention_and_pruning() {
    for bad in ["", "0", "-1", "bad"] {
        assert_eq!(retention(bad), 90);
    }
    assert_eq!(retention("365"), 365);
    let st = state();
    st.db.audit(&json!({"action":"request"})).unwrap();
    assert_eq!(st.db.prune_audit(0).unwrap(), 0);
    assert_eq!(st.db.prune_audit(i64::MAX).unwrap(), 1);
    assert!(st.db.audit_page(i64::MAX, None).unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_one_concurrent_rotation_succeeds() {
    let a = app(state());
    let k = send(&a, "POST", KEYS, "owner", key(json!([])), 201).await;
    let url = format!("{KEYS}/{}/rotate", k["key"]["id"].as_str().unwrap());
    let rotate = || {
        let r = Request::post(&url)
            .header("cookie", "broom_session=owner")
            .extension(crate::tls::Https)
            .body(Body::empty())
            .unwrap();
        tokio::spawn(a.clone().oneshot(r))
    };
    let (x, y) = tokio::join!(rotate(), rotate());
    let mut codes = [x, y].map(|r| r.unwrap().unwrap().status().as_u16());
    codes.sort();
    assert_eq!(codes, [201, 409]);
}

#[tokio::test]
async fn scoped_audit_survives_restart() {
    let path = std::env::temp_dir().join(format!("{}.db", auth::random_token()));
    let open = || database(path.to_str().unwrap());
    let a = app(open());
    let issued = send(
        &a,
        "POST",
        KEYS,
        "owner",
        key(json!(["api-keys:audit"])),
        201,
    )
    .await;
    let token = issued["apiKey"].as_str().unwrap();
    let other = send(&a, "POST", KEYS, "owner", key(json!([])), 201).await;
    let other_id = other["key"]["id"].as_str().unwrap();
    send(&a, "GET", MACHINES, token, Value::Null, 403).await;
    send(&a, "GET", MACHINES, "invalid", Value::Null, 401).await;
    drop(a);
    let st = open();
    let a = routes(st.clone()).with_state(st);
    let get = |query: &'static str| {
        let url = format!("{KEYS}/audit?{query}");
        let a = &a;
        async move { send(a, "GET", &url, token, Value::Null, 200).await }
    };
    let failed = get("statusCode=403&result=failure&action=request").await;
    assert_eq!(failed["items"].as_array().unwrap().len(), 1);
    assert_eq!(failed["items"][0]["authorizationResult"], "denied");
    assert_eq!(get("statusCode=401").await["items"], json!([]));
    assert!(!get("limit=200").await.to_string().contains(other_id));
    for query in [
        "limit=0",
        "limit=201",
        "cursor=-1",
        "from=abc",
        "from=2030-01-01T00:00:00Z&to=2029-01-01T00:00:00Z",
    ] {
        send(
            &a,
            "GET",
            &format!("{KEYS}/audit?{query}"),
            token,
            Value::Null,
            400,
        )
        .await;
    }
    drop(a);
    std::fs::remove_file(path).unwrap();
}
