---
title: High availability and load balancing
description: Run a Broom cluster, distribute PC boots across servers, and recover from a server failure.
---

[← Documentation](index.md)

> **Clustering is experimental and not ready for production.** It was tested on virtual machines only, see
> [Implementation and validation](#implementation-and-validation). Try it before a whole room depends on it, and keep a
> backup of the database. Standalone, the default, is not affected.

## Standalone or Clustering

A Broom server works in one of two modes. The **Servers** page shows which one next to its title.

| | Standalone | Clustering |
|---|---|---|
| Status | the default | experimental |
| When | after the install, and after a server leaves a cluster | after **Add a server** or **Join a cluster** |
| Shared with other servers | nothing | machines, settings, accounts and the disks PCs boot from |
| A server fails | nothing takes over by itself | another server serves its PCs, and becomes the primary when needed |
| Port for other servers | none | TCP and UDP 7790 |

Several servers do not have to be a cluster. Standalone servers on one network do not know of each other, so only one
of them may have its DHCP server on. Use this mode as well when something outside Broom, such as a hypervisor, looks
after availability. Joining replaces the data of the server that joins. A server that leaves a cluster is standalone
again, with its DHCP server off; the last one, which ends the cluster, goes on as before.

The rest of this page is about Clustering. How the parts work together is in the
[deployment architecture](../architecture/1-deployment.md).

## Overview

Broom can run two or more servers on the same subnet. The primary handles DHCP and shared settings. All servers can
serve PCs, so a secondary can carry part of the room during normal operation. If a server fails, its PCs can boot
from another server that has the disks they need. A diskless PC that loses its running session must restart.

This page describes the HA work of [PR #44](https://github.com/semi-system/broom/pull/44) and the design discussion
that came with it.

## Set up a cluster

1. Install Broom on each server and give each one a [fixed address](server.md#address) on the same subnet. Enable
   Broom DHCP on the server you want as primary and make sure it is the only DHCP service on the PC network.
   Keep server addresses outside the DHCP pool and allow TCP and UDP port 7790 between servers.
2. As the owner, open **Servers → Add a server** on the primary to generate a one-time join code. The code is valid
   for 10 minutes.
3. On the new server, open **Servers → Join a cluster** and enter the primary's address and the code. Joining
   replaces the new server's shared data with the primary's copy. Broom keeps its previous database in the Broom
   folder as `before-joining.db`. Sign in afterwards with an account from the primary.
4. Give each server a distinct weight from 1 to 254. Higher weights take precedence during failover. An optional
   direct cable between servers gives them another path for heartbeats and replication. Configure its addresses on
   a separate subnet. Broom sends signed heartbeats every second on the available links.
5. On **Servers**, check that each server is up to date and that the required disk versions have finished copying
   before relying on it for failover. Size the servers so the remaining capacity can carry the room during an outage.

## Distribute PC boots

Each PC has a home server. Broom spreads PCs across the servers automatically. Under **Which server each PC starts
from**, you can choose the home server for a PC or group or use **Share the PCs out again** to rebalance assignments.

Broom distributes automatic home assignments according to server capacity. At boot, DHCP and TFTP point the PC to
the responding server. iPXE then uses `/route.ipxe` to try the home server first, followed by peers in weight order.
Unavailable servers and servers missing the required disk are placed last. iPXE allows three seconds without progress
for each boot-menu request and retries after five seconds when no server answers. A server needs the
required disk version to serve a PC pinned to that version. The PC keeps its home assignment during failover and
tries it again on its next boot. The server that supplies the boot menu also serves that boot's iSCSI disks.
Maintenance boots use the primary.

## What happens during failover

- After roughly six seconds without a heartbeat from the primary, an eligible secondary can take over DHCP. If the
  primary stays unavailable for roughly 30 seconds, the best eligible secondary becomes primary
  and accepts shared changes. Broom prefers the peer with the latest data, using weight to break ties.
  DHCP takeover can happen before the web admin is writable.
- An announced restart lets a secondary take over DHCP immediately and gives the primary up to two minutes to return
  before promotion. A former primary that returns after promotion normally rejoins as a secondary. Use **Make
  primary** on **Servers** to move the role deliberately.
- Broom copies diskless base layers to a standby server. If that copy is incomplete, a PC may repeat its first-boot
  setup after switching servers. Active session changes and unsaved maintenance work stay on the original server.
- If servers lose contact with each other, more than one can act as primary until they reconnect. If shared changes
  were made on both sides, review **Changes that were set aside** and **Files that were set aside** on **Servers**.
  Reapply any changes you still need. If only one side accepted administrator changes, its journal takes precedence.
  Fixed IP assignments stay the same, and each server allocates dynamic addresses from its own slice of the pool.

## Shared data and disk replication

Each server keeps its own SQLite database. Machines, groups, shared settings and accounts replicate from the primary.
The journal records shared changes in the same transaction as the write. The primary waits up to one second for
acknowledgements from live peers. A server that falls behind fetches missing entries or takes a full copy when it
cannot catch up from the journal. A secondary queues PC reports on disk for delivery to the primary, including reports
received while the primary is away. Secondary pages link to the primary for shared edits and allow changes to local
settings such as address, disks and HTTPS.

Goldens, games disks, hybrid images, ISOs and driver packages are copied to peers. Disk transfers send changed blocks,
resume after interruption and check each copy before publishing it. Version IDs distinguish versions created separately
during a split. Copies over the PC LAN share a bandwidth budget of about one third of link capacity. A direct link can
use its full capacity. The primary retains versions a secondary still needs for up to seven days. If a new primary lacks
a version, it can fetch it from a peer that has it and offer it after the copy is complete.

Goldens created before this change need one maintenance boot and **Save** to update the scripts that select the serving
server. For a Linux golden, rerun the install line during maintenance. Until then the PC may miss its name and Remote
agent when the server the golden was installed from is off.

The **Servers** page shows journal lag, disk copy progress and standby base-layer coverage. **Make primary** waits for
the target to have the shared changes and disks, and refuses the handover during an upload, image job or maintenance
session. Machines, Remote, power and screen controls work across the cluster, with PC statistics reported by the
server serving that PC. DNS also sees machines whose agents are connected to another server.
[PR #44](https://github.com/semi-system/broom/pull/44)

### Updates and operating limits

- **Update all servers** updates the lowest-weight member first and the primary last. Each server downloads its own
  release. The next update waits for the previous server to stay up for a minute on the new release. A failed update
  stops the rollout. Automatic updates use the cluster schedule and wait while a member is offline. Rollback to an
  earlier release is done per server.
- The primary can be replaced after repeated crashes or after losing its link to the PCs, even if the direct link still
  works. Broom allows time after a link returns for switches to start forwarding. It also reports other DHCP servers,
  cloned cluster identities and clock differences that could affect lease expiry.
- Only the current hybrid image version replicates. A PC report or lease immediately preceding a primary failure may
  still be missing on its replacement. An offline member's share of the dynamic DHCP pool stays reserved until the
  member is removed.
- Capturing, installing and maintenance require the primary. Cluster members share the heartbeat key and are trusted
  peers. If a departed server is later configured to run standalone DHCP on the same network, turn off the extra DHCP
  service when Broom reports it.
- A standalone server keeps its usual setup. It also benefits from DHCP conflict notices and the legacy BIOS retry fix.

The cluster API is documented under `/api/cluster` in OpenAPI. `GET /api/cluster` reports each peer's `behind` count,
`POST /api/cluster/join` returns `kept` for the saved database, and `GET /api/auth/status` identifies the `primary`.
A secondary returns HTTP 409 for shared changes that belong on the primary.
[PR #44](https://github.com/semi-system/broom/pull/44)

## How the design evolved

### Immutable disk publication

The initial issue proposal separated immutable goldens and shared iSCSI LUNs from mutable user data and writeback. It
proposed a single cluster-wide writer for each LUN. The owner would use copy-on-write or reflinks to create a delta,
submit and freeze it, then release the lock. Peers would receive the version ID, root hash and changed-block list in
asynchronous batches, ordered by an LSN or version, and switch their published pointer atomically. Readers would keep
using V1 until the switch. If the owner failed before submission, V1 would remain published and the lock would be
recovered.

That proposal aimed to avoid per-write network acknowledgements and SCSI Persistent Reservations. It left the lock
mechanism and delivery of newly referenced blocks open. The follow-up favored this approach for diskless boot disks.
A separate DRBD-like mechanism for mutable data was discussed and left outside the proposal. PR #44 implements
verified disk replication as described above.
[Initial proposal](https://github.com/semi-system/broom/issues/19#issuecomment-7902449122)
[Diskless follow-up](https://github.com/semi-system/broom/issues/19#issuecomment-7902460956)

### DHCP election and the two-server decision

An intermediate proposal used OpenRaft for uniform majority voting and DHCP lease replication. The leader would
commit each MAC, IP, expiry and term before acknowledging a lease. Followers would apply committed leases locally.
Broom would stop the DHCP listener immediately on loss of leadership and reject stale-term leases. The proposal
estimated one to two seconds for takeover with a quorum and outlined a lease state machine, peer transport, a log
and snapshots.

The later decision selected per-server SQLite and automatic promotion so a café with two servers could keep booting
PCs after either failed. A two-voter majority needs both servers. The settled design also dropped the VIP approach.
Its trade-off is that isolated servers can both accept changes and must reconcile when they reconnect.
[OpenRaft proposal](https://github.com/semi-system/broom/issues/19#issuecomment-7903460422)
[Settled design](https://github.com/semi-system/broom/issues/19#issuecomment-8031432566)

### PostgreSQL discussion in PR #44

The PR discussion proposed using HA PostgreSQL as one logical database with a single write endpoint. Database
infrastructure would handle replication, transactional consistency and failover. Broom would still handle DHCP, PXE,
boot images and PC routing. The concern was that independently writable SQLite copies can accept conflicting changes
during a partition, leaving Broom responsible for resolving related writes. Existing PostgreSQL HA tooling would
shift that maintenance burden to the database layer.

The discussion also raised the loss of the database node or internet connection as a café deployment concern. One
proposal was to cache the data needed to boot from local images and configuration for up to 12 hours, and pause shared
admin changes until the database was reachable. Both self-hosted and managed PostgreSQL came up. A collaborator
reported separating the SQLite-specific replication code and left PostgreSQL open as an optional backend.

The outcome: SQLite stays the default and PostgreSQL becomes an option, with a connection the user enters. PCs keep
booting from a copy on each server while PostgreSQL is away, without a time limit, and only changes to settings wait.
It is not built yet. See [PostgreSQL as an option](../architecture/1-deployment.md#10-postgresql-as-an-option).
[PR #44 discussion](https://github.com/semi-system/broom/pull/44)

## Implementation and validation

The issue updates record seven phases delivered in PR #44.

| Phase | Milestone |
|---|---|
| 1. Server identity | Classified config keys as shared, per-server or PC-reported. Added ordered DHCP/iPXE routing and protected server addresses from DHCP allocation. |
| 2. Cluster and heartbeat | Added owner-only setup, join codes, peer certificates, heartbeats and the **Servers** page. A member leaves with DHCP disabled. |
| 3. Shared data | Added the SQLite replication journal, catch-up, persistent PC reports and read-only shared pages on secondaries. |
| 4. Disks | Added resumable, verified copies, disk availability and preservation of pre-join or divergent files. |
| 5. Boot failover | Added DHCP takeover, home assignments, standby base layers and BIOS retry. |
| 6. Promotion | Added automatic and planned handover, recovery of missing versions and split reconciliation. |
| 7. One admin | Added cross-server PC controls, live statistics and rolling updates. |

The subsequent hardening pass covered repeated primary crashes, link recovery, aggregate copy throttling, competing
DHCP servers and lease clocks, clustered update scheduling and repeated legacy BIOS boot failures.
[Issue #19 progress updates](https://github.com/semi-system/broom/issues/19#issuecomment-8033306788)
[Hardening pass](https://github.com/semi-system/broom/issues/19#issuecomment-8051180694)

**Automated tests** run in CI for every code change. They start real Broom processes in separate network namespaces and cover
joins, outages, replication, split and rejoin, remote control and rolling updates. The PC firmware's failover to another
server runs in QEMU: UEFI, Secure Boot and legacy BIOS.

**On virtual machines** the last run was on 29 December 2026: two VMware servers and a PC with a real Windows 10 image,
started with UEFI and Secure Boot.

| Case | Result |
|---|---|
| Broom restarted on the primary | the PC keeps its disk |
| Primary powered off, the PC runs from the other server | the PC notices nothing; the other server is the primary after 30 seconds |
| The server with the PC's disk powered off | the PC freezes; after a reset it is back in Windows in 49 seconds, from the other server, with the same address |
| Network cable of the server out for 45 seconds | the PC goes on without a restart |
| Servers cut off from each other, changes on both | one primary afterwards; the changes of the other side are listed on **Servers** |

One of ten PC starts got no address by PXE although the server had answered. The virtual network card is suspected, which
is not proven.

**Not tested:** physical servers, a room of real PCs, and a cluster that runs for weeks.

### Known limit: two primaries

Two servers cannot tell whether the other one is dead or only the network between them is cut. After a cut both are
primary until they hear each other again. Broom does not prevent this, it limits what follows, as described under
[What happens during failover](#what-happens-during-failover). A direct cable between the servers, besides the PCs'
network, makes it unlikely.

[Hardening pass and progress](https://github.com/semi-system/broom/issues/19#issuecomment-8051180694) ·
[PR #44](https://github.com/semi-system/broom/pull/44)
