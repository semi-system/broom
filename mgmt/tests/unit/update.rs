use super::*;

#[test]
fn tag_validation() {
    assert!(valid_tag("2026-12-13T00-51-49Z"));
    for bad in [
        "",
        "../x",
        "2026-12-13T00-51-49Z/..",
        "2026-12-13T00:51:49Z",
        "2026-12-13T00-51-49Z\n",
        "2026-12-13T00-51-49Z?x=1",
        "2026-12-13T00-51-49Zx",
        "latest",
        "v0.5.5-deb9fbe",
        "２０２６-12-13T00-51-49Z",
    ] {
        assert!(!valid_tag(bad), "{bad:?} must be refused");
    }
}

#[test]
fn release_json_is_read() {
    let ok = r#"{"tag_name":"2026-12-13T00-51-49Z","assets":[
        {"name":"broom-assets.zip","browser_download_url":"https://x/a.zip"},
        {"name":"bootrom-mgmt","browser_download_url":"https://x/bootrom-mgmt"},
        {"name":"SHA256SUMS","browser_download_url":"https://x/SHA256SUMS"}]}"#;
    let r = parse_release(ok).unwrap();
    assert_eq!(r.tag, "2026-12-13T00-51-49Z");
    assert_eq!(r.bin_url, "https://x/bootrom-mgmt");
    assert_eq!(r.sums_url, "https://x/SHA256SUMS");
    let no_sums = r#"{"tag_name":"2026-12-13T00-51-49Z","assets":[
        {"name":"bootrom-mgmt","browser_download_url":"https://x/bootrom-mgmt"}]}"#;
    assert!(parse_release(no_sums).unwrap_err().contains("SHA256SUMS"));
    let no_bin = r#"{"tag_name":"2026-12-13T00-51-49Z","assets":[]}"#;
    assert!(parse_release(no_bin).unwrap_err().contains("bootrom-mgmt"));
    let bad_tag = r#"{"tag_name":"../x","assets":[]}"#;
    assert!(parse_release(bad_tag).is_err());
    assert!(parse_release("not json").is_err());
}

#[test]
fn sums_line() {
    let h = "ab".repeat(32);
    let t = format!(
        "{} *other\n{}  bootrom-mgmt\n",
        "cd".repeat(32),
        h.to_uppercase()
    );
    assert_eq!(sum_for(&t, "bootrom-mgmt"), Some(h.clone()));
    assert_eq!(
        sum_for(&format!("{h} *bootrom-mgmt"), "bootrom-mgmt"),
        Some(h)
    );
    assert_eq!(sum_for("cd  other\n", "bootrom-mgmt"), None);
    assert_eq!(sum_for("zz  bootrom-mgmt\n", "bootrom-mgmt"), None);
    assert_eq!(sum_for("", "bootrom-mgmt"), None);
}

#[test]
fn elf_magic() {
    assert!(is_elf(b"\x7fELF\x02\x01"));
    assert!(!is_elf(b"MZ\x90\x00"));
    assert!(!is_elf(b"<html>"));
    assert!(!is_elf(b""));
}

#[test]
fn decide_table() {
    let cur = "2026-12-13T00-40-17Z";
    let newer = "2026-12-13T00-51-49Z";
    let older = "2026-12-09T04-03-23Z";
    assert_eq!(decide(cur, &Target::Latest, newer), Step::Install);
    assert_eq!(decide(cur, &Target::Latest, cur), Step::UpToDate);
    assert_eq!(decide(cur, &Target::Latest, older), Step::UpToDate);
    let tag = |t: &str| Target::Tag(t.to_string());
    assert_eq!(decide(cur, &tag(newer), newer), Step::Install);
    assert_eq!(decide(cur, &tag(cur), cur), Step::UpToDate);
    assert_eq!(decide(cur, &tag(older), older), Step::Downgrade);
}

#[test]
fn runtime_detection() {
    let cg = "0::/system.slice/bootrom-mgmt.service\n";
    let exe = "/opt/bootrom/bootrom-mgmt";
    let es = "{ path=/opt/bootrom/bootrom-mgmt ; argv[]=/opt/bootrom/bootrom-mgmt ; }";
    assert_eq!(
        detect_runtime(cg, true, Some(es), exe),
        Runtime::Service("bootrom-mgmt.service".into())
    );
    assert_eq!(
        detect_runtime(cg, true, Some("{ path=/usr/bin/other }"), exe),
        Runtime::Manual
    );
    assert_eq!(detect_runtime(cg, false, Some(es), exe), Runtime::Manual);
    assert_eq!(detect_runtime(cg, true, None, exe), Runtime::Manual);
    let session = "0::/user.slice/user-1000.slice/session-3.scope\n";
    assert_eq!(
        detect_runtime(session, true, Some(es), exe),
        Runtime::Manual
    );
    // a cgroup of the older hierarchy format
    let v1 = "1:name=systemd:/system.slice/broom.service\n";
    assert_eq!(
        detect_runtime(v1, true, Some(es), exe),
        Runtime::Service("broom.service".into())
    );
}

#[test]
fn exe_deleted_suffix() {
    assert_eq!(
        clean_exe("/opt/b/bootrom-mgmt (deleted)"),
        "/opt/b/bootrom-mgmt"
    );
    assert_eq!(clean_exe("/opt/b/bootrom-mgmt"), "/opt/b/bootrom-mgmt");
}

#[test]
fn api_urls() {
    assert!(api_url(&Target::Latest).ends_with("/releases/latest"));
    assert!(
        api_url(&Target::Tag("2026-12-13T00-51-49Z".into()))
            .ends_with("/releases/tags/2026-12-13T00-51-49Z")
    );
}

fn idle() -> Sources {
    Sources {
        iscsi: vec![],
        transfers: vec![],
        jobs: vec![],
        add_hardware: None,
        maintenance_vm: None,
        diagnostics: 0,
        packages: false,
    }
}

#[test]
fn idle_is_empty() {
    assert!(collect(idle()).is_empty());
}

#[test]
fn iscsi_groups_ips() {
    let s = Sources {
        iscsi: vec!["10.0.0.5".into(), "10.0.0.6".into(), "10.0.0.5".into()],
        ..idle()
    };
    let b = collect(s);
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].kind, "iscsi");
    assert_eq!(b[0].count, 3);
    assert_eq!(b[0].detail, "10.0.0.5, 10.0.0.6");
}

#[test]
fn each_source_has_its_kind() {
    let e = |kind, ip: &str| crate::activity::Entry {
        kind,
        ip: ip.into(),
        detail: "win11".into(),
    };
    let s = Sources {
        iscsi: vec!["10.0.0.5".into()],
        transfers: vec![e("deploy", "10.0.0.8"), e("upload", "10.0.0.7")],
        jobs: vec![
            ("win11".into(), "⏳ publishing".into()),
            ("bench:server".into(), "⏳ measuring".into()),
        ],
        add_hardware: Some("win11".into()),
        maintenance_vm: Some("win11".into()),
        diagnostics: 2,
        packages: true,
    };
    let kinds: Vec<_> = collect(s).into_iter().map(|b| b.kind).collect();
    assert_eq!(
        kinds,
        [
            "iscsi",
            "upload",
            "deploy",
            "image-job",
            "benchmark",
            "add-hardware",
            "maintenance-vm",
            "diagnostics",
            "packages"
        ]
    );
}

#[test]
fn finished_image_jobs_do_not_count() {
    let s = Sources {
        jobs: vec![
            ("a".into(), "✅ done".into()),
            ("b".into(), "❌ failed: x".into()),
            ("c".into(), String::new()),
            ("d".into(), "⏳ publishing".into()),
        ],
        ..idle()
    };
    let b = collect(s);
    assert_eq!(b.len(), 1);
    assert_eq!(
        (b[0].kind.as_str(), b[0].detail.as_str()),
        ("image-job", "d")
    );
}

// ---------- install ----------

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// A tiny HTTP server: path → body (404 for the rest). Answers the base URL and a counter of the requests it got.
fn serve(routes: Vec<(&'static str, Vec<u8>)>) -> (String, Arc<AtomicUsize>) {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (h, routes) = (h.clone(), routes.clone());
            std::thread::spawn(move || {
                let mut s = s;
                let mut buf = [0u8; 2048];
                let n = s.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                h.fetch_add(1, Ordering::SeqCst);
                let (code, body) = match routes.iter().find(|(p, _)| *p == path) {
                    Some((_, b)) => ("200 OK", b.clone()),
                    None => ("404 Not Found", b"no".to_vec()),
                };
                let _ = write!(
                    s,
                    "HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(&body);
            });
        }
    });
    (base, hits)
}

fn sha(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    crate::auth::hex(&Sha256::digest(b))
}

struct Rec {
    calls: Mutex<usize>,
    fail: Option<&'static str>,
}
impl Rec {
    fn ok() -> Rec {
        Rec {
            calls: Mutex::new(0),
            fail: None,
        }
    }
    fn calls(&self) -> usize {
        *self.calls.lock().unwrap()
    }
}
impl Restarter for Rec {
    fn restart(&self, _: &Env) -> Result<(), String> {
        *self.calls.lock().unwrap() += 1;
        self.fail.map_or(Ok(()), |e| Err(e.to_string()))
    }
}

const OLD: &[u8] = b"\x7fELF-old-binary";
const NEW: &[u8] = b"\x7fELF-new-binary-longer";

fn sandbox(name: &str) -> (Env, PathBuf) {
    let d = std::env::temp_dir().join(format!("broom_t_update_{name}"));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let exe = d.join("bootrom-mgmt");
    std::fs::write(&exe, OLD).unwrap();
    std::fs::write(d.join("bootrom.db"), b"old-db").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    (
        Env {
            exe,
            db: d.join("bootrom.db"),
            runtime: Runtime::Manual,
        },
        d,
    )
}

fn release(base: &str, tag: &str) -> Release {
    Release {
        tag: tag.into(),
        bin_url: format!("{base}/bootrom-mgmt"),
        sums_url: format!("{base}/SHA256SUMS"),
    }
}

fn read(p: &Path) -> Vec<u8> {
    std::fs::read(p).unwrap()
}

const TAG: &str = "2026-12-20T00-00-00Z";

#[test]
fn good_release_is_installed() {
    let (env, d) = sandbox("good");
    let sums = format!("{}  bootrom-mgmt\n", sha(NEW)).into_bytes();
    let (base, _) = serve(vec![("/bootrom-mgmt", NEW.to_vec()), ("/SHA256SUMS", sums)]);
    let r = Rec::ok();
    install(&env, &release(&base, TAG), &Step::Install, &r).unwrap();
    assert_eq!(read(&env.exe), NEW);
    assert_eq!(read(&d.join("bootrom-mgmt.prev")), OLD);
    assert!(!d.join("bootrom-mgmt.new").exists());
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&env.exe).unwrap().permissions().mode() & 0o111,
        0o111
    );
    assert_eq!(r.calls(), 1);
    assert!(!d.join(format!("bootrom.db.before-{TAG}")).exists());
}

#[test]
fn wrong_hash_is_refused() {
    let (env, d) = sandbox("hash");
    let sums = format!("{}  bootrom-mgmt\n", sha(b"something else")).into_bytes();
    let (base, _) = serve(vec![("/bootrom-mgmt", NEW.to_vec()), ("/SHA256SUMS", sums)]);
    let r = Rec::ok();
    let e = install(&env, &release(&base, TAG), &Step::Install, &r).unwrap_err();
    assert!(e.contains("sha256"), "{e}");
    assert_eq!(read(&env.exe), OLD);
    assert!(!d.join("bootrom-mgmt.new").exists());
    assert_eq!(r.calls(), 0);
}

#[test]
fn missing_sums_line_is_refused() {
    let (env, _) = sandbox("nosum");
    let sums = format!("{}  other-file\n", sha(NEW)).into_bytes();
    let (base, _) = serve(vec![("/bootrom-mgmt", NEW.to_vec()), ("/SHA256SUMS", sums)]);
    let r = Rec::ok();
    assert!(install(&env, &release(&base, TAG), &Step::Install, &r).is_err());
    assert_eq!((read(&env.exe), r.calls()), (OLD.to_vec(), 0));
}

#[test]
fn not_elf_is_refused() {
    let (env, _) = sandbox("elf");
    let html = b"<html>rate limited</html>".to_vec();
    let sums = format!("{}  bootrom-mgmt\n", sha(&html)).into_bytes();
    let (base, _) = serve(vec![("/bootrom-mgmt", html), ("/SHA256SUMS", sums)]);
    let r = Rec::ok();
    let e = install(&env, &release(&base, TAG), &Step::Install, &r).unwrap_err();
    assert!(e.contains("ELF"), "{e}");
    assert_eq!((read(&env.exe), r.calls()), (OLD.to_vec(), 0));
}

#[test]
fn read_only_dir_fails_before_download() {
    let (mut env, d) = sandbox("ro");
    let (base, hits) = serve(vec![]);
    // The binary's directory does not exist for writing: a file where the directory should be.
    env.exe = d.join("bootrom-mgmt").join("nested").join("bootrom-mgmt");
    let r = Rec::ok();
    assert!(install(&env, &release(&base, TAG), &Step::Install, &r).is_err());
    assert_eq!((hits.load(Ordering::SeqCst), r.calls()), (0, 0));
}

#[test]
fn downgrade_backs_up_db() {
    let (env, d) = sandbox("down");
    let sums = format!("{}  bootrom-mgmt\n", sha(NEW)).into_bytes();
    let (base, _) = serve(vec![("/bootrom-mgmt", NEW.to_vec()), ("/SHA256SUMS", sums)]);
    let r = Rec::ok();
    install(&env, &release(&base, TAG), &Step::Downgrade, &r).unwrap();
    assert_eq!(read(&d.join(format!("bootrom.db.before-{TAG}"))), b"old-db");
    assert_eq!(read(&env.exe), NEW);
}

#[test]
fn service_restart_failure_keeps_new_binary_and_says_so() {
    let (mut env, d) = sandbox("restart");
    env.runtime = Runtime::Service("bootrom-mgmt.service".into());
    let sums = format!("{}  bootrom-mgmt\n", sha(NEW)).into_bytes();
    let (base, _) = serve(vec![("/bootrom-mgmt", NEW.to_vec()), ("/SHA256SUMS", sums)]);
    let r = Rec {
        calls: Mutex::new(0),
        fail: Some("no such unit"),
    };
    let e = install(&env, &release(&base, TAG), &Step::Install, &r).unwrap_err();
    assert!(
        e.contains("restart failed") && e.contains("no such unit"),
        "{e}"
    );
    assert_eq!(read(&env.exe), NEW);
    assert_eq!(read(&d.join("bootrom-mgmt.prev")), OLD);
}

// ---------- start-up guard ----------

fn pending(env: &Env, from: &str, to: &str, starts: u32) {
    write_pending(
        &env.exe,
        &Pending {
            from: from.into(),
            to: to.into(),
            starts,
        },
    )
    .unwrap();
}

fn result_of(env: &Env) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(result_path(&env.exe)).unwrap()).unwrap()
}

#[test]
fn no_marker_is_clean() {
    let (env, _) = sandbox("g_none");
    let r = Rec::ok();
    assert_eq!(on_start(&env, &r, &|| "log".into()), Boot::Clean);
    assert_eq!((read(&env.exe), r.calls()), (OLD.to_vec(), 0));
}

#[test]
fn first_start_marks_proving() {
    let (env, _) = sandbox("g_first");
    pending(&env, "2026-12-13T00-51-49Z", TAG, 0);
    let r = Rec::ok();
    assert_eq!(on_start(&env, &r, &|| "log".into()), Boot::Proving);
    assert_eq!(read_pending(&env.exe).unwrap().starts, 1);
    assert_eq!((read(&env.exe), r.calls()), (OLD.to_vec(), 0));
}

#[test]
fn second_start_rolls_back() {
    let (env, d) = sandbox("g_back");
    // the state right after install(): the new binary in place, the old one as .prev
    std::fs::write(&env.exe, NEW).unwrap();
    std::fs::write(d.join("bootrom-mgmt.prev"), OLD).unwrap();
    pending(&env, "2026-12-13T00-51-49Z", TAG, 1);
    let r = Rec::ok();
    assert_eq!(
        on_start(&env, &r, &|| "panicked at main.rs:1".into()),
        Boot::RolledBack
    );
    assert_eq!(read(&env.exe), OLD);
    assert_eq!(read(&d.join("bootrom-mgmt.failed")), NEW);
    assert!(read_pending(&env.exe).is_none());
    assert_eq!(r.calls(), 1);
    let j = result_of(&env);
    assert_eq!(j["ok"], false);
    assert_eq!(j["tag"], TAG);
    assert!(j["log"].as_str().unwrap().contains("panicked at main.rs:1"));
}

#[test]
fn prove_clears_marker_and_records_success() {
    let (env, _) = sandbox("g_prove");
    pending(&env, "2026-12-13T00-51-49Z", TAG, 1);
    prove(&env);
    assert!(read_pending(&env.exe).is_none());
    let j = result_of(&env);
    assert_eq!(
        (j["ok"].as_bool(), j["tag"].as_str()),
        (Some(true), Some(TAG))
    );
}

#[test]
fn rollback_without_prev_reports_instead_of_panicking() {
    let (env, _) = sandbox("g_noprev");
    pending(&env, "2026-12-13T00-51-49Z", TAG, 1);
    let r = Rec::ok();
    assert_eq!(on_start(&env, &r, &|| "log".into()), Boot::Clean);
    assert_eq!((read(&env.exe), r.calls()), (OLD.to_vec(), 0));
    assert!(read_pending(&env.exe).is_none());
    let j = result_of(&env);
    assert_eq!(j["ok"], false);
    assert!(j["msg"].as_str().unwrap().contains("no previous"));
}

#[test]
fn install_leaves_the_marker_and_a_manual_restart_failure_rolls_back() {
    let (env, d) = sandbox("g_install");
    let sums = format!("{}  bootrom-mgmt\n", sha(NEW)).into_bytes();
    let (base, _) = serve(vec![("/bootrom-mgmt", NEW.to_vec()), ("/SHA256SUMS", sums)]);
    let r = Rec::ok();
    install(&env, &release(&base, TAG), &Step::Install, &r).unwrap();
    let p = read_pending(&env.exe).unwrap();
    assert_eq!((p.to.as_str(), p.starts), (TAG, 0));
    // A manual run whose exec failed: the old process is still alive, so the swap is undone at once.
    let (env2, d2) = sandbox("g_install2");
    let sums = format!("{}  bootrom-mgmt\n", sha(NEW)).into_bytes();
    let (base2, _) = serve(vec![("/bootrom-mgmt", NEW.to_vec()), ("/SHA256SUMS", sums)]);
    let r2 = Rec {
        calls: Mutex::new(0),
        fail: Some("exec: bad"),
    };
    let e = install(&env2, &release(&base2, TAG), &Step::Install, &r2).unwrap_err();
    assert!(
        e.contains("restart failed") && e.contains("rolled back"),
        "{e}"
    );
    assert_eq!(read(&env2.exe), OLD);
    assert!(read_pending(&env2.exe).is_none());
    let _ = d;
    let _ = d2;
}

// ---------- auto update and schedule ----------

use std::cell::{Cell, RefCell};

struct Fake {
    busy: Vec<Busy>,
    latest: Result<Release, String>,
    installed: RefCell<Vec<String>>,
    asked: Cell<usize>,
    bad: Option<String>,
}
impl Fake {
    fn new(latest_tag: &str) -> Fake {
        Fake {
            busy: vec![],
            latest: Ok(release("http://x", latest_tag)),
            installed: RefCell::new(vec![]),
            asked: Cell::new(0),
            bad: None,
        }
    }
}
impl Deps for Fake {
    fn version(&self) -> String {
        CUR.to_string()
    }
    fn activity(&self) -> Vec<Busy> {
        self.busy.clone()
    }
    fn latest(&self) -> Result<Release, String> {
        self.asked.set(self.asked.get() + 1);
        self.latest.clone()
    }
    fn install(&self, rel: &Release, _auto: bool) -> Result<(), String> {
        self.installed.borrow_mut().push(rel.tag.clone());
        Ok(())
    }
    fn bad(&self) -> Option<String> {
        self.bad.clone()
    }
}

/// A release that did not stay up here comes back only when somebody wants it: by a schedule, or the button.
#[test]
fn a_release_that_was_rolled_back_is_not_installed_again() {
    let new = "2999-01-01T00-00-00Z";
    let (auto, at) = (true, Some(20_000));
    let mut f = Fake::new(new);
    f.bad = Some(new.into());
    let mut bg = Bg::default();
    let on = Settings { auto, at: None };
    for t in [10_000, 10_060, 13_700] {
        assert_eq!(tick(&on, t, &f, &mut bg), Did::Nothing);
    }
    assert!(f.installed.borrow().is_empty());
    let did = tick(&Settings { auto, at }, 20_000, &f, &mut bg);
    assert_eq!(did, Did::ScheduleInstalled(new.into()));
    // The one after it is another one.
    f.latest = Ok(release("http://x", "2999-01-02T00-00-00Z"));
    assert!(matches!(tick(&on, 30_000, &f, &mut bg), Did::Installed(_)));
}

fn busy_one() -> Vec<Busy> {
    vec![Busy {
        kind: "iscsi".into(),
        detail: "10.0.0.5".into(),
        count: 1,
    }]
}

#[test]
fn schedule_outcome_table() {
    let at = 1_000_000;
    assert_eq!(schedule_outcome(at, at - 1, false), Sched::NotYet);
    assert_eq!(schedule_outcome(at, at - 1, true), Sched::NotYet);
    assert_eq!(schedule_outcome(at, at, false), Sched::Run);
    assert_eq!(schedule_outcome(at, at + 5000, false), Sched::Run);
    assert_eq!(schedule_outcome(at, at, true), Sched::Wait);
    assert_eq!(schedule_outcome(at, at + 3599, true), Sched::Wait);
    assert_eq!(schedule_outcome(at, at + 3600, true), Sched::GiveUp);
}

/// A tag that is "the running version" even in a test build, whose own VERSION is "dev".
const CUR: &str = "2026-12-19T00-00-00Z";

#[test]
fn auto_runs_only_when_idle_and_newer() {
    let on = Settings {
        auto: true,
        at: None,
    };
    let t0 = 10_000;
    // newer and idle → installed once
    let mut bg = Bg::default();
    let f = Fake::new("2999-01-01T00-00-00Z");
    assert!(matches!(tick(&on, t0, &f, &mut bg), Did::Installed(_)));
    assert_eq!(f.installed.borrow().len(), 1);
    // newer but busy → not installed; later, idle → installed WITHOUT asking GitHub again
    let mut bg = Bg::default();
    let mut f = Fake::new("2999-01-01T00-00-00Z");
    f.busy = busy_one();
    assert!(matches!(tick(&on, t0, &f, &mut bg), Did::Nothing));
    assert!(f.installed.borrow().is_empty());
    f.busy = vec![];
    assert!(matches!(tick(&on, t0 + 60, &f, &mut bg), Did::Installed(_)));
    assert_eq!(f.asked.get(), 1);
    // same tag → nothing, and no second GitHub question within the hour
    let mut bg = Bg::default();
    let f = Fake::new(CUR);
    assert!(matches!(tick(&on, t0, &f, &mut bg), Did::Nothing));
    assert!(matches!(tick(&on, t0 + 60, &f, &mut bg), Did::Nothing));
    assert_eq!((f.installed.borrow().len(), f.asked.get()), (0, 1));
    assert!(matches!(tick(&on, t0 + 3600, &f, &mut bg), Did::Nothing));
    assert_eq!(f.asked.get(), 2);
    // auto off → nothing, GitHub not even asked
    let off = Settings {
        auto: false,
        at: None,
    };
    let f = Fake::new("2999-01-01T00-00-00Z");
    assert!(matches!(
        tick(&off, t0, &f, &mut Bg::default()),
        Did::Nothing
    ));
    assert_eq!((f.installed.borrow().len(), f.asked.get()), (0, 0));
}

#[test]
fn auto_never_downgrades() {
    let on = Settings {
        auto: true,
        at: None,
    };
    let f = Fake::new("2000-01-01T00-00-00Z");
    assert!(matches!(
        tick(&on, 10_000, &f, &mut Bg::default()),
        Did::Nothing
    ));
    assert!(f.installed.borrow().is_empty());
}

#[test]
fn schedule_runs_waits_and_gives_up() {
    let at = 50_000;
    let s = Settings {
        auto: false,
        at: Some(at),
    };
    let new = "2999-01-01T00-00-00Z";
    let f = Fake::new(new);
    assert!(matches!(
        tick(&s, at - 1, &f, &mut Bg::default()),
        Did::Nothing
    ));
    assert_eq!(f.asked.get(), 0);
    assert!(matches!(
        tick(&s, at, &f, &mut Bg::default()),
        Did::ScheduleInstalled(_)
    ));
    let mut busy = Fake::new(new);
    busy.busy = busy_one();
    assert!(matches!(
        tick(&s, at + 60, &busy, &mut Bg::default()),
        Did::Nothing
    ));
    assert!(matches!(
        tick(&s, at + 3600, &busy, &mut Bg::default()),
        Did::ScheduleGaveUp(_)
    ));
    assert!(busy.installed.borrow().is_empty());
    // already current at the time → the schedule is spent without an install
    let cur = Fake::new(CUR);
    assert!(matches!(
        tick(&s, at, &cur, &mut Bg::default()),
        Did::ScheduleDone
    ));
}

/// A server that is off holds the update up: that is said, once.
#[test]
fn an_update_that_waits_for_a_dead_server_is_told() {
    let new = "2999-01-01T00-00-00Z";
    let on = Settings {
        auto: true,
        at: None,
    };
    let off = |who: &str| Busy {
        kind: OFF.into(),
        detail: who.into(),
        count: 1,
    };
    let (mut f, mut bg) = (Fake::new(new), Bg::default());
    f.busy = busy_one();
    assert_eq!(tick(&on, 10_000, &f, &mut bg), Did::Nothing, "only PCs");
    f.busy.push(off("two"));
    let waits = |who: &str| Did::Waits(new.into(), who.into());
    assert_eq!(tick(&on, 10_060, &f, &mut bg), waits("two"));
    assert_eq!(tick(&on, 10_120, &f, &mut bg), Did::Nothing, "told");
    f.busy = vec![off("three")];
    assert_eq!(tick(&on, 10_180, &f, &mut bg), waits("three"));
    f.busy.clear();
    assert_eq!(tick(&on, 10_240, &f, &mut bg), Did::Installed(new.into()));
}

/// The time of a schedule was over before this server became the primary: only then was it the other one's.
#[test]
fn a_schedule_that_was_the_other_primarys() {
    let late = 1000 + SCHEDULE_PATIENCE + 1;
    assert!(went_by(1000, late - 1, late));
    assert!(
        !went_by(1000, 0, late),
        "it always was the primary: it was busy"
    );
    assert!(!went_by(1000, 900, late));
    assert!(!went_by(1000, 1500, 2000), "there is still time");
}
