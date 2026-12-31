// The web files made or listed at build time (assets.rs ships them):
// - static/js/app.js = static/js/app/*.js joined in name order (one script for the browser, one file per page to work on);
// - the translations, whatever is in static/i18n/: a new language is a new file there, nothing else.
use std::fmt::Write;
use std::path::{Path, PathBuf};

fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .filter_map(|e| Some(e.ok()?.path()))
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .collect();
    v.sort();
    v
}

#[path = "../api/v2/contract.rs"]
mod contract;

fn main() {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("set by cargo"));
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("set by cargo"));

    let api = root.join("../api/v2");
    println!("cargo:rerun-if-changed=../api/v2/openapi.yaml");
    println!("cargo:rerun-if-changed=../api/v2/contract.rs");
    contract::export(&api, &out);

    // Keep the original module URLs available alongside the two standalone downloads.
    let mut docs = String::from("const V2_FILES: &[(&str, &str)] = &[\n");
    for name in ["openapi.yaml", "openapi.json"] {
        writeln!(docs, "    ({name:?}, include_str!({:?})),", out.join(name)).unwrap();
    }
    for folder in ["spec", "spec/common"] {
        for path in files(&api.join(folder), "yaml") {
            let name = format!("{folder}/{}", path.file_name().unwrap().to_str().unwrap());
            writeln!(docs, "    ({name:?}, include_str!({path:?})),").unwrap();
        }
    }
    std::fs::write(out.join("v2_files.rs"), docs + "];\n").unwrap();

    let mut app = Vec::new();
    for f in files(&root.join("static/js/app"), "js") {
        println!("cargo:rerun-if-changed={}", f.display());
        app.extend(std::fs::read(&f).unwrap_or_else(|e| panic!("{}: {e}", f.display())));
    }
    let app_js = out.join("app.js");
    std::fs::write(&app_js, app).expect("write app.js");

    let mut built = vec![("static/js/app.js".to_string(), app_js)];
    for f in files(&root.join("static/i18n"), "json") {
        println!("cargo:rerun-if-changed={}", f.display());
        let name = f.file_name().expect("a file").to_string_lossy();
        built.push((format!("static/i18n/{name}"), f.clone()));
    }
    let mut names = String::from("const BUILT_NAMES: &[&str] = &[\n");
    let mut bytes = String::from(
        "#[cfg(not(feature = \"external-assets\"))]\nconst BUILT_EMBEDDED: &[&[u8]] = &[\n",
    );
    for (name, path) in &built {
        let _ = writeln!(names, "    {name:?},");
        let _ = writeln!(
            bytes,
            "    include_bytes!({:?}),",
            path.display().to_string()
        );
    }
    std::fs::write(out.join("built.rs"), format!("{names}];\n{bytes}];\n"))
        .expect("write built.rs");
}
