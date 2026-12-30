use super::*;

fn json() -> serde_json::Value {
    serde_json::to_value(document()).unwrap()
}

#[test]
fn document_is_openapi_3_and_serializes() {
    let d = json();
    assert!(d["openapi"].as_str().unwrap().starts_with("3."));
    assert_eq!(d["info"]["title"], "Broom API");
    assert!(d["components"]["securitySchemes"]["session"].is_object());
}

#[test]
fn access_comes_from_the_guards_own_table() {
    let d = json();
    // A client machine's call: no sign-in.
    let report = &d["paths"]["/api/disks/report"]["post"];
    assert_eq!(report["x-broom-access"], "public");
    assert_eq!(report["security"], serde_json::json!([{}]));
    // The web page's call: a session, and an owner's (a change nobody listed is the owner's).
    let hide = &d["paths"]["/api/disks/hide"]["post"];
    assert_eq!(hide["x-broom-access"], "owner");
    assert_eq!(hide["security"], serde_json::json!([{ "session": [] }]));
    // Looking is for every signed-in account.
    assert_eq!(d["paths"]["/api/disks"]["get"]["x-broom-access"], "any");
}

#[test]
fn describe_names_the_permissions() {
    use crate::auth::{Need, Perm, describe};
    assert_eq!(describe(&Need::Any), "any");
    assert_eq!(describe(&Need::Owner), "owner");
    assert_eq!(
        describe(&Need::Perm(&[Perm::Wake, Perm::Power])),
        "perm: wake, power (or owner)"
    );
}

/// Two types of the same name in two modules would be ONE schema in the document (the later silently replaces the
/// earlier one): every `ToSchema` type must have a name of its own — `#[schema(as = ModuleName)]` where a module's
/// `SetBody` is not alone.
#[test]
fn schema_names_are_unique() {
    use std::collections::BTreeMap;
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = vec![dir.clone()];
    while let Some(p) = files.pop() {
        for e in std::fs::read_dir(&p).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                files.push(path);
                continue;
            }
            if path.extension().is_none_or(|x| x != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let lines: Vec<&str> = text.lines().collect();
            for (i, l) in lines.iter().enumerate() {
                if !(l.trim_start().starts_with("#[derive(") && l.contains("ToSchema")) {
                    continue;
                }
                let mut name = None;
                let mut renamed = None;
                for l2 in lines.iter().skip(i + 1).take(6) {
                    let t = l2.trim();
                    if let Some(r) = t.strip_prefix("#[schema(as = ") {
                        renamed = r.split([')', ',']).next().map(|s| s.trim().to_string());
                    }
                    if let Some(pos) = t.find("struct ").or_else(|| t.find("enum ")) {
                        let after = &t[pos..];
                        let after = after.split_once(' ').unwrap().1;
                        let id: String = after
                            .chars()
                            .take_while(|c| c.is_alphanumeric() || *c == '_')
                            .collect();
                        name = Some(id);
                        break;
                    }
                }
                let name = renamed.or(name).expect("a ToSchema derive without a type");
                let at = format!("{}:{}", path.strip_prefix(&dir).unwrap().display(), i + 1);
                if let Some(first) = seen.insert(name.clone(), at.clone()) {
                    panic!(
                        "schema name {name} is used twice: {first} and {at} — rename one with #[schema(as = ..)]"
                    );
                }
            }
        }
    }
}

/// The web pages' own files and fragments: not API, so not in the document.
const NOT_API: &[&str] = &[
    "/",
    "/login",
    "/login.js",
    "/net-confirm",
    "/net-confirm.js",
    "/i18n.js",
    "/i18n/{file}",
    "/crypto.js",
    "/app.js",
    "/app.css",
    "/bootstrap.min.css",
    "/bootstrap.bundle.min.js",
    "/chart.umd.min.js",
    "/icons.svg",
    "/logo.svg",
    "/ui/{page}",
    "/vm-console",
    "/vm-console.js",
    "/novnc/{*path}",
    "/api-docs",
    "/api-docs/{file}",
    "/v2/docs",
    "/v2/docs/openapi.yaml",
];

/// Every `.route("…")` of the server's source.
pub(crate) fn routed_paths() -> std::collections::BTreeSet<String> {
    let mut out = std::collections::BTreeSet::new();
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| x != "rs") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let mut rest = text.as_str();
        while let Some(i) = rest.find(".route(") {
            rest = &rest[i + ".route(".len()..];
            let t = rest.trim_start();
            if let Some(q) = t.strip_prefix('"')
                && let Some(end) = q.find('"')
            {
                out.insert(q[..end].to_string());
            }
        }
    }
    out
}

/// A route added to the server without describing it (or a description left behind for a route that is gone) fails
/// here: the document is the API's list, so it has to stay complete.
#[test]
fn every_route_is_in_the_document_and_back() {
    let described: std::collections::BTreeSet<String> =
        document().paths.paths.keys().cloned().collect();
    let routed = routed_paths();
    // The mounted v2 route is specified in the separate v2 contract.
    let health = crate::health::PATH;
    assert!(routed.contains(health));
    assert!(!described.contains(health));
    let v2 = include_str!("../../../api/v2/openapi.yaml");
    assert!(v2.lines().any(|line| line == format!("  {health}:")));
    let missing: Vec<&String> = routed
        .iter()
        .filter(|p| {
            p.as_str() != health && !NOT_API.contains(&p.as_str()) && !described.contains(*p)
        })
        .collect();
    assert!(
        missing.is_empty(),
        "routes with no #[utoipa::path] (add them to the module's openapi()): {missing:?}"
    );
    let stale: Vec<&String> = described.iter().filter(|p| !routed.contains(*p)).collect();
    assert!(
        stale.is_empty(),
        "described, but no route has this path: {stale:?}"
    );
}
