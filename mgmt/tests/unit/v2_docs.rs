//! Build the standalone OpenAPI document from the handwritten modules and live routes.
use super::{Access, register_routes, tests::state};
use crate::auth::permissions::CATALOG;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::Path,
};

use serde_yaml_ng::{Mapping, Value as Yaml};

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

fn merge_entries(target: &mut Mapping, entries: Mapping, file: &Path) {
    for (key, value) in entries {
        assert!(
            !target.contains_key(&key),
            "duplicate {key:?} in {}",
            file.display()
        );
        target.insert(key, value);
    }
}

fn merge_module(doc: &mut Yaml, module: Mapping, file: &Path) {
    for (section, value) in module {
        let Yaml::Mapping(entries) = value else {
            panic!("expected a mapping for {section:?} in {}", file.display());
        };
        match section.as_str() {
            Some("paths") => merge_entries(doc["paths"].as_mapping_mut().unwrap(), entries, file),
            Some("components") => {
                let components = doc["components"].as_mapping_mut().unwrap();
                for (kind, definitions) in entries {
                    let Yaml::Mapping(definitions) = definitions else {
                        panic!("expected component definitions in {}", file.display());
                    };
                    let group = components
                        .entry(kind)
                        .or_insert_with(|| Yaml::Mapping(Mapping::new()));
                    merge_entries(group.as_mapping_mut().unwrap(), definitions, file);
                }
            }
            _ => panic!("unexpected section {section:?} in {}", file.display()),
        }
    }
}

fn load_contract(dir: &Path) -> Yaml {
    let root = dir.join("root.yaml");
    let mut doc: Yaml = serde_yaml_ng::from_str(&fs::read_to_string(&root).unwrap()).unwrap();
    for section in ["paths", "components"] {
        assert!(doc.get(section).is_none(), "{section} belongs in a module");
        doc[section] = Yaml::Mapping(Mapping::new());
    }
    for folder in [dir.to_owned(), dir.join("common")] {
        let mut files: Vec<_> = fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path != &root && path.extension().is_some_and(|ext| ext == "yaml"))
            .collect();
        files.sort();
        for file in files {
            let module = serde_yaml_ng::from_str(&fs::read_to_string(&file).unwrap())
                .unwrap_or_else(|err| panic!("{}: {err}", file.display()));
            merge_module(&mut doc, module, &file);
        }
    }
    doc
}

fn render_contract(mut doc: Yaml, routes: &Operations, ids: &BTreeSet<&str>) -> String {
    let source = serde_json::to_value(&doc).unwrap();
    let operations = documented_operations(&source);
    assert!(
        routes.keys().eq(operations.keys()),
        "mounted routes and documented operations differ"
    );
    let mut operation_ids = BTreeSet::new();
    for ((path, method), operation) in operations {
        let id = operation["operationId"].as_str().expect("operationId");
        assert!(operation_ids.insert(id), "duplicate operationId {id}");
        assert!(
            operation.get("security").is_none() && operation.get("x-broom-permission").is_none(),
            "access is generated for {id}"
        );
        let op = &mut doc["paths"][&path][&method];
        let access = routes[&(path, method)];
        if matches!(access, Access::Public) {
            op["security"] = Yaml::Sequence(Vec::new());
        }
        if let Some(permission) = permission_id(access) {
            op["x-broom-permission"] = permission.into();
            let mut description = format!("**Required permission:** `{permission}`\n");
            if let Some(body) = operation["description"].as_str() {
                description.push('\n');
                description.push_str(body);
            }
            op["description"] = description.into();
        }
    }
    let permission = doc["components"]["schemas"]["Permission"]
        .as_mapping_mut()
        .expect("Permission schema");
    assert!(
        permission
            .insert("enum".into(), serde_yaml_ng::to_value(ids).unwrap())
            .is_none(),
        "permission enum is generated"
    );
    // YAML 1.1 readers otherwise turn RFC 3339 example strings into timestamps.
    let mut output = String::from("# Generated from api/v2/spec. See api/README.md.\n");
    for line in serde_yaml_ng::to_string(&doc).unwrap().lines() {
        if let Some((key, value)) = line.split_once(": ")
            && time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339)
                .is_ok()
        {
            writeln!(output, "{key}: '{value}'").unwrap();
        } else {
            writeln!(output, "{line}").unwrap();
        }
    }
    assert_eq!(serde_yaml_ng::from_str::<Yaml>(&output).unwrap(), doc);
    output
}

fn check_references(doc: &Value, node: &Value) {
    match node {
        Value::Array(items) => {
            for item in items {
                check_references(doc, item);
            }
        }
        Value::Object(fields) => {
            if let Some(reference) = fields.get("$ref") {
                let target = reference
                    .as_str()
                    .and_then(|s| s.strip_prefix('#'))
                    .and_then(|pointer| doc.pointer(pointer));
                assert!(
                    target.is_some_and(Value::is_object),
                    "invalid local reference {reference}"
                );
            }
            for child in fields.values() {
                check_references(doc, child);
            }
        }
        _ => {}
    }
}

fn check_contract(source: &str, routes: &Operations, ids: &BTreeSet<&str>) {
    let doc: Value = serde_yaml_ng::from_str(source).expect("valid generated OpenAPI YAML");
    check_references(&doc, &doc);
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
    let rendered_spec = render_contract(load_contract(&root.join("api/v2/spec")), &routes, &ids);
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

#[test]
#[should_panic(expected = "duplicate")]
fn duplicate_paths_fail() {
    let mut doc = serde_yaml_ng::from_str("paths: {/health: {get: {}}}").unwrap();
    let module = serde_yaml_ng::from_str("paths: {/health: {post: {}}}").unwrap();
    merge_module(&mut doc, module, Path::new("another.yaml"));
}

#[test]
#[should_panic(expected = "duplicate")]
fn duplicate_components_fail() {
    let source = "components: {schemas: {Machine: {type: object}}}";
    let mut doc = serde_yaml_ng::from_str(source).unwrap();
    merge_module(
        &mut doc,
        serde_yaml_ng::from_str(source).unwrap(),
        Path::new("another.yaml"),
    );
}

#[test]
#[should_panic(expected = "duplicate operationId")]
fn duplicate_operation_ids_fail() {
    let doc = serde_yaml_ng::from_str(
        "paths: {/a: {get: {operationId: read}}, /b: {get: {operationId: read}}}",
    )
    .unwrap();
    let routes = ["/a", "/b"]
        .map(|path| ((path.to_owned(), "get".into()), Access::Public))
        .into();
    render_contract(doc, &routes, &BTreeSet::new());
}

#[test]
#[should_panic(expected = "invalid local reference")]
fn missing_component_fails() {
    let doc = json!({"items": [{"$ref": "#/components/schemas/Missing"}]});
    check_references(&doc, &doc);
}
