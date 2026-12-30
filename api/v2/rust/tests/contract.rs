use axum::{
    body::{Body, to_bytes},
    http::{HeaderMap, Request},
};
use broom_api_v2::{Account, CreateMachine, Error, Machine, Machines, routes};
use serde_json::{Value, json};
use tower::ServiceExt;

#[derive(Clone)]
struct Fake;

fn machine() -> Machine {
    Machine {
        id: 42,
        mac: "02:00:00:00:00:2a".into(),
        hostname: Some("PC-42".into()),
        ip: None,
    }
}

impl Machines for Fake {
    async fn list(&self, after: i64, count: usize) -> Result<Vec<Machine>, Error> {
        Ok([
            machine(),
            Machine {
                id: 55,
                mac: "02:00:00:00:00:37".into(),
                hostname: None,
                ip: None,
            },
        ]
        .into_iter()
        .filter(|m| m.id > after)
        .take(count)
        .collect())
    }
    async fn find(&self, id: i64) -> Result<Option<Machine>, Error> {
        if id == 500 {
            return Err(Error::InternalError);
        }
        Ok((id == 42).then(machine))
    }
    async fn create(&self, input: CreateMachine) -> Result<Machine, Error> {
        if input.hostname.as_deref() == Some("taken") {
            return Err(Error::Conflict);
        }
        Ok(Machine {
            id: 42,
            mac: input.mac,
            ip: input.ip,
            hostname: input.hostname,
        })
    }
}

fn contract() -> Value {
    serde_yaml_ng::from_str(include_str!("../../openapi.yaml")).unwrap()
}

async fn call(
    method: &str,
    uri: &str,
    account: Option<Account>,
    body: Value,
    status: u16,
) -> (HeaderMap, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    if let Some(account) = account {
        req = req.extension(account);
    }
    let body = if body.is_null() {
        Body::empty()
    } else {
        req = req.header("content-type", "application/json");
        Body::from(body.to_string())
    };
    let res = routes(Fake).oneshot(req.body(body).unwrap()).await.unwrap();
    assert_eq!(res.status().as_u16(), status, "{method} {uri}");
    assert_eq!(res.headers()["content-type"], "application/json");
    let (parts, body) = res.into_parts();
    (
        parts.headers,
        serde_json::from_slice(&to_bytes(body, 4096).await.unwrap()).unwrap(),
    )
}

const COLLECTION: &str = "/api/v2/machines";
const ITEM: &str = "/api/v2/machines/{id}";

#[tokio::test]
async fn examples_round_trip_through_router() {
    let doc = contract();
    let schemas = &doc["components"]["schemas"];
    let expected = &schemas["Machine"]["example"];
    let (headers, created) = call(
        "POST",
        COLLECTION,
        Some(Account::Owner),
        schemas["CreateMachine"]["example"].clone(),
        201,
    )
    .await;
    assert_eq!(&created, expected);
    let location = headers["location"].to_str().unwrap();
    assert_eq!(location, ITEM.replace("{id}", "42"));
    let member = Some(Account::Member);
    let (_, item) = call("GET", location, member, Value::Null, 200).await;
    assert_eq!(item, created);
    let (_, list) = call(
        "GET",
        &format!("{COLLECTION}?limit=1"),
        member,
        Value::Null,
        200,
    )
    .await;
    assert_eq!(list, json!({"items":[item],"nextAfter":42}));
    let (_, last) = call(
        "GET",
        &format!("{COLLECTION}?after=42&limit=1"),
        member,
        Value::Null,
        200,
    )
    .await;
    assert_eq!(last["items"][0]["id"], 55);
    assert_eq!(last["nextAfter"], Value::Null);
    let (_, empty) = call(
        "GET",
        &format!("{COLLECTION}?after=55"),
        member,
        Value::Null,
        200,
    )
    .await;
    assert_eq!(empty, schemas["MachineList"]["example"]);
}

#[tokio::test]
async fn reject_invalid_pages() {
    for query in ["limit=0", "limit=201", "after=-1", "after=0", "limit=abc"] {
        let (_, error) = call(
            "GET",
            &format!("{COLLECTION}?{query}"),
            Some(Account::Member),
            Value::Null,
            400,
        )
        .await;
        assert_eq!(error["code"], "invalid_request");
    }
}

#[test]
fn version_and_access_match_the_draft() {
    let doc = contract();
    assert!(doc["info"]["version"].as_str().unwrap().starts_with("2."));
    assert!(
        doc["paths"]
            .as_object()
            .unwrap()
            .keys()
            .all(|p| p.starts_with("/api/v2/"))
    );
    for (path, method, access) in [
        (COLLECTION, "get", "any"),
        (ITEM, "get", "any"),
        (COLLECTION, "post", "owner"),
    ] {
        assert_eq!(doc["paths"][path][method]["x-broom-access"], access);
    }
}

#[test]
fn aggregate_and_component_health_are_public() {
    let doc = contract();
    assert_eq!(
        doc["components"]["securitySchemes"]["session"],
        json!({"type": "apiKey", "in": "cookie", "name": "broom_session"})
    );

    let summary = &doc["paths"]["/api/v2/health"]["get"];
    assert_eq!(summary["security"], json!([]));
    assert_eq!(summary["x-broom-access"], "public");

    let names = doc["components"]["schemas"]["HealthComponents"]["required"]
        .as_array()
        .unwrap();
    assert_eq!(names.len(), 9);
    for name in names {
        let path = format!("/api/v2/health/{}", name.as_str().unwrap());
        let get = &doc["paths"][&path]["get"];
        assert_eq!(get["security"], json!([]), "{path}");
        assert_eq!(get["x-broom-access"], "public");
        for code in ["200", "503"] {
            assert!(get["responses"][code]["$ref"].is_string(), "{path} {code}");
        }
    }
    assert_eq!(
        doc["components"]["schemas"]["HealthReport"]["required"],
        json!(["status", "components"])
    );
}

#[test]
fn api_key_management_requires_an_owner_session() {
    let doc = contract();
    for (suffix, methods) in [
        ("api-keys", &["get", "post"][..]),
        ("api-keys/{keyId}", &["get", "patch"][..]),
        ("api-keys/{keyId}/revoke", &["post"][..]),
    ] {
        let path = format!("/api/v2/{suffix}");
        for &method in methods {
            let operation = &doc["paths"][&path][method];
            assert_eq!(
                operation["security"],
                json!([{"session": []}]),
                "{method} {path}"
            );
            assert_eq!(operation["x-broom-access"], "owner", "{method} {path}");
        }
    }
    let schemas = &doc["components"]["schemas"];
    for name in ["ApiKey", "CreateApiKey", "UpdateApiKey"] {
        let properties = &schemas[name]["properties"];
        assert_eq!(
            properties["grants"]["$ref"],
            "#/components/schemas/ApiKeyGrants"
        );
        assert!(properties.get("grantSetId").is_none(), "{name}");
        assert!(properties.get("roleId").is_none(), "{name}");
    }
    let issue = &doc["paths"]["/api/v2/api-keys"]["post"]["responses"]["201"];
    assert_eq!(
        issue["headers"]["Cache-Control"]["$ref"],
        "#/components/headers/NoStore"
    );
    assert_eq!(
        issue["content"]["application/json"]["schema"]["$ref"],
        "#/components/schemas/IssuedApiKey"
    );
    let secret_schemas: Vec<&str> = doc["components"]["schemas"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(name, schema)| schema["properties"].get("apiKey").map(|_| name.as_str()))
        .collect();
    assert_eq!(secret_schemas, ["IssuedApiKey"]);
}

#[test]
fn only_machine_reads_accept_api_keys_in_the_draft() {
    let doc = contract();
    assert_eq!(doc["security"], json!([{"session": []}]));
    let key_scheme = &doc["components"]["securitySchemes"]["apiKey"];
    assert_eq!(key_scheme["type"], "http");
    assert_eq!(key_scheme["scheme"], "bearer");
    assert_eq!(key_scheme["bearerFormat"], "broom_v2");
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let accepts_key = operation["security"]
                .as_array()
                .is_some_and(|alternatives| {
                    alternatives
                        .iter()
                        .any(|scheme| scheme.get("apiKey").is_some())
                });
            assert_eq!(
                accepts_key,
                method == "get" && matches!(path.as_str(), COLLECTION | ITEM),
                "{method} {path}"
            );
        }
    }
    for path in [COLLECTION, ITEM] {
        assert_eq!(
            doc["paths"][path]["get"]["security"],
            json!([{"session": []}, {"apiKey": []}])
        );
        assert!(
            doc["paths"][path]["get"]["description"]
                .as_str()
                .unwrap()
                .contains("machines:read")
        );
    }
    assert_eq!(
        doc["components"]["schemas"]["ApiKeyGrants"]["items"]["$ref"],
        "#/components/schemas/Permission"
    );
    assert_eq!(
        doc["components"]["schemas"]["Permission"]["enum"],
        json!(["machines:read"])
    );
}

#[tokio::test]
async fn errors_match_documented_responses() {
    let doc = contract();
    let owner = Some(Account::Owner);
    let member = Some(Account::Member);
    let mac = "02:00:00:00:00:2a";
    for (method, path, id, account, body, status) in [
        ("GET", COLLECTION, "", None, Value::Null, 401),
        ("POST", COLLECTION, "", member, Value::Null, 403),
        ("POST", COLLECTION, "", owner, Value::Null, 415),
        (
            "POST",
            COLLECTION,
            "",
            owner,
            json!({"mac":"x".repeat(2_097_153)}),
            413,
        ),
        ("POST", COLLECTION, "", owner, json!({"mac":"invalid"}), 400),
        (
            "POST",
            COLLECTION,
            "",
            owner,
            json!({"mac":mac,"hostname":"123"}),
            400,
        ),
        (
            "POST",
            COLLECTION,
            "",
            owner,
            json!({"mac":mac,"ip":"224.0.0.1"}),
            400,
        ),
        (
            "POST",
            COLLECTION,
            "",
            owner,
            json!({"mac":mac,"id":1}),
            400,
        ),
        (
            "POST",
            COLLECTION,
            "",
            owner,
            json!({"mac":mac,"hostname":"taken"}),
            409,
        ),
        ("GET", ITEM, "0", member, Value::Null, 400),
        ("GET", ITEM, "abc", member, Value::Null, 400),
        ("GET", ITEM, "41", member, Value::Null, 404),
        ("GET", ITEM, "500", member, Value::Null, 500),
    ] {
        let (_, error) = call(method, &path.replace("{id}", id), account, body, status).await;
        let response = &doc["paths"][path][method.to_lowercase()]["responses"][status.to_string()];
        let pointer = response["$ref"]
            .as_str()
            .unwrap()
            .strip_prefix('#')
            .unwrap();
        let example = &doc.pointer(pointer).unwrap()["content"]["application/json"]["example"];
        assert_eq!(error["code"], example["code"]);
        assert!(!error["message"].as_str().unwrap().is_empty());
    }
}
