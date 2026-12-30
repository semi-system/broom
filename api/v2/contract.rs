//! Resolve native OpenAPI references for single-file exports and contract tests.
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

pub fn load(dir: &Path) -> Value {
    let read = |path: &Path| {
        let text = fs::read_to_string(path).unwrap();
        let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
        serde_json::to_value(yaml).unwrap()
    };
    let mut doc = read(&dir.join("openapi.yaml"));
    let index = doc.clone();
    let mut files = BTreeMap::new();
    let mut resolve = |entries: &mut Value| {
        for entry in entries.as_object_mut().unwrap().values_mut() {
            let reference = entry["$ref"].as_str().expect("external reference");
            let (file, pointer) = reference.split_once('#').unwrap();
            let source = dir.join(file);
            let module = files
                .entry(source.clone())
                .or_insert_with_key(|path| read(path));
            *entry = module
                .pointer(pointer)
                .unwrap_or_else(|| panic!("missing {reference}"))
                .clone();
            localize(entry, &source, &index, dir);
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
fn localize(node: &mut Value, source: &Path, index: &Value, dir: &Path) {
    match node {
        Value::Object(fields) => {
            if let Some(reference) = fields.get_mut("$ref") {
                let original = reference.as_str().unwrap();
                let (file, pointer) = original.split_once('#').expect("component pointer");
                let target = if file.is_empty() {
                    source.to_owned()
                } else {
                    source.parent().unwrap().join(file)
                };
                let indexed = index
                    .pointer(pointer)
                    .unwrap_or_else(|| panic!("missing {original}"))["$ref"]
                    .as_str()
                    .unwrap();
                let (owner, fragment) = indexed.split_once('#').unwrap();
                assert_eq!(pointer, fragment);
                assert_eq!(
                    target.canonicalize().unwrap(),
                    dir.join(owner).canonicalize().unwrap(),
                    "{original}"
                );
                *reference = Value::String(format!("#{pointer}"));
            }
            for child in fields.values_mut() {
                localize(child, source, index, dir);
            }
        }
        Value::Array(items) => {
            for item in items {
                localize(item, source, index, dir);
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
