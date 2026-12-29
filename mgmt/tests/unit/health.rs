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
async fn a_timed_out_blocking_probe_keeps_its_slot_until_it_stops() {
    let probe = BlockingProbe::default();
    let (started, running) = oneshot::channel();
    let (release, held) = std::sync::mpsc::channel();
    let deadline = Instant::now() + PROBE_TIMEOUT;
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
    advance(PROBE_TIMEOUT).await;
    assert_eq!(round.await.unwrap_err(), "probe deadline exceeded");
    let result = probe.run(Instant::now() + PROBE_TIMEOUT, || Ok(())).await;
    assert_eq!(result.unwrap_err(), "previous probe is still running");
    release.send(()).unwrap();
}

#[tokio::test(start_paused = true)]
async fn reports_all_components_when_one_probe_times_out() {
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let result = bounded(deadline, std::future::pending::<Result<(), String>>()).await;
    let mut components = all_ok();
    components[2].1 = observed("boot-assets", result);
    let report = Report::collect(components, false);
    assert_eq!(report.components.len(), 8);
    assert_eq!(
        report.components["boot-assets"],
        ComponentStatus::Unavailable
    );
    assert_eq!(report.components["database"], ComponentStatus::Ok);
    assert_eq!(report.http_status(), StatusCode::SERVICE_UNAVAILABLE);
}
