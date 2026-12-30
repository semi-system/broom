---
title: Broom deployment architecture
last_modified_at: 2026-12-30
description: How Broom runs on one server or as a cluster, what each server does, and what happens when one fails.
---

This page describes how Broom is deployed, on one server or on several, and which part does what. To set up a cluster,
see [High availability and load balancing](../docs/ha_and_lb.md). The reasons behind the choices are in the
[HA design][design].

| Part | Status |
|---|---|
| Sections 1 to 8 | Built in [PR #44](https://github.com/semi-system/broom/pull/44). Clustering is **experimental and not ready for production**: tested on virtual machines only |
| Section 9, health checks | Public checks available. Health-based failover is planned. |
| Section 10, PostgreSQL | Agreed as an option, not designed in detail |

## Rules

Every later design has to keep these.

1. **Broom is one application**, like Nginx. This repository contains nothing else. Images for Docker, charts for
   Kubernetes or tools for virtual machines belong in repositories of their own.
2. **Where it runs is up to the user**: on the hardware, in a virtual machine or anywhere else that gives it the PCs'
   network. Broom does not manage that layer and does not need it.
3. **Broom runs fully in the LAN**, without any service from outside. Everything that needs one is optional.
4. **Two servers are enough** for high availability. There is no third machine that only votes, and nobody has to do
   anything for the other server to take over.
5. **A PC must be able to boot** whenever one server with its disk works, whatever else is down.

## 1. Deployment model

A server works in one of two modes.

- **Standalone** is the default. The server shares nothing with other Broom servers and opens no port for them.
- **Clustering** (experimental) starts when an owner adds a server on the **Servers** page. The servers share their data
  and disks, and take over from each other.

Every server runs the same program. A server of a cluster has a role, which can change while it runs: one is the
**primary**, the others are **secondaries**.

```mermaid
flowchart LR
    subgraph Standalone
        S["Broom<br/>serves all PCs"]
    end
    subgraph Clustering
        A["Broom · primary<br/>DHCP, changes, disks"]
        B["Broom · secondary<br/>disks, ready to take over"]
        A <-->|"heartbeat, data, disks"| B
    end
```

Who prefers to get availability from something outside Broom, such as a hypervisor or an orchestrator, uses standalone.

## 2. Responsibilities

| | Primary | Secondary |
|---|---|---|
| DHCP | answers | answers only while no PC can count on the primary |
| Shared settings | takes changes | read-only, with a link to the primary |
| Boot menu, HTTP and iSCSI | for its PCs | for its PCs |
| Saving, installing, capturing, maintenance | yes | no |
| Its own address, disks and HTTPS certificate | its own | its own |

A secondary is not a spare: it carries part of the room during normal operation. Each server therefore has to be able to
carry the whole room when it is alone.

The iSCSI daemon is a process of its own. A restart of the management process does not take the disks away from the PCs
that run. See [ARCHITECTURE.md][arch] for the processes of one server.

## 3. Which server a PC boots from

Each PC has a **home server**. Broom shares the PCs out by what each server can carry, and an owner can choose for a PC or
a group.

```mermaid
sequenceDiagram
    participant PC
    participant D as Server that answers DHCP
    participant H as Home server
    PC->>D: DHCP, TFTP: iPXE
    PC->>D: /route.ipxe
    D-->>PC: your servers in order: home, then the others by weight
    PC->>H: /boot.ipxe, then everything else
    H-->>PC: iSCSI disks
```

- Servers that are down, or do not have the disk this PC needs, come last in the order.
- When a server does not answer for 3 seconds, iPXE tries the next one by itself.
- From the menu on, the PC stays with one server. A PC that runs and loses its server has to restart.
- The home does not change in a failover. The PC goes back at its first boot after the server returned.

## 4. Data

Each server has its own SQLite database. There is no database server to install.

| Kind | Examples | Who writes it |
|---|---|---|
| **Shared** | machines, groups, accounts, images, DHCP and Windows settings | the primary; the others copy it |
| **Per server** | its address, network card, disks, HTTPS certificate, web sessions | that server |
| **Reported by PCs** | leases, hardware, a licence that was handed out | the server the PC talks to, which passes it on to the primary |

```mermaid
flowchart LR
    Admin["Administrator"] -->|"change"| P[("Primary<br/>data + journal")]
    P -->|"changes, in order"| S[("Secondary<br/>copy")]
    PC["PC of the secondary"] -->|"report"| S
    S -->|"reports"| P
```

- A change and its entry in the journal are one transaction. The primary then waits for the live secondaries, one second
  at most, before it tells the administrator that it is done.
- A server that was away gets the entries it missed. When the journal does not go back that far, it gets a full copy.
- Reports are kept on disk until the primary has them, so PCs can be served while there is no primary.

`mgmt/src/db/keys.rs` says of every setting which kind it is.

## 5. Disks

Goldens, games disks, hybrid images, ISO files and driver packages are copied to every server.

- Only blocks that differ travel. A copy is checked before it is used, and one that was interrupted goes on where it
  stopped.
- A server offers a version only when it has all of it. Until then a PC that needs it boots from a server that has it.
- Copying over the PCs' network uses about a third of it. A direct cable between the servers is used in full.
- A PC's own set-up, its **base layer**, is kept on two servers: its home and the next one in its order. A PC that
  changes servers therefore does not repeat its first start.

What a PC writes while it runs stays on the server it runs from. It is not copied.

## 6. Network

```mermaid
flowchart LR
    PCs["PCs"] --- LAN["PCs' network"]
    LAN --- A["Server A"]
    LAN --- B["Server B"]
    A <-.->|"direct cable, optional"| B
```

- All servers and PCs are in one subnet. Each server has a fixed address outside the DHCP range.
- Broom's DHCP server is the only one on that network. The cluster depends on it: DHCP sends a PC to a server that works.
- The servers talk to each other on port 7790: heartbeats over UDP, everything else over TCP with TLS and certificates
  they exchanged when they joined.
- A direct cable has a subnet of its own. It carries heartbeats and copies, and makes it unlikely that the servers lose
  sight of each other.
- There is no virtual address. PCs learn the servers' real addresses, and a secondary's page links to the primary.

In a virtual machine, the network card has to be bridged to the PCs' network, so that DHCP broadcasts arrive.

## 7. Storage and recovery

| Data | Where | After the loss of one server |
|---|---|---|
| Shared settings | every server | on the others |
| Goldens and other disks | every server, once copied | on the others |
| Base layers | two servers | on the other one |
| Sessions of running PCs | one server | lost, the PCs restart |
| Maintenance work that was not saved | the primary | stays on that server |

A cluster is not a backup: something that was deleted is deleted on every server. Keep a [backup](../docs/settings.md#backup)
as with one server.

A server that is replaced joins as a new one and gets everything from the primary.

## 8. Server failure and recovery

Every server sends each other one a small signed packet every second, the **heartbeat**, over every link. Nobody else
decides who is alive: there is no watchdog program and no witness.

```mermaid
flowchart TB
    Down["The primary is not heard"] -->|"after 6 seconds"| D["A secondary answers DHCP<br/>PCs boot again"]
    D -->|"30 seconds after the last heartbeat"| P["A secondary becomes the primary<br/>changes are possible again"]
    P --> Back["The old primary comes back"]
    Back --> F["It follows the new one"]
```

| What fails | What happens |
|---|---|
| A secondary | Its PCs restart from another server. Nothing else changes |
| The primary | DHCP moves after about 6 seconds, the role after about 30 |
| The primary's cable to the PCs | With a direct cable it says so in its heartbeat, and DHCP moves at once. Without one it is not heard, as above |
| The Broom process | systemd starts it again. Back within 30 seconds, it keeps the role |
| The Broom process, again and again | After three crashes in five minutes another server becomes the primary |
| A planned restart or update | It is announced. DHCP moves at once, the role only after two minutes |

**Who becomes the primary.** The server with the latest data; between equals the one with the higher **weight**, which an
owner sets. A higher weight never takes the role from a primary that works, so the role does not move back and forth.

**When the old primary returns** it asks the others first, and follows the new one. There is one exception: when only the
old one has changes that the other never got, it takes the role back, so that nothing is lost.

**When the servers lose sight of each other** but both run, both can become the primary. This is the price of working with
two servers. PCs go on booting: fixed addresses are the same everywhere, and new ones come from a part of the DHCP range
that belongs to one server only. When the servers meet again, they compare what administrators changed:

| Changed meanwhile | Result |
|---|---|
| on one side | that side is the primary, the other one copies it |
| on both sides | one side counts; what was changed on the other is listed on the **Servers** page, to be made again by hand |

## 9. Health checks

A server can still send a heartbeat when it cannot read its database.
The [v2 health checks](/docs/api/v2/health.html) let monitors inspect the
server and its configured services over HTTP or HTTPS without signing in.

`GET /api/v2/health` reports overall status (`ok`, `degraded` or `unavailable`)
and component results. Individual checks such as `GET /api/v2/health/dns`
return only that component's status. Both use the same cached snapshot.
Detailed errors stay in server logs.

Monitor each server directly. A secondary keeps its DHCP listener open while
the primary answers clients. Its DHCP check reports `ok` while waiting and
`unavailable` if that listener stops. A missing peer degrades the cluster
check on the remaining server (component HTTP 503, overall HTTP 200 when
all required services work). One fresh heartbeat on either link is enough
for that peer. This says nothing about the peer's ability to boot a PC.

**Planned failover behavior.** Reading health does not trigger recovery.
The diagram shows how the cluster could use local checks in the future.

```mermaid
flowchart TB
    Check["The server checks itself"] -->|"broken for 5 seconds"| Other{"Does another<br/>server work?"}
    Other -->|"yes"| Step["It says so in its heartbeat<br/>and stops its DHCP"]
    Other -->|"no"| Go["It goes on as well as it can"]
    Step --> Take["The other server takes over"]
    Step -->|"works again for 60 seconds"| Again["It can be counted on again"]
    Check -->|"broken"| Tell["Notice and webhook"]
```

- Broom does not restart itself because of a check. A disk that is full or broken is still so after a restart.
- Only what is on the server itself counts. When all servers lose the same thing outside, none of them steps down.
- A tool of the user's choice may call `/api/v2/health` from outside and act on it.

## 10. PostgreSQL as an option

**Planned.** SQLite stays the default. PostgreSQL is for who already runs one: Broom only gets the connection to it, and
does not install or manage it.

- PostgreSQL then has the original of the shared settings. Each server holds them in RAM and reads them again after a
  change. Every server must show a change within about a second, the one that made it at once.
- A new DHCP address is chosen from the database, not from RAM.
- Each server also keeps a copy on its disk. While PostgreSQL is away PCs boot from that, for as long as it takes, and
  their reports are kept. Only changes to settings wait.
- `/api/v2/health` would then report `degraded`.

How the primary is chosen in this case is open. In the code, what is only right for one SQLite copy per server is kept
apart, in `cluster/copies.rs` and `db/copies.rs`.

## Not planned

- Keeping a PC's session alive when its server fails.
- Servers in different subnets or buildings as one cluster. Each site is a cluster, or a server, of its own with its own
  database. One page for several sites would use the API of each.
- A layer of virtual machines or containers inside Broom.

[design]: https://github.com/semi-system/broom/blob/feat/ha-server-identity/docs/superpowers/specs/2026-12-24-ha-design.md
[arch]: https://github.com/semi-system/broom/blob/main/ARCHITECTURE.md
