use super::{
    LOCAL, LOCAL_S, MenuImage, NIC_STATUS, PAUSE, ask_again, bios_drive, boot_script, grant,
    granted, linux_share_gb, menu_script, pick, take_local, told, with_download_status,
};
use std::net::Ipv4Addr;

#[test]
fn boot_screen_says_whether_the_card_and_the_files_were_found() {
    assert!(NIC_STATUS.is_ascii());
    assert!(NIC_STATUS.contains("NIC driver: FOUND"));
    assert!(NIC_STATUS.contains("NIC driver: NOT FOUND"));
    assert!(NIC_STATUS.contains("sleep 8 ||"));
    assert!(NIC_STATUS.contains("/api/bootlog?"));
    assert!(NIC_STATUS.contains("imgfree broomlog ||"));
    assert!(NIC_STATUS.contains("SUBSYS_${pci/${net0/busloc}.44.2}${pci/${net0/busloc}.46.2}"));
    assert!(NIC_STATUS.contains("--timeout 5000"));
    assert!(
        !NIC_STATUS.contains("pciscan"),
        "legacy BIOS iPXE has no pciscan"
    );
    let s = with_download_status(
        "kernel http://${broom-srv}/tftp/broom-stage/vmlinuz\n\
         initrd http://${broom-srv}/tftp/broom-stage/stage.img\n\
         boot",
    );
    assert!(s.contains("echo Downloading boot kernel...\n"));
    assert!(s.contains("vmlinuz broom.debug=1 || goto dlfail\necho Boot kernel downloaded\n"));
    assert!(s.contains("echo Downloading boot image...\n"));
    assert!(s.contains("echo Boot image downloaded\n"));
    assert!(s.contains("echo Boot files are ready. This screen stays 5 seconds\n"));
    assert!(s.contains("boot || goto dlfail\n"));
    assert!(s.contains("echo Boot file download failed\n"));
    let already = "kernel http://x || goto failed\nboot || goto failed\n";
    assert_eq!(with_download_status(already), already);
}

#[test]
fn linux_share() {
    const G: u64 = 1 << 30;
    assert_eq!(
        linux_share_gb(std::iter::empty()),
        0,
        "no Linux image → Windows gets the disk"
    );
    assert_eq!(linux_share_gb([20 * G].into_iter()), 55);
    assert_eq!(
        linux_share_gb([8 * G, 20 * G + 1].into_iter()),
        64,
        "all of them cached: 8 + 21 (rounded up) + 35"
    );
}

fn img(name: &str, def: bool) -> MenuImage {
    MenuImage {
        name: name.into(),
        chain: format!("/boot/start?image={name}"),
        is_default: def,
    }
}

#[test]
fn menu_default_keys_ascii() {
    let s = menu_script(
        &[img("win-11", true), img("ubuntu", false)],
        5,
        Some("FPS-43 $x|"),
        Some(3),
        true,
        false,
        None,
    );
    assert!(s.starts_with("#!ipxe\n"));
    assert!(s.is_ascii(), "the iPXE font is ASCII only");
    assert!(s.contains("item --key 1 img1 [1] win-11\n"));
    assert!(s.contains("item --key 2 img2 [2] ubuntu\n"));
    assert!(s.contains("choose --default img1 --timeout 5000 sel || goto shell"));
    // A choice goes through the server (boot log + the image's script).
    assert!(s.contains(
        ":img1\nchain /boot/start?image=win-11&mac=${net0/mac}&ip=${net0/ip}&gw=${net0/gateway} || goto start\n"
    ));
    assert!(s.contains("set menu-footer Host: FPS-43x|IP: ${net0/ip}|MAC: ${net0/mac}\n"));
    assert!(s.contains("set broom-host FPS-43x\n"));
    assert!(
        s.contains("set broom-lic 3\n"),
        "license generation, never the key"
    );
    assert!(
        s.contains("set broom-reg 1\n"),
        "registered machine → the stage may partition its disk"
    );
    // menu_ui.c draws the countdown in the last 32 columns of the hint row (from col 46 on 80x25).
    let hint = s
        .lines()
        .find_map(|l| l.strip_prefix("set menu-hint "))
        .unwrap();
    assert!(
        2 + hint.len() <= 80 - 2 - 32,
        "menu-hint would be overwritten by the countdown"
    );
}

/// The menu holds the images of the machine's group; its own image is the default when on it, else the global one.
#[test]
fn menu_by_group_and_default() {
    let img = |id, name: &str, def, groups: &[&str]| crate::db::Image {
        id,
        name: name.into(),
        os: "windows".into(),
        active_version: None,
        is_default: def,
        boot_script: None,
        hash: None,
        cache_mode: "disk".into(),
        use_ssd: true,
        groups: groups.iter().map(|g| g.to_string()).collect(),
        preload: false,
    };
    let images = || {
        vec![
            img(1, "win11", true, &[]),
            img(2, "ubuntu", false, &[]),
            img(3, "stream", false, &["VIP"]),
        ]
    };
    let menu = |own: Option<i64>, grp: Option<&str>| {
        let m = crate::db::Machine {
            image_id: own,
            grp: grp.map(Into::into),
            ..Default::default()
        };
        let items = super::menu_images(images(), Some(&m));
        let names: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
        (
            names,
            items
                .into_iter()
                .filter(|i| i.is_default)
                .map(|i| i.name)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(
        menu(None, None),
        (vec!["win11".into(), "ubuntu".into()], vec!["win11".into()])
    );
    assert_eq!(menu(Some(2), None).1, ["ubuntu"]);
    assert_eq!(
        menu(Some(9), None).1,
        ["win11"],
        "deleted image → global default"
    );
    assert_eq!(
        menu(Some(3), Some("vip")).0,
        ["win11", "ubuntu", "stream"],
        "VIP (any case) also gets its own image"
    );
    assert_eq!(menu(Some(3), Some("vip")).1, ["stream"]);
    assert_eq!(
        menu(Some(3), None).1,
        ["win11"],
        "own image not for its group → global default"
    );
    let only_vip = super::menu_images(vec![img(3, "stream", false, &["VIP"])], None);
    assert!(
        only_vip.is_empty(),
        "unregistered machine: only images for every machine"
    );
}

/// Open endpoints log mac/ip from the query: junk (a forged log line) must never get through.
#[test]
fn client_ids_validated() {
    let s = |x: &str| x.to_string();
    let q = |mac: &str, ip: &str| {
        super::client_ids(&std::collections::HashMap::from([
            (s("mac"), s(mac)),
            (s("ip"), s(ip)),
        ]))
    };
    assert_eq!(
        q("34-5A-60-7B-2B-1D", "10.0.0.50"),
        (s("34:5a:60:7b:2b:1d"), s("10.0.0.50"))
    );
    assert_eq!(
        q("aa\nINFO client X started", "1.2.3.4\nfake"),
        (s(""), s("?"))
    );
    // Surrounding whitespace is trimmed off: what is logged is the clean MAC.
    assert_eq!(
        q("34:5a:60:7b:2b:1d\n", "999.1.1.1"),
        (s("34:5a:60:7b:2b:1d"), s("?"))
    );
    assert_eq!(super::client_ids(&Default::default()), (s(""), s("?")));
}

#[test]
fn menu_no_default_no_timeout() {
    let s = menu_script(&[img("a", false)], 10, None, None, false, false, None);
    assert!(s.contains("choose  sel || goto shell"));
    assert!(s.contains("Host: not registered|"));
    assert!(
        !s.contains("broom-host") && !s.contains("broom-lic") && !s.contains("broom-reg"),
        "unknown machine"
    );
    let s = menu_script(&[], 10, None, None, false, false, None);
    assert!(s.contains("item --key s shell [S] iPXE shell (no image yet"));
}

/// Official signed iPXE (Secure Boot) has no menu-hint/footer → the same info as `item --gap` lines, above the
/// images (number keys still map to images), still ASCII.
#[test]
fn menu_secure_boot_footer_as_gap_lines() {
    let s = menu_script(
        &[img("win-11", true)],
        5,
        Some("PC05"),
        None,
        true,
        true,
        None,
    );
    assert!(s.is_ascii());
    let item = s.find("item --key 1 img1 ").unwrap();
    let head = s
        .find(
            "item --gap Host : PC05\nitem --gap IP   : ${net0/ip}\nitem --gap MAC  : ${net0/mac}\n",
        )
        .unwrap();
    assert!(head < item && s.contains("item --gap Arrows/number to select, Enter to boot\n"));
    assert!(
        !menu_script(&[img("a", false)], 5, None, None, false, false, None).contains("item --gap")
    );
}

/// [C] Capture is on every menu (also with no image yet), last, never the default.
#[test]
fn menu_has_capture_last() {
    for imgs in [vec![img("a", true)], vec![]] {
        let s = menu_script(&imgs, 5, None, None, false, false, None);
        let c = s.find("item --key c capture [C] Capture").unwrap();
        assert!(s.find("item --key").unwrap() < c || imgs.is_empty());
        assert!(s.contains(
            ":capture\nchain /boot/capture?mac=${net0/mac}&ip=${net0/ip} || goto start\n"
        ));
        assert!(!s.contains("--default capture"));
    }
}

/// A machine waiting in the new-machines group: a line above the choices says so, and it is not "registered" for its
/// disks (render passes reg = false) — the stage asks before partitioning, as for an unknown PC.
#[test]
fn menu_note_for_waiting_machine() {
    let s = menu_script(
        &[img("win-11", true)],
        5,
        Some("NEW-6A35EB"),
        None,
        false,
        false,
        Some(super::WAITING_NOTE),
    );
    assert!(s.is_ascii());
    let note = s
        .find("item --gap New PC: waiting for an admin to move it to its group\nitem --gap\n")
        .unwrap();
    assert!(note < s.find("item --key 1 img1 ").unwrap());
    assert!(s.contains("set broom-host NEW-6A35EB\n") && !s.contains("broom-reg"));
    // Server text is not quoted in the script: nothing iPXE would expand or run.
    let s = menu_script(&[], 5, None, None, false, false, Some("a ${x} || shell #"));
    assert!(s.contains("item --gap a x  shell \n"), "{s}");
}

#[test]
fn bios_drive_numbers() {
    assert_eq!(bios_drive("0x80"), Some(0x80));
    assert_eq!(bios_drive("0x8f"), Some(0x8f));
    for bad in ["0x7f", "0x90", "0x00", "80", "0x", "0xzz", "0x180", ""] {
        assert_eq!(bios_drive(bad), None, "{bad:?}");
    }
}

#[test]
fn local_boot_is_taken_once_and_expires() {
    let now = crate::now_secs();
    LOCAL
        .lock()
        .insert("02:00:00:00:00:b1".into(), (0x81, now + LOCAL_S));
    LOCAL
        .lock()
        .insert("02:00:00:00:00:b2".into(), (0x80, now - 1));
    assert_eq!(take_local("02:00:00:00:00:b1"), Some(0x81));
    assert_eq!(
        take_local("02:00:00:00:00:b1"),
        None,
        "once: the next boot gets the menu"
    );
    assert_eq!(
        take_local("02:00:00:00:00:b2"),
        None,
        "expired: never skips a later reset"
    );
    assert!(!LOCAL.lock().contains_key("02:00:00:00:00:b2"));
}

// ---------- "Boot menu on the PCs" off: the server decides ----------

/// The PC's script: no menu, no countdown, no shell — the one entry the server holds for it, through the server.
#[test]
fn script_boots_the_selected_entry_only() {
    let sel = img("win-11", true);
    let s = boot_script(Some(&sel), Some("FPS-43 $x|"), Some(3), true, None);
    assert!(s.starts_with("#!ipxe\n"));
    assert!(s.is_ascii(), "the iPXE font is ASCII only");
    for gone in ["menu", "choose", "item ", "shell", "--timeout", "capture"] {
        assert!(
            !s.contains(gone),
            "nothing to choose on the PC: {gone:?} in {s}"
        );
    }
    // Its boot goes through the server (boot log + the image's script); a failure asks the server again.
    assert!(s.contains(
        "echo win-11\nchain /boot/start?image=win-11&mac=${net0/mac}&ip=${net0/ip}&gw=${net0/gateway} ||\n"
    ));
    assert!(s.ends_with(&format!("{PAUSE}{}", ask_again())));
    assert!(s.contains("echo Broom - FPS-43x - ${net0/ip} - ${net0/mac}\n"));
    assert!(s.contains("set broom-host FPS-43x\n"));
    assert!(
        s.contains("set broom-lic 3\n"),
        "license generation, never the key"
    );
    assert!(
        s.contains("set broom-reg 1\n"),
        "registered machine → the stage may partition its disk"
    );
    assert_eq!(
        s.matches("chain ").count(),
        2,
        "its entry, and asking again: {s}"
    );
}

/// Nothing selected: a line on the screen, then the server is asked again — in place of this script, so a PC that
/// waits for hours keeps no script behind another.
#[test]
fn script_with_nothing_to_boot_waits_and_asks_again() {
    let s = boot_script(None, None, None, false, None);
    assert!(s.is_ascii());
    assert!(s.contains("echo Broom - not registered - ${net0/ip} - ${net0/mac}\n"));
    assert!(s.contains("echo No system is selected for this PC yet (web admin: Devices)\n"));
    assert!(
        !s.contains("broom-host") && !s.contains("broom-lic") && !s.contains("broom-reg"),
        "unknown machine"
    );
    assert!(s.ends_with(
        "sleep 10 ||\nchain --autofree --replace /boot.ipxe?mac=${net0/mac}&ip=${net0/ip}\n"
    ));
    assert_eq!(s.matches("chain ").count(), 1);
    assert!(!s.contains("shell"));
}

/// A machine waiting in the new-machines group: its screen says so, and it is not "registered" for its disks (render
/// passes reg = false) — the stage asks before partitioning, as for an unknown PC.
#[test]
fn script_note_for_waiting_machine() {
    let s = boot_script(
        None,
        Some("NEW-6A35EB"),
        None,
        false,
        Some(super::WAITING_NOTE),
    );
    assert!(s.is_ascii());
    assert!(s.contains("echo New PC: waiting for an admin to move it to its group\n"));
    assert!(s.contains("set broom-host NEW-6A35EB\n") && !s.contains("broom-reg"));
    // Server text is not quoted in the script: nothing iPXE would expand or run.
    let s = boot_script(None, None, None, false, Some("a ${x} || shell #"));
    assert!(s.contains("echo a x  shell \n"), "{s}");
    let odd = MenuImage {
        name: "Install w11 (maintenance) from Win11_24H2.iso ${x} || shell".into(),
        chain: "/boot/maint?golden=w11&do=install".into(),
        is_default: true,
    };
    let s = boot_script(Some(&odd), None, None, false, None);
    assert!(
        s.contains("echo Install w11 (maintenance) from Win11_24H2.iso x  shell\n"),
        "{s}"
    );
}

fn entry(chain: &str, def: bool) -> MenuImage {
    MenuImage {
        name: chain.into(),
        chain: chain.into(),
        is_default: def,
    }
}

/// What a machine boots: work an admin started for it first, then its own choice while that is one of its entries,
/// then the automatic entry; none of them → nothing (it never boots an OS nobody selected).
#[test]
fn pick_admin_work_then_own_choice_then_automatic() {
    let (w11, ubu) = ("/boot/diskless?golden=w11", "/boot/diskless?golden=ubuntu");
    let two = [entry(w11, true), entry(ubu, false), img("old", false)];
    let chain = |i: Option<&MenuImage>| i.map(|i| i.chain.clone());
    assert_eq!(chain(pick(&two, None)).as_deref(), Some(w11));
    assert_eq!(chain(pick(&two, Some(ubu))).as_deref(), Some(ubu));
    assert_eq!(
        chain(pick(&two, Some("/boot/start?image=old"))).as_deref(),
        Some("/boot/start?image=old")
    );
    assert_eq!(
        chain(pick(&two, Some("/boot/diskless?golden=gone"))).as_deref(),
        Some(w11),
        "a choice that is no longer one of its entries: automatic again"
    );
    // Its maintenance session (or a waiting Add hardware job) comes before its own choice…
    let maint = "/boot/maint?golden=w11&do=boot";
    let work = [
        entry("/boot/maint?golden=w11&do=install", false),
        entry(maint, true),
        entry(ubu, false),
    ];
    assert_eq!(chain(pick(&work, Some(ubu))).as_deref(), Some(maint));
    // …and is never a machine's standing choice.
    let idle = [entry(maint, false), entry(ubu, true)];
    assert_eq!(chain(pick(&idle, Some(maint))).as_deref(), Some(ubu));
    // No automatic entry and no choice: nothing.
    assert_eq!(pick(&[img("a", false), img("b", false)], None), None);
    assert_eq!(pick(&[], Some(w11)), None);
}

/// /boot/start, /boot/diskless and /boot/maint answer only for what /boot.ipxe just handed that machine.
#[test]
fn only_what_was_handed_out_is_served() {
    let (a, b) = ("02:00:00:00:00:c1", "02:00:00:00:00:c2");
    assert!(
        !granted(a, "/boot/diskless?golden=w11"),
        "nothing handed out yet"
    );
    grant(a, "/boot/diskless?golden=w11");
    assert!(granted(a, "/boot/diskless?golden=w11"));
    assert!(granted(a, "/boot/diskless?golden=w11"), "its retry too");
    assert!(!granted(a, "/boot/diskless?golden=ubuntu"), "another entry");
    assert!(!granted(a, "/boot/maint?golden=w11&do=boot"));
    assert!(!granted(b, "/boot/diskless?golden=w11"), "another machine");
    grant(a, "/boot/start?image=ubu");
    assert!(
        !granted(a, "/boot/diskless?golden=w11"),
        "the last answer only"
    );
    super::GRANT.lock().insert(
        b.into(),
        ("/boot/start?image=x".into(), crate::now_secs() - 1),
    );
    assert!(!granted(b, "/boot/start?image=x"), "expired");
    grant("", "/boot/start?image=x");
    assert!(
        !granted("", "/boot/start?image=x"),
        "a request without a MAC"
    );
}

/// A PC that waits asks again every few seconds: logged when its answer changes, not at every question.
#[test]
fn a_waiting_machine_is_logged_once() {
    let mac = "02:00:00:00:00:d1";
    assert!(told(mac, "nothing"));
    assert!(!told(mac, "nothing"));
    assert!(!told(mac, "nothing"));
    assert!(told(mac, "w11 (diskless)"), "its answer changed");
    assert!(
        told(mac, "w11 (diskless)"),
        "a boot is logged at every start"
    );
    assert!(told(mac, "nothing"));
    assert!(!told(mac, "nothing"));
}

/// A server state over an in-memory database.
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

/// A machine's next start (Devices page) is that one start only, and is dropped unused after a while; its own choice
/// stays until it is changed. A deleted machine leaves neither behind.
#[test]
fn next_start_is_taken_once_and_own_choice_stays() {
    let st = state();
    assert_eq!(super::take_once(&st, 7), None);
    super::set_once(&st, 7, Some("capture")).unwrap();
    super::set_once(&st, 8, Some("shell")).unwrap();
    assert_eq!(
        super::once_of(&st, 7).map(|o| o.what).as_deref(),
        Some("capture")
    );
    assert_eq!(super::take_once(&st, 7).as_deref(), Some("capture"));
    assert_eq!(super::take_once(&st, 7), None, "once");
    assert_eq!(super::take_once(&st, 8).as_deref(), Some("shell"));
    // Not used within the hour: gone.
    let old = std::collections::HashMap::from([(
        "9".to_string(),
        super::Once {
            what: "capture".into(),
            until: crate::now_secs() - 1,
        },
    )]);
    let old = serde_json::to_string(&old).unwrap();
    st.db.set_config(super::ONCE_KEY, &old).unwrap();
    assert_eq!(super::take_once(&st, 9), None, "expired");

    let ubu = "/boot/diskless?golden=ubuntu";
    super::set_choice(&st, 7, Some(ubu)).unwrap();
    assert_eq!(super::choice_of(&st, 7).as_deref(), Some(ubu));
    assert_eq!(super::choice_of(&st, 7).as_deref(), Some(ubu), "stays");
    assert_eq!(super::choice_of(&st, 8), None);
    super::set_once(&st, 7, Some("shell")).unwrap();
    super::forget(&st, 7);
    assert_eq!(super::choice_of(&st, 7), None);
    assert_eq!(super::once_of(&st, 7), None);
}

/// The boot debug screen is off unless turned on (Settings).
#[test]
fn the_debug_screen_is_off_by_default() {
    let st = state();
    assert!(!super::boot_debug(&st));
    st.db.set_config(super::BOOT_DEBUG_KEY, "1").unwrap();
    assert!(super::boot_debug(&st));
    st.db.set_config(super::BOOT_DEBUG_KEY, "0").unwrap();
    assert!(!super::boot_debug(&st));
}

/// The boot menu on the PCs is on unless turned off (Settings); what replaces it is only taken with it off.
#[test]
fn the_menu_is_the_default() {
    let st = state();
    assert!(super::pc_menu(&st), "on by default");
    st.db.set_config(super::PC_MENU_KEY, "0").unwrap();
    assert!(!super::pc_menu(&st));
    st.db.set_config(super::PC_MENU_KEY, "1").unwrap();
    assert!(super::pc_menu(&st));
    // A refused boot goes back to the page that started it, with the menu on or off.
    assert!(super::back_to_menu(&st, "no").ends_with("sleep 5\nexit 1\n"));
    st.db.set_config(super::PC_MENU_KEY, "0").unwrap();
    assert!(super::back_to_menu(&st, "no").ends_with(&format!("{PAUSE}{}", super::NOT_BOOTED)));
}

const S1: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 11);
const S2: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 12);
const S3: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 13);
const Q: &str = "?mac=${net0/mac}&ip=${net0/ip}";

/// A PC starts with its own server, then goes on by weight (S1 the highest), whichever server makes the list.
#[test]
fn each_pc_has_its_own_order() {
    let all = [S1, S2, S3];
    assert_eq!(super::order(Some(S1), &all, &[]), [S1, S2, S3]);
    assert_eq!(super::order(Some(S2), &all, &[]), [S2, S1, S3]);
    assert_eq!(super::order(Some(S3), &all, &[]), [S3, S1, S2]);
    assert_eq!(
        super::order(None, &all, &[]),
        [S1, S2, S3],
        "no server of its own yet"
    );
    assert_eq!(
        super::order(Some(S2), &all, &[S2]),
        [S1, S3, S2],
        "known to be down: last, not 3 s lost on it"
    );
    let gone = Ipv4Addr::new(10, 0, 0, 99);
    assert_eq!(
        super::order(Some(gone), &all, &[]),
        [S1, S2, S3],
        "its server was removed"
    );
}

/// One server (or none known yet): the line Broom always wrote, on the server the script came from.
#[test]
fn one_server_is_asked_as_before() {
    for one in [&[][..], &[S1][..]] {
        for page in [super::MENU, super::ROUTE] {
            assert_eq!(super::ask(one, page, ""), format!("chain /boot.ipxe{Q}\n"));
            assert_eq!(
                super::ask(one, page, "--autofree --replace "),
                format!("chain --autofree --replace /boot.ipxe{Q}\n")
            );
        }
        let to = one.first().map_or(String::new(), |s| format!("http://{s}"));
        // An entry that failed: the menu again, in place of the script that shows it now. iPXE on a legacy BIOS hangs
        // after some that are kept behind one another.
        assert_eq!(
            super::menu_failover("x || goto start\n".into(), one),
            format!(
                "x || goto ask\n:ask\nchain --autofree --replace {to}/boot.ipxe{Q} || goto start\n"
            )
        );
    }
}

/// Several: each in turn, 3 s without an answer. A script that ended well leaves iPXE (`exit`) instead of going on to
/// the next server; when none answers it starts over. Always in place of the script before (`--replace`): iPXE on a
/// legacy BIOS hangs after a few scripts kept behind one another.
#[test]
fn every_server_is_asked_in_turn() {
    let r = "--timeout 3000 --autofree --replace";
    for opts in ["", super::REPLACE] {
        assert_eq!(
            super::ask(&[S2, S1], super::MENU, opts),
            format!(
                ":ask\nchain {r} http://10.0.0.12/boot.ipxe{Q} || chain {r} http://10.0.0.11/boot.ipxe{Q} || goto asked\n\
                 exit\n:asked\necho Broom: no server answers - trying again\nsleep 5 ||\ngoto ask\n"
            )
        );
    }
    assert!(
        super::ask(&[S1, S2], super::ROUTE, "")
            .contains(&format!("chain {r} http://10.0.0.12/route.ipxe{Q}"))
    );
}

/// The PC sits in the menu when its server dies: the entry fails, and the other servers are asked.
#[test]
fn a_menu_entry_that_fails_asks_every_server() {
    let menu = "#!ipxe\n:start\nchoose sel || goto shell\n:img1\nchain /boot/start?image=a || goto start\n:shell\nshell\ngoto start\n";
    let s = super::menu_failover(menu.into(), &[S1, S2]);
    // With the server: an iPXE of 2022 does not know it any more after `--replace` (seen in QEMU).
    assert!(s.contains("chain http://10.0.0.11/boot/start?image=a || goto ask\n"));
    assert!(!s.contains("chain /") && !s.contains("replace /"), "{s}");
    assert!(
        s.contains("shell\ngoto start\n:ask\n"),
        "leaving the shell still returns to the menu"
    );
    assert!(s.ends_with(&super::ask(&[S1, S2], super::ROUTE, "")));
}

/// What /route.ipxe answers: the servers' menus, in the order given.
#[test]
fn route_sends_the_pc_to_each_servers_own_page() {
    let s = super::route_script(&[S2, S1]);
    assert_eq!(
        s,
        format!("#!ipxe\n{}", super::ask(&[S2, S1], super::MENU, ""))
    );
    assert!(s.is_ascii() && !s.contains("route.ipxe"), "no loop: {s}");
}

/// Two servers, as every script builder gets them. A script started by a menu entry (or by the page of a PC without a
/// menu) reports its failure to the script that started it; only that one asks the servers, so a PC that fails for
/// hours never has more than those two. The list is one per process, hence a process of its own.
#[test]
fn several_servers_in_every_script() {
    const OWN: &str = "BROOM_TEST_SEVERAL_SERVERS";
    if std::env::var_os(OWN).is_none() {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "boot::tests::several_servers_in_every_script"])
            .env(OWN, "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("1 passed"),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        return;
    }
    super::set_servers(S2, vec![S1, S2]);
    assert_eq!(super::servers(), [S1, S2], "by weight");
    assert_eq!(super::me_first(), [S2, S1]);
    let ask = super::ask(&[S2, S1], super::ROUTE, "");
    let st = state();
    let started = |what: &str, s: String| {
        assert!(
            s.ends_with("\nexit 1\n") && !s.contains(".ipxe?"),
            "{what}: {s}"
        );
    };

    started("refused, menu", super::back_to_menu(&st, "no"));
    started("capture, menu", super::capture_script(&st, "", "?"));
    started(
        "download",
        with_download_status("kernel http://x/vmlinuz\nboot"),
    );
    started(
        "Windows PE",
        crate::onboard::wimboot_script("g", "t", false),
    );
    st.db.set_config(super::PC_MENU_KEY, "0").unwrap();
    started("refused, no menu", super::back_to_menu(&st, "no"));
    for (what, page) in [
        (
            "nothing to boot",
            boot_script(None, None, None, false, None),
        ),
        ("shell", super::shell_script()),
        (
            "capture as a PC's next start",
            super::capture_script(&st, "", "?"),
        ),
    ] {
        assert!(page.ends_with(&ask), "{what}: {page}");
    }
}

/// Two administrators choose for two machines at the same moment, while a third machine takes its next start.
#[test]
fn choices_made_at_the_same_moment_all_stay() {
    let st = state();
    super::set_once(&st, 1000, Some("capture")).unwrap();
    let taken = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for t in 0..4i64 {
            let (st, taken) = (&st, &taken);
            s.spawn(move || {
                for n in 0..25 {
                    super::set_choice(st, t * 25 + n, Some("x")).unwrap();
                    super::set_once(st, t * 25 + n, Some("shell")).unwrap();
                }
                if super::take_once(st, 1000).is_some() {
                    taken.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                }
            });
        }
    });
    assert!((0..100).all(|id| super::choice_of(&st, id).is_some()));
    assert!((0..100).all(|id| super::once_of(&st, id).is_some()));
    assert_eq!(taken.into_inner(), 1, "one Capture");
}
