// disks.rs — a client machine's local disks. The stage reports them at every boot (POST /api/disks/report) and gets
// back what the server decided: which disk is the Broom disk (chosen on the web, by a stable disk id — sda / nvme0n1
// names change between boots) and whether the machine's other disks are hidden from the guest. Kept in the config
// table, one key per registered machine ("disks:<mac>"): a room booting at once writes many keys, never one shared
// value.
// Hidden = offline in Windows (broom-watch.ps1) / removed from the kernel on a Linux image (the iSCSI hook): keeps
// the guest's writes off a disk that would keep them across boots. Not a security boundary: the guest is an admin.
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, OpenApi, ToSchema};

use crate::SharedState;
use crate::api::{ApiError, bad, ise, ok};

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/api/disks/report", post(report))
        .route("/api/disks", get(list))
        .route("/api/disks/broom", post(set_broom))
        .route("/api/disks/hide", post(set_hide))
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, ToSchema)]
pub struct Disk {
    /// Stable id: WWN, else serial (udev), else "<dev>-<sectors>".
    pub id: String,
    pub dev: String,
    pub size: u64,
    pub model: String,
    /// Holds the Broom partitions now.
    pub broom: bool,
}

#[derive(Serialize, Deserialize, Default)]
struct Entry {
    /// Unix time of the last report.
    #[serde(default)]
    seen: u64,
    #[serde(default)]
    disks: Vec<Disk>,
    /// Disk id chosen on the web as the Broom disk.
    #[serde(default)]
    broom: Option<String>,
    /// Hide the other disks: Some = set for this machine, None = as its group.
    #[serde(default)]
    hide: Option<bool>,
}

fn key(mac: &str) -> String {
    format!("disks:{}", mac.to_lowercase())
}

fn load(st: &SharedState, mac: &str) -> Entry {
    serde_json::from_str(&st.db.get_config(&key(mac), "{}")).unwrap_or_default()
}

/// The machine's entry changed as one step: a boot's report and an admin's choice at the same moment both land.
fn edit<R>(
    st: &SharedState,
    mac: &str,
    f: impl FnOnce(&mut Entry) -> Result<R, ApiError>,
) -> Result<R, ApiError> {
    crate::db::edit_json(&*st.db, &key(mac), f).map_err(ise)?
}

/// The stage's lines `<id> <bytes> <broom 0|1> <dev> <model…>`; malformed lines skipped, at most 32 disks.
pub fn parse_report(body: &str) -> Vec<Disk> {
    let id_ok = |s: &str| {
        !s.is_empty()
            && s.len() <= 128
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c))
    };
    body.lines()
        .filter_map(|l| {
            let mut f = l.split_whitespace();
            let (id, size, broom, dev) = (f.next()?, f.next()?, f.next()?, f.next()?);
            let model: String = f
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .filter(|c| !c.is_control())
                .take(64)
                .collect();
            if !id_ok(id) || !id_ok(dev) {
                return None;
            }
            Some(Disk {
                id: id.to_string(),
                dev: dev.to_string(),
                size: size.parse().ok()?,
                model,
                broom: broom == "1",
            })
        })
        .take(32)
        .collect()
}

pub fn hidden_groups(st: &SharedState) -> Vec<String> {
    serde_json::from_str(&st.db.get_config("hide_disks_groups", "[]")).unwrap_or_default()
}

/// Hide the other disks of machine `mac`: its own setting, else its group's.
pub fn hide_for(st: &SharedState, mac: &str) -> bool {
    load(st, mac).hide.unwrap_or_else(|| group_hides(st, mac))
}

fn group_hides(st: &SharedState, mac: &str) -> bool {
    let grp = crate::machines::by_mac(st, mac)
        .ok()
        .flatten()
        .and_then(|m| m.grp);
    grp.is_some_and(|g| hidden_groups(st).iter().any(|h| h.eq_ignore_ascii_case(&g)))
}

/// A report for `mac` came from that machine: `arp` is the network card behind the address it came from. None: from
/// behind a router, where it cannot be seen.
fn from_itself(mac: &str, arp: Option<&str>) -> bool {
    arp.is_none_or(|a| a.eq_ignore_ascii_case(mac))
}

/// A machine reports once at every start: more than one a minute only fills the database.
const REPORT_S: u64 = 60;

/// Keep what machine `mac` reported. → its chosen disk, and whether the others are hidden.
fn keep(
    st: &SharedState,
    mac: &str,
    disks: Vec<Disk>,
    now: u64,
) -> Result<(Option<String>, Option<bool>), ApiError> {
    let e = load(st, mac);
    if now.abs_diff(e.seen) < REPORT_S {
        return Ok((e.broom, e.hide));
    }
    edit(st, mac, |e| {
        e.disks = disks;
        e.seen = now;
        Ok((e.broom.clone(), e.hide))
    })
}

#[derive(Deserialize, IntoParams)]
struct MacQ {
    mac: String,
}

/// POST /api/disks/report?mac= (public: the Windows stage, every boot) — body: its disks, one per line. Answers
/// `broom=<id>` (the disk chosen on the web, empty = none) and `hide=0|1`. Kept only from the machine itself.
#[utoipa::path(post, path = "/api/disks/report", tag = "Disks", params(MacQ), request_body(content = String, content_type = "text/plain", description = "The disks, one per line"), responses((status = 200, description = "`broom=<id>` and `hide=0|1`", body = String, content_type = "text/plain"), (status = 400, description = "Bad MAC", body = String, content_type = "text/plain")))]
async fn report(
    State(st): State<SharedState>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    Query(q): Query<MacQ>,
    body: String,
) -> Result<String, ApiError> {
    let mac = crate::devices::norm_mac(&q.mac).ok_or_else(|| bad("bad mac"))?;
    // Open to anyone: only a registered machine is stored (made-up MACs can't grow the table); any other one gets
    // the defaults — no Broom disk chosen, nothing hidden.
    let registered = crate::machines::by_mac(&st, &mac)?.is_some();
    let ip = peer.ip().to_canonical().to_string();
    if !registered || !from_itself(&mac, crate::license::arp_mac(&ip).as_deref()) {
        return Ok("broom=\nhide=0\n".into());
    }
    let (broom, hide) = keep(&st, &mac, parse_report(&body), crate::now_secs())?;
    Ok(format!(
        "broom={}\nhide={}\n",
        broom.as_deref().unwrap_or(""),
        hide.unwrap_or_else(|| group_hides(&st, &mac)) as u8
    ))
}

/// GET /api/disks?mac= — the machine's disks as last reported + its settings.
#[utoipa::path(get, path = "/api/disks", tag = "Disks", params(MacQ), responses((status = 200, description = "`{disks, seen, broom, hide, group_hide}`", body = serde_json::Value)))]
async fn list(State(st): State<SharedState>, Query(q): Query<MacQ>) -> Json<serde_json::Value> {
    let e = load(&st, &q.mac);
    Json(serde_json::json!({
        "disks": e.disks, "seen": e.seen, "broom": e.broom,
        "hide": e.hide, "group_hide": group_hides(&st, &q.mac),
    }))
}

#[derive(Deserialize, ToSchema)]
struct BroomReq {
    mac: String,
    id: String,
}

/// POST /api/disks/broom {mac, id} — make disk `id` the machine's Broom disk at its next boot (WIPES it; the old one
/// loses its Broom partitions). A registered machine and a disk it reported only.
#[utoipa::path(post, path = "/api/disks/broom", tag = "Disks", request_body = BroomReq, responses((status = 200, body = crate::openapi::Done), (status = 400, description = "The machine is not registered, or has not reported that disk", body = String, content_type = "text/plain")))]
async fn set_broom(
    State(st): State<SharedState>,
    Json(b): Json<BroomReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let m = crate::machines::by_mac(&st, &b.mac)?
        .ok_or_else(|| bad("register the machine first (Machines page)"))?;
    let d = edit(&st, &b.mac, |e| {
        let d = e
            .disks
            .iter()
            .find(|d| d.id == b.id)
            .cloned()
            .ok_or_else(|| bad("this machine has not reported that disk"))?;
        e.broom = Some(b.id.clone());
        Ok(d)
    })?;
    tracing::warn!(
        "disks: {} — Broom disk set to {} ({} {} GB): it is ERASED at the next boot",
        crate::machines::who(&m),
        d.dev,
        d.model,
        d.size >> 30
    );
    Ok(ok())
}

#[derive(Deserialize, ToSchema)]
struct HideReq {
    mac: String,
    /// None = as its group.
    hide: Option<bool>,
}

/// POST /api/disks/hide {mac, hide: true|false|null}.
#[utoipa::path(post, path = "/api/disks/hide", tag = "Disks", request_body = HideReq, responses((status = 200, body = crate::openapi::Done), (status = 400, description = "Bad MAC", body = String, content_type = "text/plain")))]
async fn set_hide(
    State(st): State<SharedState>,
    Json(b): Json<HideReq>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mac = crate::devices::norm_mac(&b.mac).ok_or_else(|| bad("bad mac"))?;
    edit(&st, &mac, |e| {
        e.hide = b.hide;
        Ok(())
    })?;
    Ok(ok())
}

/// This module's routes for the OpenAPI document (openapi.rs).
#[derive(OpenApi)]
#[openapi(paths(report, list, set_broom, set_hide))]
struct Api;

pub(crate) fn openapi() -> utoipa::openapi::OpenApi {
    Api::openapi()
}

#[cfg(test)]
#[path = "../tests/unit/disks.rs"]
mod tests;
