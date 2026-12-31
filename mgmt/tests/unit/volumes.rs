use super::*;

#[test]
fn mountinfo_by_device() {
    let m = parse_mountinfo(
        "22 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw\n\
         30 22 8:17 / /opt/bootrom/disks/1a2b3c4d rw,noatime shared:5 - xfs /dev/sdb1 rw\n\
         31 22 259:3 / /mnt/my\\040data rw - ext4 /dev/nvme0n1p3 rw\n\
         32 22 8:2 /x /bind rw - ext4 /dev/sda2 rw\n\
         bad line\n",
    );
    assert_eq!(
        m["8:2"],
        ("/".to_string(), "ext4".to_string()),
        "first mount kept"
    );
    assert_eq!(m["8:17"].1, "xfs");
    assert_eq!(m["259:3"].0, "/mnt/my data", "octal escapes");
    assert_eq!(m.len(), 3);
}

#[test]
fn uuid_from_superblock() {
    let mut b = vec![0u8; 4096];
    assert_eq!(fs_uuid(&b, "ext4"), None, "no filesystem");
    let u: Vec<u8> = (1..=16).collect();
    b[1024 + 0x68..1024 + 0x68 + 16].copy_from_slice(&u);
    assert_eq!(
        fs_uuid(&b, "ext4").as_deref(),
        Some("01020304-0506-0708-090a-0b0c0d0e0f10")
    );
    b[32..48].copy_from_slice(&u);
    assert_eq!(fs_uuid(&b, "xfs"), fs_uuid(&b, "ext4"));
}

#[test]
fn signatures() {
    let mut b = vec![0u8; 4096];
    assert!(!has_signature(&b));
    b[510] = 0x55;
    b[511] = 0xAA;
    assert!(has_signature(&b), "MBR / protective MBR");
    let mut b = vec![0u8; 4096];
    b[1080] = 0x53;
    b[1081] = 0xEF;
    assert!(has_signature(&b), "ext");
    let mut b = vec![0u8; 4096];
    b[..4].copy_from_slice(b"XFSB");
    assert!(has_signature(&b), "xfs");
}

/// A golden + a version hard-linked to it (two trees), and a sparse file: copied once, linked again, holes kept.
#[test]
fn copy_keeps_hard_links_and_holes() {
    use std::os::unix::fs::MetadataExt;
    let d = std::env::temp_dir().join(format!("broom_t_vol_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let (img, ver) = (d.join("src/images/w"), d.join("src/storage/files/w"));
    std::fs::create_dir_all(&img).unwrap();
    std::fs::create_dir_all(&ver).unwrap();
    let f = std::fs::File::create(img.join("image.img")).unwrap();
    f.set_len(64 << 20).unwrap(); // sparse
    f.write_all_at(b"golden", 32 << 20).unwrap();
    drop(f);
    std::fs::hard_link(img.join("image.img"), ver.join("v1.img")).unwrap();
    std::fs::write(img.join("note.txt"), "x").unwrap();

    let mut links = HashMap::new();
    let (di, dv) = (d.join("dst/images/w"), d.join("dst/storage/files/w"));
    copy_tree(&img, &di, &mut links).unwrap();
    copy_tree(&ver, &dv, &mut links).unwrap();
    let (a, b) = (
        std::fs::metadata(di.join("image.img")).unwrap(),
        std::fs::metadata(dv.join("v1.img")).unwrap(),
    );
    assert_eq!(a.ino(), b.ino(), "still one file");
    assert_eq!(a.len(), 64 << 20);
    assert!(a.blocks() * 512 < 8 << 20, "holes kept");
    let mut got = [0u8; 6];
    std::fs::File::open(dv.join("v1.img"))
        .unwrap()
        .read_exact_at(&mut got, 32 << 20)
        .unwrap();
    assert_eq!(&got, b"golden");
    assert_eq!(std::fs::read_to_string(di.join("note.txt")).unwrap(), "x");

    // A folder that is a link to another disk goes with its files.
    std::os::unix::fs::symlink(&di, d.join("link")).unwrap();
    remove_tree(&d.join("link")).unwrap();
    assert!(!di.exists() && std::fs::symlink_metadata(d.join("link")).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

// ---------- priority lists ----------

#[test]
fn first_disk_of_the_list_with_room_is_picked() {
    let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // (free, total) in bytes, per disk; "off" is not mounted
    let space = |id: &str| match id {
        "full" => Some((4 << 30, 100 << 30)),
        "tiny" => Some((900 << 20, 2 << 30)),
        "a" => Some((50 << 30, 100 << 30)),
        "b" => Some((90 << 30, 100 << 30)),
        _ => None,
    };
    assert_eq!(super::pick(&[], 5, space), Ok(None));
    assert_eq!(
        super::pick(&ids(&["a", "b"]), 5, space),
        Ok(Some("a".into()))
    );
    // over the reserve / under 1 GB / not mounted are passed over, in order
    assert_eq!(
        super::pick(&ids(&["off", "full", "tiny", "b", "a"]), 5, space),
        Ok(Some("b".into()))
    );
    let e = super::pick(&ids(&["full", "off"]), 5, space).unwrap_err();
    assert!(e.contains("full") && e.contains("off"), "{e}");
}

// ---------- a server upgraded from before the lists ----------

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

/// Without "disk_priority" (every server before the lists), or with it empty or damaged, nothing changes: new items go
/// to broom's own folder, and a disk named at creation is still the one used.
#[test]
fn a_server_without_lists_behaves_as_before() {
    let st = state();
    for kind in ["image", "games", "golden"] {
        assert_eq!(
            super::choose(&st, kind, None),
            Ok(None),
            "{kind}: no setting"
        );
        assert_eq!(
            super::choose(&st, kind, Some("")),
            Ok(None),
            "{kind}: empty choice"
        );
        assert_eq!(
            super::choose(&st, kind, Some("home")),
            Ok(None),
            "{kind}: home"
        );
        assert_eq!(
            super::choose(&st, kind, Some("d1")),
            Ok(Some("d1".into())),
            "{kind}: named"
        );
    }
    st.db.set_config("disk_priority", "{}").unwrap();
    assert_eq!(super::choose(&st, "image", None), Ok(None));
    st.db
        .set_config("disk_priority", "{\"image\": []}")
        .unwrap();
    assert_eq!(super::choose(&st, "image", None), Ok(None));
    st.db.set_config("disk_priority", "not json").unwrap();
    assert_eq!(super::choose(&st, "image", None), Ok(None));
}

/// A list names a disk that is gone: refused, with the list in the message — never a silent fallback to home.
#[test]
fn a_list_with_no_usable_disk_is_refused() {
    let st = state();
    st.db
        .set_config("disk_priority", "{\"games\": [\"gone\"]}")
        .unwrap();
    let e = super::choose(&st, "games", None).unwrap_err();
    assert!(e.contains("gone"), "{e}");
    // the other kinds are not affected, and a disk named at creation wins over the list
    assert_eq!(super::choose(&st, "image", None), Ok(None));
    assert_eq!(super::choose(&st, "games", Some("home")), Ok(None));
}

// ---------- machine layers and ISOs on other disks ----------

fn temp(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("broom-vol-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A state with one folder disk "v1" and the lists given.
fn state_with(disk: &std::path::Path, lists: &str) -> crate::SharedState {
    let st = state();
    st.db
        .set_config(
            "volumes",
            &format!("[{{\"id\":\"v1\",\"path\":{:?}}}]", disk),
        )
        .unwrap();
    st.db.set_config("disk_priority", lists).unwrap();
    st
}

#[test]
fn a_new_machines_layers_go_to_the_first_disk_with_room() {
    let (root, disk) = (temp("wb"), temp("disk"));
    let wb = root.join("diskless");
    let at = wb.join("win11").join("aabbccddeeff");
    let st = state_with(&disk, "{\"writeback\": [\"v1\"]}");
    super::place_layers(&st, &wb, &at).unwrap();
    let to = disk.join("diskless/win11/aabbccddeeff");
    assert_eq!(std::fs::read_link(&at).unwrap(), to);
    assert!(to.is_dir());
    // the folder is there now: asked again, nothing changes (a machine keeps its disk)
    super::place_layers(&st, &wb, &at).unwrap();
    assert_eq!(std::fs::read_link(&at).unwrap(), to);
}

/// A server upgraded from before the lists: no list, no link, the folder is left for the daemon to make as always.
#[test]
fn without_a_writeback_list_nothing_is_placed() {
    let (root, disk) = (temp("wb0"), temp("disk0"));
    let wb = root.join("diskless");
    let at = wb.join("win11").join("aabbccddeeff");
    for lists in ["{}", "{\"writeback\": []}", "{\"image\": [\"v1\"]}"] {
        let st = state_with(&disk, lists);
        super::place_layers(&st, &wb, &at).unwrap();
        assert!(std::fs::symlink_metadata(&at).is_err(), "{lists}");
    }
    // and a folder made by an older version stays as it is, whatever the list says
    std::fs::create_dir_all(&at).unwrap();
    let st = state_with(&disk, "{\"writeback\": [\"v1\"]}");
    super::place_layers(&st, &wb, &at).unwrap();
    assert!(
        !std::fs::symlink_metadata(&at)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

/// Deleting a machine, or a golden with its machines, must take what is on the other disk too.
#[test]
fn removing_layers_follows_the_links() {
    let (root, disk) = (temp("rm"), temp("rmdisk"));
    let wb = root.join("diskless");
    let (a, b) = (wb.join("g").join("m1"), wb.join("g").join("m2"));
    let st = state_with(&disk, "{\"writeback\": [\"v1\"]}");
    super::place_layers(&st, &wb, &a).unwrap();
    super::place_layers(&st, &wb, &b).unwrap();
    std::fs::write(disk.join("diskless/g/m1/session.ovl"), b"x").unwrap();
    std::fs::write(disk.join("diskless/g/m2/session.ovl"), b"x").unwrap();

    // one machine: the folder and what it holds (what the daemon's forget does)
    super::remove_tree(&a).unwrap();
    assert!(std::fs::symlink_metadata(&a).is_err() && !disk.join("diskless/g/m1").exists());
    // the whole golden: the plain remove_tree would drop the links and leave m2 on the disk
    let leaked = temp("leak");
    std::os::unix::fs::symlink(disk.join("diskless/g/m2"), leaked.join("m2")).unwrap();
    super::remove_tree(&leaked).unwrap();
    assert!(
        disk.join("diskless/g/m2/session.ovl").exists(),
        "the premise: remove_tree on the parent leaves it"
    );
    super::remove_tree_deep(&wb.join("g")).unwrap();
    assert!(!disk.join("diskless/g/m2").exists());
    assert!(!wb.join("g").exists());
}

#[test]
fn an_iso_on_a_disk_goes_with_its_link() {
    let (lib, disk) = (temp("iso"), temp("isodisk"));
    std::fs::create_dir_all(disk.join("isos")).unwrap();
    std::fs::write(disk.join("isos/x.iso"), b"iso").unwrap();
    std::os::unix::fs::symlink(disk.join("isos/x.iso"), lib.join("x.iso")).unwrap();
    std::fs::write(lib.join("plain.iso"), b"iso").unwrap();
    super::remove_file_link(&lib.join("x.iso")).unwrap();
    super::remove_file_link(&lib.join("plain.iso")).unwrap();
    assert!(
        !disk.join("isos/x.iso").exists()
            && !lib.join("x.iso").exists()
            && !lib.join("plain.iso").exists()
    );
    // the upload may be in the library's folder or on any disk
    let st = state_with(&disk, "{}");
    let dirs = super::iso_upload_dirs(&st, &lib, "x.iso");
    assert_eq!(dirs[0], lib.join(".upload/x.iso"));
    assert_eq!(dirs[1], disk.join("isos/.upload/x.iso"));
}

/// A move that a power cut or an error ended can be done again, and leaves nothing on the other disk.
#[test]
fn a_move_that_was_cut_off_can_be_done_again() {
    let disk = temp("move");
    let st = state_with(&disk, "{}");
    let name = format!("mv{}", std::process::id());
    let home = places("image", &name);
    for (at, _) in &home {
        std::fs::create_dir_all(at).unwrap();
        std::fs::write(at.join("f"), "new").unwrap();
    }
    // Half of an earlier try.
    let half = disk.join("images").join(format!(".{name}.moving"));
    std::fs::create_dir_all(&half).unwrap();
    std::fs::write(half.join("old"), "x").unwrap();
    // The second part fails: something else has its name there.
    let taken = disk.join("storage/files").join(&name);
    std::fs::create_dir_all(&taken).unwrap();
    let e = move_blocking(&st, "image", &name, Some("v1")).unwrap_err();
    assert!(e.contains("already exists"), "{e}");
    assert!(!half.exists() && !disk.join("images").join(&name).exists());
    std::fs::remove_dir(&taken).unwrap();
    move_blocking(&st, "image", &name, Some("v1")).unwrap();
    assert_eq!(volume_of(&st, "image", &name).as_deref(), Some("v1"));
    for (at, sub) in &home {
        assert_eq!(std::fs::read_link(at).unwrap(), disk.join(sub));
        let l: Vec<_> = std::fs::read_dir(at).unwrap().flatten().collect();
        assert_eq!(l.len(), 1);
        assert_eq!(std::fs::read(at.join("f")).unwrap(), b"new");
    }
    // And back home.
    move_blocking(&st, "image", &name, None).unwrap();
    assert_eq!(volume_of(&st, "image", &name), None);
    assert!(!disk.join("images").join(&name).exists());
    for (at, _) in &home {
        remove_tree(at).unwrap();
    }
}

/// What cannot be removed is still found by its link.
#[test]
fn a_failed_removal_keeps_the_link() {
    let d = temp("rm");
    let (to, link) = (d.join("file"), d.join("link"));
    std::fs::write(&to, "x").unwrap(); // not a folder: remove_dir_all fails
    std::os::unix::fs::symlink(&to, &link).unwrap();
    assert!(remove_tree(&link).is_err());
    assert!(std::fs::symlink_metadata(&link).is_ok());
    std::fs::remove_file(&to).unwrap();
    remove_tree(&link).unwrap();
    assert!(std::fs::symlink_metadata(&link).is_err());
}
