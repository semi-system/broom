//! Follow the entry document's Path Item and component pointers for contract tests.
use serde_json::Value;
use std::{collections::BTreeMap, fs, path::Path};

pub fn load(dir: &Path) -> Value {
    let read = |path: &Path| {
        let text = fs::read_to_string(path).unwrap();
        let yaml: serde_yaml_ng::Value = serde_yaml_ng::from_str(&text).unwrap();
        serde_json::to_value(yaml).unwrap()
    };
    let mut doc = read(&dir.join("openapi.yaml"));
    let mut files = BTreeMap::new();
    let mut resolve = |entries: &mut Value| {
        for entry in entries.as_object_mut().unwrap().values_mut() {
            let reference = entry["$ref"].as_str().expect("external reference");
            let (file, pointer) = reference.split_once('#').unwrap();
            let module = files
                .entry(dir.join(file))
                .or_insert_with_key(|path| read(path));
            *entry = module
                .pointer(pointer)
                .unwrap_or_else(|| panic!("missing {reference}"))
                .clone();
        }
    };
    resolve(&mut doc["paths"]);
    for group in doc["components"].as_object_mut().unwrap().values_mut() {
        resolve(group);
    }
    doc
}
