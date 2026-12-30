# HA phase 3: shared data — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [x]`) syntax for tracking.

**Goal:** every server of a cluster holds a current copy of the shared data, and only the primary changes it.

**Architecture:** SQLite triggers write each change of a shared row into a numbered `journal` in the same transaction.
A secondary asks the primary for what comes after its own last number, over the TLS link of phase 2, and the primary
holds the question until there is something. What PCs report to a secondary is applied there, queued on its disk and
sent to the primary, which passes it on as an ordinary change.

**Tech Stack:** Rust 2024, rusqlite 0.42 (bundled SQLite: JSON functions, triggers, window functions), tokio, serde_json.

**Spec:** `docs/superpowers/specs/2026-12-24-ha-design.md` — "Data", "Setting it up", phase 3.

## Global constraints

- A server in no cluster behaves as today: no journal, no extra disk sync, nothing refused.
- "A shared write and its journal entry commit in one SQLite transaction, with `synchronous=FULL`."
- "The primary then waits for the live secondaries to confirm, at most 1 s, outside the database lock." An
  administrator is never blocked by a server that does not answer.
- "A new server, or one too far behind the journal, gets a full copy of the shared tables."
- A secondary's web admin is read-only and links to the primary.
- Reports from PCs "must work while no primary exists" and are never lost by a restart.
- Everything about the cluster stays on the Servers page. The one trace elsewhere: a line at the top of a secondary's
  pages that says it is read-only and links to the primary.
- Commits, PR and comments carry no AI attribution. The PR stays a draft.

## Decisions left to the builder by the spec

| Subject | Decision |
|---|---|
| Journal | Written by triggers on `images`, `machines`, `drivers`, `leases`, `machine_hw` and the Shared and Report keys of `config`, made from the tables' own columns at each open. A new write or column cannot be forgotten |
| Entry | `seq`, `uid` (a random number), table, key, new row as JSON (none = deleted). Term, account and "administrator or PC" are added by phase 6, which compares journals: until then the journal can be thrown away and copied anew |
| Same history? | A secondary names its last `(seq, uid)`. The primary has that very entry: it sends what follows. Else: a full copy. Covers a restored backup, a trimmed journal and commits lost in a power cut |
| Asking | One request at a time, held for up to 5 s by the primary. The next request confirms the entries before |
| Waiting | In the web guard after a signed-in change, not in the database: no thread waits. Jobs do not wait |
| Trimming | The newest 5000 entries and at most 32 MB, on every server |
| Disk sync | FULL for everything in a cluster but leases and hardware lists, which are written at every boot and may be lost |
| On a secondary | The same triggers refuse a change of shared data, so code that forgot about clusters fails instead of making a different copy. The web guard refuses earlier, with the primary's address, all but this server's own settings |
| Reports | Lease given or released, hardware IDs, licence delivered and its result, agent key, disks found, inventory, one-time boot used. Rules below. After each copied change the reports still waiting are applied again, so an older row cannot hide them |
| Joining | The old database is kept as `before-joining.db` in the data folder (the next time `before-joining-2.db`: never overwritten), written before this server becomes a member. Accounts are replaced too: sessions of accounts that changed end |
| Another version | Other columns or tables than at the last start: a secondary gets a full copy, a primary starts a new history. An older version leaves out what it does not know, under the same numbers |
| Leaving | The copied data stays. The DHCP server is off |
| `cache_mode` fallback per server | Phase 4: until then a secondary serves no image |

Rules for a report that reaches a server (its own row / the report):

| Report | Rule |
|---|---|
| Lease | The later expiry wins |
| Lease released | Only while the address is still the same |
| Hardware IDs, inventory, disks | The later time wins; an administrator's choice of disk stays |
| Licence delivered, its result | Only for the same `license_gen` |
| Agent key | The later one made wins; the same key: delivered wins |
| One-time boot used | Only the one with the same end time |

## Review focus

1. A primary restored from a backup, or that lost its last commits, must not leave a secondary with other data and the
   same number.
2. A secondary that is off for a long time, or killed in the middle of a full copy, must end up equal to the primary.
3. An administrator signed in on the joining server, or whose password changed on the primary, must not stay signed in
   with the old account.
4. A PC's report while the primary is away must survive a restart of the secondary and arrive once the primary is back.
5. Two machines swapping address or MAC, an image deleted while machines name it: applied in order without an error.

---

### Task 1: The journal

**Files:** create `mgmt/src/db/repl.rs`, `mgmt/tests/unit/db/repl.rs`; modify `mgmt/src/db/mod.rs`, `mgmt/src/db/sqlite.rs`,
`mgmt/src/db/keys.rs` (`sql(col) -> String`: the condition "is a Shared or Report key").

**Produces:**
```rust
pub enum Mode { Alone, Leads, Follows }
pub struct Head { pub seq: i64, pub uid: i64 }
pub struct Entry { seq: i64, uid: i64, tbl: String, key: String, row: Option<Map<String, Value>> }
pub enum Changes { None, Some(Vec<Entry>), Copy }       // Copy = the caller needs a full copy
pub struct Dump { head: Head, tables: Vec<(String, Vec<Map<String, Value>>)> }
pub static CHANGED: tokio::sync::Notify;
trait Db { fn mode(&self) -> Mode; fn set_mode(&self, Mode) -> DbResult<()>; fn head(&self) -> DbResult<Head>;
  fn changes(&self, after: Head) -> DbResult<Changes>; fn dump(&self) -> DbResult<Dump>;
  fn apply(&self, &[Entry]) -> DbResult<()>; fn replace(&self, &Dump) -> DbResult<()>;
  fn trim_journal(&self) -> DbResult<()>; fn backup(&self, to: &Path) -> DbResult<()>; }
```

- [x] Tests, then code: `alone_writes_no_journal`, `every_shared_write_is_in_the_journal` (each write method of `Db`;
  server keys, sessions and benchmarks are not), `a_copy_follows_every_change` (primary and secondary in memory: dump,
  then entries; all tables equal after each step, foreign keys on), `a_secondary_refuses_shared_writes`,
  `another_history_asks_for_a_copy` (restored backup with the same number, trimmed journal, never led before),
  `entries_out_of_order_change_nothing`, `an_unknown_column_is_ignored`, `leaving_turns_dhcp_off`,
  `defaults_of_a_new_version_do_not_stop_a_secondary` (open again with a seeded key missing)
- [x] Commit `feat(db): a journal of the shared data`

### Task 2: Reports from PCs

**Files:** `mgmt/src/db/repl.rs`, `sqlite.rs`, `mod.rs`; `mgmt/src/boot.rs` (`take_once`).

**Produces:** `pub enum Report { … }` (serde), `trait Db { fn outbox(&self) -> DbResult<(i64, Vec<Report>)>;
fn outbox_done(&self, upto: i64) -> DbResult<()>; fn take_reports(&self, &[Report]) -> DbResult<()>;
fn once_used(&self, machine: i64, until: u64) -> DbResult<()>; }`, `pub static REPORTED: Notify`.

- [x] Tests, then code: one test per rule of the table above, `a_report_is_queued_and_survives_a_restart`,
  `a_copied_change_does_not_hide_a_waiting_report`, `a_report_sent_twice_changes_nothing`
- [x] Commit `feat(db): reports of PCs wait for the primary`

### Task 3: Copying between servers

**Files:** `mgmt/src/cluster/link.rs` (asynchronous answers, `Ask::Changes`, `Ask::Reports`, `Answer::Changes`,
`Answer::Copy`, larger messages between members only), `mgmt/src/cluster/data.rs` (new: asking, confirming, what a
change means for the running server), `cluster.rs`, `cluster/beat.rs` (`last`: the sender's change number), `auth.rs`.

- [x] Integration tests in `mgmt/tests/cluster.rs`, then code: `a_secondary_has_the_primarys_data` (existing data, then
  each kind of change, seen on the secondary when the primary's answer arrives; accounts: the old session ends, the
  primary's password works), `a_secondary_that_was_away_catches_up`, `a_dead_secondary_does_not_block_the_admin` (each
  change under 1.5 s), `reports_reach_the_primary` (made while the primary is off, secondary restarted)
- [x] `GET /api/cluster`: `behind` per server (null = not known)
- [x] Commit `feat(cluster): every server has the shared data`

### Task 4: A secondary is read-only

**Files:** `auth.rs` (guard; `/api/auth/status` gets `primary`: its address on a secondary, else null), `settings.rs`,
`hostnet.rs`, `publish.rs`, `main.rs`, `cluster.rs`.

- [x] Tests, then code: `a_secondary_is_read_only` (409 with the primary's address; its own address, volumes and
  update settings can be changed), unit `what_a_secondary_may_change_exists` (every listed path is a route)
- [x] Commit `feat(cluster): a secondary's web admin is read-only`

### Task 5: The page

**Files:** `page-servers.html`, `64-servers.js`, `index.html` + `51-accounts.js` (the line at the top), `i18n/*.json`.

- [x] A "Data" column: up to date / n changes behind / copying. The joining question says what is replaced, that the old
  database is kept, and to sign in with the primary's account. Checked in headless Edge
- [x] Commit `feat(ui): the data's state on the Servers page`

### Finish

- [x] Whole suite, `cargo fmt --check`, `clippy -D warnings`
- [x] One independent review of the phase's diff; one pass of fixes, each with a failing test first
- [ ] Push to PR #44, update its description, comment on issue #19
