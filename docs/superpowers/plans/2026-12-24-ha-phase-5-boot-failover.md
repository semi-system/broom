# HA phase 5: boot failover

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** when a server dies, its PCs start from another one, with the setup they had, and nobody has to do anything.

**Architecture:** the decisions (who answers DHCP, in which order a PC tries the servers, which PC belongs to which server) are pure functions in `cluster/route.rs`, fed by the heartbeat and by what every server tells every other one each few seconds (`cluster/tell.rs`). Base layers are pulled by the server that should have them (`cluster/bases.rs`) with the block copy of phase 4, and put in place by the iSCSI daemon, which alone knows whether the PC is connected.

**Tech Stack:** Rust 2024, tokio, rusqlite, iPXE.

**Spec:** `docs/superpowers/specs/2026-12-24-ha-design.md`, "Which server a PC boots from", "When the primary goes" 1, 3 and 4.

## Global constraints
- A server is unusable for PCs after 6 s of silence on every link, at once when it says its LAN link is down or that it is going down.
- `chain --timeout 3000`; order: home, the others by weight; down or without the version last.
- Base copy: blocks first, `base.gen` last; never replaced while the PC is connected.
- A server in no cluster behaves as before, byte for byte.
- No address is given to two PCs, also when both servers answer.

## Decisions
- **When is a base good?** When its version is the golden's (same id) and name, licence, agent key, Windows settings and "set up again" mark are what the shared data says now (`base_plan`, already there). All of that is known on every server, so no "drop" message is needed: a base that went bad at home is bad everywhere. The state stays per server (`diskless:`), the *pending* mark of a first boot never travels.
- "Set up again" becomes shared (`diskless_again:<golden>:<mac>`, a random value the base remembers).
- **Homes** are one shared value, `homes` = {pcs, groups, auto}. Only the primary fills `auto`, once a second server is there with its data: unassigned PCs, one after the other, to the server with the fewest homes for its capacity. Capacity = the slower of its network link and its RAM, in PCs.
- A server that lacks the PC's good base while another live one has it goes behind that one: a PC moves to a new home only when its base is there.
- Maintenance machines, and PCs an administrator's job waits for, go to the primary.
- Pool slices by position in the member list. The rest of the pool is used only while every other server is heard.
- A heartbeat counts only when it repeats this server's own start number: recorded packets cannot (open point 3). `agentkey` gets a counter (open point 14).

## Review focus
- Two servers that hear each other in one direction only.
- A PC that changes between servers again and again (reset during boot, both alive).
- A first-boot session of an older try on the other server, promoted by mistake: a guest's writes would become the base.
- A room of 80 PCs whose server dies at once: load on the other, DHCP pool, time.
- A server whose clock is wrong by hours.

### Task 1: heartbeat — proven and leaving
**Files:** `cluster/beat.rs`, `cluster.rs`, `main.rs`, `update.rs`; tests `tests/unit/cluster/beat.rs`.
- [ ] Failing tests: a beat that does not repeat my start number does not make its sender live; `leaving` makes it unusable at once and a later start number makes it live again; `absent()` after 6 s also for a server never heard.
- [ ] `Beat::leaving: bool`, `Beat::room: u32` (capacity in PCs), `Peers::hear(p, my_start)`, `Peers::absent(id) -> bool`; `cluster::bye()` before a self-update and on SIGTERM.

### Task 2: who answers DHCP, pool slices
**Files:** `cluster/route.rs`, `dhcp.rs`; tests `tests/unit/cluster/route.rs`, `tests/unit/dhcp.rs`.
- [ ] Failing tests: `leads(me, primary, weights, absent, lan_up)`: the primary while present, else the present server with the highest weight, never one with its LAN down; `slice(start, end, i, n)` covers the pool without overlap; `pick` stays in the slice while another server is not heard.
- [ ] A secondary binds :67 too and answers only while it leads.

### Task 3: homes and order
**Files:** `cluster/route.rs`, `boot.rs`, `dhcp.rs`, `db/keys.rs`.
- [ ] Failing tests: `order(home, servers)` for PC-01/PC-10 of the spec; down last; no golden last; base elsewhere; maintenance to the primary; `spread` in proportion to capacity, keeps what is assigned, forgets servers and PCs that are gone.
- [ ] `/route.ipxe` and DHCP option 6 per PC. `POST /api/cluster/home {pc|group, server}`, `POST /api/cluster/spread`.

### Task 4: base layers
**Files:** `cluster/tell.rs`, `cluster/bases.rs`, `cluster/link.rs`, `iscsid/golden.rs`, `iscsi.rs`, `diskless.rs`, `agentauth.rs`, `db/repl.rs`.
- [ ] Failing tests: the daemon's `put_base` refuses while connected and is whole or absent; `wants` picks the good base of another server and nothing when the own one is good; `again` drops a base; an agent key with a higher counter wins whatever the clocks say.
- [ ] Pull loop, rate limit of phase 4, layers of machines that are gone deleted on secondaries.

### Task 5: DNS, BIOS build
**Files:** `dns.rs`, `ipxe/bios.ipxe`.
- [ ] A PC healthy on another server is healthy here, also after that server died (until its grace ends or it is seen here).
- [ ] `bios.ipxe` asks DHCP again instead of a shell. Built and tried in QEMU.

### Task 6: page and whole room
**Files:** `static/page-servers.html`, `64-servers.js`, i18n; `tests/cluster.rs`.
- [ ] Page: homes per server, base copies, server of a group / PC.
- [ ] Integration tests: `a_pc_goes_to_the_other_server` (base copied, primary killed, DHCP from the second within 10 s with the same address, boot without first setup; home again when it returns), `both_answer_when_cut` (no address twice), `a_restart_is_announced`.

### Task 7: suite, review, one fix pass, push, PR and issue
