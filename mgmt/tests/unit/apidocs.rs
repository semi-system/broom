use super::*;

#[test]
fn every_file_of_the_page_is_an_embedded_asset() {
    for (name, asset, _) in FILES {
        assert!(
            crate::assets::has(asset),
            "{name}: {asset} is not in assets.rs"
        );
    }
}

#[test]
fn the_page_loads_only_files_it_serves_and_runs_no_inline_script() {
    // The CSP allows scripts from this server only: an inline <script> or an on…= attribute would not run.
    let html = crate::assets::text("static/swagger/index.html");
    for tag in html.split("<script").skip(1) {
        let open = tag.split('>').next().unwrap();
        assert!(open.contains("src="), "inline script: <script{open}>");
    }
    assert!(!html.contains(" onload=") && !html.contains(" onclick="));
    for part in html.split("/api-docs/").skip(1) {
        let name: String = part.chars().take_while(|c| *c != '"').collect();
        assert!(
            FILES.iter().any(|(n, _, _)| *n == name),
            "the page asks for /api-docs/{name}, which is not served"
        );
    }
}

#[test]
fn the_init_script_reads_the_servers_own_document() {
    let init = crate::assets::text("static/swagger/init.js");
    assert!(init.contains("dataset.specUrl"));
    let html = crate::assets::text("static/swagger/index.html");
    assert!(html.contains("data-spec-url=\"/api/openapi.json\""));
    // The page needs a session like every page, and so does the document it reads.
    assert!(!crate::auth::is_public(
        &axum::http::Method::GET,
        "/api-docs"
    ));
    assert!(!crate::auth::is_public(
        &axum::http::Method::GET,
        "/api/openapi.json"
    ));
    for path in ["/v2/docs", "/v2/docs/openapi.yaml"] {
        assert!(!crate::auth::is_public(&axum::http::Method::GET, path));
    }
}

#[test]
fn the_bundle_is_the_vendored_file_and_licensed() {
    // Not edited: the vendored bundle still carries its banner, and the license files travel with it.
    assert!(crate::assets::bytes("static/swagger/swagger-ui-bundle.js").len() > 1_000_000);
    assert!(crate::assets::text("static/swagger/LICENSE.txt").contains("Apache License"));
}
