//! Compare the multi-file contract with live routes and the permission catalog.
use super::{Access, register_routes, tests::state};
use crate::auth::permissions::CATALOG;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::Path,
};

#[path = "../../../api/v2/rust/tests/support/mod.rs"]
mod support;

pub(super) fn contract() -> Value {
    support::load(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../api/v2"))
}

const TABLE_START: &str = "<!-- BEGIN GENERATED PERMISSIONS -->";
const TABLE_END: &str = "<!-- END GENERATED PERMISSIONS -->";

type Operations = BTreeMap<(String, String), Access>;

fn between(text: &str, start: &str, end: &str, value: &str) -> String {
    let (before, rest) = text
        .split_once(start)
        .unwrap_or_else(|| panic!("missing {start}"));
    let (_, after) = rest
        .split_once(end)
        .unwrap_or_else(|| panic!("missing {end}"));
    assert!(!after.contains(start), "duplicate {start}");
    format!("{before}{start}\n{value}{end}{after}")
}

fn permission_id(access: Access) -> Option<&'static str> {
    match access {
        Access::Require(permission) => Some(
            CATALOG
                .iter()
                .find(|entry| entry.permission == permission)
                .expect("route permission declared in CATALOG")
                .id,
        ),
        Access::Public | Access::Authenticated => None,
    }
}

fn documented_operations(doc: &Value) -> BTreeMap<(String, String), &Value> {
    doc["paths"]
        .as_object()
        .expect("OpenAPI paths")
        .iter()
        .flat_map(|(path, item)| {
            item.as_object()
                .expect("OpenAPI Path Item")
                .iter()
                .filter(|(field, _)| {
                    matches!(
                        field.as_str(),
                        "get" | "put" | "post" | "delete" | "options" | "head" | "patch" | "trace"
                    )
                })
                .map(|(method, operation)| ((path.clone(), method.clone()), operation))
        })
        .collect()
}

fn check_contract(doc: &Value, routes: &Operations, ids: &BTreeSet<&str>) {
    let operations = documented_operations(doc);
    assert_eq!(
        routes.keys().collect::<Vec<_>>(),
        operations.keys().collect::<Vec<_>>()
    );
    let mut names = BTreeSet::new();
    for operation in operations.values() {
        let id = operation["operationId"].as_str().expect("operationId");
        assert!(names.insert(id), "duplicate operationId {id}");
    }
    assert_eq!(doc["security"], json!([{"apiKey":[]}, {"session":[]}]));
    assert_eq!(
        doc["components"]["schemas"]["Permission"]["enum"],
        json!(ids)
    );
    for (pair, operation) in operations {
        if let Some(grant) = permission_id(routes[&pair]) {
            let line = format!("**Required permission:** `{grant}`");
            assert_eq!(
                operation["description"].as_str().unwrap().lines().next(),
                Some(line.as_str())
            );
        }
        match routes[&pair] {
            Access::Public => assert_eq!(operation["security"], json!([]), "{pair:?}"),
            _ => assert!(operation.get("security").is_none(), "{pair:?}"),
        }
        assert_eq!(
            operation.get("x-broom-permission").and_then(Value::as_str),
            permission_id(routes[&pair]),
            "{pair:?}"
        );
    }
}

fn render_table(routes: &Operations) -> String {
    let mut by_resource = BTreeMap::<_, Vec<_>>::new();
    for entry in CATALOG {
        let (resource, _) = entry.id.split_once(':').expect("resource:action");
        by_resource.entry(resource).or_default().push(entry);
    }

    let mut table = String::new();
    for (resource, entries) in by_resource {
        write!(table, "\n### `{resource}`\n\n| Grant | Description | V2 operations requiring this grant |\n| --- | --- | --- |\n").unwrap();
        for entry in entries {
            let operations: Vec<_> = routes
                .iter()
                .filter(|&(_, &access)| permission_id(access) == Some(entry.id))
                .map(|((path, method), _)| format!("`{} {path}`", method.to_uppercase()))
                .collect();
            let operations = if operations.is_empty() {
                "—".into()
            } else {
                operations.join(", ")
            };
            let description = entry.description.replace('|', "\\|");
            writeln!(table, "| `{}` | {description} | {operations} |", entry.id).unwrap();
        }
    }
    table.push('\n');
    table
}

#[test]
fn generated_v2_docs_are_current() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();

    let guide = root.join("docs/docs/api/v2/permissions.md");
    let mut routes = Operations::new();
    let _router = register_routes(state(), |path, method, access| {
        let key = (path.to_owned(), method.as_str().to_lowercase());
        assert!(routes.insert(key, access).is_none(), "duplicate v2 route");
    });
    let ids: BTreeSet<_> = CATALOG.iter().map(|entry| entry.id).collect();
    assert_eq!(ids.len(), CATALOG.len(), "duplicate grant IDs");

    let guide_source = fs::read_to_string(&guide).unwrap();

    let rendered_guide = between(
        &guide_source,
        TABLE_START,
        TABLE_END,
        &render_table(&routes),
    );
    check_contract(&contract(), &routes, &ids);

    if std::env::var_os("BROOM_UPDATE_V2_DOCS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        if rendered_guide != guide_source {
            fs::write(&guide, rendered_guide).unwrap();
        }
    } else {
        assert_eq!(
            guide_source, rendered_guide,
            "stale permissions table; see api/README.md"
        );
    }
}
