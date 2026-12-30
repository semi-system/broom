// apidocs.rs — the API page: Swagger UI (vendored in static/swagger/, embedded like the rest of the web UI) over the
// server's own OpenAPI document (openapi.rs). Same rules as every page: a session is needed (the guard sends a browser
// without one to the sign-in page), and the CSP lets it run only the scripts served from here.
use axum::{
    Router,
    extract::Path,
    http::{StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::get,
};

use crate::SharedState;

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/api-docs", get(page))
        .route("/api-docs/{file}", get(file))
}

include!(concat!(env!("OUT_DIR"), "/v2_files.rs"));

pub(crate) fn v2_routes(enabled: bool) -> Router<SharedState> {
    if !enabled {
        return Router::new();
    }
    let mut router = Router::new().route("/v2/docs", get(v2_page));
    for &(name, source) in V2_FILES {
        let mime = if name.ends_with(".json") {
            "application/json"
        } else {
            "application/yaml"
        };
        router = router.route(
            &format!("/v2/docs/{name}"),
            get(move || async move {
                (
                    [
                        (header::CONTENT_TYPE, mime),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    source,
                )
            }),
        );
    }
    router
}

/// The files of the page: name in the URL → (asset, content type).
const FILES: &[(&str, &str, &str)] = &[
    (
        "swagger-ui.css",
        "static/swagger/swagger-ui.css",
        "text/css; charset=utf-8",
    ),
    (
        "swagger-ui-bundle.js",
        "static/swagger/swagger-ui-bundle.js",
        "text/javascript; charset=utf-8",
    ),
    (
        "swagger-ui-bundle.js.LICENSE.txt",
        "static/swagger/swagger-ui-bundle.js.LICENSE.txt",
        "text/plain; charset=utf-8",
    ),
    (
        "LICENSE.txt",
        "static/swagger/LICENSE.txt",
        "text/plain; charset=utf-8",
    ),
    (
        "init.js",
        "static/swagger/init.js",
        "text/javascript; charset=utf-8",
    ),
];

/// GET /api-docs — the API page.
async fn page() -> Html<&'static str> {
    Html(crate::assets::text("static/swagger/index.html"))
}

async fn v2_page() -> Html<String> {
    Html(
        crate::assets::text("static/swagger/index.html")
            .replace("/api/openapi.json", "/v2/docs/openapi.yaml"),
    )
}

/// GET /api-docs/{file} — Swagger UI's script and stylesheet, and its licenses.
async fn file(Path(name): Path<String>) -> Response {
    match FILES.iter().find(|(n, _, _)| *n == name) {
        Some((_, asset, ctype)) => (
            [
                (header::CONTENT_TYPE, *ctype),
                (header::CACHE_CONTROL, "no-cache"),
            ],
            crate::assets::bytes(asset),
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
#[path = "../tests/unit/apidocs.rs"]
mod tests;
