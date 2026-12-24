use super::*;
use std::net::Ipv4Addr;

fn ip(s: &str) -> Ipv4Addr {
    s.parse().unwrap()
}

fn want() -> Want {
    Want {
        iface: "ens18".into(),
        ip: ip("10.0.0.5"),
        prefix: 24,
        gateway: ip("10.0.0.1"),
        dns: vec![ip("10.0.0.1"), ip("8.8.8.8")],
    }
}

// ---------- Task 1: validation + renderers ----------

#[test]
fn validate_rejects_bad_input() {
    let ok = want();
    assert_eq!(validate(&ok, None), Ok(()));
    for p in [0u8, 33] {
        assert!(
            validate(
                &Want {
                    prefix: p,
                    ..want()
                },
                None
            )
            .is_err(),
            "prefix {p}"
        );
    }
    let e = validate(
        &Want {
            gateway: ip("10.0.1.1"),
            ..want()
        },
        None,
    )
    .unwrap_err();
    assert!(e.contains("not in"), "{e}");
    assert!(
        validate(
            &Want {
                ip: ip("10.0.0.0"),
                ..want()
            },
            None
        )
        .is_err()
    );
    assert!(
        validate(
            &Want {
                ip: ip("10.0.0.255"),
                ..want()
            },
            None
        )
        .is_err()
    );
    let e = validate(
        &Want {
            ip: ip("10.0.0.150"),
            ..want()
        },
        Some((ip("10.0.0.100"), ip("10.0.0.200"))),
    )
    .unwrap_err();
    assert!(e.contains("DHCP range"), "{e}");
    assert_eq!(
        validate(&want(), Some((ip("10.0.0.100"), ip("10.0.0.200")))),
        Ok(())
    );
    let many = Want {
        dns: vec![ip("1.1.1.1"); 9],
        ..want()
    };
    assert!(validate(&many, None).is_err());
    assert!(
        validate(
            &Want {
                iface: String::new(),
                ..want()
            },
            None
        )
        .is_err()
    );
    assert!(
        validate(
            &Want {
                iface: "a b".into(),
                ..want()
            },
            None
        )
        .is_err()
    );
}

#[test]
fn netplan_text() {
    assert_eq!(
        render_netplan(&want()),
        "# Written by Broom (Network → Server address). Edit there, or remove this file.\n\
         network:\n  version: 2\n  ethernets:\n    ens18:\n      dhcp4: false\n      dhcp6: false\n      \
         addresses: [10.0.0.5/24]\n      routes:\n        - to: default\n          via: 10.0.0.1\n      \
         nameservers:\n        addresses: [10.0.0.1, 8.8.8.8]\n"
    );
}

#[test]
fn networkd_text() {
    let t = render_networkd(&want());
    assert!(t.contains("[Match]\nName=ens18\n"), "{t}");
    assert!(
        t.contains(
            "[Network]\nAddress=10.0.0.5/24\nGateway=10.0.0.1\nDNS=10.0.0.1\nDNS=8.8.8.8\nDHCP=no\n"
        ),
        "{t}"
    );
    assert!(!t.contains("KeepConfiguration"), "{t}");
}

#[test]
fn ifupdown_replaces_only_its_stanza() {
    let input = "source /etc/network/interfaces.d/*\nauto lo\niface lo inet loopback\n\nallow-hotplug ens18\niface ens18 inet dhcp\n  hostname x\n\niface eth1 inet manual\n";
    let out = replace_ifupdown_stanza(input, &want()).unwrap();
    assert!(out.starts_with("source /etc/network/interfaces.d/*\nauto lo\niface lo inet loopback\n\nallow-hotplug ens18\n"), "{out}");
    assert!(out.contains("iface ens18 inet static\n    address 10.0.0.5\n    netmask 255.255.255.0\n    gateway 10.0.0.1\n    dns-nameservers 10.0.0.1 8.8.8.8\n"), "{out}");
    assert!(!out.contains("hostname x"), "{out}");
    assert!(!out.contains("inet dhcp"), "{out}");
    assert!(out.contains("iface eth1 inet manual\n"), "{out}");
    assert_eq!(
        replace_ifupdown_stanza("auto lo\niface lo inet loopback\n", &want()),
        None
    );
    // ens1 is not ens18
    assert_eq!(
        replace_ifupdown_stanza("iface ens1 inet dhcp\n", &want()),
        None
    );
}

#[test]
fn nmcli_argument_list() {
    assert_eq!(
        nmcli_args("Wired connection 1", &want()),
        [
            "connection",
            "modify",
            "Wired connection 1",
            "ipv4.method",
            "manual",
            "ipv4.addresses",
            "10.0.0.5/24",
            "ipv4.gateway",
            "10.0.0.1",
            "ipv4.dns",
            "10.0.0.1,8.8.8.8",
            "ipv4.ignore-auto-dns",
            "yes"
        ]
    );
}

#[test]
fn netmask_of_prefix() {
    assert_eq!(netmask(24), ip("255.255.255.0"));
    assert_eq!(netmask(23), ip("255.255.254.0"));
    assert_eq!(netmask(32), ip("255.255.255.255"));
}

// ---------- Task 2: the host, detection, distro ----------

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Default)]
struct Fake {
    files: RefCell<BTreeMap<PathBuf, String>>,
    progs: Vec<&'static str>,
    /// "prog arg arg" → what running it gives. Not listed → Ok("").
    out: BTreeMap<String, Result<String, String>>,
    ran: RefCell<Vec<String>>,
}

impl Fake {
    fn file(self, p: &str, t: &str) -> Self {
        self.files.borrow_mut().insert(p.into(), t.into());
        self
    }
    fn cmd(mut self, c: &str, r: Result<&str, &str>) -> Self {
        self.out
            .insert(c.into(), r.map(str::to_string).map_err(str::to_string));
        self
    }
    fn iface(self, name: &str) -> Self {
        self.file(&format!("/sys/class/net/{name}/uevent"), "INTERFACE=x\n")
    }
    fn snapshot(&self) -> BTreeMap<PathBuf, String> {
        self.files.borrow().clone()
    }
}

impl Sys for Fake {
    fn has(&self, prog: &str) -> bool {
        self.progs.contains(&prog)
    }
    fn run(&self, prog: &str, args: &[&str]) -> Result<String, String> {
        let c = format!("{prog} {}", args.join(" "));
        self.ran.borrow_mut().push(c.clone());
        self.out
            .get(&c)
            .cloned()
            .unwrap_or_else(|| Ok(String::new()))
    }
    fn read(&self, p: &Path) -> Option<String> {
        self.files.borrow().get(p).cloned()
    }
    fn list(&self, dir: &Path) -> Vec<PathBuf> {
        self.files
            .borrow()
            .keys()
            .filter(|f| f.parent() == Some(dir))
            .cloned()
            .collect()
    }
    fn subdirs(&self, dir: &Path) -> Vec<PathBuf> {
        let set: std::collections::BTreeSet<PathBuf> = self
            .files
            .borrow()
            .keys()
            .filter_map(|f| {
                let rest = f.strip_prefix(dir).ok()?;
                (rest.components().count() > 1).then(|| dir.join(rest.components().next().unwrap()))
            })
            .collect();
        set.into_iter().collect()
    }
    fn write(&self, p: &Path, text: &str, _mode: u32) -> Result<(), String> {
        self.files.borrow_mut().insert(p.into(), text.into());
        Ok(())
    }
    fn copy(&self, from: &Path, to: &Path) -> Result<(), String> {
        let t = self.read(from).ok_or("no such file")?;
        self.write(to, &t, 0o600)
    }
    fn remove(&self, p: &Path) {
        self.files.borrow_mut().retain(|f, _| !f.starts_with(p));
    }
    fn exists(&self, p: &Path) -> bool {
        self.files.borrow().keys().any(|f| f.starts_with(p))
    }
}

fn nm(state: &str) -> Fake {
    Fake::default()
        .iface("ens18")
        .cmd("nmcli -t -f RUNNING general", Ok("running\n"))
        .cmd(
            "nmcli -t -f DEVICE,STATE device",
            Ok(&format!("ens18:{state}\n")),
        )
}

#[test]
fn detects_in_order() {
    let mut f = nm("connected").file("/etc/netplan/50-cloud-init.yaml", "network: {}\n");
    f.progs = vec!["netplan", "nmcli"];
    assert_eq!(detect(&f, "ens18"), Ok(Backend::Netplan));

    let mut f = nm("connected");
    f.progs = vec!["nmcli"];
    assert_eq!(detect(&f, "ens18"), Ok(Backend::NetworkManager));

    let mut f = nm("unmanaged").file(
        "/etc/systemd/network/20-wired.network",
        "[Match]\nName=en*\n",
    );
    f.progs = vec!["nmcli"];
    let f = f.cmd("systemctl is-active systemd-networkd", Ok("active\n"));
    assert_eq!(detect(&f, "ens18"), Ok(Backend::Networkd));

    let mut f = Fake::default()
        .iface("ens18")
        .file("/etc/network/interfaces", "iface ens18 inet dhcp\n")
        .cmd("systemctl is-active systemd-networkd", Err("inactive"));
    f.progs = vec!["ifup"];
    assert_eq!(detect(&f, "ens18"), Ok(Backend::Ifupdown));

    let f = Fake::default()
        .iface("ens18")
        .cmd("systemctl is-active systemd-networkd", Err("inactive"));
    let e = detect(&f, "ens18").unwrap_err();
    assert!(e.contains("no supported network manager"), "{e}");
}

#[test]
fn refuses_odd_interfaces() {
    let f = Fake::default().file("/sys/class/net/bond0/bonding/mode", "x");
    let e = iface_kind_ok(&f, "ens9").unwrap_err();
    assert!(e.contains("does not exist"), "{e}");
    let e = iface_kind_ok(&f, "bond0").unwrap_err();
    assert!(e.contains("bond"), "{e}");
    let f = Fake::default().file("/sys/class/net/v1/uevent", "DEVTYPE=vlan\n");
    assert!(iface_kind_ok(&f, "v1").unwrap_err().contains("VLAN"));
    let f = Fake::default().iface("ens18");
    assert_eq!(iface_kind_ok(&f, "ens18"), Ok(()));
}

/// Review Focus 3: a netplan file that also configures another interface is never moved away.
#[test]
fn netplan_shared_file_refused() {
    let shared = "network:\n  version: 2\n  ethernets:\n    ens18:\n      dhcp4: true\n    ens19:\n      dhcp4: true\n";
    let f = Fake::default().file("/etc/netplan/01.yaml", shared);
    let e = netplan_conflicts(&f, "ens18").unwrap_err();
    assert!(e.contains("01.yaml"), "{e}");

    let own = "network:\n  version: 2\n  ethernets:\n    ens18:\n      dhcp4: true\n      nameservers:\n        addresses: [1.1.1.1]\n";
    let f = Fake::default()
        .file("/etc/netplan/50-cloud-init.yaml", own)
        .file("/etc/netplan/90-broom.yaml", own)
        .file(
            "/etc/netplan/02-other.yaml",
            "network:\n  ethernets:\n    eth9:\n      dhcp4: true\n",
        );
    assert_eq!(
        netplan_conflicts(&f, "ens18"),
        Ok(vec![PathBuf::from("/etc/netplan/50-cloud-init.yaml")])
    );
}

#[test]
fn reads_distro() {
    let os =
        "PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\nVERSION_ID=\"24.04\"\nID_LIKE=debian\n";
    let d = distro(&Fake::default().file("/etc/os-release", os));
    assert_eq!(d.name, "Ubuntu 24.04.1 LTS");
    assert_eq!(d.id, "ubuntu");
    assert_eq!(d.version, "24.04");
    assert_eq!(d.like, "debian");
    assert_eq!(distro(&Fake::default()), Distro::default());
}

// ---------- Task 3: apply, confirm, rollback ----------

const HOME: &str = "/var/lib/broom";
const EXE: &str = "/opt/broom/bootrom-mgmt";

fn home() -> &'static Path {
    Path::new(HOME)
}

fn netplan_host() -> Fake {
    let mut f = Fake::default()
        .iface("ens18")
        .file(
            "/etc/netplan/50-cloud-init.yaml",
            "network:\n  ethernets:\n    ens18:\n      dhcp4: true\n",
        )
        .file("/etc/cloud/cloud.cfg.d/05_logging.cfg", "x\n");
    f.progs = vec!["netplan"];
    f
}

fn nm_host() -> Fake {
    let mut f = nm("connected")
        .cmd("nmcli -g GENERAL.CONNECTION device show ens18", Ok("Wired connection 1\n"))
        .cmd(
            "nmcli -t -f NAME,FILENAME connection show",
            Ok("Wired connection 1:/etc/NetworkManager/system-connections/w.nmconnection\n"),
        )
        .cmd(
            "nmcli --escape no -g ipv4.method,ipv4.addresses,ipv4.gateway,ipv4.dns,ipv4.ignore-auto-dns connection show Wired connection 1",
            Ok("auto\n\n\n\nno\n"),
        )
        .file("/etc/NetworkManager/system-connections/w.nmconnection", "[ipv4]\nmethod=auto\n");
    f.progs = vec!["nmcli"];
    f
}

fn networkd_host() -> Fake {
    Fake::default()
        .iface("ens18")
        .file(
            "/etc/systemd/network/20-wired.network",
            "[Match]\nName=ens18\n",
        )
        .cmd("systemctl is-active systemd-networkd", Ok("active\n"))
}

fn ifupdown_host() -> Fake {
    let mut f = Fake::default()
        .iface("ens18")
        .file(
            "/etc/network/interfaces",
            "auto ens18\niface ens18 inet dhcp\n",
        )
        .cmd("systemctl is-active systemd-networkd", Err("inactive"));
    f.progs = vec!["ifup"];
    f
}

/// The host's files, without what Broom keeps in its own folder.
fn etc(f: &Fake) -> BTreeMap<PathBuf, String> {
    f.snapshot()
        .into_iter()
        .filter(|(p, _)| !p.starts_with(home()))
        .collect()
}

fn pos(ran: &[String], c: &str) -> usize {
    ran.iter()
        .position(|r| r == c)
        .unwrap_or_else(|| panic!("not run: {c}\n{ran:#?}"))
}

#[test]
fn netplan_apply_then_confirm() {
    let f = netplan_host();
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    let ran = f.ran.borrow().clone();
    let armed = pos(
        &ran,
        "systemd-run --unit broom-ip-rollback --collect --timer-property=AccuracySec=1s --on-active=60s \
         /opt/broom/bootrom-mgmt set-ip --rollback-due --home /var/lib/broom",
    );
    assert!(armed < pos(&ran, "netplan apply"));
    assert_eq!(
        f.read(Path::new("/etc/netplan/90-broom.yaml")),
        Some(render_netplan(&want()))
    );
    assert_eq!(f.read(Path::new("/etc/netplan/50-cloud-init.yaml")), None);
    assert_eq!(
        f.read(Path::new(
            "/etc/cloud/cloud.cfg.d/99-broom-disable-network-config.cfg"
        )),
        Some("network: {config: disabled}\n".into())
    );
    assert_eq!(confirm(&f, home(), "tok", 1010), Ok(want()));
    assert_eq!(pending(&f, home()), None);
    assert!(last(&f, home()).unwrap().ok);
    pos(&f.ran.borrow(), "systemctl stop broom-ip-rollback.timer");
}

#[test]
fn rollback_restores_everything() {
    for (name, f) in [
        ("netplan", netplan_host()),
        ("nm", nm_host()),
        ("networkd", networkd_host()),
        ("ifupdown", ifupdown_host()),
    ] {
        let before = etc(&f);
        apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap_or_else(|e| panic!("{name}: {e}"));
        rollback(&f, home(), 1070, "not confirmed").unwrap();
        assert_eq!(etc(&f), before, "{name}");
        assert_eq!(pending(&f, home()), None, "{name}");
        let l = last(&f, home()).unwrap();
        assert!(!l.ok && l.text.contains("not confirmed"), "{name}: {l:?}");
    }
}

#[test]
fn each_backend_reloads_its_way() {
    let f = nm_host();
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    let ran = f.ran.borrow().clone();
    assert!(
        pos(
            &ran,
            &format!(
                "nmcli {}",
                nmcli_args("Wired connection 1", &want()).join(" ")
            )
        ) < pos(&ran, "nmcli connection up Wired connection 1")
    );
    f.ran.borrow_mut().clear();
    rollback(&f, home(), 1070, "x").unwrap();
    pos(
        &f.ran.borrow(),
        "nmcli connection modify Wired connection 1 ipv4.method auto ipv4.addresses  ipv4.gateway  ipv4.dns  ipv4.ignore-auto-dns no",
    );

    let f = networkd_host();
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    assert_eq!(
        f.read(Path::new("/etc/systemd/network/00-broom-ens18.network")),
        Some(render_networkd(&want()))
    );
    let ran = f.ran.borrow().clone();
    assert!(pos(&ran, "networkctl reload") < pos(&ran, "networkctl reconfigure ens18"));

    let f = ifupdown_host();
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    let ran = f.ran.borrow().clone();
    assert!(pos(&ran, "ifdown ens18") < pos(&ran, "ifup ens18"));
    assert!(
        f.read(Path::new("/etc/network/interfaces"))
            .unwrap()
            .contains("inet static")
    );
}

#[test]
fn confirm_checks_token_and_deadline() {
    let f = netplan_host();
    let before = etc(&f);
    assert!(
        confirm(&f, home(), "tok", 1000)
            .unwrap_err()
            .contains("nothing")
    );
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    assert!(
        confirm(&f, home(), "nope", 1010)
            .unwrap_err()
            .contains("wrong token")
    );
    assert!(pending(&f, home()).is_some());
    assert!(
        confirm(&f, home(), "tok", 1061)
            .unwrap_err()
            .contains("too late")
    );
    assert_eq!(etc(&f), before);
}

/// Review Focus 5.
#[test]
fn second_apply_refused() {
    let f = netplan_host();
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    let now = f.snapshot();
    let e = apply(&f, home(), EXE, &want(), 60, 1001, "tok2").unwrap_err();
    assert!(e.contains("already waiting"), "{e}");
    assert_eq!(f.snapshot(), now);
}

#[test]
fn reload_failure_rolls_back() {
    let f = netplan_host().cmd("netplan apply", Err("bad yaml"));
    let before = etc(&f);
    let e = apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap_err();
    assert!(e.contains("bad yaml"), "{e}");
    assert_eq!(etc(&f), before);
    assert_eq!(pending(&f, home()), None);
}

#[test]
fn no_timer_no_change() {
    let armed = "systemd-run --unit broom-ip-rollback --collect --timer-property=AccuracySec=1s --on-active=60s \
                 /opt/broom/bootrom-mgmt set-ip --rollback-due --home /var/lib/broom";
    let f = netplan_host().cmd(armed, Err("no systemd"));
    let before = etc(&f);
    assert!(apply(&f, home(), EXE, &want(), 60, 1000, "tok").is_err());
    assert_eq!(etc(&f), before);
    assert_eq!(pending(&f, home()), None);
}

#[test]
fn backups_pruned_to_five() {
    let f = netplan_host();
    for i in 0..7u64 {
        let now = 1000 + i * 100;
        apply(&f, home(), EXE, &want(), 60, now, "tok").unwrap();
        confirm(&f, home(), "tok", now + 1).unwrap();
    }
    assert_eq!(f.subdirs(&home().join("hostnet-backup")).len(), 5);
}

/// Review Focus 2: same address, only gateway / DNS.
#[test]
fn confirm_same_ip() {
    let f = netplan_host();
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    confirm(&f, home(), "tok", 1001).unwrap();
    let w = Want {
        dns: vec![ip("1.1.1.1")],
        ..want()
    };
    apply(&f, home(), EXE, &w, 60, 2000, "tok").unwrap();
    assert_eq!(confirm(&f, home(), "tok", 2001), Ok(w));
}

// ---------- Task 4: web ----------

#[test]
fn confirm_url_forms() {
    let a = ip("10.0.0.5");
    assert_eq!(
        confirm_url(false, a, 80, "t"),
        "http://10.0.0.5/net-confirm#t"
    );
    assert_eq!(
        confirm_url(false, a, 8080, "t"),
        "http://10.0.0.5:8080/net-confirm#t"
    );
    assert_eq!(
        confirm_url(true, a, 443, "t"),
        "https://10.0.0.5/net-confirm#t"
    );
    assert_eq!(
        confirm_url(true, a, 8443, "t"),
        "https://10.0.0.5:8443/net-confirm#t"
    );
}

/// Review Focus 1: a certificate warning on the new address eats into the window.
#[test]
fn timeout_longer_with_https() {
    assert_eq!(default_timeout(false), 60);
    assert_eq!(default_timeout(true), 120);
}

#[test]
fn reads_current_address() {
    let f = Fake::default()
        .cmd(
            "ip -o -4 addr show dev ens18",
            Ok("2: ens18    inet 10.0.0.12/23 brd 10.0.1.255 scope global dynamic ens18\\       valid_lft 1sec\n"),
        )
        .cmd("ip -4 route show default dev ens18", Ok("default via 10.0.0.1 proto dhcp metric 100\n"));
    assert_eq!(
        current(&f, "ens18"),
        (Some((ip("10.0.0.12"), 23)), Some(ip("10.0.0.1")))
    );
    assert_eq!(current(&Fake::default(), "ens18"), (None, None));
}

#[test]
fn check_refuses_an_address_in_use() {
    let dup = "arping -D -q -c 2 -w 3 -I ens18 10.0.0.5: exit status: 1 ";
    let mut f = netplan_host().cmd("arping -D -q -c 2 -w 3 -I ens18 10.0.0.5", Err(dup));
    f.progs.push("arping");
    let e = check(&f, home(), &want()).unwrap_err();
    assert!(e.contains("already used"), "{e}");
    // its own address is not probed
    let f = {
        let mut f = netplan_host()
            .cmd("arping -D -q -c 2 -w 3 -I ens18 10.0.0.5", Err(dup))
            .cmd(
                "ip -o -4 addr show dev ens18",
                Ok("2: ens18 inet 10.0.0.5/24 scope global ens18\n"),
            );
        f.progs.push("arping");
        f
    };
    assert_eq!(check(&f, home(), &want()), Ok(Backend::Netplan));
}

#[test]
fn rollback_due_waits_for_the_deadline() {
    let f = netplan_host();
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    rollback_due(&f, home(), 1030).unwrap();
    assert!(pending(&f, home()).is_some());
    rollback_due(&f, home(), 1060).unwrap();
    assert_eq!(pending(&f, home()), None);
    assert!(last(&f, home()).unwrap().text.contains("not confirmed"));
}

#[test]
fn dhcp_settings_follow_only_their_interface() {
    let w = Want {
        prefix: 23,
        ..want()
    };
    assert_eq!(follow("eth9", &w), Vec::<(&str, String)>::new());
    let k = follow("ens18", &w);
    assert_eq!(
        k,
        vec![
            ("dhcp_iface", "ens18".to_string()),
            ("dhcp_server_ip", "10.0.0.5".to_string()),
            ("dhcp_subnet", "10.0.0.0".to_string()),
            ("dhcp_netmask", "255.255.254.0".to_string()),
        ]
    );
    assert_eq!(follow("", &w), k);
}

// ---------- Task 5: command line ----------

fn args(s: &str) -> Vec<String> {
    s.split_whitespace().map(str::to_string).collect()
}

#[test]
fn cli_parses() {
    let a = args(
        "bootrom-mgmt set-ip --iface ens18 --ip 10.0.0.5/24 --gateway 10.0.0.1 --dns 10.0.0.1,8.8.8.8",
    );
    assert_eq!(
        parse_cli(&a),
        Ok(CliCmd::Apply {
            want: want(),
            yes: false,
            timeout: 60
        })
    );
    let a = args("x set-ip --iface ens18 --ip 10.0.0.5/24 --gateway 10.0.0.1 --yes --timeout 30");
    assert_eq!(
        parse_cli(&a),
        Ok(CliCmd::Apply {
            want: Want {
                dns: vec![],
                ..want()
            },
            yes: true,
            timeout: 30
        })
    );
    let e = parse_cli(&args(
        "x set-ip --iface ens18 --ip 10.0.0.5 --gateway 10.0.0.1",
    ))
    .unwrap_err();
    assert!(e.contains("/prefix"), "{e}");
    assert!(parse_cli(&args("x set-ip --ip 10.0.0.5/24")).is_err());
    assert_eq!(
        parse_cli(&args("x set-ip --rollback-due --home /x")),
        Ok(CliCmd::RollbackDue { home: "/x".into() })
    );
    assert_eq!(
        parse_cli(&args("x set-ip --rollback")),
        Ok(CliCmd::Rollback)
    );
    assert_eq!(parse_cli(&args("x set-ip --status")), Ok(CliCmd::Status));
    assert!(parse_cli(&args("x set-ip")).is_err());
}

// ---------- a damaged pending file ----------

fn pending_path() -> PathBuf {
    home().join("hostnet-pending.json")
}

/// The backup's manifest says the same: the rollback still happens.
#[test]
fn damaged_pending_file_is_recovered_from_the_backup() {
    let f = netplan_host();
    let before = etc(&f);
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    f.write(&pending_path(), "{\"backend\":", 0o600).unwrap();
    assert_eq!(pending(&f, home()).map(|p| p.want), Some(want()));
    rollback_due(&f, home(), 1060).unwrap();
    assert_eq!(etc(&f), before);
    assert!(!f.exists(&pending_path()));
}

/// Nothing to recover from: it must not block every later change.
#[test]
fn unreadable_pending_file_does_not_block_changes() {
    let f = netplan_host();
    f.write(&pending_path(), "garbage", 0o600).unwrap();
    rollback_due(&f, home(), 1000).unwrap();
    assert!(!f.exists(&pending_path()));
    let l = last(&f, home()).unwrap();
    assert!(!l.ok && l.text.contains("unreadable"), "{l:?}");

    let f = netplan_host();
    f.write(&pending_path(), "garbage", 0o600).unwrap();
    assert_eq!(check(&f, home(), &want()), Ok(Backend::Netplan));
    apply(&f, home(), EXE, &want(), 60, 1000, "tok").unwrap();
    assert_eq!(confirm(&f, home(), "tok", 1001), Ok(want()));
}

/// A write replaces the file in one step (a power cut leaves the old or the new one, never half of it).
#[test]
fn real_write_replaces_the_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::temp_dir().join(format!("broom-hostnet-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("a.json");
    RealSys.write(&p, "old", 0o600).unwrap();
    let held = dir.join("held");
    std::fs::hard_link(&p, &held).unwrap();
    RealSys.write(&p, "new", 0o644).unwrap();
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "new");
    assert_eq!(
        std::fs::read_to_string(&held).unwrap(),
        "old",
        "written in place"
    );
    assert_eq!(
        std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o644
    );
    let mut left: Vec<_> = RealSys.list(&dir);
    left.retain(|f| f != &p && f != &held);
    assert!(left.is_empty(), "{left:?}");
    std::fs::remove_dir_all(&dir).unwrap();
}

// ---------- found in a review of the above ----------

/// Addresses no server can have are refused, for the address and for the gateway.
#[test]
fn validate_rejects_addresses_no_server_can_have() {
    let w = |ip: &str, p: u8, gw: &str| Want {
        ip: ip.parse().unwrap(),
        prefix: p,
        gateway: gw.parse().unwrap(),
        ..want()
    };
    for (ip, p, gw) in [
        ("127.0.0.5", 8, "127.0.0.1"),      // loopback
        ("0.0.0.5", 8, "0.0.0.1"),          // "this network"
        ("224.0.0.5", 4, "224.0.0.1"),      // multicast
        ("169.254.1.5", 16, "169.254.1.1"), // link-local
        ("240.0.0.5", 4, "240.0.0.1"),      // reserved
    ] {
        let e = validate(&w(ip, p, gw), None).unwrap_err();
        assert!(e.contains(ip) || e.contains("gateway"), "{ip}: {e}");
    }
    assert_eq!(validate(&w("10.0.0.5", 24, "10.0.0.1"), None), Ok(()));
    assert_eq!(validate(&w("192.168.1.9", 24, "192.168.1.1"), None), Ok(()));
    assert_eq!(validate(&w("172.16.3.4", 12, "172.16.0.1"), None), Ok(()));
}

/// A port of a bridge or a bond is not a plain NIC: its address belongs to the bridge / bond. Nor is a Wi-Fi card.
#[test]
fn a_bridge_port_or_a_wifi_card_is_refused() {
    let f = Fake::default()
        .iface("eth0")
        .file("/sys/class/net/eth0/master/ifindex", "5");
    let e = iface_kind_ok(&f, "eth0").unwrap_err();
    assert!(e.contains("bridge or bond"), "{e}");
    let f = Fake::default()
        .iface("wlan0")
        .file("/sys/class/net/wlan0/phy80211/index", "0");
    assert!(iface_kind_ok(&f, "wlan0").unwrap_err().contains("Wi-Fi"));
    assert_eq!(
        iface_kind_ok(&Fake::default().iface("eth0"), "eth0"),
        Ok(())
    );
}

/// Only the exit status 1 of iputils' `arping -D` says someone answered. A down interface or another arping is not
/// "the address is in use".
#[test]
fn only_an_answer_to_arping_counts_as_in_use() {
    let probe = "arping -D -q -c 2 -w 3 -I ens18 10.0.0.5";
    let host = |err: &'static str| {
        let mut f = netplan_host().cmd(probe, Err(err));
        f.progs.push("arping");
        f
    };
    assert!(
        check(&host("arping: exit status: 1 "), home(), &want())
            .unwrap_err()
            .contains("already used")
    );
    for other in [
        "arping: exit status: 2 arping: Device ens18 is not ARPable",
        "arping: exit status: 10 ",
        "arping: killed by signal",
        "arping: No such file or directory",
    ] {
        assert_eq!(
            check(&host(other), home(), &want()),
            Ok(Backend::Netplan),
            "{other}"
        );
    }
}
