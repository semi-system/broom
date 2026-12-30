//! Synchronize the generated fields while preserving the handwritten contract.
use super::{Access, register_routes, tests::state};
use crate::auth::permissions::CATALOG;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::Path,
};

const ACCESS_START: &str = "      # BEGIN GENERATED ACCESS";
const ACCESS_END: &str = "      # END GENERATED ACCESS";
const ENUM_START: &str = "      # BEGIN GENERATED PERMISSIONS";
const ENUM_END: &str = "      # END GENERATED PERMISSIONS";
const TABLE_START: &str = "<!-- BEGIN GENERATED PERMISSIONS -->";
const TABLE_END: &str = "<!-- END GENERATED PERMISSIONS -->";
const PERMISSION_LINE: &str = "        **Required permission:** ";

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

fn render_operation(source: &str, access: Access) -> String {
    let fields = match access {
        Access::Public => "      security: []\n".into(),
        Access::Require(_) => format!(
            "      x-broom-permission: {}\n",
            permission_id(access).unwrap()
        ),
        Access::Authenticated => String::new(),
    };
    // A new operation needs only its ordinary OpenAPI fields.
    let block = if source.contains(ACCESS_START) {
        between(source, ACCESS_START, ACCESS_END, &fields)
    } else {
        let (id, body) = source
            .split_once('\n')
            .expect("operation ends with a newline");
        format!("{id}\n{ACCESS_START}\n{fields}{ACCESS_END}\n{body}")
    };
    let description = "\n      description: |\n";
    if let Some((before, body)) = block.split_once(description) {
        let body = if body.starts_with(PERMISSION_LINE) {
            let (_, rest) = body
                .split_once('\n')
                .expect("permission line ends with a newline");
            rest.strip_prefix('\n').unwrap_or(rest)
        } else {
            body
        };
        let prefix = permission_id(access).map_or_else(String::new, |id| {
            let separator = if body.starts_with("        ") {
                "\n"
            } else {
                ""
            };
            format!("{PERMISSION_LINE}`{id}`\n{separator}")
        });
        if !body.starts_with("        ") && prefix.is_empty() {
            format!("{before}\n{body}")
        } else {
            format!("{before}{description}{prefix}{body}")
        }
    } else if let Some(id) = permission_id(access) {
        assert!(
            !block
                .lines()
                .any(|line| line.starts_with("      description:")),
            "use a literal block for the operation description"
        );
        let (before, after) = block.split_once("      # END GENERATED ACCESS\n").unwrap();
        format!("{before}{ACCESS_END}{description}{PERMISSION_LINE}`{id}`\n{after}")
    } else {
        block
    }
}

fn render_contract(source: &str, routes: &Operations, ids: &BTreeSet<&str>) -> String {
    let doc: Value = serde_yaml_ng::from_str(source).expect("valid OpenAPI YAML");
    let operations = documented_operations(&doc);
    assert_eq!(
        routes.keys().collect::<BTreeSet<_>>(),
        operations.keys().collect::<BTreeSet<_>>(),
        "the mounted routes and documented operations must match"
    );
    let mut edits = Vec::new();
    for (pair, access) in routes {
        let id = operations[pair]["operationId"]
            .as_str()
            .expect("operationId");
        let anchor = format!("\n      operationId: {id}\n");
        let (before, remaining) = source
            .split_once(&anchor)
            .unwrap_or_else(|| panic!("missing operationId line for {id}"));
        assert!(!remaining.contains(&anchor), "duplicate operationId {id}");
        let start = before.len() + 1;
        let end = source[start..]
            .split_inclusive('\n')
            .scan(start, |offset, line| {
                let line_start = *offset;
                *offset += line.len();
                Some((line_start, line))
            })
            .skip(1)
            .find(|(_, line)| !line.trim().is_empty() && !line.starts_with("      "))
            .map_or(source.len(), |(offset, _)| offset);
        edits.push((start, end, render_operation(&source[start..end], *access)));
    }
    let mut output = source.to_owned();
    edits.sort_unstable_by_key(|(start, _, _)| *start);
    for (start, end, contents) in edits.into_iter().rev() {
        output.replace_range(start..end, &contents);
    }
    let variants: String = ids.iter().map(|id| format!("        - '{id}'\n")).collect();
    between(
        &output,
        ENUM_START,
        ENUM_END,
        &format!("      enum:\n{variants}"),
    )
}

fn check_contract(source: &str, routes: &Operations, ids: &BTreeSet<&str>) {
    let doc: Value = serde_yaml_ng::from_str(source).expect("valid generated OpenAPI YAML");
    assert_eq!(doc["security"], json!([{"apiKey":[]}, {"session":[]}]));
    assert_eq!(
        doc["components"]["schemas"]["Permission"]["enum"],
        json!(ids)
    );
    for (pair, operation) in documented_operations(&doc) {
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
    let spec = root.join("api/v2/openapi.yaml");
    let guide = root.join("docs/docs/api/v2/permissions.md");
    let mut routes = Operations::new();
    let _router = register_routes(state(), |path, method, access| {
        let key = (path.to_owned(), method.as_str().to_lowercase());
        assert!(routes.insert(key, access).is_none(), "duplicate v2 route");
    });
    let ids: BTreeSet<_> = CATALOG.iter().map(|entry| entry.id).collect();
    assert_eq!(ids.len(), CATALOG.len(), "duplicate grant IDs");

    let spec_source = fs::read_to_string(&spec).unwrap();
    let guide_source = fs::read_to_string(&guide).unwrap();
    let rendered_spec = render_contract(&spec_source, &routes, &ids);
    let rendered_guide = between(
        &guide_source,
        TABLE_START,
        TABLE_END,
        &render_table(&routes),
    );
    check_contract(&rendered_spec, &routes, &ids);

    if std::env::var_os("BROOM_UPDATE_V2_DOCS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        if rendered_spec != spec_source {
            fs::write(&spec, rendered_spec).unwrap();
        }
        if rendered_guide != guide_source {
            fs::write(&guide, rendered_guide).unwrap();
        }
    } else {
        let mut stale = Vec::new();
        if rendered_spec != spec_source {
            stale.push(spec);
        }
        if rendered_guide != guide_source {
            stale.push(guide);
        }
        assert!(
            stale.is_empty(),
            "stale V2 docs: {stale:?}. Run the update command in api/README.md."
        );
    }
}
