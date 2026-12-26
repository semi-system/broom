use super::{Kind, kind};

#[test]
fn each_kind() {
    for k in [
        "users",
        "iqn_base",
        "dhcp_mode",
        "dhcp_range_start",
        "diskless_goldens",
        "iscsi_gen:ubu",
        "agentkey:aa:bb",
    ] {
        assert_eq!(kind(k), Some(Kind::Shared), "{k}");
    }
    for k in [
        "dhcp_server_ip",
        "dhcp_iface",
        "volumes",
        "golden_volume",
        "writeback_volume",
        "iso_volume",
        "diskless:w11:001122334455",
        "tls_meta",
    ] {
        assert_eq!(kind(k), Some(Kind::Server), "{k}");
    }
    for k in ["inventory:aa:bb", "disks:aa:bb", "diskless_boot_check"] {
        assert_eq!(kind(k), Some(Kind::Report), "{k}");
    }
}

/// A key that only starts or ends like a declared one is not declared.
#[test]
fn prefixes_are_exact() {
    assert_eq!(kind("diskless_pc_gb"), Some(Kind::Shared));
    for k in [
        "",
        "diskless",
        "agentkey",
        "other_volume",
        "users2",
        "nothing",
    ] {
        assert_eq!(kind(k), None, "{k:?}");
    }
}

#[test]
fn declared_once() {
    let mut all: Vec<&str> = super::KEYS
        .iter()
        .flat_map(|(_, l)| l.iter().copied())
        .collect();
    let n = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), n);
}
