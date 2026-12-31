//! Transport for api/v2/openapi.yaml. No listener or database dependency.
use axum::{
    Json, Router,
    extract::{
        Path, Query, State,
        rejection::{JsonRejection, PathRejection, QueryRejection},
    },
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{MethodFilter, MethodRouter, on},
};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

#[derive(Debug, Serialize)]
pub struct Machine {
    pub id: i64,
    pub mac: String,
    pub hostname: Option<String>,
    pub ip: Option<Ipv4Addr>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MachineList {
    items: Vec<Machine>,
    next_after: Option<i64>,
}

#[derive(Deserialize)]
struct Page {
    after: Option<i64>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateMachine {
    pub mac: String,
    pub hostname: Option<String>,
    pub ip: Option<Ipv4Addr>,
}

impl CreateMachine {
    fn validate(mut self) -> Result<Self, Error> {
        let mac = self.mac.as_bytes();
        if mac.len() != 17
            || !mac.iter().enumerate().all(|(i, b)| {
                if i % 3 == 2 {
                    *b == b':'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            return Err(Error::InvalidRequest);
        }
        self.mac.make_ascii_lowercase();
        if let Some(h) = &self.hostname
            && (!(1..=15).contains(&h.len())
                || h.starts_with('-')
                || h.ends_with('-')
                || h.bytes().all(|b| b.is_ascii_digit())
                || !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
        {
            return Err(Error::InvalidRequest);
        }
        if self
            .ip
            .is_some_and(|ip| ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast())
        {
            return Err(Error::InvalidRequest);
        }
        Ok(self)
    }
}

/// Implement in the host application. Enforce uniqueness and lease checks on create.
pub trait Machines: Clone + Send + Sync + 'static {
    /// Return up to count rows with id > after, ordered by ascending id.
    fn list(
        &self,
        after: i64,
        count: usize,
    ) -> impl Future<Output = Result<Vec<Machine>, Error>> + Send;
    fn find(&self, id: i64) -> impl Future<Output = Result<Option<Machine>, Error>> + Send;
    fn create(&self, input: CreateMachine) -> impl Future<Output = Result<Machine, Error>> + Send;
}

/// Register each method, path and required permission together. The host uses
/// the same registration to install its guard and describe the operation.
pub fn routes<S: Machines>(
    service: S,
    mut protect: impl FnMut(&str, &Method, &'static str, MethodRouter) -> MethodRouter,
) -> Router {
    let mut router = Router::new();
    macro_rules! register {
        ($method:ident, $path:literal, $permission:literal, $handler:ident) => {{
            let method = Method::$method;
            let filter = MethodFilter::try_from(method.clone()).expect("supported HTTP method");
            let route = on(filter, $handler::<S>).with_state(service.clone());
            router = router.route($path, protect($path, &method, $permission, route));
        }};
    }
    register!(GET, "/api/v2/machines", "machines:read", list);
    register!(POST, "/api/v2/machines", "machines:create", create);
    register!(GET, "/api/v2/machines/{id}", "machines:read", find);
    router
}

async fn list<S: Machines>(
    State(service): State<S>,
    query: Result<Query<Page>, QueryRejection>,
) -> Result<Json<MachineList>, Error> {
    let Query(page) = query.map_err(|_| Error::InvalidRequest)?;
    let limit = page.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) || page.after.is_some_and(|id| id < 1) {
        return Err(Error::InvalidRequest);
    }
    let mut items = service.list(page.after.unwrap_or(0), limit + 1).await?;
    let next_after = (items.len() > limit).then(|| items[limit - 1].id);
    items.truncate(limit);
    Ok(Json(MachineList { items, next_after }))
}

async fn find<S: Machines>(
    State(service): State<S>,
    path: Result<Path<i64>, PathRejection>,
) -> Result<Json<Machine>, Error> {
    let Path(id) = path.map_err(|_| Error::InvalidRequest)?;
    if id < 1 {
        return Err(Error::InvalidRequest);
    }
    service.find(id).await?.map(Json).ok_or(Error::NotFound)
}

async fn create<S: Machines>(
    State(service): State<S>,
    body: Result<Json<CreateMachine>, JsonRejection>,
) -> Result<impl IntoResponse, Error> {
    let Json(input) = body.map_err(|err| match err.status() {
        StatusCode::UNSUPPORTED_MEDIA_TYPE => Error::UnsupportedMediaType,
        StatusCode::PAYLOAD_TOO_LARGE => Error::TooLarge,
        _ => Error::InvalidRequest,
    })?;
    let machine = service.create(input.validate()?).await?;
    let location = format!("/api/v2/machines/{}", machine.id);
    Ok((
        StatusCode::CREATED,
        [(header::LOCATION, location)],
        Json(machine),
    ))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    InvalidRequest,
    HttpsRequired,
    Unauthorized,
    Forbidden,
    NotFound,
    Conflict,
    TooLarge,
    UnsupportedMediaType,
    InternalError,
}

#[derive(Serialize)]
struct ErrorBody {
    code: Error,
    message: &'static str,
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        use StatusCode as S;
        let (status, message) = match self {
            Self::InvalidRequest => (S::BAD_REQUEST, "Invalid request body, query or ID"),
            Self::HttpsRequired => (S::FORBIDDEN, "HTTPS required"),
            Self::Unauthorized => (S::UNAUTHORIZED, "Valid credentials required"),
            Self::Forbidden => (S::FORBIDDEN, "Access denied"),
            Self::NotFound => (S::NOT_FOUND, "Resource not found"),
            Self::Conflict => (S::CONFLICT, "Resource conflict"),
            Self::TooLarge => (S::PAYLOAD_TOO_LARGE, "Request body exceeds 2 MiB"),
            Self::UnsupportedMediaType => {
                (S::UNSUPPORTED_MEDIA_TYPE, "Expected a JSON content type")
            }
            Self::InternalError => (S::INTERNAL_SERVER_ERROR, "Internal server error"),
        };
        let mut response = (
            status,
            Json(ErrorBody {
                code: self,
                message,
            }),
        )
            .into_response();
        if status == S::UNAUTHORIZED {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                header::HeaderValue::from_static("Bearer"),
            );
        }
        response
    }
}
