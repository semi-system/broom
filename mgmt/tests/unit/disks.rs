use super::*;

#[test]
fn report_lines_parsed_and_bad_ones_skipped() {
    let d = parse_report(
        "eui.0025385b71b0 512110190592 1 nvme0n1 Samsung SSD 980 PRO 500GB\n\
         WDC_WD10EZEX-08WN4A0_WD-WCC6Y1 1000204886016 0 sda WDC  WD10EZEX\n\
         sdb-1953525168 1000204886016 0 sdb\n\
         bad;id 1 0 sdc x\n\
         short line\n\
         id9 notanumber 0 sdd x\n",
    );
    assert_eq!(d.len(), 3);
    assert_eq!(d[0].id, "eui.0025385b71b0");
    assert!(d[0].broom && !d[1].broom);
    assert_eq!(d[0].model, "Samsung SSD 980 PRO 500GB");
    assert_eq!(d[1].model, "WDC WD10EZEX", "spaces squeezed");
    assert_eq!((d[2].dev.as_str(), d[2].model.as_str()), ("sdb", ""));
    assert_eq!(parse_report(&"a 1 0 sda m\n".repeat(50)).len(), 32);
}

/// Another PC cannot report disks for this one, and a flood of reports is not a flood of writes.
#[test]
fn reports_are_the_machines_own_and_one_a_minute() {
    let mac = "aa:bb:cc:dd:ee:01";
    assert!(from_itself(mac, Some("AA:BB:CC:DD:EE:01")));
    assert!(from_itself(mac, None), "behind a router");
    assert!(!from_itself(mac, Some("aa:bb:cc:dd:ee:02")));

    let st = state();
    let disk = |id: &str| parse_report(&format!("{id} 1000 0 sda M"));
    let ids = || -> Vec<String> { load(&st, mac).disks.into_iter().map(|d| d.id).collect() };
    keep(&st, mac, disk("a"), 1000).unwrap();
    keep(&st, mac, disk("b"), 1059).unwrap();
    assert_eq!(ids(), ["a"]);
    keep(&st, mac, disk("b"), 1060).unwrap();
    assert_eq!(ids(), ["b"]);
}

fn state() -> crate::SharedState {
    std::sync::Arc::new(crate::AppState {
        db: crate::db::open(":memory:").unwrap(),
        health: Default::default(),
        jobs: Default::default(),
        job_tx: tokio::sync::broadcast::channel(8).0,
        versions_lock: Default::default(),
        net: Default::default(),
        pxe_seen: Default::default(),
        pxe_ip: Default::default(),
        not_reset: Default::default(),
        ssd_low: Default::default(),
    })
}
