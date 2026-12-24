# HA phase 2: cluster and heartbeat — implementation plan

**Goal:** Two or more Broom servers join into one cluster from a new Servers page and see, within seconds, whether each
other is alive.

**Architecture:** A new module `cluster` keeps this server's record of the cluster in one per-server config key. Servers
talk over one port number: UDP for a heartbeat every second, TCP with mutual TLS (certificates pinned at joining) for
joining and the member list. All decisions (who is live, which edit is allowed, whether a join is genuine) are pure
functions in small files; `cluster.rs` connects them to sockets, the database and the web API.

**Tech stack:** Rust 2024, axum, tokio, tokio-rustls (ring), rcgen, blake3, hmac + sha2; plain JavaScript for the page.

**Spec:** `docs/superpowers/specs/2026-12-24-ha-design.md`, phase 2.

## Global constraints

- A single server behaves exactly as today: no port opened, no packet sent, no notice.
- No new dependency.
- Not in this phase: copying data, read-only secondaries, home servers, boot failover, promotion, Make primary.
  The page says so in plain words; nothing on it promises more.
- Everything about the cluster is on the Servers page (owner only). Other pages get at most a refusal message.
- Every new config key is declared in `db/keys.rs`. Every route is in the OpenAPI document.
- UI texts in `en`, `vi` and `fa`. No inline JavaScript; every value in a template goes through `esc`.
- Commits, PR and comments carry no AI attribution. The PR stays a draft.

## Decisions left to the builder by the spec

| Subject | Decision |
|---|---|
| Port | 7790, UDP and TCP. Open only while this server is in a cluster |
| Heartbeat packet | 32-byte MAC (BLAKE3, key derived from the cluster key), then JSON. At most 1200 bytes |
| Order of packets | (start, seq) per link; `start` = max(last start + 1, unix time), stored at each start, so a restored backup or a clock set back cannot make a server look old for ever. Each heartbeat also tells the receiver the last `start` heard from it (`heard`): a server that finds its own number behind goes above it |
| Where the heartbeat runs | On a thread of its own, without the database: a server whose disk is busy is slow, not dead |
| Measuring silence | Only time spent listening counts: a server that itself hung for a while does not call the others silent |
| Never heard since the start | Silent after 60 s, so a server that does not come back after a power cut is reported |
| Address of a new server | Fixed and not given out by the primary's DHCP: joining from an address with a live lease is refused |
| Free capacity, last change number | Added to the packet by the phases that use them; unknown fields are ignored |
| Newer protocol | The packet is read as far as its id: that server is shown as "needs the update" |
| Server identity | A certificate made at each joining; id = first 16 hex digits of its SHA-256 |
| Joining code | 16 characters of a 32-letter alphabet (80 bits), 10 minutes, one use, kept in memory only |
| Proof | HMAC-SHA-256 with the code over both certificates' fingerprints, one for each direction. A machine in the middle has other certificates, so its proof does not fit |
| Weight of a new server | Half the lowest one (100, 50, 25 …), or the highest free number below 255 |
| Changed address | Each heartbeat carries the sender's own address; the primary updates the list |
| Removed while away | A secondary that cannot hear its primary asks it over TLS every 10 s; "you are not a member" makes it leave |
| DHCP on a secondary | Off: switched off when joining, and refused by `dhcp::start` whatever the setting says. It stays off after leaving, so there are never two DHCP servers by accident |

## Review focus

1. A server that is restored from a backup or whose clock went back must be seen as live again.
2. A server at the address of an old, half-joined entry must take that place, not be refused.
3. A secondary whose primary is gone for good must have a way out with no help from the primary.
4. An address change of either server must not break the pair.
5. Wrong or expired code, own address, other subnet, server without DHCP: a message that says what to do.

---

### Task 1: The cluster record

**Files:** create `mgmt/src/cluster.rs` (module root), `mgmt/src/cluster/state.rs`,
`mgmt/tests/unit/cluster/state.rs`; modify `mgmt/src/main.rs` (`mod cluster;`), `mgmt/src/db/keys.rs` (`cluster`, Server).

**Produces:**
```rust
pub enum Role { Primary, Secondary }                    // serde lowercase
pub struct Member { id: String, name: String, addr: Ipv4Addr, link: Option<Ipv4Addr>, weight: u8, cert: String }
pub struct Cluster { id: String, key: String, me: String, primary: String, term: u64, rev: u64, start: u64, members: Vec<Member> }
impl Cluster {
  fn new(id, key, me: Member) -> Cluster                 // term 1, rev 1, weight 100, primary = me
  fn role(&self) -> Role;  fn member(&self, id) -> Option<&Member>;  fn others(&self) -> impl Iterator<Item=&Member>
  fn next_start(&mut self, unix: u64) -> u64
  fn admit(&mut self, m: Member) -> Result<(), String>   // same address = takes that place and weight
  fn remove(&mut self, id) -> Result<Member, String>     // never the primary
  fn edit(&mut self, id, weight: u8, link: Option<Ipv4Addr>, lan: impl Fn(Ipv4Addr)->bool) -> Result<(), String>
  fn moved(&mut self, id, addr) -> Result<bool, String>
  fn follow(&mut self, primary, term, rev, members) -> Followed   // Same | Changed | Gone (this server is not in it)
}
```

- [ ] Tests, then code:
  - `a_new_cluster_has_one_primary_of_weight_100`
  - `weights_halve_and_stay_unique`: 100 → 50 → 25 → 12 → 6 → 3 → 1 → 254
  - `a_server_at_a_known_address_takes_that_place`: count unchanged, weight kept, id new; the primary's own address is refused
  - `edit_refuses`: weight 0, 255, a used one; a link that is a member's address, another's link, or inside the LAN
  - `the_primary_cannot_be_removed`
  - `every_edit_raises_rev`; `follow` with the same rev → `Same`; without me → `Gone`
  - `start_never_goes_back`: start 500, clock 100 → 501; clock 900 → 900
- [ ] Commit `feat(cluster): the record a server keeps of its cluster`

### Task 2: Joining code and proofs

**Files:** `mgmt/src/cluster/join.rs`, `mgmt/tests/unit/cluster/join.rs`.

**Produces:**
```rust
pub const VALID_S: u64 = 600;
pub fn new_code() -> String                               // "7K2M-9QXD-…", 4 groups of 4
pub fn normal(typed: &str) -> Option<String>              // any case, spaces, '-'; O→0, I/L→1; None if not 16 characters
pub fn proof(code: &str, who: Side, joiner: &[u8;32], primary: &[u8;32]) -> [u8;32]   // Side::{Joiner, Primary}
pub struct Invite; impl Invite { fn new(code, now: Instant); fn left(&self, now) -> u64; fn check(&self, now, proof, joiner, primary) -> Result<(), Refused> }
```

- [ ] Tests, then code: `typed_loosely_is_the_same_code`, `a_proof_fits_only_its_side_and_certificates`,
  `an_invite_ends_after_ten_minutes` (599 s good, 600 s `Refused::Expired`), `a_wrong_code_does_not_use_it_up`
- [ ] Commit `feat(cluster): one-time joining code`

### Task 3: Heartbeat

**Files:** `mgmt/src/cluster/beat.rs`, `mgmt/tests/unit/cluster/beat.rs`.

**Produces:**
```rust
pub const PROTO: u32 = 1;  pub const SILENT: Duration = 6 s;
pub enum Link { Lan, Direct }
pub struct Beat { proto, cluster, id, start, seq, link, term, primary: bool, weight, rev, addr, lan: bool, pcs: u32, version }
pub enum Packet { Beat(Beat), Newer { id: String, version: String } }
pub fn seal(key: &[u8;32], b: &Beat) -> Vec<u8>;  pub fn open(key, cluster: &str, raw: &[u8]) -> Option<Packet>
pub enum State { Never, Live, LanDown, Silent, Newer }
pub struct Peers; impl Peers { fn hear(&mut self, p: Packet, now: Instant) -> bool; fn state(&self, id, now) -> State;
  fn last(&self, id) -> Option<&Beat>; fn ago(&self, id, link, now) -> Option<Duration>; fn changes(&mut self, ids, now) -> Vec<(String, State, State)> }
```

- [ ] Tests, then code: `sealed_and_opened`, `another_key_cluster_or_a_changed_byte_is_dropped`,
  `old_and_repeated_packets_are_dropped` (also a lower start after a higher one), `a_restarted_server_counts_at_once`,
  `silent_after_six_seconds_on_every_link` (heard on the direct link only → still live), `lan_down_is_told_at_once`,
  `a_newer_protocol_needs_the_update`, `each_change_is_told_once`
- [ ] Commit `feat(cluster): heartbeat packet and who is live`

### Task 4: The TLS channel between servers

**Files:** `mgmt/src/cluster/link.rs`, `mgmt/tests/unit/cluster/link.rs`; modify `mgmt/src/tls.rs`
(`pinned_client` shares its verifier with a variant that presents a certificate).

**Produces:**
```rust
pub struct Identity { cert_pem, key_pem, sha: [u8;32] }   // made with tls::self_signed; saved in <home>/cluster/, mode 0600
pub enum Ask { Join {..}, List, Leave }   pub enum Answer { Joined {..}, List {..}, NotMember, Ok, No { why } }
pub async fn call(me: &Identity, to: SocketAddr, pin: Option<[u8;32]>, ask: impl FnOnce([u8;32]) -> Ask) -> Result<(Answer, [u8;32]), String>
pub fn serve(l: TcpListener, me: Identity, answer: Arc<dyn Fn([u8;32], Ask) -> Answer + Send + Sync>) -> impl Future
```
One request per connection, 4-byte length + JSON, at most 256 KB, 10 s in all; `conncap` limits connections. TLS 1.3
only. The handler gets the fingerprint of the caller's certificate.

- [ ] Tests over 127.0.0.1, then code: `both_sides_see_each_others_certificate`, `a_client_without_a_certificate_is_refused`,
  `another_certificate_than_the_pinned_one_is_refused`, `an_oversized_request_is_refused`, `a_silent_client_does_not_block_others`
- [ ] Commit `feat(cluster): TLS between servers with pinned certificates`

### Task 5: Joining and living in a cluster

**Files:** `mgmt/src/cluster.rs`; modify `main.rs` (load before `dhcp::start`, run after, routes), `dhcp.rs` (gate),
`auth.rs` (`/api/cluster` in `OWNER_GET`), `openapi.rs`; `mgmt/tests/common/{mod,clients}.rs` (a second server
`srv2`, 10.99.0.3, own `/run`), create `mgmt/tests/cluster.rs`.

**Produces:** `cluster::{load, run, secondary() -> bool, addresses() -> Vec<Ipv4Addr>}` and

| Route | Who | Does |
|---|---|---|
| `GET /api/cluster` | owner | this server, its cluster, every member's live state, whether a server can be added or why not |
| `POST /api/cluster/invite` | owner, primary or alone | makes the cluster if there is none; answers `{code, seconds}` |
| `POST /api/cluster/join {addr, code, replace}` | owner, alone | joins. Own machines or images and no `replace` → 409 |
| `POST /api/cluster/server {id, weight, link}` | owner, primary | edit |
| `POST /api/cluster/remove {id}` | owner, primary | removes a server |
| `POST /api/cluster/leave` | owner | a secondary leaves (tells the primary when it can); a primary only when alone |

- [ ] Integration tests with real servers in network namespaces, then code:
  - `two_servers_join_and_watch_each_other`: wrong code refused; joined; both lists show both servers live; the
    secondary answers no DHCP and the primary does; primary killed → `silent` after 6 s, not before 4 s; primary back →
    live; secondary restarted → still a member and still no DHCP
  - `a_removed_server_leaves_by_itself`: removed while off; started again → alone, `dhcp_mode` off, a notice; joins
    again with a new code
  - `a_secondary_can_leave_without_its_primary`
- [ ] A notice when a server goes silent or loses its LAN; only a log line when it is back.
- [ ] Commit `feat(cluster): servers join, watch each other and leave`

### Task 6: Server addresses are never given to PCs

**Files:** `devices.rs`, `machines.rs`, `dhcp.rs`, `settings.rs` and their unit tests.

**Produces:** `devices::not_a_server(m: &Machine, servers: &[Ipv4Addr]) -> Result<(), String>`, called wherever
`ip_free` is; `dhcp::Cfg.reserved: Vec<Ipv4Addr>`.

- [ ] Tests, then code: a fixed IP equal to a server's address is refused on every path (edit, register, bulk, CSV); an
  unchanged machine that already has one can still be edited otherwise; the pool skips `reserved`; joining from an
  address that is a machine's fixed IP is refused with that machine's name
- [ ] `POST /api/dhcp`: `full` refused on a secondary; `off` refused on a primary with other servers
- [ ] Commit `fix(devices): a server's address cannot be a PC's`

### Task 7: The Servers page

**Files:** `mgmt/static/page-servers.html`, `mgmt/static/js/app/64-servers.js`, `00-core.js` (loader), `99-start.js`
(actions), `index.html` (menu entry, owner), `i18n/*.json`, `main.rs` (`PAGES`), `assets.rs`.

- Alone: what it is for, **Add a server**, **Join a cluster** (address, code).
- In a cluster: a table with name, address, weight, role, state, PCs, version; the code with its remaining minutes;
  edit weight and direct link, remove (primary); leave; on a secondary a link to the primary's page.
- One line says what works now and what does not yet.

- [ ] Checked in a real browser (headless Edge) against two running servers: alone, code shown, joined, silent.
- [ ] Commit `feat(ui): the Servers page`

### Finish

- [ ] Whole suite, `cargo fmt --check`, `clippy -D warnings`
- [ ] One independent review of the phase's diff; one pass of fixes, each with a failing test first
- [ ] Push to PR #44, update its description, comment on issue #19
