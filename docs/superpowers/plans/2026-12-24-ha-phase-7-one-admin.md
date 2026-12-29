# HA phase 7: one admin for all servers. Implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The primary's Machines, Remote and disk pages show and control the PCs of every server, and all servers are
updated from the primary, secondaries first.

**Architecture:** Every server already tells the others each 3 s what only it can say (`tell::Own`); it now adds what it
knows of its PCs right now. `cluster/pcs.rs` puts those together, and the pages read the result. Commands to a PC and its
screen go over the link between the servers to the one its agent is connected to. The update runs on the primary as a
background job, one server after the other.

**Tech stack:** as before; no new crate.

**Spec:** `docs/superpowers/specs/2026-12-24-ha-design.md` ("Updating", phase 7 of "Phases")

## Global constraints

- Everything about the cluster is on the Servers page; nothing about it is added to the cards of other pages. Machines
  gets no "server" column.
- A server in no cluster behaves as before, byte for byte in its API.
- Clocks of two servers are never compared: times travel as "seconds ago".
- All of it over the TLS link between the servers. A secondary asks nobody for permission: a member is trusted with it as
  with the accounts and keys it has anyway; who may do what is checked where the user is signed in.
- `beat::PROTO` stays 1. New requests are new variants of `Ask`; a server that does not know one closes the connection,
  and the caller takes that as "not possible there".

## Review focus

- A PC that restarted from another server: what the first one still says of it (SSD almost full, session not reset, an old
  reading) must not be shown.
- A server that hangs while an administrator shuts down a group: the others' PCs go down, the answer comes within seconds,
  and its PCs are reported as not reached.
- A wall of screens of one server: copying of data and disks to and from it goes on.
- A server that dies while its PC's screen is open: the page says so within seconds, no picture that stands still for ever.
- An update that fails on one secondary: the primary and the rest are not touched, the page says which server and why.

---

### Task 1: What every server knows of its PCs

**Files:** create `src/cluster/pcs.rs`, `tests/unit/cluster/pcs.rs`; modify `src/cluster/tell.rs`, `src/cluster.rs`,
`src/vnc.rs`, `src/metrics.rs`, `src/monitor.rs`, `src/diag.rs`, `src/diskless.rs`, `src/games.rs`, `src/pins.rs`,
`src/sysmon.rs`; test `tests/cluster.rs`.

**Produces:**
- `pcs::Pc { mac, agent: Option<Agent{host, grp, busy, since}>, metrics, pxe: Option<u64>, ip: Option<String>, not_reset, ssd_low }`,
  its times in seconds ago on the way and in this server's unix time once here (`Pc::sent(now)`, `Pc::here(now)`).
- `pcs::together(Vec<Pc>) -> HashMap<String, Pc>` (pure): newest agent connection, newest reading, newest network boot;
  `not_reset` and `ssd_low` only when they are not older than the newest network boot anywhere.
- `pcs::all(&SharedState) -> HashMap<String, Pc>`: this server's and those of every server heard within 10 s.
- `pcs::connected(mac) -> bool`: an agent here or there. `pcs::traffic(ip)`: summed.
- `pcs::disks(&mut Vec<diskless Info>)`, `pcs::games(&mut Vec<games Info>)`: sessions of the other servers added, per disk
  and per version; a PC running from another server is taken from there.

- [ ] Unit tests of `together` (each rule above), of the two ways of time, and of the added sessions; see them fail.
- [ ] Implement; `monitor::status`, the batch diagnostics' "it is on", the two "is it off" checks before a save, the
      Services card's number and `/api/diskless`, `/api/games`, `/api/versions` read it.
- [ ] Two servers: a PC with its agent on the secondary is `online`, `remote`, with its readings, in the primary's
      `/api/status`; after the secondary's death it is not `remote` any more within 15 s.

### Task 2: Commands to a PC of another server

**Files:** modify `src/cluster/pcs.rs`, `src/cluster/link.rs`, `src/cluster.rs`, `src/power.rs`, `src/display.rs`; test
`tests/cluster.rs`.

**Produces:** `Ask::Tell(Vec<(String, String)>)` (MAC, command) → `Answer::Told(Vec<bool>)`;
`async pcs::command(Vec<(String, String)>) -> Vec<bool>`: here directly, one request per other server, all at once, 5 s each.

- [ ] Two servers: restart of a PC whose agent is on the secondary, from the primary → the agent gets it, signed; a new
      screen mode too. With the secondary frozen (SIGSTOP) the answer comes within 8 s and says the PC was not reached,
      and the primary's own PC got its command.

### Task 3: Its screen

**Files:** modify `src/vnc.rs`, `src/cluster/link.rs`, `src/cluster/pcs.rs`, `src/cluster.rs`; test `tests/unit/cluster/link.rs`,
`tests/cluster.rs`.

**Produces:** `Ask::Screen { mac, start, thumb }` → `Answer::Ok` or `No`, after which the connection carries frames both
ways: 1 byte kind (0 = still there, 1 = picture, 2 = the viewer's command), 4 bytes length, the bytes. Each side sends kind 0
every 5 s and ends after 15 s of silence. Screens have their own limit (256 in all, members only) and do not count
against the link's 16 per address. `vnc::open(mac, start, thumb) -> Option<Screen { down: Receiver<Message>, up: Sender<Message> }>`,
for a PC here or there.

- [ ] Unit: frames there and back; a frame longer than 16 MB, or silence, ends it.
- [ ] Two servers: `/api/vnc/agents` on the primary lists the PC; `/api/vnc/view` there shows what the agent sends and the
      agent gets the viewer's mouse; a command that is not a viewer's is dropped; a second viewer replaces the first;
      closing sends the agent "stop"; the secondary killed → the socket closes within 20 s.
- [ ] Forty thumbnails of one server open: a change on the primary still reaches it.

### Task 4: Updating

**Files:** create `src/cluster/update.rs`, `tests/unit/cluster/update.rs`; modify `src/update.rs`, `src/cluster/link.rs`,
`src/cluster/tell.rs`, `src/cluster.rs`, `static/js/app/64-servers.js`, `static/page-servers.html`, `99-start.js`, i18n; test
`tests/update_e2e.rs`.

**Produces:**
- `Ask::Update { tag }` → `Ok` (it begins) or `No { why }`; `Own.update: Option<Said>` = `installing <tag>` or why it failed; `Own.busy`.
- `update::next(&[Server], me, tag) -> Do` (pure) with `Server { id, weight, version, state, said }`: the secondary of the
  lowest weight that is there and older → `Tell(id)`; one that was told and is not back → `Wait`; it said why not, or 10
  minutes passed → `Stop(id, why)`; none left → `Self_`. Servers that are away are passed over.
- `POST /api/cluster/update {tag?, confirm?}` (owner, primary only): 409 with the list of what is going on, or of servers
  that are away, until `confirm`. `GET /api/cluster` → `update: {tag, at, stopped}`.
- In a cluster the primary's automatic and scheduled update does all servers; a secondary's own settings rest, and its
  Settings page says so.

- [ ] Unit tests of `next` (order; one at a time; away; failed; timeout; a newer one is left alone).
- [ ] With two real builds: the primary's button → the secondary is updated and back before the primary restarts; both on the new
      version; the same primary, the same term.
- [ ] The page: "Update all servers" next to the versions when a release is newer or the versions differ; progress; the
      reason when it stopped. Looked at in a browser with made-up data.

### Task 5: Whole suite, review, push

- [ ] fmt, clippy, all tests; the two-server tests three times over.
- [ ] One independent review of the phase; one fix pass, each fix with a test that failed first.
- [ ] Push; PR text; comment on issue #19; weak points into the list for the pass after the last phase.
