// openapi.rs — the OpenAPI 3 description of the web API, served as GET /api/openapi.json (a signed-in account).
// Each module describes its own routes next to its handlers (`#[utoipa::path]` + a `pub(crate) fn openapi()`); this
// file only puts them together and adds what is the same for every route: who may call it. That part is NOT written by
// hand: it comes from auth::is_public / auth::needs — the table the guard really enforces — so the document cannot
// say something else than the server does.
use axum::{Json, Router, routing::get};
use utoipa::OpenApi;
use utoipa::openapi::path::{Operation, PathItem};
use utoipa::openapi::security::{ApiKey, ApiKeyValue, SecurityRequirement, SecurityScheme};

use crate::SharedState;

#[derive(OpenApi)]
#[openapi(
    paths(spec),
    info(
        title = "Broom API",
        description = "The HTTP API of the Broom server (the same one its web pages use). Routes marked \
        `x-broom-access: public` are for client machines (the stage, iPXE, the agents) and need no sign-in; the others \
        need the `broom_session` cookie of a signed-in account — `x-broom-access` says which: any account, an \
        owner, or an account with one of the listed permissions."
    )
)]
struct Root;

pub fn routes() -> Router<SharedState> {
    Router::new().route("/api/openapi.json", get(spec))
}

/// GET /api/openapi.json — this API as an OpenAPI 3 document.
#[utoipa::path(get, path = "/api/openapi.json", tag = "Server", responses((status = 200, description = "This document", body = serde_json::Value)))]
async fn spec() -> Json<utoipa::openapi::OpenApi> {
    Json(document())
}

/// The whole document: every module's routes + the access of each.
pub(crate) fn document() -> utoipa::openapi::OpenApi {
    let mut doc = Root::openapi();
    for m in modules() {
        doc.merge(m);
    }
    doc.components
        .get_or_insert_with(Default::default)
        .add_security_scheme(
            "session",
            SecurityScheme::ApiKey(ApiKey::Cookie(ApiKeyValue::new("broom_session"))),
        );
    for (path, item) in doc.paths.paths.iter_mut() {
        access(path, item);
    }
    doc
}

/// The routes each module describes (one entry per module, in the order of the web pages' sidebar).
fn modules() -> Vec<utoipa::openapi::OpenApi> {
    vec![
        crate::disks::openapi(),
        crate::sysmon::openapi(),
        crate::power::openapi(),
        crate::logbuf::openapi(),
        crate::dns::openapi(),
        crate::display::openapi(),
        crate::notices::openapi(),
        crate::monitor::openapi(),
        crate::machines::openapi(),
        crate::agentauth::openapi(),
        crate::pkgmgr::openapi(),
        crate::inventory::openapi(),
        crate::vnc::openapi(),
        crate::hostnet::openapi(),
        crate::tls::openapi(),
        crate::pins::openapi(),
        crate::users::openapi(),
        crate::license::openapi(),
        crate::groups::openapi(),
        crate::auth::openapi(),
        crate::volumes::openapi(),
        crate::cluster::openapi(),
        crate::update::openapi(),
        crate::settings::openapi(),
        crate::devices::openapi(),
        crate::bench::openapi(),
        crate::games::openapi(),
        crate::drivers::openapi(),
        crate::vmmaint::openapi(),
        crate::onboard::openapi(),
        crate::diag::openapi(),
        crate::diskless::openapi(),
        crate::images::openapi(),
        crate::export::openapi(),
        crate::boot::openapi(),
        crate::goldenram::openapi(),
        crate::api_doc(),
    ]
}

/// Mark every operation of `item` with who may call it, as the guard decides.
fn access(path: &str, item: &mut PathItem) {
    use axum::http::Method;
    let ops: [(Method, &mut Option<Operation>); 5] = [
        (Method::GET, &mut item.get),
        (Method::POST, &mut item.post),
        (Method::PUT, &mut item.put),
        (Method::DELETE, &mut item.delete),
        (Method::PATCH, &mut item.patch),
    ];
    for (method, op) in ops {
        let Some(op) = op else { continue };
        let what = if crate::auth::is_public(&method, path) {
            op.security = Some(vec![SecurityRequirement::default()]);
            "public".to_string()
        } else {
            op.security = Some(vec![SecurityRequirement::new(
                "session",
                Vec::<String>::new(),
            )]);
            crate::auth::describe(&crate::auth::needs(&method, path))
        };
        op.extensions
            .get_or_insert_with(Default::default)
            .insert("x-broom-access".into(), what.into());
    }
}

/// `{"ok": true}` — what a change answers when it worked.
#[derive(utoipa::ToSchema)]
#[allow(dead_code)] // only describes the answer
pub(crate) struct Done {
    ok: bool,
}

#[cfg(test)]
#[path = "../tests/unit/openapi.rs"]
pub(crate) mod tests;
