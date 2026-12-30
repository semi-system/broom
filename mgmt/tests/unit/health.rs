use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::{Notify, oneshot};
use tokio::time::{advance, sleep};

fn all_ok() -> [(&'static str, ComponentStatus, bool); COMPONENTS.len()] {
    COMPONENTS.map(|name| (name, ComponentStatus::Ok, true))
}

#[test]
fn reports_dependency_failures_at_the_right_level() {
    let ok = Report::collect(all_ok(), false);
    assert_eq!(ok.status, Status::Ok);
    assert_eq!(ok.http_status(), StatusCode::OK);

    let mut components = all_ok();
    components[0].1 = ComponentStatus::Unavailable;
    let degraded = Report::collect(components, true);
    assert_eq!(degraded.status, Status::Degraded);
    assert_eq!(degraded.http_status(), StatusCode::OK);
    assert_eq!(
        degraded.components["database"],
        ComponentStatus::Unavailable
    );

    let unavailable = Report::collect(components, false);
    assert_eq!(unavailable.status, Status::Unavailable);
    assert_eq!(unavailable.http_status(), StatusCode::SERVICE_UNAVAILABLE);

    components[1].1 = ComponentStatus::Unavailable;
    assert_eq!(
        Report::collect(components, true).status,
        Status::Unavailable
    );

    let mut components = all_ok();
    components[6] = ("dns", ComponentStatus::Unavailable, false);
    components[5].1 = ComponentStatus::Disabled;
    assert_eq!(Report::collect(components, false).status, Status::Degraded);
    components[6].1 = ComponentStatus::Disabled;
    assert_eq!(Report::collect(components, false).status, Status::Ok);
}

#[tokio::test(start_paused = true)]
async fn caches_failures_and_shares_one_round_until_ttl_from_completion() {
    let cache = Cache::default();
    let runs = Arc::new(AtomicUsize::new(0));
    let refresh = || {
        let runs = runs.clone();
        move |_| async move {
            runs.fetch_add(1, Ordering::Relaxed);
            sleep(Duration::from_millis(30)).await;
            Report::unavailable()
        }
    };

    let clients = futures_util::future::join_all((0..20).map(|_| cache.get(refresh()))).await;
    let first = &clients[0];
    assert!(clients.iter().all(|other| Arc::ptr_eq(first, other)));
    assert_eq!(runs.load(Ordering::Relaxed), 1);
    assert_eq!(first.status, StatusCode::SERVICE_UNAVAILABLE);

    // The time spent refreshing does not count against the TTL.
    advance(TTL - Duration::from_millis(1)).await;
    assert!(Arc::ptr_eq(first, &cache.get(refresh()).await));
    assert_eq!(runs.load(Ordering::Relaxed), 1);

    advance(Duration::from_millis(1)).await;
    let clients = futures_util::future::join_all((0..20).map(|_| cache.get(refresh()))).await;
    assert!(!Arc::ptr_eq(first, &clients[0]));
    assert!(clients.iter().all(|other| Arc::ptr_eq(&clients[0], other)));
    assert_eq!(runs.load(Ordering::Relaxed), 2);
}

#[tokio::test]
async fn dropping_the_first_request_does_not_cancel_the_round() {
    let cache = Cache::default();
    let first_cache = cache.clone();
    let (started, running) = oneshot::channel();
    let finish = Arc::new(Notify::new());
    let worker = finish.clone();
    let first = tokio::spawn(async move {
        first_cache
            .get(move |_| async move {
                let _ = started.send(());
                worker.notified().await;
                Report::collect(all_ok(), false)
            })
            .await
    });
    running.await.unwrap();
    first.abort();
    finish.notify_one();
    let snapshot = cache
        .get(|_| async { panic!("opened a second probe round") })
        .await;
    assert_eq!(snapshot.status, StatusCode::OK);
    let report: serde_json::Value = serde_json::from_slice(&snapshot.body).unwrap();
    assert_eq!(report["status"], "ok");
}

#[tokio::test(start_paused = true)]
async fn a_timed_out_configuration_read_keeps_its_slot_until_it_stops() {
    let probe = BlockingProbe::default();
    let (started, running) = oneshot::channel();
    let (release, held) = std::sync::mpsc::channel();
    let deadline = Instant::now() + CONFIG_TIMEOUT;
    let round = probe.run(deadline, move || {
        let _ = started.send(());
        let _ = held.recv();
        Ok(())
    });
    tokio::pin!(round);
    tokio::select! {
        _ = &mut round => panic!("probe finished before its timeout"),
        started = running => started.unwrap(),
    }
    advance(CONFIG_TIMEOUT).await;
    assert_eq!(round.await.unwrap_err(), "probe deadline exceeded");
    let result = probe.run(Instant::now() + CONFIG_TIMEOUT, || Ok(())).await;
    assert_eq!(result.unwrap_err(), "previous probe is still running");
    release.send(()).unwrap();
    let permit = probe.0.acquire().await.unwrap();
    drop(permit);
    // The blocking worker is gone and a fresh probe can acquire the slot.
    tokio::time::resume();
    probe
        .run(Instant::now() + PROBE_TIMEOUT, || Ok(()))
        .await
        .unwrap();
}

#[tokio::test(start_paused = true)]
async fn reports_all_components_when_one_probe_times_out() {
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let result = bounded(deadline, std::future::pending::<Result<(), String>>()).await;
    let mut components = all_ok();
    components[2].1 = observed("boot-assets", result);
    let report = Report::collect(components, false);
    assert_eq!(report.components.len(), COMPONENTS.len());
    assert_eq!(
        report.components["boot-assets"],
        ComponentStatus::Unavailable
    );
    assert_eq!(report.components["database"], ComponentStatus::Ok);
    assert_eq!(report.http_status(), StatusCode::SERVICE_UNAVAILABLE);
}

#[tokio::test]
async fn component_responses_use_their_own_state_and_only_known_paths_are_public() {
    let mut states = all_ok();
    states[6] = ("dns", ComponentStatus::Unavailable, false);
    states[7] = ("https", ComponentStatus::Disabled, false);
    let snapshot = Snapshot::new(Report::collect(states, false));
    assert_eq!(snapshot.status, StatusCode::OK);
    let spec = include_str!("../../../api/v2/openapi.yaml");
    for (name, state, _) in states {
        let path = format!("{PATH}/{name}");
        assert!(spec.lines().any(|line| line.trim() == format!("{path}:")));
        let response = snapshot.component_response(name);
        assert_eq!(
            response.status().as_u16(),
            if name == "dns" { 503 } else { 200 }
        );
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        let body = axum::body::to_bytes(response.into_body(), 128)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
            serde_json::json!({"status": state})
        );
    }
}

#[test]
fn dhcp_health_follows_listener_duty() {
    use ComponentStatus::{Disabled, Ok, Unavailable};
    for running in [true, false] {
        let expected = if running { Ok } else { Unavailable };
        assert_eq!(dhcp_status("off", false, running), (Disabled, false));
        assert_eq!(dhcp_status("off", true, running), (expected, true));
        for secondary in [true, false] {
            assert_eq!(dhcp_status("full", secondary, running), (expected, true));
            assert_eq!(
                dhcp_status("invalid", secondary, running),
                (Unavailable, true)
            );
        }
    }
}

#[tokio::test(start_paused = true)]
async fn round_timeout_and_panic_are_cached_and_recover() {
    let cache = Cache::default();
    let start = Instant::now();
    let timeout = cache.get(|_| std::future::pending()).await;
    assert_eq!(Instant::now() - start, ROUND_TIMEOUT);
    assert_eq!(timeout.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        timeout
            .components
            .values()
            .all(|v| *v == ComponentStatus::Unavailable)
    );
    assert!(Arc::ptr_eq(
        &timeout,
        &cache.get(|_| async { panic!("early refresh") }).await
    ));
    advance(TTL).await;
    let failed = cache.get(|_| async { panic!("private diagnostic") }).await;
    assert!(!Arc::ptr_eq(&timeout, &failed));
    assert_eq!(failed.body, timeout.body);
    advance(TTL).await;
    let healthy = cache
        .get(|_| async { Report::collect(all_ok(), false) })
        .await;
    assert_eq!(healthy.status, StatusCode::OK);
    advance(TTL - Duration::from_millis(1)).await;
    assert!(Arc::ptr_eq(
        &healthy,
        &cache.get(|_| async { Report::unavailable() }).await
    ));
}

fn settings() -> Settings {
    Settings {
        values: HashMap::new(),
        images: vec![],
    }
}

#[test]
fn health_storage_and_boot_files_recover_independently() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("broom-health-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    let mut config = settings();
    let dir = root.join("broom/linux");
    config.values.insert(
        "volumes".into(),
        serde_json::json!([{"id":"test","path":dir}]).to_string(),
    );
    assert!(storage(&config, &root).is_err());
    fs::create_dir_all(&dir).unwrap();
    storage(&config, &root).unwrap();
    config.values.insert(
        "volumes".into(),
        serde_json::json!([{"id":"test","path":dir,"uuid":"absent"}]).to_string(),
    );
    assert!(storage(&config, &root).is_err());
    config.values.clear();
    let db = crate::db::open(":memory:").unwrap();
    db.add_image(&crate::db::NewImage {
        name: "linux",
        os: "linux",
        boot_script: Some("boot"),
        cache_mode: "disk",
    })
    .unwrap();
    config.images = db.health_inputs(CONFIG_KEYS).unwrap().1;
    assert!(iscsi_required(&config).unwrap());
    let kernel = dir.join("vmlinuz");
    fs::write(dir.join("initrd.img"), [1]).unwrap();
    assert!(boot_assets(&config, &root).is_err());
    fs::write(&kernel, []).unwrap();
    assert!(boot_assets(&config, &root).is_err());
    fs::write(&kernel, [1]).unwrap();
    boot_assets(&config, &root).unwrap();
    config.images[0].os = "windows".into();
    assert!(!iscsi_required(&config).unwrap());
    assert!(
        boot_assets(&config, &root)
            .unwrap_err()
            .contains("broom-stage")
    );
    fs::remove_dir_all(&root).unwrap();
    assert!(storage(&config, &root).is_err());
}

#[test]
fn health_iscsi_status_follows_configured_dependencies() {
    use ComponentStatus::{Disabled, Ok as Healthy, Unavailable};
    for probe in [Ok(()), Err("socket missing".to_owned())] {
        assert_eq!(iscsi_status(Ok(false), probe.clone()), (Disabled, false));
        assert_eq!(
            iscsi_status(Err("invalid configuration".into()), probe),
            (Unavailable, true)
        );
    }
    assert_eq!(iscsi_status(Ok(true), Ok(())), (Healthy, true));
    assert_eq!(
        iscsi_status(Ok(true), Err("socket missing".into())),
        (Unavailable, true)
    );
}

#[test]
fn health_iscsi_dependencies_and_invalid_configuration() {
    let mut config = settings();
    for (key, value) in [
        (
            "games_disks",
            r#"[{"name":"games","letter":"D","size_gb":1}]"#,
        ),
        ("diskless_goldens", r#"[{"name":"base","size_gb":1}]"#),
    ] {
        assert!(!iscsi_required(&config).unwrap());
        config.values.insert(key.into(), value.into());
        assert!(iscsi_required(&config).unwrap());
        config.values.insert(key.into(), "invalid".into());
        assert!(iscsi_required(&config).is_err());
        config.values.clear();
    }
}

#[tokio::test]
async fn health_invalid_dns_configuration_and_recovery() {
    let mut config = settings();
    let deadline = Instant::now() + PROBE_TIMEOUT;
    for mode in ["on", "invalid"] {
        config.values.insert("dns_mode".into(), mode.into());
        assert_eq!(
            dns(&config, deadline).await,
            (ComponentStatus::Unavailable, true)
        );
    }
    config.values.clear();
    assert_eq!(
        dns(&config, deadline).await,
        (ComponentStatus::Disabled, false)
    );
}

#[test]
fn health_multiple_failures_recover_in_priority_order_without_diagnostics() {
    let mut states = all_ok();
    states[6] = (
        "dns",
        observed::<()>("dns", Err("/private/db token=secret".into())),
        false,
    );
    states[8] = ("cluster", ComponentStatus::Unavailable, false);
    states[3].1 = ComponentStatus::Unavailable;
    let failed = Snapshot::new(Report::collect(states, false));
    assert_eq!(failed.status, StatusCode::SERVICE_UNAVAILABLE);
    let body = std::str::from_utf8(&failed.body).unwrap();
    assert!(!body.contains("private") && !body.contains("secret"));
    states[3].1 = ComponentStatus::Ok;
    assert_eq!(Report::collect(states, false).status, Status::Degraded);
    states[6].1 = ComponentStatus::Ok;
    assert_eq!(Report::collect(states, false).status, Status::Degraded);
    states[8].1 = ComponentStatus::Ok;
    assert_eq!(Report::collect(states, false).status, Status::Ok);
}
