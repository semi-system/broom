# HA phase 1: server identity Implementation Plan


**Goal:** Broom knows which settings belong to one server and which to the whole cluster, and its DHCP replies and iPXE scripts can name other servers, with no change for a single server.

**Architecture:** A table in `db/keys.rs` gives every `config` key a kind; debug builds refuse an undeclared key, so the unit and integration tests prove the table complete. `dhcp::Cfg` carries the list of servers in the PC's own order. A new page `/route.ipxe` hands that order to iPXE (`chain --timeout 3000 A || B || ...`), and one helper in `boot.rs` writes every "ask the server" line.

**Tech Stack:** Rust (edition 2024, axum, rusqlite, parking_lot, all already in the crate), iPXE scripts.

**Spec:** `docs/superpowers/specs/2026-12-24-ha-design.md`

## Global Constraints

- A single server behaves exactly as today: with one server every DHCP reply and iPXE script is **byte for byte** the same. Existing assertions in `tests/unit/{dhcp,tftp,boot,diskless,onboard}.rs` and `tests/boot.rs` are not edited; only helper constructors and signatures they call may change.
- `--timeout 3000` (iPXE: milliseconds without progress), on `/route.ipxe` and `/boot.ipxe` only, and only with two or more servers.
- When no server answers: wait 5 s, start over.
- `dhcp_server_ip` stays as it is: a per-server key, read in place. Its other uses are right for every server and are not touched.
- No new dependency, no new setting, no change to the web admin.
- iPXE scripts are ASCII.
- Comments explain why, in the style of the surrounding code; no phase or issue numbers in them.
- Tests run on Linux (or WSL), in **debug** (the key check is a `debug_assert!`): `cd mgmt && cargo test`.
- Commits: Conventional Commits, no attribution trailer of any kind. When the phase is done, a comment on issue #19 says what was done and tested; no AI name there either.
- Branch `feat/ha-server-identity`, made from `main` (not from `feat/nic-drivers`, which has an open PR).

## Review Focus

1. **A server address set as a PC's fixed IP, or inside the pool**: another server's address must never be handed out from the pool. Test in Task 2.
2. **A PC of another server than the one that answers**: option 54 and `siaddr` stay the answering server, or the client ignores the reply, or takes iPXE from a server that may be dead. Test in Task 2.
3. **A menu that ends well (`exit`, local disk) with several servers**: must leave iPXE, not loop to the next server. Test in Task 3.
4. **The PC sits in the boot menu when its server dies**: the chosen entry fails; it must ask the other servers, not redraw a menu of the dead one. Test in Task 3.
5. **A key built at run time (`agentkey:<mac>`, `golden_volume`)**: prefix and suffix keys are declared, and a prefix does not swallow a key that merely starts alike (`diskless:` / `diskless_pc_gb`). Test in Task 1.

## Files

| File | Change |
|---|---|
| `mgmt/src/db/keys.rs` (new), `mgmt/tests/unit/db/keys.rs` (new) | The kind of every `config` key |
| `mgmt/src/db/mod.rs`, `mgmt/src/db/sqlite.rs`, `mgmt/tests/unit/db/sqlite.rs` | The debug check, test keys renamed |
| `mgmt/src/dhcp.rs`, `mgmt/tests/unit/dhcp.rs` | `Cfg.servers`, `Cfg.own_dns`, `Cfg::for_pc` |
| `mgmt/src/boot.rs`, `main.rs`, `auth.rs`, `tftp.rs`, `diskless.rs`, `onboard.rs`, `diag.rs` + their unit tests | `/route.ipxe`, and one helper for every "ask the server" line |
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

### Task 2: The DHCP reply knows the PC's servers

The PC always takes iPXE from the server that answered its DHCP: that one is alive, while PXE firmware has no way to try a second address. So `siaddr` and option 54 stay as they are. What depends on the PC's own servers is the iPXE URL, the DNS list and the addresses never handed out.

**Files:**
- Modify: `mgmt/src/dhcp.rs` (`Cfg`, `Cfg::load`, `boot_file`, `allowed`)
- Test: `mgmt/tests/unit/dhcp.rs`

**Interfaces:**
- Produces, on `dhcp::Cfg`:
  - `pub servers: Vec<Ipv4Addr>`: every server, in the order this PC tries them (its own server first)
  - `pub own_dns: bool`: `dns` is Broom's own DNS server
  - `pub fn for_pc(&mut self, servers: Vec<Ipv4Addr>)`: sets `servers`; with `own_dns` also `dns` = the first two of them
- `Cfg.server` keeps its meaning: the server that answers.

- [ ] **Step 1: Write the failing tests.** The helper `cfg()` gets `servers: vec![Ipv4Addr::new(10, 0, 0, 12)]`, `own_dns: false`.

```rust
const S1: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 12);
const S2: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 13);
const S3: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 14);

/// S1 answers a PC of S2. Firmware gets iPXE from S1, which is alive (it just answered), and iPXE asks S1 for the PC's
/// order. Option 54 names S1 too: a client ignores an ACK naming another server than the one it asked.
#[test]
fn the_answering_server_starts_a_pc_of_another() {
    let mut c = cfg();
    c.for_pc(vec![S2, S1, S3]);
    let fw = handle(&req(DISCOVER, &[]), &c, &store()).reply.unwrap().0;
    assert_eq!((fw.siaddr, fw.opt_ip(54), fw.file.as_str()), (S1, Some(S1), "snponly.efi"));
    let ipxe = handle(&req(DISCOVER, &[(175, &[1])]), &c, &store()).reply.unwrap().0;
    assert_eq!(ipxe.file, "http://10.0.0.12/route.ipxe?mac=${net0/mac}&ip=${net0/ip}");
    let ack = handle(&req(REQUEST, &[(54, &[10, 0, 0, 12]), (50, &[10, 0, 0, 100])]), &c, &store());
    assert_eq!(ack.reply.unwrap().0.opt_ip(54), Some(S1));
}

/// The DNS list the admin typed is kept; Broom's own DNS is the PC's server, then the next one.
#[test]
fn own_dns_follows_the_pcs_servers() {
    let mut c = cfg();
    c.for_pc(vec![S2, S1, S3]);
    assert_eq!(c.dns, [Ipv4Addr::new(1, 1, 1, 1)]);
    c.own_dns = true;
    c.for_pc(vec![S2, S1, S3]);
    assert_eq!(c.dns, [S2, S1]);
}

/// A second server whose address lies in the pool.
#[test]
fn no_server_address_is_handed_out() {
    let mut c = cfg();
    c.for_pc(vec![S1, Ipv4Addr::new(10, 0, 0, 100)]);
    let (p, _) = handle(&req(DISCOVER, &[]), &c, &store()).reply.unwrap();
    assert_eq!(p.yiaddr, Ipv4Addr::new(10, 0, 0, 101));
    let asked = handle(&req(REQUEST, &[(50, &[10, 0, 0, 100])]), &c, &store());
    assert!(asked.reply.is_none(), "an unknown PC asking for it: silent");
}

#[test]
fn a_single_server_is_the_only_one() {
    let db = crate::db::open(":memory:").unwrap();
    for (k, v) in [("dhcp_server_ip", "10.0.0.12"), ("dns_mode", "on")] {
        db.set_config(k, v).unwrap();
    }
    let c = Cfg::load(&*db).unwrap();
    assert_eq!((c.server, c.servers, c.dns, c.own_dns), (S1, vec![S1], vec![S1], true));
}
```

- [ ] **Step 2: Run** `cargo test dhcp`. Expected: compile failure, no field `servers`.

- [ ] **Step 3: Implement.** `Cfg::load` ends with `cfg.for_pc(vec![server])`, so the address of Broom's own DNS is set in that one place. `boot_file()`: with two or more servers the iPXE URL's page is `/route.ipxe` (Task 3), else `/boot.ipxe` as today; the host is `cfg.server` in both. `allowed()` tests `!cfg.servers.contains(&ip)` in place of `ip != cfg.server`.

- [ ] **Step 4: Run** `cargo test dhcp && cargo test --test boot`. Expected: all pass, the older DHCP tests unedited apart from `cfg()`.

- [ ] **Step 5: Commit:** `feat(dhcp): the reply knows every server a PC can boot from`

---

### Task 3: iPXE tries the PC's servers in the PC's own order

With server 1 as DHCP leader, a PC of server 1 gets 1, 2, 3 and a PC of server 2 gets 2, 1, 3. Two pages keep this free of loops:

- `/route.ipxe` (new): the PC's servers, in its order. Any server can answer it.
- `/boot.ipxe` (as today): always the menu of the server asked. It never sends the PC to another one.

**Files:**
- Modify: `mgmt/src/boot.rs` (helpers, `route`; lines 462, 807, 869, 890, 936, 951 and the users of `ASK_AGAIN`; `menu_script`'s caller in `render`; `Api`), `mgmt/src/main.rs` (route next to `/boot.ipxe`), `mgmt/src/auth.rs` (`OPEN`), `mgmt/src/tftp.rs` (`autoexec`, `load`), `mgmt/src/diskless.rs:812`, `mgmt/src/onboard.rs:422,1595`, `mgmt/src/diag.rs:959`, `mgmt/src/dhcp.rs` (`start`), `ARCHITECTURE.md`
- Test: `mgmt/tests/unit/boot.rs`, `mgmt/tests/unit/tftp.rs`, `mgmt/tests/unit/auth.rs`

**Interfaces:**
- Consumes: `dhcp::Cfg.servers` (Task 2).
- Produces, in `boot.rs`:
  - `pub(crate) fn set_servers(me: Ipv4Addr, all: Vec<Ipv4Addr>)`, `pub(crate) fn servers() -> Vec<Ipv4Addr>` (every server, by weight), `pub(crate) fn me_first() -> Vec<Ipv4Addr>` (the same, this server first: `order(Some(me), ..)`): one `static parking_lot::RwLock`, empty until `dhcp::start` sets it. Same pattern as `MENU_OFF`: many script builders have no `SharedState`.
  - `pub(crate) const MENU: &str = "/boot.ipxe";` and `pub(crate) const ROUTE: &str = "/route.ipxe";`
  - `pub(crate) fn order(home: Option<Ipv4Addr>, servers: &[Ipv4Addr], down: &[Ipv4Addr]) -> Vec<Ipv4Addr>`: the PC's own server, then `servers` as they come; those known to be down go last, in the same order
  - `pub(crate) fn chains(servers: &[Ipv4Addr], page: &str, opts: &str) -> String`: `chain --timeout 3000 ... || chain ...`, absolute URLs, no newline
  - `pub(crate) fn ask(servers: &[Ipv4Addr], page: &str, opts: &str) -> String`: complete lines that end a script
  - `fn menu_failover(script: String, servers: &[Ipv4Addr]) -> String`
  - `pub async fn route(...)`: `GET /route.ipxe?mac=&ip=`
- `opts` is `""` or `"--autofree --replace "` (with the trailing space).

- [ ] **Step 1: Write the failing tests** in `tests/unit/boot.rs`:

```rust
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
    assert_eq!(super::order(None, &all, &[]), [S1, S2, S3], "no server of its own yet");
    assert_eq!(super::order(Some(S2), &all, &[S2]), [S1, S3, S2], "known to be down: last, not 3 s lost on it");
    let gone = Ipv4Addr::new(10, 0, 0, 99);
    assert_eq!(super::order(Some(gone), &all, &[]), [S1, S2, S3], "its server was removed");
}

/// One server (or none known yet): the line Broom always wrote, on the server the script came from.
#[test]
fn one_server_is_asked_as_before() {
    for one in [&[][..], &[S1][..]] {
        for page in [super::MENU, super::ROUTE] {
            assert_eq!(super::ask(one, page, ""), format!("chain /boot.ipxe{Q}\n"));
            assert_eq!(super::ask(one, page, "--autofree --replace "), format!("chain --autofree --replace /boot.ipxe{Q}\n"));
        }
        assert_eq!(super::menu_failover("x || goto start\n".into(), one), "x || goto start\n");
    }
}

/// Several: each in turn, 3 s without an answer. A script that ended well leaves iPXE (`exit`) instead of going on to
/// the next server; when none answers it starts over.
#[test]
fn every_server_is_asked_in_turn() {
    assert_eq!(
        super::ask(&[S2, S1], super::MENU, ""),
        format!(
            ":ask\nchain --timeout 3000 http://10.0.0.12/boot.ipxe{Q} || chain --timeout 3000 http://10.0.0.11/boot.ipxe{Q} || goto asked\n\
             exit\n:asked\necho Broom: no server answers - trying again\nsleep 5 ||\ngoto ask\n"
        )
    );
    assert!(
        super::ask(&[S1, S2], super::ROUTE, "--autofree --replace ")
            .contains(&format!("chain --timeout 3000 --autofree --replace http://10.0.0.12/route.ipxe{Q}"))
    );
}

/// The PC sits in the menu when its server dies: the entry fails, and the other servers are asked.
#[test]
fn a_menu_entry_that_fails_asks_every_server() {
    let menu = "#!ipxe\n:start\nchoose sel || goto shell\n:img1\nchain /boot/start?image=a || goto start\n:shell\nshell\ngoto start\n";
    let s = super::menu_failover(menu.into(), &[S1, S2]);
    assert!(s.contains("chain /boot/start?image=a || goto ask\n"));
    assert!(s.contains("shell\ngoto start\n:ask\n"), "leaving the shell still returns to the menu");
    assert!(s.ends_with(&super::ask(&[S1, S2], super::ROUTE, "")));
}
```

  in `tests/unit/tftp.rs` (existing calls `autoexec(ip, ..)` become `autoexec(&[ip], ..)`):

```rust
/// Two servers: the first one that answers says in which order this PC tries them, with the boot menu on or off. No
/// shell because a server died.
#[test]
fn autoexec_asks_any_server_for_the_order() {
    let two = [Ipv4Addr::new(10, 0, 0, 11), Ipv4Addr::new(10, 0, 0, 12)];
    for (menu, opts) in [(true, ""), (false, "--autofree ")] {
        let s = super::autoexec(&two, menu, false);
        let at = |ip: &str| s.find(&format!("chain --timeout 3000 {opts}http://{ip}/route.ipxe?")).unwrap();
        assert!(at("10.0.0.11") < at("10.0.0.12"), "{s}");
        assert!(s.is_ascii());
        assert_eq!(s.matches("shell").count(), usize::from(menu), "only for a PC with no network at all: {s}");
    }
}
```

  and in `tests/unit/auth.rs`, next to the `/boot.ipxe` assertion: `assert!(pub_get("/route.ipxe"));`

- [ ] **Step 2: Run** `cargo test boot::`, then `cargo test tftp::`. Expected: compile failure, `ask` not found.

- [ ] **Step 3: Implement the helpers.** With fewer than two servers `ask` returns today's relative `/boot.ipxe` line whatever the page, and `menu_failover` returns its input. Otherwise `menu_failover` replaces each `|| goto start\n` by `|| goto ask\n` and appends `ask(servers, ROUTE, "")`.

- [ ] **Step 4: `/route.ipxe`.** The body is `#!ipxe\n` + `ask(&order(None, &servers(), &[]), MENU, opts)`, with `opts` = `""` when the PCs show the menu, else `"--autofree --replace "` (a PC that waits for hours must not pile up scripts, see `ASK_AGAIN`). Nothing gives a PC its own server yet, hence `None`. Route in `main.rs`, `OPEN` in `auth.rs`, a `utoipa::path` like `render`'s and its name in `Api` (a test compares the routes with the OpenAPI document).

- [ ] **Step 5: Use the helpers.**
  - `ASK_AGAIN` becomes `pub(crate) fn ask_again() -> String` = `ask(&me_first(), ROUTE, "--autofree --replace ")`; the unit tests that name the constant call the function.
  - Each literal `chain /boot.ipxe?mac=...\n` listed under Files becomes `ask(&me_first(), ROUTE, "")`; `diag.rs:959` becomes `ask_again()`. Each is the last line of its script; keep it last.
  - `render` wraps `menu_script(...)` in `menu_failover(.., &me_first())`.
  - `autoexec(servers: &[Ipv4Addr], menu, debug)`. One server: today's text. Several, menu on: `ask(servers, ROUTE, "")` in place of the `chain ... || shell` line. Several, menu off: `chains(servers, ROUTE, "--autofree ")` followed by ` ||`, inside the existing `:net` loop. `load()` passes `[server]` when `boot::servers()` has fewer than two, else `boot::me_first()`.
  - `dhcp::start` calls `boot::set_servers(cfg.server, cfg.servers.clone())` once the new listeners are bound.

- [ ] **Step 6: Check that none is left:** `grep -rn 'chain[^"]*/boot\.ipxe' src` shows only the helpers in `boot.rs` and the single-server text in `tftp.rs`.

- [ ] **Step 7: Run** `cargo test`. Expected: all pass, with no assertion changed in the older script tests.

- [ ] **Step 8: Try it in real iPXE.** The timeout and the `||` chain are the one thing unit tests cannot prove. In WSL (`qemu-system-x86_64`, `nc` and `python3` are installed): QEMU's own TFTP hands out `undionly.kpxe` and a generated two-server `autoexec.ipxe` (`-netdev user,tftp=<dir>,bootfile=undionly.kpxe`, `-nographic`). The first server is `10.0.2.99`, which does not exist on QEMU's network; the second is `10.0.2.2`, where `python3 -m http.server` offers a script that echoes `SECOND SERVER`. Expected: `SECOND SERVER` on the console; note the time. Then a first server that accepts the connection and never answers (`nc -lk 8099`, that port in the URL): the 3 s timeout must move on. Report both results as seen.

- [ ] **Step 9: `ARCHITECTURE.md`.** In "Proposed multi-server architecture", replace the text from "**Under discussion.**" to the end of "Open decisions and validation" with one paragraph: the design is settled in the spec (link), its principle in two sentences (primary by weight, SQLite copy on each server; DHCP and iPXE send each PC to a live server), and that a single server is what runs today. Keep the heading: it is linked from the top.

- [ ] **Step 10: Final checks:** `cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test`. Expected: no output from fmt, no warning, all tests pass.

- [ ] **Step 11: Commit:** `feat(boot): iPXE tries every server, each PC in its own order`

---

## Changed after review

Task 3 as written kept scripts behind one another with several servers, and iPXE on a legacy BIOS hung after 3 to 6 failed
starts. Now `ask` always uses `--autofree --replace` with several servers, `route_script` has no `menu` argument, and a
script started by a menu entry ends in `exit 1` (`boot::not_booted`): the page that started it asks the servers.

## Not in this phase

Where the list of servers comes from (joining, heartbeat), which server a PC belongs to and which are down (the `None` and `&[]` in `/route.ipxe`), copying of any data, and the BIOS build's `bios.ipxe` retry (it needs a new iPXE build and matters only once a second server exists).
