# HA phase 6: a new primary

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** when the primary dies, another server becomes the primary by itself; when both ran apart, they come together again and no administrator's change is lost without saying so.

**Architecture:** `cluster/lead.rs` decides once a second, with pure functions on what the heartbeat says: stay, take the role, give it up, or first compare histories. The journal of phase 3 is what two servers compare: the newest entry both have, and what each did after it. A change of role swaps only the tasks that depend on the role; heartbeat, server list and base layers go on.

**Tech Stack:** Rust 2024, tokio, rusqlite.

**Spec:** `docs/superpowers/specs/2026-12-24-ha-design.md`, "When the primary goes" and "Split and rejoin".

## Global constraints
- DHCP after 6 s (phase 5), promotion after 30 s of silence, after 120 s when the primary said it restarts.
- Never: with the own LAN link down; before the first full copy is there.
- A primary that hears a higher term stops at once.
- A former primary asks the others for up to 10 s at its start and is no primary until then.
- Weight decides who replaces a dead primary; it never takes the role from a live one.
- Reports from PCs are never "administrator's changes".
- Nothing merges by itself and nothing is deleted. A notice says that it happened.
- A server in no cluster behaves as before.

## Decisions
- **Rank** of a server that says it is primary: (term, weight). Two that met: the lower one gives way.
- **Who takes over:** of the live servers with a whole copy, the one with the newest change; equal: the highest weight. (The weight alone could drop a change that only the other secondary had received.)
- **Not sure yet:** a primary that has just started, or that heard a higher rank, is not one for the others: its heartbeat does not claim the role, it changes no shared data (database mode Follows) and answers no DHCP. A server whose primary is live but claims nothing for 30 s takes over like from a dead one.
- **Compare:** the lower one (L) sends the numbers of its journal to the higher one (W). W answers with the newest entry both have, how many administrator's changes it made since, and the versions of its disks. L decides by the table of the spec:
  - L made none: it follows W. What PCs told L since goes to W as reports.
  - only L did: it takes the next term and stays primary; W hears that and does the same comparison.
  - both did: L's changes are set aside and it follows W.
  - A disk version, or an image, that L has and W should have but has not counts as a change of L.
  - No common entry: as if both had changes.
- **Whose change is it?** Each journal entry says when (`at`), whether a PC or Broom itself made it (`auto`), and by whom (`who`, written by the server that took the request; not copied to the others).
- **Set aside** = a row per change in a table of that server alone (when, who, what, the new row), and the whole database in `set-aside-N.db`. The primary's Servers page shows the lists of all servers, without passwords or licence keys. "Done" removes a list; the file stays.
- **Make primary** (from the primary's page): the primary stops taking changes, waits until the target has the last one, and hands it the next term. When that fails it takes its role back.
- When a secondary becomes primary, the PC reports that still waited for the old one enter its journal, or the third server would never get them.
- A primary that becomes a secondary first writes down the ids of all its disks as "known to the cluster": they are not foreign files.

## Review focus
- Both become primary at the same moment, with the same term.
- The old primary comes back while the new one is itself restarting.
- Power cut between two steps of a change of role.
- A heartbeat that flaps: does the role bounce?
- A dead primary comes back after its journal was trimmed on the other side, or put back from a backup.

### Task 1: journal — who, when, by itself; comparing
**Files:** `db/repl.rs`, `db/mod.rs`, `db/sqlite.rs`, `auth.rs`; tests `tests/unit/db/repl.rs`.
**Produces:** `Db::trail() -> Vec<(i64, i64)>`, `Db::meet(&[(i64,i64)]) -> Met { common: Option<Head>, changes: usize }`, `Db::own_changes(Option<Head>) -> Vec<Mine>`, `Db::name_changes(from, to, who)`, `Db::step_down(Option<Head>)` (reports out of the entries since, the list set aside), `Db::asides()`, `Db::aside_done(id)`; `update_config_auto`.
- [ ] Failing tests: entries written through a report are `auto`; `meet` finds the newest common entry, also when one side has more or none; own changes leave out `auto` ones; after `step_down` the leases and licence states wait in the outbox and the administrator's changes are in the list; taking the role puts waiting reports into the journal.

### Task 2: decisions
**Files:** create `cluster/lead.rs`; `cluster/beat.rs`, `cluster/state.rs`; tests `tests/unit/cluster/lead.rs`.
**Produces:** `Beat::claims: bool`, `Peers::idle_for(id)`, `lead::next(&View) -> Do` (`Nothing`, `Sure`, `Promote`, `Meet(id)`, `Follow(id)`), `lead::outcome(mine, theirs, common) -> Outcome`.
- [ ] Failing tests: one per row of "When the primary goes", the outcome table, ranks with equal terms, 3 servers with different heads.

### Task 3: changing the role
**Files:** `cluster.rs`, `cluster/lead.rs`, `cluster/data.rs`, `cluster/files.rs`, `cluster/link.rs`, `dhcp.rs`.
- [ ] `begin` splits its tasks: those of every member, those of the role. `turn(st, cluster)` swaps the role: saved, database mode, tasks, disks.
- [ ] `Ask::Meet`, `Ask::Lead`; `follow` asks whoever claims the highest rank.

### Task 4: web API and page
- [ ] `POST /api/cluster/primary {id}`, `POST /api/cluster/aside {server, id}`; status: `since`, `sure`, `asides`; button, list, texts en/vi/fa; openapi.

### Task 5: two real servers
- [ ] `another_server_becomes_primary`: killed primary; the second one takes changes after 30 s; the first returns as a secondary with them.
- [ ] `a_split_sets_one_side_aside`: cut, changes on both, together again: one primary, one list set aside, the same data on both.
- [ ] `a_change_only_the_old_primary_had_is_kept`: the old primary has a change the second never got, the second none: the old one leads again.
- [ ] `make_primary`: from the page; the next change is made on the other server.
- [ ] `a_restart_keeps_the_role`.

### Task 6: suite, review, one fix pass, push, PR and issue
