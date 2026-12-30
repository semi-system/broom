// db/keys — whose each config key is, once there is more than one Broom server. Every key the app uses is declared
// here; a debug build (all tests) panics on one that is not, so a new setting cannot be forgotten.
//   Shared  the same on every server: changed on the primary, copied to the others.
//   Server  this server's own (its address, its disks, what it is doing right now): never copied.
//   Report  what a PC told the server it is connected to.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Shared,
    Server,
    Report,
}

/// An entry ending in ':' stands for every key that starts with it; any other is the whole key.
const KEYS: [(Kind, &[&str]); 3] = [
    (
        Kind::Shared,
        &[
            "users",
            "v2_api_keys",
            "roles",
            "groups",
            "new_machines_group",
            "hide_disks_groups",
            "display_settings",
            "games_disks",
            "diskless_goldens",
            "diskless_again:",
            "homes",
            "isos",
            "iqn_base",
            "iscsi_gen:",
            // Also changed by a PC's request (it takes its key), not only by an admin.
            "agentkey:",
            "dhcp_mode",
            "dhcp_subnet",
            "dhcp_range_start",
            "dhcp_range_end",
            "dhcp_netmask",
            "dhcp_gateway",
            "dhcp_dns",
            "dhcp_lease",
            "dhcp_rapid_commit",
            "dhcp_ipxe_fast",
            "dhcp_authoritative",
            "dhcp_send_hostname",
            "ipxe_signed",
            "strict_reset",
            "boot_timeout",
            "pc_boot_menu",
            "boot_debug",
            "boot_choice",
            // Also changed by a PC's request (the one-time choice is used up when it boots).
            "boot_once",
            "dns_mode",
            "dns_resolve",
            "dns_upstream",
            "dns_exempt_groups",
            "dns_exempt_ips",
            "dns_grace_min",
            "guest_user",
            "guest_password",
            "pagefile_gb",
            "ssd_reboot_gb",
            "ssd_room_gb",
            "ssd_warn_gb",
            "alert_pct",
            "diskless_pc_gb",
            "diskless_free_pct",
            "session_limit_groups",
            "diskless_pagefile_gb",
            "diskless_windows",
            "diskless_hook:",
            "diskless_hw",
            "versions_min_free_pct",
            "versions_keep",
            // The primary updates every server.
            "update_auto",
            "update_at",
        ],
    ),
    (
        Kind::Server,
        &[
            "v2_key_usage:",
            // Which cluster this server is in, and as whom.
            "cluster",
            "dhcp_server_ip",
            "dhcp_iface",
            "volumes",
            "disk_priority",
            "golden_volume",
            "writeback_volume",
            "iso_volume",
            // What the PC's base layer on this server was built from.
            "diskless:",
            "vm_session",
            "vm_cpus",
            "vm_mem_gb",
            "onboard_job",
            "https",
            "tls_meta",
            "update_note",
            "update_bad",
            "zram_reserve_mb",
            "golden_streams",
            "diag_golden",
            "notices",
        ],
    ),
    (
        Kind::Report,
        &[
            "inventory:",
            // One value holds both the PC's report and the admin's choice of disks to hide.
            "disks:",
            "diskless_boot_check",
        ],
    ),
];

/// None = not declared.
pub fn kind(key: &str) -> Option<Kind> {
    let is = |e: &&str| {
        if e.ends_with(':') {
            key.starts_with(*e)
        } else {
            key == *e
        }
    };
    KEYS.iter().find(|(_, l)| l.iter().any(is)).map(|(k, _)| *k)
}

/// Written on behalf of a PC by whichever server it is connected to (sqlite/repl.rs says which of two values counts).
pub fn by_pc(key: &str) -> bool {
    ["agentkey:", "inventory:", "disks:"]
        .iter()
        .any(|p| key.starts_with(p))
}

/// The SQL condition "`col` is a key every server has": Shared or Report.
pub fn sql(col: &str) -> String {
    sql_of(col, |k| k != Kind::Server)
}

/// The SQL condition "a PC's report changes `col`".
pub fn reported(col: &str) -> String {
    sql_of(col, |k| k == Kind::Report)
}

fn sql_of(col: &str, which: fn(Kind) -> bool) -> String {
    let all = || {
        KEYS.iter()
            .filter(|(k, _)| which(*k))
            .flat_map(|(_, l)| l.iter())
    };
    let whole: Vec<String> = all()
        .filter(|e| !e.ends_with(':'))
        .map(|e| format!("'{e}'"))
        .collect();
    let mut out = format!("({col} IN ({})", whole.join(","));
    for p in all().filter(|e| e.ends_with(':')) {
        out += &format!(" OR SUBSTR({col},1,{})='{p}'", p.len());
    }
    out + ")"
}

/// Every read and write of a key passes here. Unit tests may make up keys that start with "test:".
pub(super) fn check(key: &str) {
    debug_assert!(
        kind(key).is_some() || (cfg!(test) && key.starts_with("test:")),
        "config key {key:?} is not declared in db/keys.rs"
    );
}

#[cfg(test)]
#[path = "../../tests/unit/db/keys.rs"]
mod tests;
