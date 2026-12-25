// update.rs — the server updates itself from GitHub releases (Settings → Update): the manual button, an update to a
// typed tag, the automatic mode and a one-shot schedule, all through one pipeline: find the release, download the
// binary, check it against the release's SHA256SUMS, swap it in, restart. Design: mgmt/specs/2026-12-19-self-update-design.md.
// Trust: SHA256SUMS comes from the same release as the binary, so it proves the download is whole, not who built it
// (`gh attestation verify` does that; see README).

use serde::{Deserialize, Serialize};

/// The releases of this repository (the repository moved once: the one place to change).
pub(crate) const API_ROOT: &str = "https://api.github.com/repos/semi-system/broom";

/// A release tag is the push time in UTC: 2026-12-13T00-51-49Z (":" is not allowed in a git tag). Checked before a typed
/// tag goes anywhere near a URL.
pub(crate) fn valid_tag(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 20
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 | 13 | 16 => *c == b'-',
            10 => *c == b'T',
            19 => *c == b'Z',
            _ => c.is_ascii_digit(),
        })
        && b[4] == b'-'
}

/// What a release gives the updater.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Release {
    pub tag: String,
    pub bin_url: String,
    pub sums_url: String,
}

/// The GitHub API's answer for a release → its tag and the URLs of `bootrom-mgmt` and `SHA256SUMS`.
pub(crate) fn parse_release(json: &str) -> Result<Release, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("GitHub's answer is not JSON: {e}"))?;
    let tag = v["tag_name"].as_str().unwrap_or_default();
    if !valid_tag(tag) {
        return Err(format!("the release has an unexpected tag {tag:?}"));
    }
    let asset = |name: &str| {
        v["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| a["name"].as_str() == Some(name))
            .and_then(|a| a["browser_download_url"].as_str())
            .map(str::to_string)
            .ok_or_else(|| format!("release {tag} has no {name} file"))
    };
    Ok(Release {
        tag: tag.to_string(),
        bin_url: asset("bootrom-mgmt")?,
        sums_url: asset("SHA256SUMS")?,
    })
}

/// The sha256 (lowercase hex) that `sums` (a SHA256SUMS file) lists for `file`.
pub(crate) fn sum_for(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|l| {
        let (hex, name) = l.split_once(char::is_whitespace)?;
        let name = name.trim_start().trim_start_matches('*');
        (name == file && hex.len() == 64 && hex.bytes().all(|c| c.is_ascii_hexdigit()))
            .then(|| hex.to_ascii_lowercase())
    })
}

pub(crate) fn is_elf(head: &[u8]) -> bool {
    head.starts_with(b"\x7fELF")
}

/// What to install.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Target {
    Latest,
    Tag(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Step {
    UpToDate,
    Install,
    /// An older release than the running one (only by a typed tag).
    Downgrade,
}

/// `current` = the running version, `found` = the tag of the release the target resolved to. Tags are timestamps, so
/// a string compare orders them.
pub(crate) fn decide(current: &str, target: &Target, found: &str) -> Step {
    // A build with no release tag ("dev": cargo run / cargo test) is older than every release.
    let current = if valid_tag(current) { current } else { "" };
    match target {
        Target::Latest if found > current => Step::Install,
        Target::Latest => Step::UpToDate,
        Target::Tag(_) if found == current => Step::UpToDate,
        Target::Tag(_) if found > current => Step::Install,
        Target::Tag(_) => Step::Downgrade,
    }
}

/// How this server was started.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", content = "unit", rename_all = "lowercase")]
pub(crate) enum Runtime {
    /// A systemd service (its unit name): restarted with `systemctl restart`.
    Service(String),
    /// Started by hand: restarted by running the same binary again with the same arguments.
    Manual,
}

/// The `*.service` a /proc/self/cgroup names (cgroup v2 `0::/system.slice/x.service`, v1 `1:name=systemd:/…`).
pub(crate) fn unit_in(cgroup: &str) -> Option<String> {
    cgroup.lines().find_map(|l| {
        let path = l.rsplit(':').next()?;
        let last = path.rsplit('/').next()?;
        last.ends_with(".service").then(|| last.to_string())
    })
}

/// `cgroup` = /proc/self/cgroup, `invocation_id` = systemd set INVOCATION_ID, `exec_start` = what
/// `systemctl show -p ExecStart <unit>` says, `exe` = the running binary. A service only when all of it agrees: the
/// unit really starts this very file.
pub(crate) fn detect_runtime(
    cgroup: &str,
    invocation_id: bool,
    exec_start: Option<&str>,
    exe: &str,
) -> Runtime {
    match (unit_in(cgroup), invocation_id, exec_start) {
        (Some(u), true, Some(es)) if es.contains(exe) => Runtime::Service(u),
        _ => Runtime::Manual,
    }
}

/// /proc/self/exe reads "<path> (deleted)" once the file was replaced under the running process.
pub(crate) fn clean_exe(path: &str) -> String {
    path.strip_suffix(" (deleted)").unwrap_or(path).to_string()
}

/// The API root: BROOM_UPDATE_API (set by whoever starts the server: the tests, a mirror) or GitHub.
fn api_root() -> String {
    std::env::var("BROOM_UPDATE_API").unwrap_or_else(|_| API_ROOT.to_string())
}

/// GitHub's address for the latest release, or for one tag (a `Tag` is validated by the caller first).
pub(crate) fn api_url(t: &Target) -> String {
    match t {
        Target::Latest => format!("{}/releases/latest", api_root()),
        Target::Tag(tag) => {
            assert!(valid_tag(tag), "tag validated before it reaches a URL");
            format!("{}/releases/tags/{tag}", api_root())
        }
    }
}

// ---------- what is running on the server ----------

/// One kind of thing a restart would cut off.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Busy {
    pub kind: String,
    /// Who / what, for the page ("10.0.0.5, 10.0.0.6" · "win11").
    pub detail: String,
    pub count: usize,
}

/// The raw values `activity` reads from the modules; the tests fill it by hand.
pub(crate) struct Sources {
    /// The client IP of each logged-in iSCSI session.
    pub iscsi: Vec<String>,
    /// Uploads (Capture, web upload) and Deploys a client is in the middle of (activity.rs).
    pub transfers: Vec<crate::activity::Entry>,
    /// (name, status) of the image jobs; a running one starts with "⏳".
    pub jobs: Vec<(String, String)>,
    pub add_hardware: Option<String>,
    pub maintenance_vm: Option<String>,
    pub diagnostics: usize,
    pub packages: bool,
}

fn join_unique(items: impl IntoIterator<Item = String>) -> String {
    let mut seen = std::collections::BTreeSet::new();
    items
        .into_iter()
        .filter(|s| seen.insert(s.clone()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Everything in `s` that is going on, in a fixed order; empty = the server is idle.
pub(crate) fn collect(s: Sources) -> Vec<Busy> {
    let mut v = Vec::new();
    let mut add = |kind: &str, detail: String, count: usize| {
        if count > 0 {
            v.push(Busy {
                kind: kind.into(),
                detail,
                count,
            });
        }
    };
    add(
        "iscsi",
        join_unique(
            s.iscsi
                .iter()
                .cloned()
                .collect::<std::collections::BTreeSet<_>>(),
        ),
        s.iscsi.len(),
    );
    for kind in ["upload", "deploy"] {
        let of: Vec<_> = s.transfers.iter().filter(|e| e.kind == kind).collect();
        add(
            kind,
            join_unique(of.iter().map(|e| format!("{} ({})", e.ip, e.detail))),
            of.len(),
        );
    }
    let running = |name: &str, st: &str| st.starts_with('⏳') && !name.is_empty();
    let bench: Vec<_> = s
        .jobs
        .iter()
        .filter(|(n, st)| n == crate::bench::JOB && running(n, st))
        .collect();
    let jobs: Vec<_> = s
        .jobs
        .iter()
        .filter(|(n, st)| n != crate::bench::JOB && running(n, st))
        .collect();
    add(
        "image-job",
        join_unique(jobs.iter().map(|(n, _)| n.clone())),
        jobs.len(),
    );
    add("benchmark", String::new(), bench.len());
    add(
        "add-hardware",
        s.add_hardware.clone().unwrap_or_default(),
        s.add_hardware.is_some() as usize,
    );
    add(
        "maintenance-vm",
        s.maintenance_vm.clone().unwrap_or_default(),
        s.maintenance_vm.is_some() as usize,
    );
    add("diagnostics", String::new(), s.diagnostics);
    add("packages", String::new(), s.packages as usize);
    v
}

/// What is running on this server right now.
pub(crate) fn activity(st: &crate::SharedState) -> Vec<Busy> {
    collect(Sources {
        // The daemon is its own process: its answer lists the client IPs holding a logged-in session (None = no daemon).
        iscsi: crate::iscsi::stats()
            .map(|r| {
                r.peers
                    .into_iter()
                    .filter(|p| p.connected)
                    .map(|p| p.ip)
                    .collect()
            })
            .unwrap_or_default(),
        transfers: crate::activity::list(),
        jobs: st
            .jobs
            .lock()
            .iter()
            .map(|(n, s)| (n.clone(), s.clone()))
            .collect(),
        add_hardware: crate::onboard::running(st),
        maintenance_vm: crate::vmmaint::running(st),
        diagnostics: crate::diag::active_count(),
        packages: crate::pkgmgr::running(),
    })
}

// ---------- install ----------

use std::path::{Path, PathBuf};

/// The release binary is a few tens of MB; this only stops a runaway download.
const BIN_MAX: u64 = 256 << 20;

/// Where the running server lives and how it was started.
#[derive(Debug, Clone)]
pub(crate) struct Env {
    pub exe: PathBuf,
    /// The SQLite database (copied before a downgrade).
    pub db: PathBuf,
    pub runtime: Runtime,
}

/// How the server restarts itself; a trait so the tests do not restart the test process.
pub(crate) trait Restarter {
    fn restart(&self, env: &Env) -> Result<(), String>;
}

pub(crate) struct RealRestarter;

impl Restarter for RealRestarter {
    fn restart(&self, env: &Env) -> Result<(), String> {
        use std::os::unix::process::CommandExt;
        match &env.runtime {
            Runtime::Service(unit) => {
                let out = std::process::Command::new("systemctl")
                    .args(["restart", unit])
                    .output()
                    .map_err(|e| format!("systemctl: {e}"))?;
                if out.status.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "systemctl restart {unit}: {}",
                        String::from_utf8_lossy(&out.stderr).trim()
                    ))
                }
            }
            // The same binary again, in this process's place, with the arguments it was started with. exec only
            // returns when it failed.
            Runtime::Manual => {
                crate::cluster::bye();
                let e = std::process::Command::new(&env.exe)
                    .args(std::env::args_os().skip(1))
                    .exec();
                crate::cluster::stays();
                Err(e.to_string())
            }
        }
    }
}

/// The running server's place and kind, read from /proc and (for a service) systemd.
pub(crate) fn current_env() -> Result<Env, String> {
    let exe = std::fs::read_link("/proc/self/exe").map_err(|e| format!("/proc/self/exe: {e}"))?;
    let exe = PathBuf::from(clean_exe(&exe.to_string_lossy()));
    let cgroup = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    let exec_start = unit_in(&cgroup).and_then(|u| {
        let o = std::process::Command::new("systemctl")
            .args(["show", "-p", "ExecStart", &u])
            .output()
            .ok()?;
        o.status
            .success()
            .then(|| String::from_utf8_lossy(&o.stdout).to_string())
    });
    let runtime = detect_runtime(
        &cgroup,
        std::env::var_os("INVOCATION_ID").is_some(),
        exec_start.as_deref(),
        &exe.to_string_lossy(),
    );
    Ok(Env {
        exe,
        db: crate::home().join("bootrom.db"),
        runtime,
    })
}

/// A release from GitHub: the latest, or the one of a tag (validated first: it goes into a URL).
pub(crate) fn fetch_release(t: &Target) -> Result<Release, String> {
    if let Target::Tag(tag) = t
        && !valid_tag(tag)
    {
        return Err(format!(
            "{tag:?} is not a release tag (like 2026-12-13T00-51-49Z)"
        ));
    }
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(15)))
        .build()
        .into();
    let url = api_url(t);
    let mut resp = agent
        .get(&url)
        .header("User-Agent", "broom-update")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| match e {
            ureq::Error::StatusCode(404) => match t {
                Target::Tag(tag) => format!("there is no release {tag}"),
                Target::Latest => "GitHub has no release".to_string(),
            },
            ureq::Error::StatusCode(403 | 429) => {
                "GitHub refused the request (rate limit): try again later".to_string()
            }
            e => format!("GitHub: {e}"),
        })?;
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("GitHub: {e}"))?;
    let rel = parse_release(&body)?;
    if let Target::Tag(tag) = t
        && &rel.tag != tag
    {
        return Err(format!("asked for {tag}, GitHub answered {}", rel.tag));
    }
    Ok(rel)
}

fn beside(exe: &Path, suffix: &str) -> PathBuf {
    let mut s = exe.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// Download, verify, swap in. On any failure before the swap the running binary is untouched and nothing is left
/// behind. Then restart (a failure there leaves the new binary in place: the next start runs it).
pub(crate) fn install(
    env: &Env,
    rel: &Release,
    step: &Step,
    r: &dyn Restarter,
) -> Result<(), String> {
    let (new, prev, sums) = (
        beside(&env.exe, ".new"),
        beside(&env.exe, ".prev"),
        beside(&env.exe, ".sums"),
    );
    let clean = || {
        let _ = std::fs::remove_file(&new);
        let _ = std::fs::remove_file(&sums);
    };
    // Can this process write beside its binary at all? Before anything is downloaded.
    std::fs::File::create(&new).map_err(|e| {
        format!(
            "{}: {e} — the server cannot write next to its own binary",
            new.display()
        )
    })?;
    let verified = (|| {
        crate::winstage::download(&rel.bin_url, &new, BIN_MAX)?;
        crate::winstage::download(&rel.sums_url, &sums, 1 << 20)?;
        let want = sum_for(
            &std::fs::read_to_string(&sums).map_err(|e| e.to_string())?,
            "bootrom-mgmt",
        )
        .ok_or("SHA256SUMS has no line for bootrom-mgmt")?;
        let got = crate::hash::file_hash(&new.to_string_lossy())
            .ok_or("sha256 of the download failed")?;
        if got != want {
            return Err(format!(
                "sha256 of the download is {got}, the release lists {want}"
            ));
        }
        let mut head = [0u8; 4];
        std::io::Read::read_exact(
            &mut std::fs::File::open(&new).map_err(|e| e.to_string())?,
            &mut head,
        )
        .map_err(|e| format!("the download is too short: {e}"))?;
        if !is_elf(&head) {
            return Err("the download is not an ELF executable".into());
        }
        let perm = std::fs::metadata(&env.exe)
            .map_err(|e| e.to_string())?
            .permissions();
        std::fs::set_permissions(&new, perm).map_err(|e| e.to_string())?;
        if *step == Step::Downgrade {
            backup_db(&env.db, &rel.tag)?;
        }
        Ok::<(), String>(())
    })();
    let _ = std::fs::remove_file(&sums);
    if let Err(e) = verified {
        clean();
        return Err(e);
    }
    std::fs::rename(&env.exe, &prev).map_err(|e| {
        clean();
        format!("{}: {e}", prev.display())
    })?;
    if let Err(e) = std::fs::rename(&new, &env.exe) {
        let _ = std::fs::rename(&prev, &env.exe);
        clean();
        return Err(format!("{}: {e}", env.exe.display()));
    }
    // From here the new binary has to prove itself (on_start / prove): a start that never gets that far is rolled back.
    write_pending(
        &env.exe,
        &Pending {
            from: crate::VERSION.to_string(),
            to: rel.tag.clone(),
            starts: 0,
        },
    )?;
    match r.restart(env) {
        Ok(()) => Ok(()),
        // A manual run whose exec failed is still the OLD process: put the old binary back at once. (A service whose
        // `systemctl` failed keeps the new binary: the next start runs it, under the guard.)
        Err(e) if env.runtime == Runtime::Manual => {
            swap_back(&env.exe);
            let _ = std::fs::remove_file(pending_path(&env.exe));
            Err(format!(
                "installed {}, but the restart failed: {e} — rolled back to the previous version",
                rel.tag
            ))
        }
        Err(e) => Err(format!(
            "installed {}, but the restart failed: {e}",
            rel.tag
        )),
    }
}

// ---------- a broken update heals itself ----------

/// The new binary has this long to prove itself after its start; a start that dies earlier is rolled back.
pub(crate) const PROVE_AFTER: std::time::Duration = std::time::Duration::from_secs(60);

/// PROVE_AFTER, or BROOM_UPDATE_PROVE_SECS of whoever starts the server (the end-to-end test does not wait a minute).
pub(crate) fn prove_after() -> std::time::Duration {
    std::env::var("BROOM_UPDATE_PROVE_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .map_or(PROVE_AFTER, std::time::Duration::from_secs)
}

/// Written by `install` beside the binary before the restart; deleted by the new binary once it has run PROVE_AFTER.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pending {
    pub from: String,
    pub to: String,
    /// How many times a binary has started under this marker.
    pub starts: u32,
}

/// What the page shows of the last update: it worked, or it was rolled back and why.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct UpdateResult {
    pub ok: bool,
    pub tag: String,
    pub when: u64,
    pub msg: String,
    /// The journal tail (or what there is) of the failed start.
    #[serde(default)]
    pub log: String,
}

pub(crate) fn pending_path(exe: &Path) -> PathBuf {
    beside(exe, ".pending")
}

pub(crate) fn result_path(exe: &Path) -> PathBuf {
    beside(exe, ".update-result.json")
}

pub(crate) fn write_pending(exe: &Path, p: &Pending) -> Result<(), String> {
    let s = serde_json::to_string(p).map_err(|e| e.to_string())?;
    std::fs::write(pending_path(exe), s)
        .map_err(|e| format!("{}: {e}", pending_path(exe).display()))
}

pub(crate) fn read_pending(exe: &Path) -> Option<Pending> {
    serde_json::from_slice(&std::fs::read(pending_path(exe)).ok()?).ok()
}

pub(crate) fn read_result(exe: &Path) -> Option<UpdateResult> {
    serde_json::from_slice(&std::fs::read(result_path(exe)).ok()?).ok()
}

fn write_result(exe: &Path, ok: bool, tag: &str, msg: String, log: String) {
    let r = UpdateResult {
        ok,
        tag: tag.to_string(),
        when: crate::now_secs(),
        msg,
        log,
    };
    if let Ok(s) = serde_json::to_string(&r) {
        let _ = std::fs::write(result_path(exe), s);
    }
}

/// `.prev` back in place; the binary it replaces is kept as `.failed`. False when there is no `.prev`.
fn swap_back(exe: &Path) -> bool {
    let prev = beside(exe, ".prev");
    if !prev.exists() {
        return false;
    }
    let _ = std::fs::rename(exe, beside(exe, ".failed"));
    std::fs::rename(&prev, exe).is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Boot {
    /// No update in flight.
    Clean,
    /// Just updated: carry on, and call `prove` after PROVE_AFTER.
    Proving,
    /// The previous start never proved itself: the old binary is back and a restart into it was asked for.
    RolledBack,
}

/// The first thing a start does. `log_tail` reads the log of the failed start (only called for a rollback).
pub(crate) fn on_start(env: &Env, r: &dyn Restarter, log_tail: &dyn Fn() -> String) -> Boot {
    let Some(mut p) = read_pending(&env.exe) else {
        return Boot::Clean;
    };
    if p.starts == 0 {
        p.starts = 1;
        let _ = write_pending(&env.exe, &p);
        return Boot::Proving;
    }
    // A binary started under this marker and never deleted it: it crashed, panicked or was killed inside PROVE_AFTER.
    let _ = std::fs::remove_file(pending_path(&env.exe));
    if !swap_back(&env.exe) {
        write_result(
            &env.exe,
            false,
            &p.to,
            format!(
                "the update to {} did not start, and there is no previous binary to go back to",
                p.to
            ),
            log_tail(),
        );
        return Boot::Clean;
    }
    write_result(
        &env.exe,
        false,
        &p.to,
        format!(
            "the update to {} stopped before it was up for {} s and was rolled back to {}",
            p.to,
            prove_after().as_secs(),
            p.from
        ),
        log_tail(),
    );
    if let Err(e) = r.restart(env) {
        tracing::error!("update rolled back, but the restart into the old binary failed: {e}");
    }
    Boot::RolledBack
}

/// The new binary ran PROVE_AFTER: the update is final.
pub(crate) fn prove(env: &Env) {
    if let Some(p) = read_pending(&env.exe) {
        let _ = std::fs::remove_file(pending_path(&env.exe));
        write_result(
            &env.exe,
            true,
            &p.to,
            format!("updated to {}", p.to),
            String::new(),
        );
    }
}

/// Called first thing by `main`. Cheap when no update is in flight (one `stat`).
pub(crate) fn guard_on_start() -> Boot {
    let Ok(exe) = std::fs::read_link("/proc/self/exe") else {
        return Boot::Clean;
    };
    let exe = PathBuf::from(clean_exe(&exe.to_string_lossy()));
    if !pending_path(&exe).exists() {
        return Boot::Clean;
    }
    let Ok(env) = current_env() else {
        return Boot::Clean;
    };
    let unit = match &env.runtime {
        Runtime::Service(u) => Some(u.clone()),
        Runtime::Manual => None,
    };
    let tail = move || match &unit {
        Some(u) => std::process::Command::new("journalctl")
            .args(["-u", u, "-n", "80", "--no-pager"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_else(|e| format!("journalctl: {e}")),
        None => "started by hand: there is no journal; the failed start printed to its terminal"
            .to_string(),
    };
    on_start(&env, &RealRestarter, &tail)
}

/// `<db>` (and its WAL files, if any) → `<db>.before-<tag>`: what a downgrade can be undone from by hand.
fn backup_db(db: &Path, tag: &str) -> Result<(), String> {
    for ext in ["", "-wal", "-shm"] {
        let from = beside(db, ext);
        if from.exists() {
            let to = beside(db, &format!(".before-{tag}{ext}"));
            std::fs::copy(&from, &to).map_err(|e| format!("backup of {}: {e}", from.display()))?;
        }
    }
    Ok(())
}

// ---------- auto update and schedule ----------

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Sched {
    NotYet,
    Run,
    /// Due, but the server is busy: asked again each minute.
    Wait,
    /// Still busy an hour after its time: the schedule is dropped.
    GiveUp,
}

/// How long a due schedule keeps waiting for a busy server.
pub(crate) const SCHEDULE_PATIENCE: u64 = 3600;
/// How often the automatic mode asks GitHub.
pub(crate) const AUTO_EVERY: u64 = 3600;

pub(crate) fn schedule_outcome(at: u64, now: u64, busy: bool) -> Sched {
    if now < at {
        Sched::NotYet
    } else if !busy {
        Sched::Run
    } else if now - at < SCHEDULE_PATIENCE {
        Sched::Wait
    } else {
        Sched::GiveUp
    }
}

/// What the background task reads from the config each minute.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Settings {
    pub auto: bool,
    pub at: Option<u64>,
}

/// The background task's memory between two ticks.
#[derive(Debug, Default)]
pub(crate) struct Bg {
    /// When GitHub was last asked (seconds).
    pub checked: Option<u64>,
    /// A newer release found while the server was busy: installed as soon as it is idle.
    pub waiting: Option<Release>,
    /// `Did::Waits` as it was told last.
    pub told: Option<(String, String)>,
}

/// What the tick does about the world; the tests fake it.
pub(crate) trait Deps {
    fn activity(&self) -> Vec<Busy>;
    fn latest(&self) -> Result<Release, String>;
    /// `auto`: nobody asked for it, now or by a schedule.
    fn install(&self, rel: &Release, auto: bool) -> Result<(), String>;
    /// The release that did not stay up here: the automatic mode leaves it alone.
    fn bad(&self) -> Option<String>;
    /// The running version (a test says which).
    fn version(&self) -> String {
        crate::VERSION.to_string()
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Did {
    Nothing,
    /// Auto update installed this tag.
    Installed(String),
    /// The schedule installed this tag (the caller clears the schedule).
    ScheduleInstalled(String),
    /// The schedule's time came and the server already runs the latest release.
    ScheduleDone,
    /// Still busy an hour after the time: the list of what was running.
    ScheduleGaveUp(String),
    /// Auto update has this tag for servers of which some are off: which. Told once.
    Waits(String, String),
    Error(String),
}

/// In `Deps::activity`: servers that are off.
pub(crate) const OFF: &str = "server that is off";

fn describe(b: &[Busy]) -> String {
    b.iter()
        .map(|b| {
            format!(
                "{} × {}{}",
                b.count,
                b.kind,
                if b.detail.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", b.detail)
                }
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// One pass of the background task (every minute). Only ever installs the LATEST release, never an older one.
pub(crate) fn tick(s: &Settings, now: u64, d: &dyn Deps, bg: &mut Bg) -> Did {
    if let Some(at) = s.at {
        let busy = d.activity();
        match schedule_outcome(at, now, !busy.is_empty()) {
            Sched::NotYet => {}
            Sched::Wait => return Did::Nothing,
            Sched::GiveUp => return Did::ScheduleGaveUp(describe(&busy)),
            Sched::Run => {
                return match d.latest() {
                    Err(e) => Did::Error(e),
                    Ok(rel) if decide(&d.version(), &Target::Latest, &rel.tag) == Step::Install => {
                        match d.install(&rel, false) {
                            Ok(()) => Did::ScheduleInstalled(rel.tag),
                            Err(e) => Did::Error(e),
                        }
                    }
                    Ok(_) => Did::ScheduleDone,
                };
            }
        }
    }
    if !s.auto {
        return Did::Nothing;
    }
    if bg.waiting.is_none()
        && bg
            .checked
            .is_none_or(|c| now.saturating_sub(c) >= AUTO_EVERY)
    {
        bg.checked = Some(now);
        match d.latest() {
            Err(e) => return Did::Error(e),
            Ok(rel) if d.bad().as_ref() == Some(&rel.tag) => {}
            Ok(rel) if decide(&d.version(), &Target::Latest, &rel.tag) == Step::Install => {
                bg.waiting = Some(rel)
            }
            Ok(_) => {}
        }
    }
    let Some(rel) = bg.waiting.clone() else {
        return Did::Nothing;
    };
    let busy = d.activity();
    if busy.is_empty() {
        (bg.waiting, bg.told) = (None, None);
        return match d.install(&rel, true) {
            Ok(()) => Did::Installed(rel.tag),
            Err(e) => Did::Error(e),
        };
    }
    // PCs are switched off again one day; a server that died is not, and would hold every update up for ever.
    let off = busy.into_iter().find(|b| b.kind == OFF);
    let now = off.map(|b| (rel.tag, b.detail));
    if now.is_none() || now == bg.told {
        return Did::Nothing;
    }
    bg.told = now.clone();
    now.map_or(Did::Nothing, |(tag, who)| Did::Waits(tag, who))
}

// ---------- the web API and the background task ----------

use crate::SharedState;
use crate::api::{ApiError, bad, ise};
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

const KEY_AUTO: &str = "update_auto";
const KEY_AT: &str = "update_at";
const KEY_NOTE: &str = "update_note";
/// The tag of the last release that was rolled back here, or that a server of the cluster did not get. It outlives the
/// message about it.
const KEY_BAD: &str = "update_bad";

/// The automatic mode leaves release `tag` alone from now on.
pub(crate) fn leave_alone(st: &SharedState, tag: &str) {
    if let Err(e) = st.db.set_config(KEY_BAD, tag) {
        tracing::error!("update: {e}");
    }
}

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/api/update/status", get(status))
        .route("/api/update/check", post(check))
        .route("/api/update/apply", post(apply))
        .route("/api/update/settings", post(settings))
        .route("/api/update/dismiss", post(dismiss))
}

/// Where this server runs: asked once (it asks systemd), then kept.
fn env() -> Result<Env, String> {
    static ENV: OnceLock<Env> = OnceLock::new();
    if let Some(e) = ENV.get() {
        return Ok(e.clone());
    }
    let e = current_env()?;
    Ok(ENV.get_or_init(|| e).clone())
}

/// The last answer of GitHub for "latest": (when, release or the error).
static LATEST: Mutex<Option<(u64, Result<Release, String>)>> = Mutex::new(None);

fn fetch_latest() -> Result<Release, String> {
    let r = fetch_release(&Target::Latest);
    *LATEST.lock().unwrap() = Some((crate::now_secs(), r.clone()));
    r
}

/// One update at a time; kept set after a successful install (the process is about to be replaced).
static RUNNING: AtomicBool = AtomicBool::new(false);

struct Lock;
impl Lock {
    fn take() -> Result<Lock, String> {
        RUNNING
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| Lock)
            .map_err(|_| "an update is already running".to_string())
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

/// The restart, a moment later: the page's request has its answer first. A manual run whose exec fails is rolled back
/// here (the old process is still the one running).
struct Later;
impl Restarter for Later {
    fn restart(&self, env: &Env) -> Result<(), String> {
        let env = env.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(700));
            if let Err(e) = RealRestarter.restart(&env) {
                tracing::error!("update: restart failed: {e}");
                if env.runtime == Runtime::Manual {
                    let tag = read_pending(&env.exe).map(|p| p.to).unwrap_or_default();
                    swap_back(&env.exe);
                    let _ = std::fs::remove_file(pending_path(&env.exe));
                    write_result(
                        &env.exe,
                        false,
                        &tag,
                        format!("the restart failed ({e}); rolled back to the previous version"),
                        String::new(),
                    );
                    RUNNING.store(false, Ordering::SeqCst);
                }
            }
        });
        Ok(())
    }
}

/// The whole pipeline under the lock; `Ok` = installed, the restart is under way.
pub(crate) fn run_locked(rel: &Release, step: &Step) -> Result<(), String> {
    let lock = Lock::take()?;
    let env = env()?;
    install(&env, rel, step, &Later)?;
    std::mem::forget(lock);
    Ok(())
}

/// This server is installing a release now.
pub(crate) fn at_it() -> bool {
    RUNNING.load(Ordering::SeqCst)
}

/// The primary wants release `tag` here: nothing speaks against it. What came of the last update is forgotten.
pub(crate) fn may_begin(tag: &str) -> Result<(), String> {
    if !valid_tag(tag) {
        return Err(format!("{tag:?} is not a release tag"));
    }
    if RUNNING.load(Ordering::SeqCst) {
        return Err("an update is already running".into());
    }
    let _ = std::fs::remove_file(result_path(&env()?.exe));
    Ok(())
}

/// The release that did not stay up here, and what happened.
pub(crate) fn rolled_back() -> Option<(String, String)> {
    let r = read_result(&env().ok()?.exe).filter(|r| !r.ok)?;
    Some((r.tag, r.msg))
}

/// Just updated: it is not known yet whether this release stays up.
pub(crate) fn proving() -> bool {
    env().is_ok_and(|e| read_pending(&e.exe).is_some())
}

/// On the primary of a cluster: for all its servers.
struct Real(SharedState);
impl Deps for Real {
    fn activity(&self) -> Vec<Busy> {
        let mut l = activity(&self.0);
        if crate::cluster::leads_others() {
            let (busy, away) = crate::cluster::update::waits();
            l.extend(busy);
            // This one's restart would leave the PCs without a server, and the one that is off without the release.
            if !away.is_empty() {
                l.push(Busy {
                    kind: OFF.into(),
                    count: away.len(),
                    detail: away.join(", "),
                });
            }
        }
        l
    }
    fn version(&self) -> String {
        match crate::cluster::leads_others() {
            true => crate::cluster::update::oldest(),
            false => crate::VERSION.to_string(),
        }
    }
    fn latest(&self) -> Result<Release, String> {
        fetch_latest()
    }
    fn install(&self, rel: &Release, auto: bool) -> Result<(), String> {
        match crate::cluster::leads_others() {
            true => crate::cluster::update::start(&self.0, rel, auto),
            false => run_locked(rel, &Step::Install),
        }
    }
    fn bad(&self) -> Option<String> {
        Some(self.0.db.get_config(KEY_BAD, "")).filter(|t| !t.is_empty())
    }
}

fn cfg_settings(st: &SharedState) -> Settings {
    Settings {
        auto: st.db.get_config(KEY_AUTO, "0") == "1",
        at: st.db.get_config(KEY_AT, "").parse().ok(),
    }
}

/// The scheduled time `at` and its patience were over before this server became the primary at `since`: they were the
/// other one's.
fn went_by(at: u64, since: u64, now: u64) -> bool {
    at < since && now > at + SCHEDULE_PATIENCE
}

/// Every minute: the automatic mode and the schedule.
pub(crate) async fn background(st: SharedState) {
    let mut bg = Bg::default();
    loop {
        // Before the first minute is over: the administrator may dismiss the message.
        if let Some((tag, _)) = rolled_back()
            && st.db.get_config(KEY_BAD, "") != tag
            && let Err(e) = st.db.set_config(KEY_BAD, &tag)
        {
            tracing::error!("update: {e}");
        }
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let s = cfg_settings(&st);
        let now = crate::now_secs();
        // A secondary is told by the primary.
        if (!s.auto && s.at.is_none()) || crate::cluster::secondary() {
            continue;
        }
        // Broom's own doing, no administrator's: after a split it must not count as one.
        let spent = || {
            let _ = (st.db).update_config_auto(KEY_AT, "", &mut |_| Ok(Some(String::new())));
        };
        let since = crate::cluster::led_since();
        if s.at.is_some_and(|at| went_by(at, since, now)) {
            spent();
            let note =
                "Scheduled update skipped: its time went by while there was another primary.";
            let _ = st.db.set_config(KEY_NOTE, note);
            continue;
        }
        let st2 = st.clone();
        let (did, back) = tokio::task::spawn_blocking(move || {
            let d = tick(&s, now, &Real(st2), &mut bg);
            (d, bg)
        })
        .await
        .unwrap_or_else(|e| (Did::Error(e.to_string()), Bg::default()));
        bg = back;
        let note = |t: String| {
            let _ = st.db.set_config(KEY_NOTE, &t);
        };
        match did {
            Did::Nothing => {}
            Did::Installed(t) => tracing::info!("auto update: installed {t}, restarting"),
            Did::ScheduleInstalled(t) => {
                tracing::info!("scheduled update: installed {t}, restarting");
                spent();
            }
            Did::ScheduleDone => {
                spent();
                note("Scheduled update: the server already runs the latest release.".into());
            }
            Did::ScheduleGaveUp(list) => {
                spent();
                note(format!(
                    "Scheduled update skipped: the server was still busy an hour after its time ({list})."
                ));
            }
            Did::Waits(tag, who) => {
                let e = format!(
                    "Automatic update: {tag} waits, because {who} is off. Switch it on, or remove it on the Servers \
                     page."
                );
                crate::notices::warn(&st, "update:waits", &e);
            }
            Did::Error(e) => {
                tracing::warn!("update: {e}");
                note(format!("Update check failed: {e}"));
                if s.at.is_some_and(|at| now >= at + SCHEDULE_PATIENCE) {
                    spent();
                }
            }
        }
    }
}

fn status_json(st: &SharedState) -> Result<serde_json::Value, String> {
    let e = env()?;
    let latest = LATEST.lock().unwrap().clone();
    let latest = latest.map(|(when, r)| match r {
        Ok(rel) => serde_json::json!({
            "when": when, "tag": rel.tag,
            "newer": decide(crate::VERSION, &Target::Latest, &rel.tag) == Step::Install,
        }),
        Err(err) => serde_json::json!({"when": when, "error": err}),
    });
    let s = cfg_settings(st);
    let act = activity(st);
    Ok(serde_json::json!({
        "version": crate::VERSION,
        "runtime": e.runtime,
        "exe": e.exe.to_string_lossy(),
        "latest": latest,
        // Of which servers the automatic update is.
        "cluster": match () {
            _ if crate::cluster::secondary() => Some("secondary"),
            _ if crate::cluster::leads_others() => Some("primary"),
            _ => None,
        },
        "auto": s.auto,
        "at": s.at,
        "note": st.db.get_config(KEY_NOTE, ""),
        "result": read_result(&e.exe),
        "busy": !act.is_empty(),
        "activity": act,
        "now": crate::now_secs(),
    }))
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(ise)?
}

/// GET /api/update/status — everything the panel shows.
#[utoipa::path(get, path = "/api/update/status", tag = "Update", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn status(State(st): State<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    blocking(move || status_json(&st).map(Json).map_err(ise)).await
}

/// POST /api/update/check — ask GitHub now.
#[utoipa::path(post, path = "/api/update/check", tag = "Update", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn check(State(st): State<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    blocking(move || {
        let _ = fetch_latest(); // its error is part of the status
        status_json(&st).map(Json).map_err(ise)
    })
    .await
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = UpdateApply)]
struct Apply {
    /// A release tag; none = the latest.
    #[serde(default)]
    tag: Option<String>,
    /// The sysadmin saw the list of what is running (or the downgrade warning) and goes on.
    #[serde(default)]
    confirm: bool,
}

/// POST /api/update/apply {tag?, confirm?} — install now. 409 + {activity, downgrade} until `confirm` when something is
/// running or the release is older; the answer comes before the restart.
#[utoipa::path(post, path = "/api/update/apply", tag = "Update", request_body = Apply, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn apply(
    State(st): State<SharedState>,
    Json(b): Json<Apply>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let target = match b.tag.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) if valid_tag(t) => Target::Tag(t.to_string()),
        Some(t) => {
            return Err(bad(format!(
                "{t:?} is not a release tag (like 2026-12-13T00-51-49Z)"
            )));
        }
        None => Target::Latest,
    };
    blocking(move || {
        if RUNNING.load(Ordering::SeqCst) {
            return Err((StatusCode::LOCKED, "an update is already running".into()));
        }
        if let Some(why) = crate::cluster::update::elsewhere() {
            return Err((StatusCode::LOCKED, why));
        }
        let rel = fetch_release(&target).map_err(bad)?;
        let step = decide(crate::VERSION, &target, &rel.tag);
        if step == Step::UpToDate {
            return Ok(Json(
                serde_json::json!({"ok": true, "msg": format!("already running {}", rel.tag)}),
            ));
        }
        let act = activity(&st);
        if (!act.is_empty() || step == Step::Downgrade) && !b.confirm {
            let body = serde_json::json!({
                "error": "confirm", "tag": rel.tag,
                "activity": act, "downgrade": step == Step::Downgrade,
            });
            return Err((StatusCode::CONFLICT, body.to_string()));
        }
        tracing::warn!(
            "update: installing {} ({step:?}) — the server restarts",
            rel.tag
        );
        run_locked(&rel, &step).map_err(bad)?;
        Ok(Json(
            serde_json::json!({"ok": true, "msg": format!("installed {}, restarting…", rel.tag)}),
        ))
    })
    .await
}

#[derive(Deserialize, utoipa::ToSchema)]
#[schema(as = UpdateSettingsBody)]
struct SettingsBody {
    auto: Option<bool>,
    /// Unix seconds of a one-shot update.
    at: Option<u64>,
    #[serde(default)]
    clear_at: bool,
}

/// POST /api/update/settings {auto?, at?, clear_at?}
#[utoipa::path(post, path = "/api/update/settings", tag = "Update", request_body = SettingsBody, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn settings(
    State(st): State<SharedState>,
    Json(b): Json<SettingsBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if let Some(at) = b.at
        && at <= crate::now_secs()
    {
        return Err(bad("that time has already passed"));
    }
    if crate::cluster::secondary() {
        let p = crate::cluster::primary_of().map_or("?".into(), |p| p.to_string());
        return Err(bad(format!(
            "the primary updates all servers: choose it there, {p}"
        )));
    }
    if let Some(a) = b.auto {
        st.db
            .set_config(KEY_AUTO, if a { "1" } else { "0" })
            .map_err(ise)?;
    }
    if let Some(at) = b.at {
        st.db.set_config(KEY_AT, &at.to_string()).map_err(ise)?;
        st.db.set_config(KEY_NOTE, "").map_err(ise)?;
    } else if b.clear_at {
        st.db.set_config(KEY_AT, "").map_err(ise)?;
    }
    Ok(crate::api::ok())
}

/// POST /api/update/dismiss — the last result and note are read.
#[utoipa::path(post, path = "/api/update/dismiss", tag = "Update", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn dismiss(State(st): State<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    if let Ok(e) = env() {
        let _ = std::fs::remove_file(result_path(&e.exe));
    }
    st.db.set_config(KEY_NOTE, "").map_err(ise)?;
    Ok(crate::api::ok())
}

/// This module's routes for the OpenAPI document (openapi.rs).
#[derive(utoipa::OpenApi)]
#[openapi(paths(status, check, apply, settings, dismiss))]
struct Api;

pub(crate) fn openapi() -> utoipa::openapi::OpenApi {
    <Api as utoipa::OpenApi>::openapi()
}

#[cfg(test)]
#[path = "../tests/unit/update.rs"]
mod tests;
