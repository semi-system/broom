// hostnet.rs — this server's own static IPv4 address (Network → Server address, `bootrom-mgmt set-ip`).
// The host's network manager is detected (netplan, NetworkManager, systemd-networkd, ifupdown), its config file is
// overwritten (the old ones backed up first) and the network reloaded. A change that is not confirmed from the new
// address within the window is rolled back, by a transient systemd timer so it happens even if Broom dies.
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};

use serde::{Deserialize, Serialize};

use crate::SharedState;
use crate::api::{ApiError, bad, ise};

/// The address asked for.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, utoipa::ToSchema)]
pub(crate) struct Want {
    pub iface: String,
    #[schema(value_type = String, format = Ipv4)]
    pub ip: Ipv4Addr,
    pub prefix: u8,
    #[schema(value_type = String, format = Ipv4)]
    pub gateway: Ipv4Addr,
    #[schema(value_type = Vec<String>, format = Ipv4)]
    pub dns: Vec<Ipv4Addr>,
}

/// Most DNS servers accepted.
const MAX_DNS: usize = 8;
const HEADER: &str =
    "# Written by Broom (Network → Server address). Edit there, or remove this file.\n";

pub(crate) fn netmask(prefix: u8) -> Ipv4Addr {
    Ipv4Addr::from(match prefix {
        0 => 0,
        p => u32::MAX << (32 - u32::from(p.min(32))),
    })
}

/// An address a server can have on a LAN: not "this network", loopback, link-local, multicast or reserved.
fn usable(a: Ipv4Addr) -> bool {
    !(a.octets()[0] == 0 // 0.0.0.0/8
        || a.is_loopback()
        || a.is_link_local()
        || a.is_multicast()
        || a.is_broadcast()
        || a.octets()[0] >= 240)
}

/// Everything that can be refused before the host is touched. `dhcp_range` = Broom's own pool when its DHCP is on.
pub(crate) fn validate(w: &Want, dhcp_range: Option<(Ipv4Addr, Ipv4Addr)>) -> Result<(), String> {
    // The name goes into file paths, command arguments and config text.
    if w.iface.is_empty()
        || w.iface.len() > 15
        || !w
            .iface
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        || w.iface.starts_with(['-', '.'])
    {
        return Err(format!("{:?} is not an interface name", w.iface));
    }
    for (what, a) in [("address", w.ip), ("gateway", w.gateway)] {
        if !usable(a) {
            return Err(format!(
                "{a} is not a {what} a server can use (loopback, link-local, multicast or reserved)"
            ));
        }
    }
    if !(1..=30).contains(&w.prefix) {
        return Err(format!("/{} is not a usable prefix (1–30)", w.prefix));
    }
    let mask = u32::from(netmask(w.prefix));
    let (ip, gw) = (u32::from(w.ip), u32::from(w.gateway));
    if ip & !mask == 0 || ip & !mask == !mask {
        return Err(format!(
            "{} is the network or broadcast address of /{}",
            w.ip, w.prefix
        ));
    }
    if ip & mask != gw & mask {
        return Err(format!(
            "gateway {} is not in {}/{}",
            w.gateway, w.ip, w.prefix
        ));
    }
    if ip == gw {
        return Err("the address and the gateway are the same".into());
    }
    if w.dns.len() > MAX_DNS {
        return Err(format!("at most {MAX_DNS} DNS servers"));
    }
    if let Some((s, e)) = dhcp_range
        && (s..=e).contains(&w.ip)
    {
        return Err(format!(
            "{} is inside Broom's DHCP range {s}-{e}: a PC could get the same address",
            w.ip
        ));
    }
    Ok(())
}

fn dns_list(w: &Want, sep: &str) -> String {
    w.dns
        .iter()
        .map(Ipv4Addr::to_string)
        .collect::<Vec<_>>()
        .join(sep)
}

pub(crate) fn render_netplan(w: &Want) -> String {
    let mut t = format!(
        "{HEADER}network:\n  version: 2\n  ethernets:\n    {}:\n      dhcp4: false\n      dhcp6: false\n      \
         addresses: [{}/{}]\n      routes:\n        - to: default\n          via: {}\n",
        w.iface, w.ip, w.prefix, w.gateway
    );
    if !w.dns.is_empty() {
        t.push_str(&format!(
            "      nameservers:\n        addresses: [{}]\n",
            dns_list(w, ", ")
        ));
    }
    t
}

pub(crate) fn render_networkd(w: &Want) -> String {
    let dns: String = w.dns.iter().map(|d| format!("DNS={d}\n")).collect();
    format!(
        "{HEADER}[Match]\nName={}\n\n[Network]\nAddress={}/{}\nGateway={}\n{dns}DHCP=no\n",
        w.iface, w.ip, w.prefix, w.gateway
    )
}

/// A line that ends the stanza above it (interfaces(5)): a new stanza or directive.
fn starts_stanza(line: &str) -> bool {
    let first = line.split_whitespace().next().unwrap_or("");
    matches!(
        first,
        "iface" | "auto" | "source" | "source-directory" | "mapping" | "rename"
    ) || first.starts_with("allow-")
        || first.starts_with("no-")
}

/// `/etc/network/interfaces` text with the `iface <name> inet` stanza replaced; None = it has none.
pub(crate) fn replace_ifupdown_stanza(text: &str, w: &Want) -> Option<String> {
    let mine = |l: &str| {
        let mut t = l.split_whitespace();
        t.next() == Some("iface") && t.next() == Some(w.iface.as_str()) && t.next() == Some("inet")
    };
    let lines: Vec<&str> = text.lines().collect();
    let at = lines.iter().position(|l| mine(l))?;
    let end = lines[at + 1..]
        .iter()
        .position(|l| starts_stanza(l))
        .map_or(lines.len(), |i| at + 1 + i);
    let mut stanza = format!(
        "iface {} inet static\n    address {}\n    netmask {}\n    gateway {}\n",
        w.iface,
        w.ip,
        netmask(w.prefix),
        w.gateway
    );
    if !w.dns.is_empty() {
        stanza.push_str(&format!("    dns-nameservers {}\n", dns_list(w, " ")));
    }
    if end < lines.len() {
        stanza.push('\n');
    }
    let join = |l: &[&str]| l.iter().map(|x| format!("{x}\n")).collect::<String>();
    Some(format!(
        "{}{stanza}{}",
        join(&lines[..at]),
        join(&lines[end..])
    ))
}

pub(crate) fn nmcli_args(conn: &str, w: &Want) -> Vec<String> {
    let addr = format!("{}/{}", w.ip, w.prefix);
    let gw = w.gateway.to_string();
    let dns = dns_list(w, ",");
    [
        "connection",
        "modify",
        conn,
        "ipv4.method",
        "manual",
        "ipv4.addresses",
        &addr,
        "ipv4.gateway",
        &gw,
        "ipv4.dns",
        &dns,
        "ipv4.ignore-auto-dns",
        "yes",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect()
}

// ---------- the host ----------

/// Every look at, and change to, the host — so detection, apply and rollback are tested without root.
pub(crate) trait Sys {
    fn has(&self, prog: &str) -> bool;
    /// stdout on exit 0, else what went wrong.
    fn run(&self, prog: &str, args: &[&str]) -> Result<String, String>;
    fn read(&self, p: &Path) -> Option<String>;
    /// The files directly in `dir`.
    fn list(&self, dir: &Path) -> Vec<PathBuf>;
    /// The folders directly in `dir`.
    fn subdirs(&self, dir: &Path) -> Vec<PathBuf>;
    fn write(&self, p: &Path, text: &str, mode: u32) -> Result<(), String>;
    fn copy(&self, from: &Path, to: &Path) -> Result<(), String>;
    /// A file, or a folder with what is in it.
    fn remove(&self, p: &Path);
    fn exists(&self, p: &Path) -> bool;
}

pub(crate) struct RealSys;

/// `p` filled by `fill` through a temporary file beside it and a rename: a power cut leaves the old file or the new
/// one, never half of it. A symlink stays a symlink (what it points at is replaced).
fn replace(p: &Path, fill: impl FnOnce(&Path) -> std::io::Result<()>) -> std::io::Result<()> {
    let p = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let mut tmp = p.clone().into_os_string();
    tmp.push(".broom-tmp");
    let tmp = PathBuf::from(tmp);
    let done = fill(&tmp)
        .and_then(|()| std::fs::File::open(&tmp)?.sync_all())
        .and_then(|()| std::fs::rename(&tmp, &p));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

fn parent_of(p: &Path) -> Result<(), String> {
    match p.parent() {
        Some(d) => std::fs::create_dir_all(d).map_err(|e| format!("mkdir {}: {e}", d.display())),
        None => Ok(()),
    }
}

impl Sys for RealSys {
    fn has(&self, prog: &str) -> bool {
        crate::onboard::which(prog).is_some()
    }
    fn run(&self, prog: &str, args: &[&str]) -> Result<String, String> {
        let bin = crate::onboard::which(prog).unwrap_or_else(|| prog.into());
        let out = std::process::Command::new(bin)
            .args(args)
            .output()
            .map_err(|e| format!("{prog}: {e}"))?;
        if out.status.success() {
            return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
        }
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!(
            "{prog} {}: {} {}",
            args.join(" "),
            out.status,
            err.trim()
        ))
    }
    fn read(&self, p: &Path) -> Option<String> {
        std::fs::read_to_string(p).ok()
    }
    fn list(&self, dir: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .collect();
        v.sort();
        v
    }
    fn subdirs(&self, dir: &Path) -> Vec<PathBuf> {
        let mut v = self.list(dir);
        v.retain(|p| p.is_dir());
        v
    }
    fn write(&self, p: &Path, text: &str, mode: u32) -> Result<(), String> {
        use std::os::unix::fs::PermissionsExt;
        parent_of(p)?;
        replace(p, |tmp| {
            std::fs::write(tmp, text)?;
            std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(mode))
        })
        .map_err(|e| format!("write {}: {e}", p.display()))
    }
    fn copy(&self, from: &Path, to: &Path) -> Result<(), String> {
        parent_of(to)?;
        // Keeps the permissions: a netplan or keyfile with a password stays private.
        replace(to, |tmp| std::fs::copy(from, tmp).map(|_| ()))
            .map_err(|e| format!("copy {} → {}: {e}", from.display(), to.display()))
    }
    fn remove(&self, p: &Path) {
        if std::fs::remove_file(p).is_err() {
            let _ = std::fs::remove_dir_all(p);
        }
    }
    fn exists(&self, p: &Path) -> bool {
        p.exists()
    }
}

/// Which distribution this is (/etc/os-release); fields it does not say are empty.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub(crate) struct Distro {
    pub name: String,
    pub id: String,
    pub version: String,
    pub like: String,
}

pub(crate) fn distro(sys: &dyn Sys) -> Distro {
    let text = sys.read(Path::new("/etc/os-release")).unwrap_or_default();
    let get = |key: &str| {
        text.lines()
            .filter_map(|l| l.split_once('='))
            .find(|(k, _)| k.trim() == key)
            .map(|(_, v)| v.trim().trim_matches(['"', '\'']).to_string())
            .unwrap_or_default()
    };
    Distro {
        name: get("PRETTY_NAME"),
        id: get("ID"),
        version: get("VERSION_ID"),
        like: get("ID_LIKE"),
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub(crate) enum Backend {
    Netplan,
    NetworkManager,
    Networkd,
    Ifupdown,
}

impl Backend {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Netplan => "netplan",
            Self::NetworkManager => "NetworkManager",
            Self::Networkd => "systemd-networkd",
            Self::Ifupdown => "ifupdown",
        }
    }
}

/// Only a plain wired NIC: the others need more than an address written for them.
pub(crate) fn iface_kind_ok(sys: &dyn Sys, iface: &str) -> Result<(), String> {
    let dir = Path::new("/sys/class/net").join(iface);
    if !sys.exists(&dir) {
        return Err(format!("interface {iface} does not exist on this server"));
    }
    let devtype = sys.read(&dir.join("uevent")).unwrap_or_default();
    // A port of a bridge or a bond (its `master`) has no address of its own: that belongs to the bridge / bond.
    if sys.exists(&dir.join("master")) {
        return Err(format!(
            "{iface} is a port of a bridge or bond: set the address of that one instead"
        ));
    }
    let kind = [
        ("bonding", "bond"),
        ("bridge", "bridge"),
        ("wireless", "Wi-Fi"),
        ("phy80211", "Wi-Fi"),
    ]
    .into_iter()
    .find(|(f, _)| sys.exists(&dir.join(f)))
    .map(|(_, k)| k)
    .or_else(|| {
        devtype
            .lines()
            .any(|l| l == "DEVTYPE=vlan")
            .then_some("VLAN")
    });
    match kind {
        Some(k) => Err(format!(
            "{iface} is a {k} interface: Broom only sets the address of a plain wired one"
        )),
        None => Ok(()),
    }
}

fn with_ext(sys: &dyn Sys, dir: &str, ext: &str) -> Vec<PathBuf> {
    sys.list(Path::new(dir))
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == ext))
        .collect()
}

/// `Name=` of a .network file's [Match] takes space-separated names; a trailing * matches any rest.
fn networkd_matches(text: &str, iface: &str) -> bool {
    let mut in_match = false;
    for l in text.lines().map(str::trim) {
        if l.starts_with('[') {
            in_match = l == "[Match]";
        } else if in_match && let Some(v) = l.strip_prefix("Name=") {
            return v.split_whitespace().any(|n| match n.strip_suffix('*') {
                Some(start) => iface.starts_with(start),
                None => n == iface,
            });
        }
    }
    false
}

/// `/etc/network/interfaces` and interfaces.d.
fn ifupdown_files(sys: &dyn Sys) -> Vec<PathBuf> {
    let main = PathBuf::from("/etc/network/interfaces");
    std::iter::once(main)
        .chain(sys.list(Path::new("/etc/network/interfaces.d")))
        .collect()
}

fn ifupdown_file(sys: &dyn Sys, iface: &str) -> Option<PathBuf> {
    let probe = Want {
        iface: iface.into(),
        ip: Ipv4Addr::UNSPECIFIED,
        prefix: 24,
        gateway: Ipv4Addr::UNSPECIFIED,
        dns: Vec::new(),
    };
    ifupdown_files(sys).into_iter().find(|f| {
        sys.read(f)
            .is_some_and(|t| replace_ifupdown_stanza(&t, &probe).is_some())
    })
}

/// The network manager that owns `iface`: what it reads is what gets overwritten.
pub(crate) fn detect(sys: &dyn Sys, iface: &str) -> Result<Backend, String> {
    if sys.has("netplan") && !with_ext(sys, "/etc/netplan", "yaml").is_empty() {
        return Ok(Backend::Netplan);
    }
    let nm_running = sys.has("nmcli")
        && sys
            .run("nmcli", &["-t", "-f", "RUNNING", "general"])
            .is_ok_and(|o| o.trim() == "running");
    if nm_running
        && sys
            .run("nmcli", &["-t", "-f", "DEVICE,STATE", "device"])
            .is_ok_and(|o| {
                o.lines()
                    .filter_map(|l| l.split_once(':'))
                    .any(|(d, s)| d == iface && s != "unmanaged")
            })
    {
        return Ok(Backend::NetworkManager);
    }
    let networkd = sys
        .run("systemctl", &["is-active", "systemd-networkd"])
        .is_ok();
    if networkd
        && ["/etc/systemd/network", "/run/systemd/network"]
            .iter()
            .flat_map(|d| with_ext(sys, d, "network"))
            .any(|f| sys.read(&f).is_some_and(|t| networkd_matches(&t, iface)))
    {
        return Ok(Backend::Networkd);
    }
    if sys.has("ifup") && ifupdown_file(sys, iface).is_some() {
        return Ok(Backend::Ifupdown);
    }
    Err(format!(
        "no supported network manager handles {iface} (netplan, NetworkManager, systemd-networkd, ifupdown): \
         set the address with the distribution's own tools"
    ))
}

/// The interface names a netplan file configures (the keys under ethernets:, bonds:, …).
fn netplan_names(text: &str) -> Vec<String> {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut names = Vec::new();
    // (indent of the section key, indent of its children once seen)
    let mut section: Option<(usize, Option<usize>)> = None;
    for l in text.lines() {
        let t = l.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let n = indent(l);
        if let Some((at, child)) = section {
            if n > at {
                let c = child.unwrap_or(n);
                section = Some((at, Some(c)));
                if n == c
                    && let Some((key, _)) = t.split_once(':')
                {
                    names.push(key.trim_matches(['"', '\'']).to_string());
                }
                continue;
            }
            section = None;
        }
        if matches!(
            t,
            "ethernets:" | "bonds:" | "bridges:" | "vlans:" | "wifis:"
        ) {
            section = Some((n, None));
        }
    }
    names
}

/// The other netplan files that configure `iface` (netplan would merge them with Broom's): they are moved aside —
/// never one that also configures something else.
pub(crate) fn netplan_conflicts(sys: &dyn Sys, iface: &str) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    for f in with_ext(sys, "/etc/netplan", "yaml") {
        if f.file_name().is_some_and(|n| n == "90-broom.yaml") {
            continue;
        }
        let names = netplan_names(&sys.read(&f).unwrap_or_default());
        if !names.iter().any(|n| n == iface) {
            continue;
        }
        if names.iter().any(|n| n != iface) {
            return Err(format!(
                "{} configures {iface} and other interfaces: move {iface} out of it first",
                f.display()
            ));
        }
        out.push(f);
    }
    Ok(out)
}

// ---------- apply, confirm, roll back ----------

/// The transient systemd units that roll an unconfirmed change back.
const UNIT: &str = "broom-ip-rollback";
const BACKUPS_KEPT: usize = 5;
const NETPLAN_FILE: &str = "/etc/netplan/90-broom.yaml";
const CLOUD_DIR: &str = "/etc/cloud/cloud.cfg.d";
const CLOUD_FILE: &str = "99-broom-disable-network-config.cfg";
/// What NetworkManager's connection had, to give it back.
const NM_KEYS: [&str; 5] = [
    "ipv4.method",
    "ipv4.addresses",
    "ipv4.gateway",
    "ipv4.dns",
    "ipv4.ignore-auto-dns",
];

/// A change applied and not yet confirmed (<home>/hostnet-pending.json).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Pending {
    pub backend: Backend,
    pub want: Want,
    pub backup: PathBuf,
    /// Unix time it is rolled back at.
    pub deadline: u64,
    /// blake3 of the confirm token.
    pub token_hash: String,
    /// Files Broom created: deleted on rollback.
    pub written: Vec<PathBuf>,
    /// (file, its copy in the backup): edited or removed, copied back on rollback.
    pub restored: Vec<(PathBuf, PathBuf)>,
    pub nm_conn: Option<String>,
    /// NM_KEYS' values before the change.
    #[serde(default)]
    pub nm_old: Vec<String>,
}

/// How the last change ended (<home>/hostnet-last.json).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Last {
    pub at: u64,
    pub ok: bool,
    pub text: String,
    #[serde(default)]
    pub seen: bool,
}

fn pending_file(home: &Path) -> PathBuf {
    home.join("hostnet-pending.json")
}

fn last_file(home: &Path) -> PathBuf {
    home.join("hostnet-last.json")
}

/// The change waiting to be confirmed. A damaged file is read from the newest backup's manifest, which says the
/// same (apply writes it just before).
pub(crate) fn pending(sys: &dyn Sys, home: &Path) -> Option<Pending> {
    let file = pending_file(home);
    let parse = |p: &Path| serde_json::from_str(&sys.read(p)?).ok();
    parse(&file).or_else(|| {
        if !sys.exists(&file) {
            return None;
        }
        parse(&backups(sys, home).pop()?.join("manifest.json"))
    })
}

/// The backup folders, oldest first.
fn backups(sys: &dyn Sys, home: &Path) -> Vec<PathBuf> {
    let mut dirs = sys.subdirs(&home.join("hostnet-backup"));
    dirs.sort_by_key(|d| {
        d.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.parse::<u64>().ok())
    });
    dirs
}

/// A pending file that neither reads nor has a readable manifest: the manifest is written before anything changes,
/// so nothing did. Dropped, else it would refuse every later change.
fn clear_unreadable(sys: &dyn Sys, home: &Path, now: u64) {
    if !sys.exists(&pending_file(home)) || pending(sys, home).is_some() {
        return;
    }
    sys.remove(&pending_file(home));
    let text = format!(
        "an unreadable hostnet-pending.json was removed; check the address (previous files are in {})",
        home.join("hostnet-backup").display()
    );
    set_last(
        sys,
        home,
        &Last {
            at: now,
            ok: false,
            text,
            seen: false,
        },
    );
}

pub(crate) fn last(sys: &dyn Sys, home: &Path) -> Option<Last> {
    serde_json::from_str(&sys.read(&last_file(home))?).ok()
}

fn set_last(sys: &dyn Sys, home: &Path, l: &Last) {
    let text = serde_json::to_string(l).unwrap_or_default();
    if let Err(e) = sys.write(&last_file(home), &text, 0o600) {
        tracing::warn!("server address: {e}");
    }
}

fn token_hash(token: &str) -> String {
    blake3::hash(token.as_bytes()).to_hex().to_string()
}

/// One file the change touches.
enum Edit {
    Put {
        path: PathBuf,
        text: String,
        mode: u32,
    },
    Drop(PathBuf),
}

struct Plan {
    edits: Vec<Edit>,
    nm_conn: Option<String>,
    nm_old: Vec<String>,
    /// NetworkManager's keyfile: only copied to the backup, for the admin.
    keep: Option<PathBuf>,
}

/// What `backend` has to change for `w` — nothing is touched yet.
fn plan(sys: &dyn Sys, backend: Backend, w: &Want) -> Result<Plan, String> {
    let mut p = Plan {
        edits: Vec::new(),
        nm_conn: None,
        nm_old: Vec::new(),
        keep: None,
    };
    match backend {
        Backend::Netplan => {
            p.edits.extend(
                netplan_conflicts(sys, &w.iface)?
                    .into_iter()
                    .map(Edit::Drop),
            );
            p.edits.push(Edit::Put {
                path: NETPLAN_FILE.into(),
                text: render_netplan(w),
                mode: 0o600,
            });
            // Else cloud-init writes its own netplan file again at the next boot.
            if sys.exists(Path::new(CLOUD_DIR)) {
                p.edits.push(Edit::Put {
                    path: Path::new(CLOUD_DIR).join(CLOUD_FILE),
                    text: "network: {config: disabled}\n".into(),
                    mode: 0o644,
                });
            }
        }
        Backend::Networkd => p.edits.push(Edit::Put {
            path: format!("/etc/systemd/network/00-broom-{}.network", w.iface).into(),
            text: render_networkd(w),
            mode: 0o644,
        }),
        Backend::Ifupdown => {
            let path = ifupdown_file(sys, &w.iface)
                .ok_or_else(|| format!("no `iface {} inet` stanza to replace", w.iface))?;
            let text = sys
                .read(&path)
                .and_then(|t| replace_ifupdown_stanza(&t, w))
                .ok_or_else(|| format!("could not rewrite {}", path.display()))?;
            p.edits.push(Edit::Put {
                path,
                text,
                mode: 0o644,
            });
        }
        Backend::NetworkManager => {
            let conn = sys
                .run(
                    "nmcli",
                    &["-g", "GENERAL.CONNECTION", "device", "show", &w.iface],
                )?
                .trim()
                .to_string();
            if conn.is_empty() {
                return Err(format!(
                    "NetworkManager has no active connection on {}",
                    w.iface
                ));
            }
            let keys = NM_KEYS.join(",");
            let old = sys.run(
                "nmcli",
                &["--escape", "no", "-g", &keys, "connection", "show", &conn],
            )?;
            p.nm_old = old.lines().map(str::to_string).collect();
            p.nm_old.resize(NM_KEYS.len(), String::new());
            p.keep = sys
                .run(
                    "nmcli",
                    &["-t", "-f", "NAME,FILENAME", "connection", "show"],
                )?
                .lines()
                .filter_map(|l| l.rsplit_once(':'))
                .find(|(n, _)| n.replace("\\:", ":") == conn)
                .map(|(_, f)| f.into());
            p.nm_conn = Some(conn);
        }
    }
    Ok(p)
}

fn run(sys: &dyn Sys, prog: &str, args: &[&str]) -> Result<(), String> {
    sys.run(prog, args).map(|_| ())
}

/// Make the network take the files (NetworkManager: the connection).
fn reload(sys: &dyn Sys, p: &Pending) -> Result<(), String> {
    let iface = p.want.iface.as_str();
    match p.backend {
        Backend::Netplan => run(sys, "netplan", &["apply"]),
        Backend::NetworkManager => run(
            sys,
            "nmcli",
            &["connection", "up", p.nm_conn.as_deref().unwrap_or_default()],
        ),
        Backend::Networkd => {
            run(sys, "networkctl", &["reload"])?;
            run(sys, "networkctl", &["reconfigure", iface])
        }
        // `take_down` ran first, so it is down.
        Backend::Ifupdown => run(sys, "ifup", &[iface]),
    }
}

/// ifupdown takes an interface down by the file as it is, so this runs before the file changes.
fn take_down(sys: &dyn Sys, p: &Pending) {
    if p.backend == Backend::Ifupdown
        && let Err(e) = sys.run("ifdown", &[&p.want.iface])
    {
        tracing::warn!("server address: {e}");
    }
}

fn disarm(sys: &dyn Sys) {
    // Not armed (already fired, or never was) is fine.
    let _ = sys.run("systemctl", &["stop", &format!("{UNIT}.timer")]);
}

fn arm(sys: &dyn Sys, home: &Path, exe: &str, timeout: u64) -> Result<(), String> {
    disarm(sys);
    let _ = sys.run("systemctl", &["reset-failed", &format!("{UNIT}.service")]);
    let after = format!("--on-active={timeout}s");
    let home = home.display().to_string();
    run(
        sys,
        "systemd-run",
        &[
            "--unit",
            UNIT,
            "--collect",
            "--timer-property=AccuracySec=1s",
            &after,
            exe,
            "set-ip",
            "--rollback-due",
            "--home",
            &home,
        ],
    )
    .map_err(|e| format!("the automatic rollback could not be armed, nothing changed: {e}"))
}

fn prune(sys: &dyn Sys, home: &Path) {
    let dirs = backups(sys, home);
    let over = dirs.len().saturating_sub(BACKUPS_KEPT);
    for d in &dirs[..over] {
        sys.remove(d);
    }
}

/// Back up, arm the rollback, write, reload. The change stays only if `confirm` gets `token` within `timeout` s.
pub(crate) fn apply(
    sys: &dyn Sys,
    home: &Path,
    exe: &str,
    w: &Want,
    timeout: u64,
    now: u64,
    token: &str,
) -> Result<Pending, String> {
    clear_unreadable(sys, home, now);
    if sys.exists(&pending_file(home)) {
        return Err("a change is already waiting for confirmation".into());
    }
    iface_kind_ok(sys, &w.iface)?;
    let backend = detect(sys, &w.iface)?;
    let plan = plan(sys, backend, w)?;
    let backup = home.join("hostnet-backup").join(now.to_string());
    let mut p = Pending {
        backend,
        want: w.clone(),
        backup: backup.clone(),
        deadline: now + timeout,
        token_hash: token_hash(token),
        written: Vec::new(),
        restored: Vec::new(),
        nm_conn: plan.nm_conn,
        nm_old: plan.nm_old,
    };
    let copy_of = |i: usize, f: &Path| {
        let name = f.file_name().unwrap_or_default().to_string_lossy();
        backup.join(format!("{i}-{name}"))
    };
    for (i, e) in plan.edits.iter().enumerate() {
        let path = match e {
            Edit::Put { path, .. } | Edit::Drop(path) => path,
        };
        if sys.exists(path) {
            let to = copy_of(i, path);
            sys.copy(path, &to)?;
            p.restored.push((path.clone(), to));
        } else {
            p.written.push(path.clone());
        }
    }
    if let Some(f) = plan.keep.filter(|f| sys.exists(f)) {
        sys.copy(&f, &copy_of(plan.edits.len(), &f))?;
    }
    let text = serde_json::to_string_pretty(&p).map_err(|e| e.to_string())?;
    sys.write(&backup.join("manifest.json"), &text, 0o600)?;
    // Before anything changes: from here a rollback knows everything it needs.
    sys.write(&pending_file(home), &text, 0o600)?;
    if let Err(e) = arm(sys, home, exe, timeout) {
        sys.remove(&pending_file(home));
        return Err(e);
    }
    let changed = (|| {
        take_down(sys, &p);
        for e in &plan.edits {
            match e {
                Edit::Put { path, text, mode } => sys.write(path, text, *mode)?,
                Edit::Drop(path) => sys.remove(path),
            }
        }
        if let Some(conn) = &p.nm_conn {
            let args = nmcli_args(conn, w);
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            run(sys, "nmcli", &args)?;
        }
        reload(sys, &p)
    })();
    if let Err(e) = changed {
        let why = format!("the change failed: {e}");
        if let Err(r) = rollback(sys, home, now, &why) {
            return Err(format!("{e} — and the rollback: {r}"));
        }
        return Err(e);
    }
    prune(sys, home);
    Ok(p)
}

/// Keep the change: `token` came back from the new address in time.
pub(crate) fn confirm(sys: &dyn Sys, home: &Path, token: &str, now: u64) -> Result<Want, String> {
    let p = pending(sys, home).ok_or("nothing to confirm")?;
    if token_hash(token) != p.token_hash {
        return Err("wrong token".into());
    }
    if now > p.deadline {
        rollback(sys, home, now, "confirmed after the window had ended")?;
        return Err("too late — rolled back".into());
    }
    disarm(sys);
    sys.remove(&pending_file(home));
    set_last(
        sys,
        home,
        &Last {
            at: now,
            ok: true,
            text: format!("{}/{} on {}", p.want.ip, p.want.prefix, p.want.iface),
            seen: true,
        },
    );
    Ok(p.want)
}

/// Put the previous configuration back. Nothing pending = nothing to do.
pub(crate) fn rollback(sys: &dyn Sys, home: &Path, now: u64, why: &str) -> Result<(), String> {
    clear_unreadable(sys, home, now);
    let Some(p) = pending(sys, home) else {
        return Ok(());
    };
    take_down(sys, &p);
    let mut errors = Vec::new();
    for f in &p.written {
        sys.remove(f);
    }
    for (path, copy) in &p.restored {
        if sys.exists(copy)
            && let Err(e) = sys.copy(copy, path)
        {
            errors.push(e);
        }
    }
    if let Some(conn) = &p.nm_conn {
        let mut args = vec!["connection", "modify", conn.as_str()];
        for (k, v) in NM_KEYS.iter().zip(&p.nm_old) {
            args.extend([*k, v.as_str()]);
        }
        if let Err(e) = run(sys, "nmcli", &args) {
            errors.push(e);
        }
    }
    if let Err(e) = reload(sys, &p) {
        errors.push(e);
    }
    sys.remove(&pending_file(home));
    let mut text = format!("static IP change to {} rolled back: {why}", p.want.ip);
    if !errors.is_empty() {
        text.push_str(&format!(
            " — with errors (backup in {}): {}",
            p.backup.display(),
            errors.join("; ")
        ));
    }
    set_last(
        sys,
        home,
        &Last {
            at: now,
            ok: false,
            text,
            seen: false,
        },
    );
    disarm(sys);
    match errors.is_empty() {
        true => Ok(()),
        false => Err(errors.join("; ")),
    }
}

// ---------- web ----------

/// One change at a time in this process (apply, confirm, rollback read and write the same pending file).
static LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// The interface's IPv4 address and prefix, and its default gateway.
pub(crate) fn current(sys: &dyn Sys, iface: &str) -> (Option<(Ipv4Addr, u8)>, Option<Ipv4Addr>) {
    let word_after = |text: &str, key: &str| {
        let mut w = text.split_whitespace();
        w.find(|t| *t == key)?;
        w.next().map(str::to_string)
    };
    let addr = sys
        .run("ip", &["-o", "-4", "addr", "show", "dev", iface])
        .ok()
        .and_then(|o| {
            let (ip, p) = word_after(&o, "inet")?
                .split_once('/')
                .map(|(a, b)| (a.to_string(), b.to_string()))?;
            Some((ip.parse().ok()?, p.parse().ok()?))
        });
    let gateway = sys
        .run("ip", &["-4", "route", "show", "default", "dev", iface])
        .ok()
        .and_then(|o| word_after(&o, "via")?.parse().ok());
    (addr, gateway)
}

/// Every reason to refuse `w` that can be known without touching the host.
pub(crate) fn check(sys: &dyn Sys, home: &Path, w: &Want) -> Result<Backend, String> {
    clear_unreadable(sys, home, now());
    if sys.exists(&pending_file(home)) {
        return Err("a change is already waiting for confirmation".into());
    }
    iface_kind_ok(sys, &w.iface)?;
    let backend = detect(sys, &w.iface)?;
    plan(sys, backend, w)?;
    let mine = current(sys, &w.iface).0.is_some_and(|(a, _)| a == w.ip);
    // -D: exit 0 = nobody answered. Without arping the address is taken on trust.
    if !mine && sys.has("arping") {
        let ip = w.ip.to_string();
        let probe = sys.run(
            "arping",
            &["-D", "-q", "-c", "2", "-w", "3", "-I", &w.iface, &ip],
        );
        // iputils' arping -D exits 1 when someone answered. Anything else (interface down, another arping, no
        // permission) says nothing about the address, so it must not stop the change.
        if let Err(e) = probe
            && exit_code(&e) == Some(1)
        {
            return Err(format!("{ip} is already used on the network ({e})"));
        }
    }
    Ok(backend)
}

/// The exit status in a `Sys::run` error ("… : exit status: 1 …"); None = it did not exit (a signal, not found).
fn exit_code(err: &str) -> Option<i32> {
    let rest = err.split("exit status: ").nth(1)?;
    let n: String = rest.chars().take_while(char::is_ascii_digit).collect();
    n.parse().ok()
}

/// The timer's (and a restart's) rollback: only once the window has ended.
pub(crate) fn rollback_due(sys: &dyn Sys, home: &Path, now: u64) -> Result<(), String> {
    clear_unreadable(sys, home, now);
    match pending(sys, home) {
        // 2 s: the timer may fire a moment before the whole second the deadline was counted from.
        Some(p) if now + 2 >= p.deadline => rollback(
            sys,
            home,
            now,
            &format!("not confirmed from {} in time", p.want.ip),
        ),
        _ => Ok(()),
    }
}

/// Broom's network settings that move with a confirmed change — none when it serves another interface.
pub(crate) fn follow(dhcp_iface: &str, w: &Want) -> Vec<(&'static str, String)> {
    if !dhcp_iface.is_empty() && dhcp_iface != w.iface {
        return Vec::new();
    }
    let mask = netmask(w.prefix);
    let subnet = Ipv4Addr::from(u32::from(w.ip) & u32::from(mask));
    vec![
        ("dhcp_iface", w.iface.clone()),
        ("dhcp_server_ip", w.ip.to_string()),
        ("dhcp_subnet", subnet.to_string()),
        ("dhcp_netmask", mask.to_string()),
    ]
}

pub(crate) fn confirm_url(https: bool, ip: Ipv4Addr, port: u16, token: &str) -> String {
    let (scheme, usual) = if https { ("https", 443) } else { ("http", 80) };
    let port = if port == usual {
        String::new()
    } else {
        format!(":{port}")
    };
    format!("{scheme}://{ip}{port}/net-confirm#{token}")
}

/// Seconds to confirm in. HTTPS: the new address first shows a certificate warning to click through.
pub(crate) fn default_timeout(https: bool) -> u64 {
    if https { 120 } else { 60 }
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn https_on(st: &SharedState) -> bool {
    crate::tls::enabled(st) && crate::tls::HTTPS_PORT.load(Ordering::Relaxed) != 0
}

/// A rollback's outcome nobody has seen yet → a notice on every page.
fn tell(st: &SharedState) {
    if let Some(mut l) = last(&RealSys, crate::home())
        && !l.seen
    {
        crate::notices::add(st, "hostnet", &l.text);
        l.seen = true;
        set_last(&RealSys, crate::home(), &l);
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(ise)
}

fn rollback_at(st: SharedState, deadline: u64) {
    tokio::spawn(async move {
        let wait = deadline.saturating_sub(now());
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
        let done = tokio::task::spawn_blocking(move || {
            let _one = LOCK.lock();
            let r = rollback_due(&RealSys, crate::home(), now());
            tell(&st);
            r
        })
        .await;
        if let Ok(Err(e)) = done {
            tracing::error!("server address: rollback: {e}");
        }
    });
}

/// At start: a change nobody confirmed in time is rolled back — also after a reboot, when the timer is gone.
pub fn on_start(st: &SharedState) {
    {
        let _one = LOCK.lock();
        if let Err(e) = rollback_due(&RealSys, crate::home(), now()) {
            tracing::error!("server address: rollback: {e}");
        }
    }
    if let Some(p) = pending(&RealSys, crate::home()) {
        rollback_at(st.clone(), p.deadline);
    }
    tell(st);
}

pub fn routes() -> Router<SharedState> {
    Router::new()
        .route("/api/hostnet", get(status))
        .route("/api/hostnet/apply", post(apply_web))
        .route("/api/hostnet/confirm", post(confirm_web))
        .route("/api/hostnet/rollback", post(rollback_web))
}

/// GET /api/hostnet — the distribution, what manages the network, the address now, a waiting change.
#[utoipa::path(get, path = "/api/hostnet", tag = "Network", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn status(State(st): State<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    blocking(move || {
        let sys = RealSys;
        tell(&st);
        let mut iface = st.db.get_config("dhcp_iface", "");
        if iface.is_empty() {
            iface = crate::setup::detect_iface_ip().0.unwrap_or_default();
        }
        let found = iface_kind_ok(&sys, &iface).and_then(|()| detect(&sys, &iface));
        let (addr, gateway) = current(&sys, &iface);
        let https = https_on(&st);
        Json(serde_json::json!({
            "distro": distro(&sys),
            "supported": found.is_ok(),
            "backend": found.as_ref().ok().map(|b| b.name()),
            "error": found.as_ref().err(),
            "iface": iface,
            "ip": addr.map(|a| a.0),
            "prefix": addr.map(|a| a.1),
            "gateway": gateway,
            "dns": crate::setup::detect_dns(),
            "https": https,
            "timeout": default_timeout(https),
            "pending": pending(&sys, crate::home())
                .map(|p| serde_json::json!({"deadline": p.deadline, "left": p.deadline.saturating_sub(now()), "want": p.want})),
            "last": last(&sys, crate::home()),
        }))
    })
    .await
}

/// POST /api/hostnet/apply (owner) — checks everything, answers with where to confirm, then applies.
#[utoipa::path(post, path = "/api/hostnet/apply", tag = "Network", request_body = Want, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn apply_web(
    State(st): State<SharedState>,
    Json(w): Json<Want>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let range = (st.db.get_config("dhcp_mode", "off") == "full"
        && st.db.get_config("dhcp_iface", "") == w.iface)
        .then(|| {
            let ip = |k: &str| st.db.get_config(k, "").parse::<Ipv4Addr>().ok();
            ip("dhcp_range_start").zip(ip("dhcp_range_end"))
        })
        .flatten();
    validate(&w, range).map_err(bad)?;
    let probe = w.clone();
    let (same_ip, backend) = blocking(move || {
        let _one = LOCK.lock();
        let same = current(&RealSys, &probe.iface)
            .0
            .is_some_and(|(a, _)| a == probe.ip);
        (same, check(&RealSys, crate::home(), &probe))
    })
    .await?;
    let backend = backend.map_err(bad)?;
    let https = https_on(&st);
    let timeout = default_timeout(https);
    let port = if https {
        crate::tls::HTTPS_PORT.load(Ordering::Relaxed)
    } else {
        crate::HTTP_PORT.load(Ordering::Relaxed)
    };
    let token = crate::auth::random_token();
    let url = confirm_url(https, w.ip, port, &token);
    let reply = serde_json::json!({
        "token": token, "url": url, "timeout": timeout, "same_ip": same_ip, "backend": backend.name(),
    });
    let exe = std::env::current_exe().map_err(ise)?.display().to_string();
    tokio::spawn(async move {
        // The reply goes out first: the change cuts this connection.
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let _ = tokio::task::spawn_blocking(move || {
            let _one = LOCK.lock();
            match apply(&RealSys, crate::home(), &exe, &w, timeout, now(), &token) {
                Ok(p) => tracing::info!(
                    "server address: {}/{} on {} ({}), waiting {timeout} s to be confirmed",
                    w.ip,
                    w.prefix,
                    w.iface,
                    p.backend.name()
                ),
                Err(e) => {
                    tracing::error!("server address: {e}");
                    let text = format!("static IP change to {} failed: {e}", w.ip);
                    set_last(
                        &RealSys,
                        crate::home(),
                        &Last {
                            at: now(),
                            ok: false,
                            text,
                            seen: false,
                        },
                    );
                }
            }
            tell(&st);
        })
        .await;
    });
    Ok(Json(reply))
}

#[derive(Deserialize, utoipa::ToSchema)]
struct Token {
    token: String,
}

/// POST /api/hostnet/confirm (public: the token is the credential) — keep the change; Broom's settings follow.
#[utoipa::path(post, path = "/api/hostnet/confirm", tag = "Network", request_body = Token, responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn confirm_web(
    State(st): State<SharedState>,
    Json(t): Json<Token>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let w = blocking(move || {
        let _one = LOCK.lock();
        confirm(&RealSys, crate::home(), &t.token, now())
    })
    .await?
    .map_err(bad)?;
    let keys = follow(&st.db.get_config("dhcp_iface", ""), &w);
    for (k, v) in keys.iter().filter(|(k, _)| st.db.may_set(k)) {
        st.db.set_config(k, v).map_err(ise)?;
    }
    let mut warning = None;
    if !keys.is_empty() {
        // The new address stays either way; a DHCP range outside the new subnet is fixed on the Network page.
        if let Err(e) = crate::dhcp::start(&st).await {
            tracing::warn!("server address: DHCP/TFTP restart: {e}");
            warning = Some(format!("DHCP/TFTP did not restart: {e}"));
        }
    }
    Ok(Json(serde_json::json!({"ok": true, "warning": warning})))
}

/// POST /api/hostnet/rollback (owner) — give the waiting change up now.
#[utoipa::path(post, path = "/api/hostnet/rollback", tag = "Network", responses((status = 200, body = serde_json::Value), (status = 400, description = "The reason, for the admin", body = String, content_type = "text/plain")))]
async fn rollback_web(State(st): State<SharedState>) -> Result<Json<serde_json::Value>, ApiError> {
    blocking(move || {
        let _one = LOCK.lock();
        let r = rollback(
            &RealSys,
            crate::home(),
            now(),
            "given up by the administrator",
        );
        tell(&st);
        r
    })
    .await?
    .map_err(ise)?;
    Ok(Json(serde_json::json!({"ok": true})))
}

// ---------- command line ----------

const USAGE: &str = "usage: bootrom-mgmt set-ip --iface ens18 --ip 10.0.0.5/24 --gateway 10.0.0.1 [--dns 10.0.0.1,8.8.8.8] \
                     [--yes] [--timeout 60] | --status | --rollback";

#[derive(Debug, PartialEq)]
pub(crate) enum CliCmd {
    Apply {
        want: Want,
        yes: bool,
        timeout: u64,
    },
    /// The timer's: roll back if nobody confirmed in time.
    RollbackDue {
        home: PathBuf,
    },
    Rollback,
    Status,
}

pub(crate) fn parse_cli(args: &[String]) -> Result<CliCmd, String> {
    let has = |f: &str| args.iter().any(|a| a == f);
    let flag = |f: &str| {
        args.iter()
            .position(|a| a == f)
            .and_then(|i| args.get(i + 1))
            .map(String::as_str)
    };
    if has("--status") {
        return Ok(CliCmd::Status);
    }
    if has("--rollback-due") {
        let home = flag("--home").ok_or("--rollback-due needs --home")?.into();
        return Ok(CliCmd::RollbackDue { home });
    }
    if has("--rollback") {
        return Ok(CliCmd::Rollback);
    }
    let need = |f: &str| flag(f).ok_or_else(|| format!("{f} is missing\n{USAGE}"));
    let ip4 = |s: &str| {
        s.trim()
            .parse::<Ipv4Addr>()
            .map_err(|_| format!("{s:?} is not an IPv4 address"))
    };
    let (ip, prefix) = need("--ip")?
        .split_once('/')
        .ok_or("--ip needs the /prefix, e.g. 10.0.0.5/24")?;
    let want = Want {
        iface: need("--iface")?.to_string(),
        ip: ip4(ip)?,
        prefix: prefix
            .parse()
            .map_err(|_| format!("{prefix:?} is not a prefix"))?,
        gateway: ip4(need("--gateway")?)?,
        dns: flag("--dns")
            .unwrap_or("")
            .split(',')
            .filter(|s| !s.trim().is_empty())
            .map(ip4)
            .collect::<Result<_, _>>()?,
    };
    let timeout = match flag("--timeout") {
        Some(t) => t
            .parse()
            .ok()
            .filter(|t| (10..=600).contains(t))
            .ok_or("--timeout: 10–600 seconds")?,
        None => default_timeout(false),
    };
    Ok(CliCmd::Apply {
        want,
        yes: has("--yes"),
        timeout,
    })
}

fn print_status(sys: &dyn Sys, iface: &str) {
    let d = distro(sys);
    println!("Distribution: {} ({} {})", d.name, d.id, d.version);
    println!("Interface:    {iface}");
    match iface_kind_ok(sys, iface).and_then(|()| detect(sys, iface)) {
        Ok(b) => println!(
            "Managed by:   {} — setting the address is supported",
            b.name()
        ),
        Err(e) => println!("Not supported: {e}"),
    }
    let (addr, gateway) = current(sys, iface);
    let show = |v: Option<String>| v.unwrap_or_else(|| "none".into());
    println!(
        "Address:      {}",
        show(addr.map(|(a, p)| format!("{a}/{p}")))
    );
    println!("Gateway:      {}", show(gateway.map(|g| g.to_string())));
    if let Some(p) = pending(sys, crate::home()) {
        println!(
            "Waiting:      {} to be confirmed, {} s left",
            p.want.ip,
            p.deadline.saturating_sub(now())
        );
    }
    if let Some(l) = last(sys, crate::home()) {
        println!(
            "Last change:  {}{}",
            if l.ok { "kept " } else { "" },
            l.text
        );
    }
}

/// Broom's own settings, as the web's confirm does it (the service takes them at its next DHCP restart).
fn follow_cli(w: &Want) -> Result<(), String> {
    let database = crate::db::open(&crate::db::url())?;
    let keys = follow(&database.get_config("dhcp_iface", ""), w);
    if keys.is_empty() || database.get_config("dhcp_server_ip", "").is_empty() {
        return Ok(()); // not set up yet: setup detects the new address itself
    }
    for (k, v) in keys.iter().filter(|(k, _)| database.may_set(k)) {
        database.set_config(k, v)?;
    }
    println!(
        "Broom's server IP set to {}: restart it (systemctl restart bootrom-mgmt).",
        w.ip
    );
    Ok(())
}

/// The line typed within `seconds`, if any.
fn answer(seconds: u64) -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line).is_ok() {
            let _ = tx.send(line);
        }
    });
    rx.recv_timeout(std::time::Duration::from_secs(seconds))
        .ok()
}

fn run_cli(cmd: CliCmd) -> Result<(), String> {
    let sys = RealSys;
    let home = crate::home();
    if cmd == CliCmd::Status {
        let iface = crate::setup::detect_iface_ip().0.unwrap_or_default();
        print_status(&sys, &iface);
        return Ok(());
    }
    if !crate::preflight::is_root() {
        return Err("root required: sudo bootrom-mgmt set-ip …".into());
    }
    match cmd {
        CliCmd::Status => Ok(()),
        CliCmd::RollbackDue { home } => rollback_due(&sys, &home, now()),
        CliCmd::Rollback => rollback(&sys, home, now(), "given up by the administrator"),
        CliCmd::Apply { want, yes, timeout } => {
            validate(&want, None)?;
            check(&sys, home, &want)?;
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let token = crate::auth::random_token();
            let p = apply(
                &sys,
                home,
                &exe.display().to_string(),
                &want,
                timeout,
                now(),
                &token,
            )?;
            println!(
                "Applied through {} (previous files in {}).",
                p.backend.name(),
                p.backup.display()
            );
            if !yes {
                println!(
                    "Reachable at {}? Type yes within {timeout} s to keep it (else it is rolled back):",
                    want.ip
                );
                if answer(timeout).is_none_or(|a| a.trim() != "yes") {
                    rollback(&sys, home, now(), "not confirmed on the terminal")?;
                    return Err("rolled back".into());
                }
            }
            confirm(&sys, home, &token, now())?;
            println!("Kept: {}/{} on {}.", want.ip, want.prefix, want.iface);
            follow_cli(&want)
        }
    }
}

/// `bootrom-mgmt set-ip …`
pub fn cli(args: &[String]) -> ! {
    match parse_cli(args).and_then(run_cli) {
        Ok(()) => std::process::exit(0),
        Err(e) => {
            eprintln!("set-ip: {e}");
            std::process::exit(1);
        }
    }
}

/// This module's routes for the OpenAPI document (openapi.rs).
#[derive(utoipa::OpenApi)]
#[openapi(paths(status, apply_web, confirm_web, rollback_web))]
struct Api;

pub(crate) fn openapi() -> utoipa::openapi::OpenApi {
    <Api as utoipa::OpenApi>::openapi()
}

#[cfg(test)]
#[path = "../tests/unit/hostnet.rs"]
mod tests;
