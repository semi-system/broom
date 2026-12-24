# HA phase 1: server identity Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Broom knows which settings belong to one server and which to the whole cluster, and its DHCP replies and iPXE scripts can name other servers, with no change for a single server.

**Architecture:** A table in `db/keys.rs` gives every `config` key a kind; debug builds refuse an undeclared key, so the unit and integration tests prove the table complete. `dhcp::Cfg` separates "who answers" from "where the PC boots". One helper in `boot.rs` writes every "ask for the boot menu" line, for one server (today's text) or several (`chain --timeout 3000 A || B || ...`).

**Tech Stack:** Rust (edition 2024, axum, rusqlite, parking_lot, all already in the crate), iPXE scripts.

**Spec:** `docs/superpowers/specs/2026-12-24-ha-design.md`

## Global Constraints

- A single server behaves exactly as today: with one server every DHCP reply and iPXE script is **byte for byte** the same. Existing assertions in `tests/unit/{dhcp,tftp,boot,diskless,onboard}.rs` and `tests/boot.rs` are not edited; only helper constructors and signatures they call may change.
- `--timeout 3000` (iPXE: milliseconds without progress), on `/boot.ipxe` only, and only with two or more servers.
- When no server answers: wait 5 s, start over.
- `dhcp_server_ip` stays as it is: a per-server key, read in place. Its other uses are right for every server and are not touched.
- No new dependency, no new setting, no web page.
- iPXE scripts are ASCII.
- Comments explain why, in the style of the surrounding code; no phase or issue numbers in them.
- Tests run in WSL, in **debug** (the key check is a `debug_assert!`): `cd /mnt/d/Windows/Desktop/code/broom/mgmt && CARGO_TARGET_DIR=~/broom-target cargo test`.
- Commits: Conventional Commits, no attribution trailer of any kind. When the phase is done, a comment on issue #19 says what was done and tested; no AI name there either.
- Branch `feat/ha-server-identity`, made from `main` (not from `feat/nic-drivers`, which has an open PR).

## Review Focus

1. **A server address set as a PC's fixed IP, or inside the pool**: another server's address must never be handed out from the pool. Test in Task 2.
2. **DHCP renewal (INFORM / RENEW) from a PC that boots elsewhere**: option 54 stays the answering server, or the client ignores the reply. Test in Task 2.
3. **A menu that ends well (`exit`, local disk) with several servers**: must leave iPXE, not loop to the next server. Test in Task 3.
4. **The PC sits in the boot menu when its server dies**: the chosen entry fails; it must ask the other servers, not redraw a menu of the dead one. Test in Task 3.
5. **A key built at run time (`agentkey:<mac>`, `golden_volume`)**: prefix and suffix keys are declared, and a prefix does not swallow a key that merely starts alike (`diskless:` / `diskless_pc_gb`). Test in Task 1.

## Files

| File | Change |
|---|---|
| `mgmt/src/db/keys.rs` (new), `mgmt/tests/unit/db/keys.rs` (new) | The kind of every `config` key |
| `mgmt/src/db/mod.rs`, `mgmt/src/db/sqlite.rs`, `mgmt/tests/unit/db/sqlite.rs` | The debug check, test keys renamed |
| `mgmt/src/dhcp.rs`, `mgmt/tests/unit/dhcp.rs` | `Cfg.boot`, `Cfg.servers`, `Cfg.own_dns` |
| `mgmt/src/boot.rs`, `mgmt/src/tftp.rs`, `mgmt/src/diskless.rs`, `mgmt/src/onboard.rs`, `mgmt/src/diag.rs` + their unit tests | One helper for "ask for the boot menu" |
| `ARCHITECTURE.md` | Points to the spec instead of `docs/ha-lb.md`, which does not exist |

---

### Task 1: Every config key has a kind

**Files:**
- Create: `mgmt/src/db/keys.rs`, `mgmt/tests/unit/db/keys.rs`
- Modify: `mgmt/src/db/mod.rs` (add `pub mod keys;`), `mgmt/src/db/sqlite.rs` (`get_config`, `update_config`, `delete_config`, `set_config`)
- Test: `mgmt/tests/unit/db/keys.rs`, `mgmt/tests/unit/db/sqlite.rs`

**Interfaces:**
- Produces:
  - `pub enum Kind { Shared, Server, Report }` (Clone, Copy, Debug, PartialEq)
  - `pub fn kind(key: &str) -> Option<Kind>` (None = not declared)
  - `pub(super) fn check(key: &str)`: `debug_assert!`s that the key is declared; the message names the key and `db/keys.rs`. Under `cfg!(test)` a key starting with `test:` passes.

- [ ] **Step 1: Branch.** Work on `feat/ha-server-identity` (exists, from `main`, holds the spec and this plan).

- [ ] **Step 2: Write the failing tests** in `tests/unit/db/keys.rs` (wired as `#[cfg(test)] #[path = "../../tests/unit/db/keys.rs"] mod tests;`):

```rust
use super::{Kind, kind};

#[test]
fn each_kind() {
    for k in ["users", "iqn_base", "dhcp_mode", "dhcp_range_start", "diskless_goldens", "iscsi_gen:ubu", "agentkey:aa:bb"] {
        assert_eq!(kind(k), Some(Kind::Shared), "{k}");
    }
    for k in ["dhcp_server_ip", "dhcp_iface", "volumes", "golden_volume", "writeback_volume", "iso_volume", "diskless:w11:001122334455", "tls_meta"] {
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
    for k in ["", "diskless", "agentkey", "other_volume", "users2", "nothing"] {
        assert_eq!(kind(k), None, "{k:?}");
    }
}

#[test]
fn declared_once() {
    let mut all: Vec<&str> = super::KEYS.iter().flat_map(|(_, l)| l.iter().copied()).collect();
    let n = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), n);
}
```

- [ ] **Step 3: Run, expect a compile failure** (`unresolved import super::Kind`): `cargo test db::keys`

- [ ] **Step 4: Implement `db/keys.rs`.** `const KEYS: [(Kind, &[&str]); 3]`; an entry ending in `:` is a prefix, any other is the whole key. The head comment says what each kind means (spec, "Shared and per-server"). Contents:
  - **Shared:** `users roles groups new_machines_group hide_disks_groups display_settings games_disks diskless_goldens isos iqn_base iscsi_gen: agentkey: dhcp_mode dhcp_subnet dhcp_range_start dhcp_range_end dhcp_netmask dhcp_gateway dhcp_dns dhcp_lease dhcp_rapid_commit dhcp_ipxe_fast dhcp_authoritative dhcp_send_hostname ipxe_signed strict_reset boot_timeout pc_boot_menu boot_debug boot_choice boot_once dns_mode dns_resolve dns_upstream dns_exempt_groups dns_exempt_ips dns_grace_min guest_user guest_password pagefile_gb ssd_reboot_gb ssd_room_gb ssd_warn_gb alert_pct diskless_pc_gb diskless_free_pct session_limit_groups diskless_pagefile_gb diskless_windows diskless_hook: diskless_hw versions_min_free_pct versions_keep`
  - **Server:** `dhcp_server_ip dhcp_iface volumes disk_priority golden_volume writeback_volume iso_volume diskless: vm_session vm_cpus vm_mem_gb onboard_job https tls_meta update_auto update_at update_note zram_reserve_mb golden_streams diag_golden notices`
  - **Report:** `inventory: disks: diskless_boot_check`

  Comment at `disks:`: it holds the PC's report and the administrator's "hide" choice in one value; `agentkey:` and `boot_once` are shared but a PC's request also changes them. Whoever copies shared data has to handle these three.

- [ ] **Step 5: Run** `cargo test db::keys`. Expected: 3 passed.

- [ ] **Step 6: Call `super::keys::check(key)`** first in the four config methods of `sqlite.rs`. In `tests/unit/db/sqlite.rs` rename the made-up keys: `x`→`test:x` (line 110 only), `k`→`test:k`, `missing`→`test:missing`, `list`→`test:list`, `broken`→`test:broken`.

- [ ] **Step 7: Add to `tests/unit/db/sqlite.rs`:**

```rust
/// A key nobody declared (db/keys.rs) would be copied to no server, or to the wrong ones: found by any debug run.
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "db/keys.rs")]
fn undeclared_key_is_refused() {
    let _ = Sqlite::open(":memory:").unwrap().get_config("not_declared", "");
}
```

- [ ] **Step 8: Run everything:** `cargo test`. Expected: all pass, integration tests included (they run the debug binary, so a key missing from the table shows up here as a panic naming it). For each such key: read the code that owns it, add it under the kind the spec gives it.

- [ ] **Step 9: Search for keys no test reaches:** `grep -rnE '(get|set|delete|update)_config\(|edit_json\(|db::num\(' src` and check each literal, constant and `format!` prefix against the table.

- [ ] **Step 10: Commit:** `feat(db): every config key is declared as shared, per-server or reported by PCs`

---

### Task 2: A DHCP reply can send the PC to another server

**Files:**
- Modify: `mgmt/src/dhcp.rs` (`Cfg`, `Cfg::load`, `boot_file`, `reply`, `allowed`)
- Test: `mgmt/tests/unit/dhcp.rs`

**Interfaces:**
- Produces, on `dhcp::Cfg`:
  - `pub boot: Ipv4Addr`: the server the PC boots from (`siaddr`, the iPXE URL)
  - `pub servers: Vec<Ipv4Addr>`: every server of the cluster, none is ever handed out
  - `pub own_dns: bool`: `dns` is Broom's own DNS server
  - `pub fn boot_from(&mut self, ip: Ipv4Addr)`: sets `boot`; with `own_dns` also `dns = vec![ip]`
- `Cfg.server` keeps its meaning: the server that answers (option 54).

- [ ] **Step 1: Write the failing tests.** The helper `cfg()` gets `boot: Ipv4Addr::new(10, 0, 0, 12)`, `servers: vec![Ipv4Addr::new(10, 0, 0, 12)]`, `own_dns: false`.

```rust
/// Answered by .12, booted from .13: option 54 stays the server that answers (a client ignores an ACK naming another).
#[test]
fn boots_from_another_server() {
    let mut c = cfg();
    c.boot_from(Ipv4Addr::new(10, 0, 0, 13));
    let fw = handle(&req(DISCOVER, &[]), &c, &store()).reply.unwrap().0;
    assert_eq!((fw.siaddr, fw.file.as_str()), (Ipv4Addr::new(10, 0, 0, 13), "snponly.efi"));
    assert_eq!(fw.opt_ip(54), Some(Ipv4Addr::new(10, 0, 0, 12)));
    let ipxe = handle(&req(DISCOVER, &[(175, &[1])]), &c, &store()).reply.unwrap().0;
    assert_eq!(ipxe.file, "http://10.0.0.13/boot.ipxe?mac=${net0/mac}&ip=${net0/ip}");
    let ack = handle(&req(REQUEST, &[(54, &[10, 0, 0, 12]), (50, &[10, 0, 0, 100])]), &c, &store());
    assert_eq!(ack.reply.unwrap().0.opt_ip(54), Some(Ipv4Addr::new(10, 0, 0, 12)));
}

/// The DNS list the admin typed is kept; Broom's own DNS is the server the PC boots from.
#[test]
fn own_dns_follows_the_boot_server() {
    let other = Ipv4Addr::new(10, 0, 0, 13);
    let mut c = cfg();
    c.boot_from(other);
    assert_eq!(c.dns, [Ipv4Addr::new(1, 1, 1, 1)]);
    c.own_dns = true;
    c.boot_from(other);
    assert_eq!(c.dns, [other]);
}

/// A second server whose address lies in the pool.
#[test]
fn no_server_address_is_handed_out() {
    let mut c = cfg();
    c.servers = vec![c.server, Ipv4Addr::new(10, 0, 0, 100)];
    let (p, _) = handle(&req(DISCOVER, &[]), &c, &store()).reply.unwrap();
    assert_eq!(p.yiaddr, Ipv4Addr::new(10, 0, 0, 101));
    let asked = handle(&req(REQUEST, &[(50, &[10, 0, 0, 100])]), &c, &store());
    assert!(asked.reply.is_none(), "an unknown PC asking for it: silent");
}

#[test]
fn one_server_answers_and_boots() {
    let db = crate::db::open("sqlite://:memory:").unwrap();
    for (k, v) in [("dhcp_server_ip", "10.0.0.12"), ("dns_mode", "on")] {
        db.set_config(k, v).unwrap();
    }
    let c = Cfg::load(&*db).unwrap();
    let me = Ipv4Addr::new(10, 0, 0, 12);
    assert_eq!((c.server, c.boot, c.servers, c.dns, c.own_dns), (me, me, vec![me], vec![me], true));
}
```

- [ ] **Step 2: Run** `cargo test dhcp`. Expected: compile failure, no field `boot`.

- [ ] **Step 3: Implement.** `Cfg::load` ends with `cfg.boot_from(server)`, so the address of Broom's own DNS is set in that one place. `reply()` uses `cfg.boot` for `siaddr` and `cfg.server` for option 54; `boot_file()` uses `cfg.boot`; `allowed()` tests `!cfg.servers.contains(&ip)` in place of `ip != cfg.server`. `REQUEST` and `DECLINE` keep comparing option 54 with `cfg.server`.

- [ ] **Step 4: Run** `cargo test dhcp && cargo test --test boot`. Expected: all pass, the older DHCP tests unedited apart from `cfg()`.

- [ ] **Step 5: Commit:** `feat(dhcp): the server a PC boots from is separate from the one that answers`

---

### Task 3: iPXE scripts try every server

**Files:**
- Modify: `mgmt/src/boot.rs` (new helper; lines 462, 807, 869, 890, 936, 951 and the callers of `ASK_AGAIN`; `menu_script`'s caller in `render`), `mgmt/src/tftp.rs` (`autoexec`), `mgmt/src/diskless.rs:812`, `mgmt/src/onboard.rs:422,1595`, `mgmt/src/diag.rs:959`, `mgmt/src/dhcp.rs` (`start`), `ARCHITECTURE.md`
- Test: `mgmt/tests/unit/boot.rs`, `mgmt/tests/unit/tftp.rs`

**Interfaces:**
- Consumes: `dhcp::Cfg.servers` (Task 2).
- Produces, in `boot.rs`:
  - `pub(crate) fn set_servers(v: Vec<Ipv4Addr>)` and `pub(crate) fn servers() -> Vec<Ipv4Addr>`: a `static parking_lot::RwLock<Vec<Ipv4Addr>>`, this server first; empty until `dhcp::start` sets it to `cfg.servers`. Same pattern as `MENU_OFF`: many builders have no `SharedState`.
  - `pub(crate) const CHAIN_TIMEOUT_MS: u32 = 3000;`
  - `pub(crate) fn chains(servers: &[Ipv4Addr], opts: &str) -> String`: the `chain ... || chain ...` list, absolute URLs, no newline
  - `pub(crate) fn ask(servers: &[Ipv4Addr], opts: &str) -> String`: complete lines that end a script
  - `fn menu_failover(script: String, servers: &[Ipv4Addr]) -> String`
- `opts` is `""` or `"--autofree --replace "` (with the trailing space).

- [ ] **Step 1: Write the failing tests** in `tests/unit/boot.rs`:

```rust
const A: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 11);
const B: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 12);
const Q: &str = "/boot.ipxe?mac=${net0/mac}&ip=${net0/ip}";

/// One server (or none known yet): the line Broom always wrote, on the server the script came from.
#[test]
fn one_server_is_asked_as_before() {
    for one in [&[][..], &[A][..]] {
        assert_eq!(super::ask(one, ""), format!("chain {Q}\n"));
        assert_eq!(super::ask(one, "--autofree --replace "), format!("chain --autofree --replace {Q}\n"));
        assert_eq!(super::menu_failover("x || goto start\n".into(), one), "x || goto start\n");
    }
}

/// Several: each in turn, 3 s without an answer. A script that ended well leaves iPXE (`exit`) instead of going on to
/// the next server; when none answers it starts over.
#[test]
fn every_server_is_asked_in_turn() {
    assert_eq!(
        super::ask(&[A, B], ""),
        format!(
            ":ask\nchain --timeout 3000 http://10.0.0.11{Q} || chain --timeout 3000 http://10.0.0.12{Q} || goto asked\n\
             exit\n:asked\necho Broom: no server answers - trying again\nsleep 5 ||\ngoto ask\n"
        )
    );
    assert!(super::ask(&[A, B], "--autofree --replace ").contains(&format!("chain --timeout 3000 --autofree --replace http://10.0.0.12{Q}")));
}

/// The PC sits in the menu when its server dies: the entry fails, and the other servers are asked for their menu.
#[test]
fn a_menu_entry_that_fails_asks_every_server() {
    let menu = "#!ipxe\n:start\nchoose sel || goto shell\n:img1\nchain /boot/start?image=a || goto start\n:shell\nshell\ngoto start\n";
    let s = super::menu_failover(menu.into(), &[A, B]);
    assert!(s.contains("chain /boot/start?image=a || goto ask\n"));
    assert!(s.contains("shell\ngoto start\n:ask\n"), "leaving the shell still returns to the menu");
    assert!(s.ends_with(&super::ask(&[A, B], "")));
}
```

  and in `tests/unit/tftp.rs` (existing calls `autoexec(ip, ..)` become `autoexec(&[ip], ..)`):

```rust
/// Two servers: the PC finds the second one by itself, with the boot menu on or off, and never ends in a shell because
/// its server died.
#[test]
fn autoexec_tries_every_server() {
    let two = [Ipv4Addr::new(10, 0, 0, 11), Ipv4Addr::new(10, 0, 0, 12)];
    for (menu, opts) in [(true, ""), (false, "--autofree ")] {
        let s = super::autoexec(&two, menu, false);
        let at = |ip: &str| s.find(&format!("chain --timeout 3000 {opts}http://{ip}/boot.ipxe?")).unwrap();
        assert!(at("10.0.0.11") < at("10.0.0.12"), "{s}");
        assert!(s.is_ascii());
        assert_eq!(s.matches("shell").count(), usize::from(menu), "only for a PC with no network at all: {s}");
    }
}
```

- [ ] **Step 2: Run** `cargo test boot:: tftp::` one filter at a time. Expected: compile failure, `ask` not found.

- [ ] **Step 3: Implement the helpers.** With fewer than two servers `ask` returns the relative line and `menu_failover` returns its input. Otherwise `menu_failover` replaces each `|| goto start\n` by `|| goto ask\n` and appends `ask(servers, "")`.

- [ ] **Step 4: Use them.**
  - `ASK_AGAIN` becomes `fn ask_again() -> String` = `ask(&servers(), "--autofree --replace ")`; the two unit tests that name the constant call the function.
  - Each literal `chain /boot.ipxe?mac=...\n` listed under Files becomes `ask(&servers(), "")`; `diag.rs:959` becomes `ask_again()` (made `pub(crate)`). Each is the last line of its script; keep it last.
  - `render` wraps `menu_script(...)` in `menu_failover(.., &servers())`.
  - `autoexec(servers: &[Ipv4Addr], menu, debug)`. One server: today's text. Several, menu on: `ask(servers, "")` in place of the `chain ... || shell` line. Several, menu off: `chains(servers, "--autofree ")` followed by ` ||`, inside the existing `:net` loop. `load()` passes `[server]` when `boot::servers()` has fewer than two, else `boot::servers()`.
  - `dhcp::start` calls `boot::set_servers(cfg.servers.clone())` once the new listeners are bound.

- [ ] **Step 5: Check that none is left:** `grep -rn 'chain[^"]*/boot\.ipxe' src` shows only `chains`/`ask` in `boot.rs` and the single-server text in `tftp.rs`.

- [ ] **Step 6: Run** `cargo test`. Expected: all pass, with no assertion changed in the older script tests.

- [ ] **Step 7: Try the script in real iPXE.** The timeout and the `||` chain are the one thing unit tests cannot prove. In WSL, with `qemu-system-x86` installed: serve a two-server script (first address one that does not exist on QEMU's network, `10.0.2.99`; second `10.0.2.2`, where `python3 -m http.server` offers a `boot.ipxe` that echoes `SECOND SERVER`) through QEMU's own TFTP (`-netdev user,tftp=<dir>,bootfile=undionly.kpxe`, the script as `autoexec.ipxe`), `-nographic`. Expected: `SECOND SERVER` on the console. Note the time it took. Then make the first server accept the connection and never answer (`nc -lk 8099`, with that port in the URL): the 3 s timeout must move on. If QEMU is not available, say so in the PR; do not claim it.

- [ ] **Step 8: `ARCHITECTURE.md`.** In "Proposed multi-server architecture", replace the text from "**Under discussion.**" to the end of "Open decisions and validation" with one paragraph: the design is settled in the spec (link), its principle in two sentences (primary by weight, SQLite copy on each server; DHCP and iPXE send each PC to a live server), and that a single server is what runs today. Keep the heading: it is linked from the top.

- [ ] **Step 9: Final checks:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`. Expected: no output from fmt, no warning, all tests pass.

- [ ] **Step 10: Commit:** `feat(boot): iPXE scripts can try several servers before giving up`

---

## Not in this phase

Where the list of servers comes from (joining, heartbeat), which server a PC gets, copying of any data, and the BIOS build's `bios.ipxe` retry (it needs a new iPXE build and matters only once a second server exists).
