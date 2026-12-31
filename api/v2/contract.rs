//! Resolve native OpenAPI references for single-file exports and contract tests.
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

fn read(path: &Path) -> Value {
    let text = fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let yaml: serde_yaml_ng::Value =
        serde_yaml_ng::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    serde_json::to_value(yaml).unwrap()
}

// Resolve relative references against the file that contains them.
fn reference<'a>(raw: &'a str, base: &Path) -> (PathBuf, &'a str) {
    let (file, pointer) = raw.split_once('#').expect("component pointer");
    let path = if file.is_empty() {
        base.to_owned()
    } else {
        base.parent()
            .unwrap()
            .join(file)
            .canonicalize()
            .unwrap_or_else(|e| panic!("{}: {raw}: {e}", base.display()))
    };
    (path, pointer)
}

pub fn load(dir: &Path) -> Value {
    let root = dir.join("openapi.yaml");
    let index = read(&root);
    let mut doc = index.clone();
    let mut files = BTreeMap::new();
    let mut resolve = |entries: &mut Value| {
        for entry in entries.as_object_mut().unwrap().values_mut() {
            let (source, pointer) = reference(entry["$ref"].as_str().unwrap(), &root);
            let module = files.entry(source.clone()).or_insert_with(|| read(&source));
            *entry = module
                .pointer(pointer)
                .unwrap_or_else(|| panic!("missing {pointer} in {}", source.display()))
                .clone();
            localize(entry, &source, &index, &root);
        }
    };
    resolve(&mut doc["paths"]);
    for group in doc["components"].as_object_mut().unwrap().values_mut() {
        resolve(group);
    }
    doc
}

// Each module uses the same component pointers as the entry document. Only
// remove a file prefix if the index maps that pointer to the same source.
fn localize(node: &mut Value, source: &Path, index: &Value, root: &Path) {
    match node {
        Value::Object(fields) => {
            if let Some(value) = fields.get_mut("$ref") {
                let original = value.as_str().unwrap();
                let target = reference(original, source);
                let pointer = target.1;
                let entry = index
                    .pointer(pointer)
                    .unwrap_or_else(|| panic!("missing {original}"));
                assert_eq!(
                    target,
                    reference(entry["$ref"].as_str().unwrap(), root),
                    "{original}"
                );
                *value = Value::String(format!("#{pointer}"));
            }
            for child in fields.values_mut() {
                localize(child, source, index, root);
            }
        }
        Value::Array(items) => {
            for item in items {
                localize(item, source, index, root);
            }
        }
        _ => {}
    }
}

#[cfg(not(test))]
pub fn export(dir: &Path, output: &Path) {
    assert_ne!(
        dir.canonicalize().unwrap(),
        output.canonicalize().unwrap(),
        "choose a separate output directory"
    );
    let doc = load(dir);
    let yaml = serde_yaml_ng::to_string(&doc).unwrap();
    let json = serde_json::to_string_pretty(&doc).unwrap();
    for (name, contents) in [("openapi.yaml", yaml), ("openapi.json", json)] {
        let path = output.join(name);
        assert!(
            !path.is_symlink(),
            "refusing to overwrite symlink: {}",
            path.display()
        );
        fs::write(path, contents).unwrap();
    }
}
