use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get},
};
use parking_lot::Mutex;
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::{Semaphore, watch};
use tokio::time::{Instant, timeout_at};

use crate::SharedState;

pub(crate) const PATH: &str = "/api/v2/health";
const TTL: Duration = Duration::from_secs(5);
const ROUND_TIMEOUT: Duration = Duration::from_secs(2);
const PROBE_TIMEOUT: Duration = Duration::from_secs(1);
const CONFIG_TIMEOUT: Duration = Duration::from_millis(500);
const COMPONENTS: [&str; 9] = [
    "database",
    "storage",
    "boot-assets",
    "tftp",
    "iscsi",
    "dhcp",
    "dns",
    "https",
    "cluster",
];

pub(crate) fn routes(
    mut public: impl FnMut(&str, MethodRouter<SharedState>) -> MethodRouter<SharedState>,
) -> Router<SharedState> {
    let mut router = Router::new().route(PATH, public(PATH, get(get_health)));
    for name in COMPONENTS {
        let path = format!("{PATH}/{name}");
        let route = get(move |State(st): State<SharedState>| async move {
            snapshot(st).await.component_response(name)
        });
        router = router.route(&path, public(&path, route));
    }
    router
}

async fn snapshot(st: SharedState) -> Arc<Snapshot> {
    let cache = st.health.cache.clone();
    cache.get(move |deadline| probe(st, deadline)).await
}

async fn get_health(State(st): State<SharedState>) -> Response {
    let snapshot = snapshot(st).await;
    (
        snapshot.status,
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        snapshot.body.clone(),
    )
        .into_response()
}

#[derive(Default)]
pub(crate) struct Health {
    cache: Cache,
    database: BlockingProbe,
    storage: BlockingProbe,
    boot_assets: BlockingProbe,
}

#[derive(Clone, Default)]
struct Cache(Arc<Mutex<CacheState>>);

#[derive(Default)]
enum CacheState {
    #[default]
    Empty,
    Ready(Arc<Snapshot>),
    Refreshing(watch::Receiver<Option<Arc<Snapshot>>>),
}

struct Snapshot {
    status: StatusCode,
    body: Bytes,
    components: BTreeMap<&'static str, ComponentStatus>,
    expires: Instant,
}

impl Snapshot {
    fn component_response(&self, name: &str) -> Response {
        let status = self.components[name];
        let code = match status {
            ComponentStatus::Ok | ComponentStatus::Disabled => StatusCode::OK,
            ComponentStatus::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        };
        (
            code,
            [(header::CACHE_CONTROL, "no-store")],
            axum::Json(serde_json::json!({"status": status})),
        )
            .into_response()
    }

    fn new(report: Report) -> Self {
        Self {
            status: report.http_status(),
            body: serde_json::to_vec(&report)
                .expect("health report has string keys and enum values")
                .into(),
            components: report.components,
            expires: Instant::now() + TTL,
        }
    }
}

impl Cache {
    async fn get<F, Fut>(&self, refresh: F) -> Arc<Snapshot>
    where
        F: FnOnce(Instant) -> Fut + Send + 'static,
        Fut: Future<Output = Report> + Send + 'static,
    {
        let mut receiver = {
            let mut state = self.0.lock();
            match &*state {
                CacheState::Ready(snapshot) if snapshot.expires > Instant::now() => {
                    return snapshot.clone();
                }
                CacheState::Refreshing(receiver) => receiver.clone(),
                _ => {
                    let (sender, receiver) = watch::channel(None);
                    *state = CacheState::Refreshing(receiver.clone());
                    let cache = self.clone();
                    let deadline = Instant::now() + ROUND_TIMEOUT;
                    // The server owns this round. Losing an HTTP client does not cancel it.
                    tokio::spawn(async move {
                        let report = match tokio::spawn(async move {
                            timeout_at(deadline, refresh(deadline)).await
                        })
                        .await
                        {
                            Ok(Ok(report)) => report,
                            Ok(Err(_)) => {
                                tracing::warn!("health probe round timed out");
                                Report::unavailable()
                            }
                            Err(err) => {
                                tracing::warn!(%err, "health probe round failed");
                                Report::unavailable()
                            }
                        };
                        let snapshot = Arc::new(Snapshot::new(report));
                        *cache.0.lock() = CacheState::Ready(snapshot.clone());
                        sender.send_replace(Some(snapshot));
                    });
                    receiver
                }
            }
        };
        match receiver.wait_for(Option::is_some).await {
            Ok(value) => value.as_ref().unwrap().clone(),
            Err(_) => Arc::new(Snapshot::new(Report::unavailable())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum ComponentStatus {
    Ok,
    Unavailable,
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Status {
    Ok,
    Degraded,
    Unavailable,
}

#[derive(Debug, Serialize)]
struct Report {
    status: Status,
    components: BTreeMap<&'static str, ComponentStatus>,
}

impl Report {
    fn collect(
        components: [(&'static str, ComponentStatus, bool); COMPONENTS.len()],
        database_boots_from_cache: bool,
    ) -> Self {
        let mut status = Status::Ok;
        for (name, state, required) in components {
            if state == ComponentStatus::Unavailable {
                if required && !(name == "database" && database_boots_from_cache) {
                    status = Status::Unavailable;
                    break;
                }
                status = Status::Degraded;
            }
        }
        Self {
            status,
            components: components
                .into_iter()
                .map(|(name, state, _)| (name, state))
                .collect(),
        }
    }

    fn http_status(&self) -> StatusCode {
        match self.status {
            Status::Ok | Status::Degraded => StatusCode::OK,
            Status::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        }
    }

    fn unavailable() -> Self {
        Self::collect(
            COMPONENTS.map(|name| (name, ComponentStatus::Unavailable, true)),
            false,
        )
    }
}

/// A timed-out filesystem or SQLite operation might still be running. Its slot
/// stays occupied until it returns, even if subsequent HTTP rounds time out.
struct BlockingProbe(Arc<Semaphore>);

impl Default for BlockingProbe {
    fn default() -> Self {
        Self(Arc::new(Semaphore::new(1)))
    }
}

impl BlockingProbe {
    async fn run<T, F>(&self, deadline: Instant, work: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, String> + Send + 'static,
    {
        let permit = self
            .0
            .clone()
            .try_acquire_owned()
            .map_err(|_| "previous probe is still running".to_owned())?;
        let mut task = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            if Instant::now() >= deadline {
                return Err("probe deadline exceeded".into());
            }
            work()
        });
        match timeout_at(deadline, &mut task).await {
            Ok(result) => result.map_err(|err| err.to_string())?,
            Err(_) => {
                task.abort();
                Err("probe deadline exceeded".into())
            }
        }
    }
}

async fn bounded<F, T>(deadline: Instant, work: F) -> Result<T, String>
where
    F: Future<Output = Result<T, String>>,
{
    timeout_at(deadline, work)
        .await
        .map_err(|_| "probe deadline exceeded".to_owned())?
}

fn observed<T>(module: &'static str, result: Result<T, String>) -> ComponentStatus {
    match result {
        Ok(_) => ComponentStatus::Ok,
        Err(reason) => {
            tracing::debug!(module, %reason, "health check unavailable");
            ComponentStatus::Unavailable
        }
    }
}

fn listener_status(running: bool) -> ComponentStatus {
    if running {
        ComponentStatus::Ok
    } else {
        ComponentStatus::Unavailable
    }
}

const CONFIG_KEYS: &[&str] = &[
    "dhcp_mode",
    "dhcp_server_ip",
    "dns_mode",
    "https",
    "ipxe_signed",
    "volumes",
    "games_disks",
    "diskless_goldens",
    "golden_volume",
];

struct Settings {
    values: HashMap<String, String>,
    images: Vec<crate::db::Image>,
}

impl Settings {
    fn load(st: &SharedState) -> Result<Self, String> {
        let (values, images) = st.db.health_inputs(CONFIG_KEYS)?;
        Ok(Self { values, images })
    }

    fn get<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.values.get(key).map_or(default, String::as_str)
    }

    fn list<T: DeserializeOwned>(&self, key: &str) -> Result<Vec<T>, String> {
        serde_json::from_str(self.get(key, "[]")).map_err(|err| format!("{key}: {err}"))
    }
}

async fn probe(st: SharedState, deadline: Instant) -> Report {
    let (tftp, dhcp) = crate::dhcp::listeners(&st);
    let independent_deadline = deadline.min(Instant::now() + PROBE_TIMEOUT);
    let (iscsi, configured) = tokio::join!(
        bounded(independent_deadline, crate::iscsi::health()),
        configured_probes(&st, deadline, dhcp),
    );
    let cluster =
        crate::cluster::peers_healthy().map_or(ComponentStatus::Disabled, listener_status);
    let configured = match configured {
        Ok(configured) => configured,
        Err(reason) => {
            let mut report = Report::unavailable();
            report.components.insert("cluster", cluster);
            report.components.insert("tftp", listener_status(tftp));
            report.components.insert("iscsi", observed("iscsi", iscsi));
            if crate::tls::health_port() == 0 {
                report.components.insert("https", ComponentStatus::Disabled);
            }
            tracing::debug!(%reason, "health could not read configuration");
            return report;
        }
    };
    let (iscsi, iscsi_required) = iscsi_status(configured.iscsi_required, iscsi);
    Report::collect(
        [
            ("database", ComponentStatus::Ok, true),
            ("storage", configured.storage, true),
            ("boot-assets", configured.boot_assets, true),
            ("tftp", listener_status(tftp), true),
            ("iscsi", iscsi, iscsi_required),
            ("dhcp", configured.dhcp, configured.dhcp_required),
            ("dns", configured.dns, configured.dns_required),
            ("https", configured.https, configured.https_required),
            ("cluster", cluster, false),
        ],
        // The SQLite backend does not have an independent boot configuration cache.
        false,
    )
}

struct ConfiguredProbes {
    iscsi_required: Result<bool, String>,
    storage: ComponentStatus,
    boot_assets: ComponentStatus,
    dhcp: ComponentStatus,
    dhcp_required: bool,
    dns: ComponentStatus,
    dns_required: bool,
    https: ComponentStatus,
    https_required: bool,
}

async fn configured_probes(
    st: &SharedState,
    deadline: Instant,
    dhcp_running: bool,
) -> Result<ConfiguredProbes, String> {
    let db = st.clone();
    let settings = st
        .health
        .database
        .run(deadline.min(Instant::now() + CONFIG_TIMEOUT), move || {
            Settings::load(&db)
        })
        .await?;
    let settings = Arc::new(settings);
    let storage_input = settings.clone();
    let boot_input = settings.clone();
    let probe_deadline = deadline.min(Instant::now() + PROBE_TIMEOUT);
    let (storage_result, boot_result, (dns, dns_required), (https, https_required)) = tokio::join!(
        st.health.storage.run(probe_deadline, move || storage(
            &storage_input,
            &crate::images_dir()
        )),
        st.health
            .boot_assets
            .run(probe_deadline, move || boot_assets(
                &boot_input,
                crate::tftp_dir()
            )),
        dns(&settings, probe_deadline),
        https(&settings, probe_deadline),
    );
    let (dhcp, dhcp_required) = dhcp_status(
        settings.get("dhcp_mode", "off"),
        crate::cluster::secondary(),
        dhcp_running,
    );
    let iscsi_required = iscsi_required(&settings);
    Ok(ConfiguredProbes {
        iscsi_required,
        storage: observed("storage", storage_result),
        boot_assets: observed("boot-assets", boot_result),
        dhcp,
        dhcp_required,
        dns,
        dns_required,
        https,
        https_required,
    })
}

fn dhcp_status(mode: &str, secondary: bool, running: bool) -> (ComponentStatus, bool) {
    if !matches!(mode, "full" | "off") {
        return (ComponentStatus::Unavailable, true);
    }
    if crate::dhcp::needs_listener(secondary, mode) {
        (listener_status(running), true)
    } else {
        (ComponentStatus::Disabled, false)
    }
}

fn iscsi_status(
    required: Result<bool, String>,
    probe: Result<(), String>,
) -> (ComponentStatus, bool) {
    match required {
        Ok(false) => (ComponentStatus::Disabled, false),
        Ok(true) => (observed("iscsi", probe), true),
        Err(reason) => (observed::<()>("iscsi", Err(reason)), true),
    }
}

fn iscsi_required(settings: &Settings) -> Result<bool, String> {
    let games = settings.list::<crate::games::Disk>("games_disks")?;
    let goldens = settings.list::<crate::diskless::Golden>("diskless_goldens")?;
    Ok(!games.is_empty()
        || !goldens.is_empty()
        || settings.images.iter().any(|img| img.os == "linux"))
}

async fn dns(settings: &Settings, deadline: Instant) -> (ComponentStatus, bool) {
    match settings.get("dns_mode", "off") {
        "off" => (ComponentStatus::Disabled, false),
        "on" => match settings.get("dhcp_server_ip", "").trim().parse() {
            Ok(ip) => (
                observed("dns", bounded(deadline, crate::dns::health(ip)).await),
                false,
            ),
            Err(_) => (ComponentStatus::Unavailable, true),
        },
        _ => (ComponentStatus::Unavailable, true),
    }
}

async fn https(settings: &Settings, deadline: Instant) -> (ComponentStatus, bool) {
    let port = crate::tls::health_port();
    if port == 0 {
        return (ComponentStatus::Disabled, false);
    }
    match settings.get("https", "on") {
        "off" => (ComponentStatus::Disabled, false),
        "on" => (
            observed("https", bounded(deadline, crate::tls::health(port)).await),
            false,
        ),
        _ => (ComponentStatus::Unavailable, true),
    }
}

fn storage(settings: &Settings, images: &Path) -> Result<(), String> {
    std::fs::read_dir(images).map_err(|err| format!("{}: {err}", images.display()))?;
    for volume in settings.list::<crate::volumes::Volume>("volumes")? {
        if !crate::volumes::mounted_or_folder(&volume) {
            return Err(format!("volume {} is not mounted or available", volume.id));
        }
        std::fs::read_dir(&volume.path).map_err(|err| format!("volume {}: {err}", volume.id))?;
    }
    Ok(())
}

fn check_file(path: &Path) -> Result<(), String> {
    let readable = || -> io::Result<()> {
        if !std::fs::metadata(path)?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        std::fs::File::open(path)?.read_exact(&mut [0])
    };
    readable().map_err(|err| format!("{}: {err}", path.display()))
}

fn boot_assets(settings: &Settings, boot: &Path) -> Result<(), String> {
    let signed = match settings.get("ipxe_signed", "0") {
        "0" => false,
        "1" => true,
        _ => return Err("invalid Secure Boot client setting".into()),
    };
    let loaders = ["ipxe/snponly.efi", "ipxe/undionly.kpxe"];
    let signed_loaders = ["ipxe/signed/snponly-shim.efi", "ipxe/signed/snponly.efi"];
    for name in loaders
        .into_iter()
        .chain(signed_loaders.into_iter().filter(|_| signed))
    {
        if !crate::assets::has(name) || crate::assets::bytes(name).is_empty() {
            return Err(format!("{name} is missing or empty"));
        }
    }
    if settings.images.iter().any(|img| img.os == "windows") {
        for file in ["vmlinuz", "stage.img"] {
            check_file(&boot.join("broom-stage").join(file))?;
        }
    }
    for image in &settings.images {
        if !crate::images::valid_name(&image.name) {
            return Err("invalid published image name".into());
        }
        match image.os.as_str() {
            "linux" => {
                let dir = boot.join("broom").join(&image.name);
                for file in ["vmlinuz", "initrd.img"] {
                    check_file(&dir.join(file))?;
                }
            }
            "windows" => {
                if crate::goldenram::served_id(&image.name).is_none() {
                    return Err(format!("golden {} is not served", image.name));
                }
                let dir = boot.join("broom-win").join(&image.name);
                for file in crate::winstage::GOLDEN_FILES {
                    check_file(&dir.join(file))?;
                }
                check_file(&dir.join("files.sha256"))?;
                check_file(&dir.join("golden.sha256"))?;
            }
            os => return Err(format!("unknown published image OS {os}")),
        }
    }
    let goldens = settings.list::<crate::diskless::Golden>("diskless_goldens")?;
    if goldens.iter().any(|golden| !golden.groups.is_empty()) {
        let volume = settings.get("golden_volume", "");
        let root = if volume.is_empty() {
            crate::home().to_path_buf()
        } else {
            settings
                .list::<crate::volumes::Volume>("volumes")?
                .into_iter()
                .find(|entry| entry.id == volume)
                .ok_or("configured golden volume not found")?
                .path
        };
        for golden in goldens.iter().filter(|golden| !golden.groups.is_empty()) {
            if !crate::images::valid_name(&golden.name) {
                return Err("invalid diskless golden name".into());
            }
            check_file(&root.join("goldens").join(&golden.name).join("golden.img"))?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../tests/unit/health.rs"]
mod tests;
