// drivers.rs — custom Windows driver packages (VGA, LAN, audio…) installed once into each machine's driver layer.
// Upload: a .zip of an EXTRACTED driver folder (at least one .inf) → <home>/tftp/broom-drivers/<name>.tar.gz
// (the stage has tar/gzip, no unzip) + the hardware IDs read from its .inf files.
// Stage, every boot: POST /api/drivers/for?mac= (body = its PCI/USB IDs) → "name sha256" lines of the packages
// for this machine: a hardware ID matches, the package targets its group, or it is ticked "all machines".
// broom-bootorder.ps1 (scripts/, handed to the client by the stage) pnputil-installs them when the stage asks
// (drvinstall.txt): into the base being built, or once into a driver layer over it (drvs.vhdx) that every later boot
// keeps — a new or updated package needs no new base.
// "Common network cards": one button fetches the packages of NIC_PACKAGES from Microsoft's Update Catalog into the library.
use axum::{
    Json, Router,
    body::Body,
    extract::{DefaultBodyLimit, Query, State},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::Deserialize;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::SharedState;
use crate::api::{ApiError, bad, ise};
use crate::db::Driver;
use crate::images::{CHUNK_MAX, valid_name, write_chunk};

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/api/drivers", get(list))
        .route("/api/drivers/upload-start", post(upload_start))
        .route(
            "/api/drivers/upload-chunk",
            put(upload_chunk).layer(DefaultBodyLimit::max(CHUNK_MAX)),
        )
        .route("/api/drivers/upload-done", post(upload_done))
        .route("/api/drivers/nic-common", post(nic_common))
        .route("/api/drivers/targets", post(set_targets))
        .route("/api/drivers/delete", post(delete))
        .route("/api/drivers/for", post(for_machine))
}

// Distinct prefixes so a package named e.g. "up-foo" can't collide with the upload/extract dir of "foo"
// (both names are valid_name, so a shared prefix would overlap).
fn upload_dir(name: &str) -> PathBuf {
    crate::work_dir().join(format!("drvup.{name}"))
}

/// What the stage downloads: /tftp/broom-drivers/<name>.tar.gz.
pub(crate) fn tar_path(name: &str) -> PathBuf {
    crate::tftp_dir()
        .join("broom-drivers")
        .join(format!("{name}.tar.gz"))
}

/// .inf text: UTF-16 LE/BE when it has a BOM (NVIDIA/AMD ship those), else UTF-8/ANSI.
fn inf_text(b: &[u8]) -> String {
    let utf16 = |le: bool| {
        let u: Vec<u16> = b[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&c| {
                if le {
                    u16::from_le_bytes(c)
                } else {
                    u16::from_be_bytes(c)
                }
            })
            .collect();
        String::from_utf16_lossy(&u)
    };
    match b {
        [0xFF, 0xFE, ..] => utf16(true),
        [0xFE, 0xFF, ..] => utf16(false),
        _ => String::from_utf8_lossy(b).into_owned(),
    }
}

/// Hardware IDs an .inf supports: `PCI\VEN_xxxx&DEV_yyyy`, `USB\VID_xxxx&PID_yyyy` (upper-case; suffixes like
/// &SUBSYS/&REV dropped — the stage reports vendor+device only).
fn inf_hwids(text: &str) -> BTreeSet<String> {
    let t = text.to_ascii_uppercase();
    let hex4 = |s: &str| s.len() >= 4 && s.as_bytes()[..4].iter().all(u8::is_ascii_hexdigit);
    let mut out = BTreeSet::new();
    for (pre, mid) in [("PCI\\VEN_", "&DEV_"), ("USB\\VID_", "&PID_")] {
        let mut rest = t.as_str();
        while let Some(i) = rest.find(pre) {
            rest = &rest[i + pre.len()..];
            if hex4(rest) && rest[4..].starts_with(mid) && hex4(&rest[4 + mid.len()..]) {
                out.insert(format!(
                    "{pre}{}{mid}{}",
                    &rest[..4],
                    &rest[4 + mid.len()..4 + mid.len() + 4]
                ));
            }
        }
    }
    out
}

/// A network-card driver: its .inf's [Version] says Class=Net (or the Net class GUID).
pub(crate) fn inf_is_net(text: &str) -> bool {
    text.lines().any(|l| {
        let l: String = l
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_ascii_lowercase();
        l == "class=net" || l.starts_with("classguid={4d36e972-e325-11ce-bfc1-08002be10318}")
    })
}

/// Packages already checked for a network-card .inf, by sha256 (a package's files never change under one sha256).
static NET: std::sync::LazyLock<parking_lot::Mutex<HashMap<String, bool>>> =
    std::sync::LazyLock::new(Default::default);

/// Package `d` holds a network-card driver (read from its tar.gz once). Blocking.
pub(crate) fn is_net(d: &Driver) -> bool {
    if let Some(&v) = NET.lock().get(&d.sha256) {
        return v;
    }
    let v = crate::archive::tar_gz_files(&tar_path(&d.name)).is_ok_and(|files| {
        files
            .iter()
            .any(|(p, b)| p.to_ascii_lowercase().ends_with(".inf") && inf_is_net(&inf_text(b)))
    });
    NET.lock().insert(d.sha256.clone(), v);
    v
}

/// The network-card packages of the library (Add hardware: into Windows PE, and into the golden). Blocking.
pub(crate) fn net_drivers(st: &SharedState) -> Vec<Driver> {
    st.db
        .drivers()
        .unwrap_or_default()
        .into_iter()
        .filter(is_net)
        .collect()
}

/// `PCI\VEN_xxxx&DEV_yyyy` of a full hardware ID (`…&SUBSYS_…&REV_…`), upper-case; None for anything else.
pub(crate) fn ven_dev(id: &str) -> Option<String> {
    let u = id.to_ascii_uppercase();
    let set = inf_hwids(&u);
    set.into_iter().next().filter(|s| u.starts_with(s.as_str()))
}

/// The packages whose .inf names one of `hwids` (a card's hardware IDs, as Windows reports them).
pub(crate) fn matching<'a>(drivers: &'a [Driver], hwids: &[String]) -> Vec<&'a Driver> {
    let want: BTreeSet<String> = hwids.iter().filter_map(|h| ven_dev(h)).collect();
    drivers
        .iter()
        .filter(|d| d.hwids.iter().any(|x| want.contains(x)))
        .collect()
}

/// A Windows PE bundle: (the packages' names + sha256s it was built from, the tar).
type Bundle = (String, std::sync::Arc<Vec<u8>>);

/// The last Windows PE bundle built.
static BUNDLE: std::sync::LazyLock<parking_lot::Mutex<Option<Bundle>>> =
    std::sync::LazyLock::new(Default::default);

/// Every network-card package as one plain tar for Windows PE (Add hardware): `<package>/<its files>`. broom-report.exe
/// unpacks it and loads each .inf (drvload) before it looks for the network, so a card Windows PE has no driver for
/// can still report. None = no network-card package in the library. Built again only when the packages change.
/// Blocking.
pub(crate) fn winpe_bundle(st: &SharedState) -> Result<Option<std::sync::Arc<Vec<u8>>>, String> {
    let mut nets = net_drivers(st);
    if nets.is_empty() {
        return Ok(None);
    }
    nets.sort_by(|a, b| a.name.cmp(&b.name));
    let key: String = nets
        .iter()
        .map(|d| format!("{}:{} ", d.name, d.sha256))
        .collect();
    if let Some((k, b)) = BUNDLE.lock().as_ref()
        && *k == key
    {
        return Ok(Some(b.clone()));
    }
    let mut files = Vec::new();
    for d in &nets {
        for (p, b) in crate::archive::tar_gz_files(&tar_path(&d.name))? {
            files.push((format!("{}/{p}", d.name), b));
        }
    }
    let b = std::sync::Arc::new(crate::archive::tar(&files)?);
    tracing::info!(
        "add hardware: {} network-card package(s) for Windows PE, {:.1} MB",
        nets.len(),
        b.len() as f64 / 1e6
    );
    *BUNDLE.lock() = Some((key, b.clone()));
    Ok(Some(b))
}

/// The packages `names` as one tar, a folder each (Add hardware: what the job's VM downloads and unpacks with
/// Windows' tar.exe). A package that is gone is an error. Blocking.
pub(crate) fn bundle_of(names: &[String]) -> Result<Vec<u8>, String> {
    let mut files = Vec::new();
    for name in names {
        for (p, b) in crate::archive::tar_gz_files(&tar_path(name))? {
            files.push((format!("{name}/{p}"), b));
        }
    }
    crate::archive::tar(&files)
}

/// Packages one machine gets: a hardware ID matches, the package targets its group, or "all machines".
pub(crate) fn pick<'a>(
    drivers: &'a [Driver],
    hw: &BTreeSet<String>,
    grp: Option<&str>,
) -> Vec<&'a Driver> {
    drivers
        .iter()
        .filter(|d| {
            d.all_machines
                || grp.is_some_and(|g| d.groups.iter().any(|x| x.eq_ignore_ascii_case(g)))
                || d.hwids.iter().any(|id| hw.contains(id))
        })
        .collect()
}

/// Group names: letters/digits/_/-, max 32. Shared with the Machines page.
pub(crate) fn group_ok(g: &str) -> bool {
    (1..=32).contains(&g.len())
        && g.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// A package as the library stores it: (sha256, size, hardware IDs, .inf count).
type Packed = (String, u64, Vec<String>, usize);

/// The uploaded zip → tar.gz for the stage + hardware IDs. Blocking.
fn process(name: &str) -> Result<Packed, String> {
    let up = upload_dir(name);
    let zip = crate::golden::walk(&up)
        .into_iter()
        .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")))
        .ok_or("upload a .zip of the extracted driver folder")?;
    let ex = crate::work_dir().join(format!("drvex.{name}"));
    let _ = std::fs::remove_dir_all(&ex);
    let r = crate::golden::unzip(&zip, &ex).and_then(|()| pack(name, &ex));
    let _ = std::fs::remove_dir_all(&ex);
    let _ = std::fs::remove_dir_all(&up);
    r
}

/// The extracted driver folder `ex` → the library's <name>.tar.gz + its hardware IDs. Blocking.
fn pack(name: &str, ex: &Path) -> Result<Packed, String> {
    let infs: Vec<PathBuf> = crate::golden::walk(ex)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("inf")))
        .collect();
    if infs.is_empty() {
        return Err("no .inf file in the zip — upload an extracted driver folder, not a vendor installer (.exe)".into());
    }
    let mut ids = BTreeSet::new();
    for inf in &infs {
        ids.extend(inf_hwids(&inf_text(
            &std::fs::read(inf).map_err(|e| format!("{}: {e}", inf.display()))?,
        )));
    }
    let tar = tar_path(name);
    std::fs::create_dir_all(tar.parent().unwrap()).map_err(|e| e.to_string())?;
    let tmp = tar.with_extension("tmp");
    if let Err(e) = crate::archive::tar_gz(ex, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("packing the driver: {e}"));
    }
    std::fs::rename(&tmp, &tar).map_err(|e| e.to_string())?;
    let sha =
        crate::hash::file_hash(&tar.to_string_lossy()).ok_or("sha256 of the package failed")?;
    let size = std::fs::metadata(&tar).map_err(|e| e.to_string())?.len();
    Ok((sha, size, ids.into_iter().collect(), infs.len()))
}

// ---------- common network cards ----------

/// A signed network-card driver in Microsoft's Update Catalog, pinned by the sha256 of its .cab. Fetched by the server
/// that wants it, never shipped with Broom: the vendors' files do not allow passing them on.
struct NicPackage {
    /// Its name in the library.
    name: &'static str,
    /// Its update ID in the catalog: asked for the file's address when `path` no longer answers.
    update: &'static str,
    sha256: &'static str,
    /// Its path on CATALOG_FILES.
    path: &'static str,
}

const CATALOG_FILES: &str = "https://catalog.s.download.windowsupdate.com/";
const CATALOG: &str = "https://www.catalog.update.microsoft.com/DownloadDialog.aspx";

/// To move to a newer driver: search the Update Catalog for the card's PCI\VEN_…&DEV_…, take a package whose .inf names
/// the chip without a SUBSYS (any board, not one PC maker's), and put its update ID, .cab address and sha256 here.
const NIC_PACKAGES: &[NicPackage] = &[
    // Realtek RTL8111/8168, 8125, 8126, 8127, Windows 10 and 11 (10.80.407.2026).
    NicPackage {
        name: "nic-realtek",
        update: "4a9f6718-a7f9-4e6e-9fa9-ed3daeae02c3",
        sha256: "b5b7ace9d8b7ab59811cbdf0f211e65761672bef1091928b92b53e8236e9ce83",
        path: "c/msdownload/update/driver/drvs/2026/12/9cef6314-6036-4d80-8392-3ddd30e69cd6_dd1f89c6e5a8f53d995230b582dc55ba87db855f.cab",
    },
    // Intel I217, I218, I219, Windows 10 1809 and later (12.19.2.69).
    NicPackage {
        name: "nic-intel-i219",
        update: "7aff23ed-4cc6-4572-bcb4-b3975f54d11b",
        sha256: "b4d8f496796667bfedc2fe196485904b37cfa0b3242b259c13ffa1e65cfe7fcf",
        path: "d/msdownload/update/driver/drvs/2026/10/ed9e2c55-ef69-4fd2-b58b-3d6a285e5e33_5a1c4f057b2fb26735579312e1cb773ded31cc9f.cab",
    },
    // Intel I225, I226, Windows 10 1809 and later (1.1.4.45).
    NicPackage {
        name: "nic-intel-i226-win10",
        update: "0a3d1023-a4ed-4be8-a883-ddbe459562d4",
        sha256: "64f96b733c57317122433d6e956e19af9793a827a03f66cf22a1b465132b7070",
        path: "d/msdownload/update/driver/drvs/2025/03/feb4cd83-9ec0-45a9-b43c-710ae8d13101_ad2f08d91ffd5f98d85b806ee0030ccad3fb11c5.cab",
    },
    // Intel I225, I226, Windows 11 (2.1.5.15).
    NicPackage {
        name: "nic-intel-i226-win11",
        update: "fb91283a-9f24-4f9c-98ae-b905123a372c",
        sha256: "7abdc0ebcf2b7c9b3809d0336e265dabc038c020b6d4a40d43ed8de1d1bff70f",
        path: "c/msdownload/update/driver/drvs/2026/12/285abd66-6ec3-4f37-90d3-a47b89127382_e89f420c6713225bc8872336cfa31adf6681dce6.cab",
    },
];

/// The .cab of `p`, checked against its sha256. The file moved or its address is gone: the catalog is asked where it is
/// now. Blocking.
fn fetch_nic(p: &NicPackage) -> Result<Vec<u8>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(45)))
        .build()
        .into();
    let get = |url: &str| -> Result<Vec<u8>, String> {
        let cab = agent
            .get(url)
            .call()
            .and_then(|r| {
                r.into_body()
                    .into_with_config()
                    .limit(32 << 20)
                    .read_to_vec()
            })
            .map_err(|e| format!("{}: download from Microsoft: {e}", p.name))?;
        check_sha(p, &cab)?;
        Ok(cab)
    };
    get(&format!("{CATALOG_FILES}{}", p.path)).or_else(|e| {
        tracing::warn!("{e} - asking the Update Catalog where the file is now");
        let ask = serde_json::json!([{
            "size": 0, "languages": "", "uidInfo": p.update, "updateID": p.update
        }]);
        let page = agent
            .post(CATALOG)
            .send_form([("updateIDs", ask.to_string())])
            .and_then(|r| {
                r.into_body()
                    .into_with_config()
                    .limit(1 << 20)
                    .read_to_string()
            })
            .map_err(|_| e.clone())?;
        get(cab_url(&page).ok_or(e)?)
    })
}

/// The address of the .cab in the catalog's download page.
fn cab_url(page: &str) -> Option<&str> {
    page.split(['\'', '"'])
        .find(|s| s.starts_with("https://") && s.ends_with(".cab"))
}

fn check_sha(p: &NicPackage, cab: &[u8]) -> Result<(), String> {
    use sha2::Digest;
    let got: String = sha2::Sha256::digest(cab)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if got != p.sha256 {
        return Err(format!(
            "{}: the download is not the expected file (sha256 {got})",
            p.name
        ));
    }
    Ok(())
}

/// The files of a driver .cab into the folder `dir` (made here). Plain file names only. Blocking.
fn uncab(cab: &[u8], dir: &Path) -> Result<(), String> {
    let mut c = cab::Cabinet::new(std::io::Cursor::new(cab)).map_err(|e| format!("cab: {e}"))?;
    let names: Vec<String> = c
        .folder_entries()
        .flat_map(|f| f.file_entries())
        .map(|f| f.name().to_string())
        .collect();
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for n in names {
        if n.contains(['/', '\\', ':']) || n == ".." || n == "." {
            return Err(format!("cab: file name {n:?}"));
        }
        let mut r = c.read_file(&n).map_err(|e| format!("cab: {n}: {e}"))?;
        std::fs::File::create(dir.join(&n))
            .and_then(|mut w| std::io::copy(&mut r, &mut w))
            .map_err(|e| format!("cab: {n}: {e}"))?;
    }
    Ok(())
}

/// One .cab → the library's <name>.tar.gz. Blocking.
fn pack_cab(name: &str, cab: &[u8]) -> Result<Packed, String> {
    let ex = crate::work_dir().join(format!("drvex.{name}"));
    let _ = std::fs::remove_dir_all(&ex);
    let r = uncab(cab, &ex).and_then(|()| pack(name, &ex));
    let _ = std::fs::remove_dir_all(&ex);
    r
}

/// One run at a time (two would unpack into the same folders).
static NIC_RUN: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// Every package of NIC_PACKAGES into the library → (added, what failed and why): one that Microsoft no longer has does
/// not keep the others out. A package already there keeps its targets; the same files give the same sha256, so no PC
/// installs it again. Blocking.
fn add_nic_packages(st: &SharedState) -> Result<(Vec<&'static str>, Vec<String>), String> {
    let _run = NIC_RUN
        .try_lock()
        .ok_or("the network-card drivers are being downloaded already")?;
    let cabs: Vec<Result<Vec<u8>, String>> = std::thread::scope(|s| {
        let jobs: Vec<_> = NIC_PACKAGES
            .iter()
            .map(|p| s.spawn(|| fetch_nic(p)))
            .collect();
        jobs.into_iter()
            .map(|j| j.join().unwrap_or_else(|_| Err("download failed".into())))
            .collect()
    });
    let (mut added, mut failed) = (Vec::new(), Vec::new());
    for (p, cab) in NIC_PACKAGES.iter().zip(cabs) {
        let r = cab.and_then(|cab| {
            let (sha, size, ids, _) = pack_cab(p.name, &cab)?;
            st.db
                .put_driver(p.name, &sha, size, &ids, crate::now_secs() as i64)
                .map_err(|e| format!("{}: {e}", p.name))
        });
        match r {
            Ok(()) => {
                tracing::info!("driver package {}: from Microsoft's Update Catalog", p.name);
                added.push(p.name);
            }
            Err(e) => {
                tracing::warn!("driver package {e}");
                failed.push(e);
            }
        }
    }
    if added.is_empty() {
        return Err(failed.join("; "));
    }
    Ok((added, failed))
}

/// POST /api/drivers/nic-common — download the signed drivers of common Realtek and Intel network cards from
/// Microsoft's Update Catalog into the library (the server needs internet; a few seconds).
#[utoipa::path(post, path = "/api/drivers/nic-common", tag = "Drivers", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn nic_common(State(st): State<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    let (added, failed) = tokio::task::spawn_blocking(move || add_nic_packages(&st))
        .await
        .map_err(ise)?
        .map_err(bad)?;
    Ok(Json(
        serde_json::json!({"ok": true, "packages": added, "failed": failed}),
    ))
}

/// GET /api/drivers — packages + which known machines get each (hardware reported by their stage, group, all).
#[utoipa::path(get, path = "/api/drivers", tag = "Drivers", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn list(State(st): State<SharedState>) -> Result<Json<Vec<serde_json::Value>>, ApiError> {
    let drivers = st.db.drivers().map_err(ise)?;
    let machines = st.db.machines().map_err(ise)?;
    let hw: HashMap<String, BTreeSet<String>> = st
        .db
        .machine_hw()
        .map_err(ise)?
        .into_iter()
        .map(|(mac, ids)| (mac.to_lowercase(), ids.into_iter().collect()))
        .collect();
    // Network-card or not: read from each package once (cached by sha256), off the async threads.
    let d2 = drivers.clone();
    let nets: Vec<bool> = tokio::task::spawn_blocking(move || d2.iter().map(is_net).collect())
        .await
        .map_err(ise)?;
    let mut gets: HashMap<i64, Vec<String>> = HashMap::new();
    for m in &machines {
        let ids = hw.get(&m.mac.to_lowercase()).cloned().unwrap_or_default();
        for d in pick(&drivers, &ids, m.grp.as_deref()) {
            gets.entry(d.id).or_default().push(crate::machines::who(m));
        }
    }
    Ok(Json(
        drivers
            .iter()
            .zip(nets)
            .map(|(d, net)| {
                let mut v = serde_json::to_value(d).unwrap_or_default();
                v["machines"] = gets.remove(&d.id).unwrap_or_default().into();
                v["net"] = net.into();
                v
            })
            .collect(),
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = DriversNameBody)]
struct NameBody {
    name: String,
}

/// POST /api/drivers/upload-start {name} — fresh upload folder.
#[utoipa::path(post, path = "/api/drivers/upload-start", tag = "Drivers", request_body = NameBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn upload_start(Json(b): Json<NameBody>) -> Result<Json<serde_json::Value>, ApiError> {
    if !valid_name(&b.name) {
        return Err(bad("package name: 1-64 letters/digits/_/-"));
    }
    let dir = upload_dir(&b.name);
    let _ = tokio::fs::remove_dir_all(&dir).await;
    tokio::fs::create_dir_all(&dir).await.map_err(ise)?;
    Ok(crate::api::ok())
}

#[derive(Deserialize, utoipa::IntoParams)]
struct ChunkQuery {
    name: String,
    file: String,
    offset: u64,
    total: u64,
}

/// PUT /api/drivers/upload-chunk?name=&file=&offset=&total= — same chunk protocol as the golden upload.
#[utoipa::path(put, path = "/api/drivers/upload-chunk", tag = "Drivers", params(ChunkQuery), request_body(content = Vec<u8>, content_type = "application/octet-stream"), responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn upload_chunk(
    Query(q): Query<ChunkQuery>,
    body: Body,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !valid_name(&q.name) {
        return Err(bad("bad package name"));
    }
    // A driver package (extracted .inf folder, zipped) is small — 2 GB is generous.
    write_chunk(
        upload_dir(&q.name),
        &q.file,
        q.offset,
        q.total,
        2 << 30,
        body,
    )
    .await?;
    Ok(crate::api::ok())
}

/// POST /api/drivers/upload-done {name} — unzip, read the .inf hardware IDs, pack the tar.gz (tens of seconds
/// for a big VGA package; the web shows "processing"). A re-upload with the same name replaces the files
/// and keeps the targets.
#[utoipa::path(post, path = "/api/drivers/upload-done", tag = "Drivers", request_body = NameBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn upload_done(
    State(st): State<SharedState>,
    Json(b): Json<NameBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if !valid_name(&b.name) || !upload_dir(&b.name).is_dir() {
        return Err(bad("no upload in progress (upload-start first)"));
    }
    let name = b.name.clone();
    let (sha, size, ids, infs) = tokio::task::spawn_blocking(move || process(&name))
        .await
        .map_err(ise)?
        .map_err(bad)?;
    st.db
        .put_driver(&b.name, &sha, size, &ids, crate::now_secs() as i64)
        .map_err(ise)?;
    tracing::info!(
        "driver package {}: {infs} .inf, {} hardware IDs, {:.1} MB",
        b.name,
        ids.len(),
        size as f64 / 1e6
    );
    Ok(Json(
        serde_json::json!({"ok": true, "hwids": ids.len(), "infs": infs}),
    ))
}

#[derive(Deserialize, utoipa::ToSchema)]
struct TargetsBody {
    id: i64,
    all_machines: bool,
    /// Comma-separated group names.
    groups: String,
}

/// POST /api/drivers/targets {id, all_machines, groups} — besides the hardware match.
#[utoipa::path(post, path = "/api/drivers/targets", tag = "Drivers", request_body = TargetsBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn set_targets(
    State(st): State<SharedState>,
    Json(b): Json<TargetsBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let groups: Vec<String> = b
        .groups
        .split(',')
        .map(str::trim)
        .filter(|g| !g.is_empty())
        .map(String::from)
        .collect();
    if let Some(g) = groups.iter().find(|g| !group_ok(g)) {
        return Err(bad(format!("group {g:?}: letters/digits/_/-, max 32")));
    }
    let d = st
        .db
        .drivers()
        .map_err(ise)?
        .into_iter()
        .find(|d| d.id == b.id)
        .ok_or((StatusCode::NOT_FOUND, "no such package".to_string()))?;
    st.db
        .set_driver_targets(d.id, b.all_machines, &groups)
        .map_err(ise)?;
    tracing::info!(
        "driver package {}: all machines {}, groups [{}]",
        d.name,
        b.all_machines,
        groups.join(", ")
    );
    Ok(crate::api::ok())
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = DriversIdBody)]
struct IdBody {
    id: i64,
}

/// POST /api/drivers/delete {id} — machines stop installing it from their next boot.
#[utoipa::path(post, path = "/api/drivers/delete", tag = "Drivers", request_body = IdBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn delete(
    State(st): State<SharedState>,
    Json(b): Json<IdBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let d = st
        .db
        .drivers()
        .map_err(ise)?
        .into_iter()
        .find(|d| d.id == b.id)
        .ok_or((StatusCode::NOT_FOUND, "no such package".to_string()))?;
    st.db.delete_driver(d.id).map_err(ise)?;
    let _ = std::fs::remove_file(tar_path(&d.name));
    tracing::info!("driver package {} deleted", d.name);
    Ok(crate::api::ok())
}

#[derive(Deserialize, utoipa::IntoParams)]
struct ForQuery {
    mac: String,
}

/// POST /api/drivers/for?mac=  body = the machine's hardware IDs, one per line (Windows stage, every boot).
/// → "name sha256" per line. The MAC is trusted: drivers are not secret (unlike license keys).
#[utoipa::path(post, path = "/api/drivers/for", tag = "Drivers", params(ForQuery), request_body(content = String, content_type = "text/plain"), responses((status = 200, body = String, content_type = "text/plain"), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn for_machine(
    State(st): State<SharedState>,
    Query(q): Query<ForQuery>,
    body: String,
) -> Result<String, ApiError> {
    let mac = crate::devices::norm_mac(&q.mac).ok_or_else(|| bad("bad mac"))?;
    let hw: BTreeSet<String> = body
        .lines()
        .map(|l| l.trim().to_ascii_uppercase())
        .filter(|l| !l.is_empty())
        .take(4096)
        .collect();
    let m = crate::machines::by_mac(&st, &mac)?;
    // Only remember hardware for a MAC we already know (registered, or currently holding a lease). An unknown MAC
    // still gets its driver list, but can't pollute machine_hw with junk.
    let known = m.is_some()
        || st
            .db
            .leases()
            .map_err(ise)?
            .iter()
            .any(|l| l.mac.eq_ignore_ascii_case(&mac));
    if known {
        st.db
            .put_machine_hw(
                &mac,
                &hw.iter().cloned().collect::<Vec<_>>(),
                crate::now_secs() as i64,
            )
            .map_err(ise)?;
    }
    let drivers = st.db.drivers().map_err(ise)?;
    let got = pick(&drivers, &hw, m.as_ref().and_then(|m| m.grp.as_deref()));
    // The stage asks this on every boot, near its end → the machine IS going through PXE (license window,
    // "not reset" check in license.rs). Refreshed here because a golden download can outlast the window opened at
    // /boot/start; it grants nothing /boot/start doesn't (both are open to any client). It never re-arms a key.
    st.saw_pxe(&mac, None);
    crate::bench::stage_reached(&mac);
    let who = m.and_then(|m| m.hostname).unwrap_or_else(|| mac.clone());
    tracing::info!(
        "client {who} drivers: {}",
        if got.is_empty() {
            "none".to_string()
        } else {
            got.iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        }
    );
    Ok(got
        .iter()
        .map(|d| format!("{} {}\n", d.name, d.sha256))
        .collect())
}

/// This module's routes for the OpenAPI document (openapi.rs).
#[derive(utoipa::OpenApi)]
#[openapi(paths(
    list,
    upload_start,
    upload_chunk,
    upload_done,
    nic_common,
    set_targets,
    delete,
    for_machine
))]
struct Api;

pub(crate) fn openapi() -> utoipa::openapi::OpenApi {
    <Api as utoipa::OpenApi>::openapi()
}

#[cfg(test)]
#[path = "../tests/unit/drivers.rs"]
mod tests;
