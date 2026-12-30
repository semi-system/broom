# Broom architecture

Broom boots Windows and Linux PCs from a shared disk image called a **golden image**.
Each PC normally writes to its own **session layer**. When the PC boots through Broom
again, it starts with a clean session.

One Linux host runs two processes. The **management service** decides what each PC boots.
The **iSCSI daemon** serves remote disks. A Windows PC can run from a local SSD after
booting. A fully diskless PC relies on the daemon throughout the session.

[Boot sequence](#client-boot-sequence) · [Storage modes](#storage-and-write-isolation) · [Failure scenarios](#what-happens-when-a-service-stops) · [Several servers](#several-servers) · [Module map](#module-map)

## System overview

```mermaid
flowchart TB
    Admin([Admin browser]) -->|Web UI| Mgmt
    PC([Client PC]) -->|PXE and HTTP| Mgmt
    PC <-->|iSCSI| Target
    subgraph Host[" "]
        Mgmt("Management service<br/>DHCP · TFTP · Boot policy")
        Target("iSCSI daemon<br/>Block I/O · Cache")
        Mgmt --> DB[(SQLite)]
        Mgmt --> Files[(Images and versions)]
        Target --> Files
        Target --> Layers[(Writeback layers)]
    end

    classDef endpoint fill:#263447,stroke:#93a9c4,color:#f1f5f9
    classDef control fill:#163456,stroke:#60a5fa,color:#eff6ff,stroke-width:2px
    classDef storage fill:#103d39,stroke:#2dd4bf,color:#e6fffa,stroke-width:2px
    classDef disk fill:#31294b,stroke:#b39bea,color:#f5f3ff
    class Admin,PC endpoint
    class Mgmt control
    class Target storage
    class DB,Files,Layers disk
    style Host fill:transparent,stroke:#718096,stroke-dasharray:5 4
    linkStyle 0,1,3,4 stroke:#6099de,stroke-width:1.6px
    linkStyle 2,5,6 stroke:#26ad9e,stroke-width:1.6px
```

The dashed line marks the Linux host. One Rust crate produces a single executable with
two server roles.

| Command | Role |
| --- | --- |
| `bootrom-mgmt` | Runs the web UI, API and network services. Selects boot images and configures remote disks. |
| `bootrom-mgmt iscsid --state <path>` | Exposes remote disks as iSCSI targets. Handles block reads, writes and caching. |

The management process uses Tokio and Axum. The browser UI uses JavaScript and Bootstrap.
Server-sent events report publish progress. WebSockets carry remote console traffic.
The server can provide DHCP, TFTP and DNS on the client network.

The v1 management API keeps its original `/api/...` URLs and
serves a generated description at `/api/openapi.json` after sign-in.
The [v2 contract](api/v2/openapi.yaml) reserves `/api/v2/...` for new
operations. Its [standalone Rust crate](api/v2/rust/) is tested separately
and is not mounted in `bootrom-mgmt`. See the [API guide](api/README.md).
The management server implements public [v2 health checks](docs/docs/api/v2/health.md)
for the whole server and individual components over HTTP and HTTPS.
All other v2 operations require HTTPS. Machines and API keys remain
drafts. The [shared permission catalog](mgmt/src/auth/permissions.rs) defines
resource actions for accounts and keys. V1 handlers retain their existing guards.

## Process boundary

```mermaid
flowchart LR
    Manager[Management service] -->|JSON request| Socket[Unix domain socket]
    Socket --> Daemon[iSCSI daemon]
    Client[Client initiator] <-->|iSCSI| Daemon
    Daemon <--> Disk[(Disk files and overlays)]
    Daemon --> Cache[RAM cache]
    VM[Maintenance VM] <-->|NBD over Unix socket| Daemon
```

The [management service](mgmt/src/iscsi.rs) starts the daemon from a separate copy of
the executable. Two paths connect the processes and their clients.

- **Control requests.** The management service configures targets over a Unix socket.
  Each connection carries one JSON request and response.
- **Disk I/O.** A PC connects directly to [the daemon](mgmt/src/iscsid/mod.rs) over iSCSI.
  The optional QEMU/KVM [maintenance VM](mgmt/src/vmmaint.rs) uses the daemon's
  [Network Block Device (NBD) endpoint](mgmt/src/iscsid/nbd.rs) over a Unix socket.

## Image lifecycle

### Uploaded and captured images

An administrator uploads a disk image or captures a PC's disk. For Windows, the
[publisher](mgmt/src/publish.rs) prepares the boot environment that runs before Windows
starts. For Linux, it extracts the kernel and initial RAM disk (initrd) and registers
a read-only iSCSI target. In both cases it stores the boot script and image hash in SQLite.

Each [snapshot](mgmt/src/versions.rs) includes a raw disk image and a manifest.
On the same filesystem, a hard link preserves the old disk when a new file replaces
the active image. Across filesystems, Broom copies the disk while preserving sparse regions.
A process-local lock serializes version operations.

### Fully diskless images

A maintenance machine installs or updates the OS in a writable layer over a
[diskless golden](mgmt/src/diskless.rs). **Save** freezes the changes as a new version.
**Discard** drops the maintenance layer. At the next managed boot, clients use the newest
version unless their group is [pinned](mgmt/src/pins.rs) to an older one.

## Client boot sequence

A **managed boot** starts when the PC uses PXE to load iPXE over the network. iPXE asks
Broom for a boot script. [Boot policy](mgmt/src/boot.rs) uses the machine's identity,
group and settings to select a menu or an automatic action. A one-time task such as
capture or deployment can override the usual OS boot.

The three paths below show how the PC reaches its system disk after image selection.

```mermaid
sequenceDiagram
    participant PC as Client PC
    participant Net as DHCP and TFTP
    participant Mgmt as Management service
    participant Target as iSCSI daemon
    PC->>Net: PXE discovery and loader request
    Net-->>PC: Network configuration and iPXE loader
    PC->>Mgmt: GET /boot.ipxe with MAC and IP
    Mgmt-->>PC: Menu or automatic boot script
    alt Windows with local SSD
        PC->>Mgmt: Request Windows stage and image metadata
        Mgmt-->>PC: Stage and image data as needed
        PC->>PC: Refresh cache if needed and recreate child VHDX
    else Linux with local or RAM writes
        PC->>Target: iPXE sanhook attaches the read-only disk
        PC->>Mgmt: Request kernel and initrd
        Mgmt-->>PC: Linux boot files
        alt Usable SSD cache hit
            PC->>PC: Open the cached image read-only
        else Cache miss or caching disabled
            PC->>Target: Linux attaches the iSCSI root disk
        end
        PC->>PC: Set up writeback if available
    else Fully diskless
        PC->>Mgmt: Request diskless boot
        Mgmt->>Target: Prepare machine layers and target
        Mgmt-->>PC: iPXE sanboot script
        PC->>Target: Attach machine-specific system disk
    end
```

## Storage and write isolation

| Boot mode | System disk reads | Normal session writes |
| --- | --- | --- |
| Windows with SSD | Local `golden.vhdx` and its layers | Fresh child VHDX on SSD |
| Linux with overlayroot | Read-only SSD cache or iSCSI disk | Local SSD or compressed RAM |
| Fully diskless Windows or Linux | Per-machine iSCSI target | Private layer on the server |

### Windows with SSD

The [Windows stage](mgmt/scripts/stage.sh) creates a fresh child VHDX over the machine's
base and optional driver layer. Windows then runs from the SSD. Attached game disks can
still require iSCSI.

Two settings affect which changes survive. **Base mode** keeps changes to the base.
With **strict reset** disabled, a PC can boot directly from its SSD if the PXE server
fails to respond and the firmware tries the SSD next. This skips the session reset.

### Linux with overlayroot

iPXE first attaches the remote disk. The [Linux boot hook](mgmt/scripts/linux-iscsi-hook.sh)
then checks whether the SSD holds a usable image with a matching saved hash. On a cache
hit, Linux reads the root filesystem locally. Otherwise it attaches the iSCSI disk.

Linux writes changes to a separate overlay on the SSD or in compressed RAM (zram).
If neither is available, the root filesystem stays read-only.

### Fully diskless system disks

Suppose PC A edits a file. Broom writes the changed blocks to A's session layer.
When PC B reads the same file, it sees its own layers and the shared image.
The arrows follow a read when the requested block is missing from a layer.

```mermaid
flowchart BT
    A[PC A session] --> BaseA[PC A base]
    B[PC B session] --> BaseB[PC B base]
    BaseA --> Version[Shared golden version]
    BaseB --> Version
```

The [diskless target](mgmt/src/iscsid/golden.rs) reads each block from the first
layer that contains it, starting with the session. The [boot preparation code](mgmt/src/diskless.rs)
decides which layers to keep.

1. **First boot.** The PC completes setup and reports success to Broom.
2. **Next boot on the same version.** Broom saves that setup session as the PC's
   **base layer** and starts a fresh session.
3. **Later boots.** Broom discards session writes and reuses the base. A new image
   version or changes to the machine name, license, agent key or relevant Windows
   settings can trigger a base rebuild.

[Game disks](mgmt/src/games.rs) have a separate update cycle. A diskless Windows client
gets a private session layer over the selected game disk version. These disks omit the
per-machine setup layer used by the system disk.

## State ownership and failure boundaries

| Location | State |
| --- | --- |
| SQLite (`bootrom.db` by default) | Accounts, settings, machines, groups and image metadata |
| Server filesystem and configured volumes | Golden images, versions, manifests, game disks and diskless clients' private layers |
| `hostnet-pending.json`, `hostnet-backup/` | A server address change waiting to be confirmed, and the host's previous network files ([hostnet](mgmt/src/hostnet.rs)) |
| Client SSD | Cached images, Windows base and driver layers, and local session writes |
| Client RAM | Linux session writes when [overlayroot](#linux-with-overlayroot) uses zram |
| Daemon state files | Target definitions and disk configurations |
| Daemon memory | Live connections and block caches |
| Management process memory ([AppState](mgmt/src/main.rs)) | Publish progress, recent PXE observations and version locks |

The [database interface](mgmt/src/db/mod.rs) isolates SQL behind the `Db` trait.
[SQLite](mgmt/src/db/sqlite/mod.rs) is the only implemented backend. Recovering a machine's
disk requires both the metadata and the disk files it references.

### What happens when a service stops?

| Failure | Effect on clients |
| --- | --- |
| Management process stops | New managed boots and administration are unavailable. The daemon continues serving existing disks. |
| iSCSI daemon stops | Remote disk I/O stops. Clients must reconnect after their targets return. |
| Linux host fails | Both services stop. Fully diskless PCs lose their system disks. A Windows PC running from SSD can still access its local system disk. |

### Restarts and upgrades

**Management restart.** Restarting the same build leaves the daemon running. During
an upgrade, [`upgrade_if_idle`](mgmt/src/iscsi.rs) checks ordinary targets and game
disks before replacing the daemon. It skips the separate diskless status query, so
replacement can interrupt an active diskless client. Broom restores the target on the
server when possible. The client's iSCSI initiator must reestablish the connection.

**Daemon restart.** The daemon reloads ordinary targets from `iscsid-targets.json`.
It skips entries whose backing file is missing or whose file stamp has changed.
[Game disks](mgmt/src/iscsid/games.rs) and [diskless targets](mgmt/src/iscsid/golden.rs)
use separate configuration files.

## Several servers

A server is **standalone**, the default, or part of a **cluster**. A standalone one shares nothing with other servers
and opens no port for them. Clusters are experimental and not ready for production. The rest of this section is about
them.

Servers join on the Servers page ([overview](docs/architecture/1-deployment.md),
[design](docs/superpowers/specs/2026-12-24-ha-design.md),
[issue #19](https://github.com/semi-system/broom/issues/19)). One is the primary: it answers DHCP and takes changes.
Two servers are enough.

- **Data.** Every server keeps its own SQLite copy. Triggers write each change into a journal, which the others follow
  ([db/sqlite/repl.rs](mgmt/src/db/sqlite/repl.rs), [cluster/copies/journal.rs](mgmt/src/cluster/copies/journal.rs)).
  [db/keys.rs](mgmt/src/db/keys.rs) says which settings are shared.
- **Disks.** Goldens, games disks, images, ISO files and driver packages are copied block by block
  ([cluster/files.rs](mgmt/src/cluster/files.rs)).
- **PCs.** DHCP and iPXE name the servers in the PC's own order: its server first, then the others. A PC's own set-up
  is kept on two servers ([cluster/route.rs](mgmt/src/cluster/route.rs), [cluster/bases.rs](mgmt/src/cluster/bases.rs)).
- **The primary dies.** Another server answers DHCP after 6 seconds, and becomes the primary after 30: the one with the
  latest data, and between equals the one with the higher weight
  ([cluster/copies/lead.rs](mgmt/src/cluster/copies/lead.rs)).
- **Two primaries** that could not hear each other compare what was changed, and one gives way
  ([cluster/role.rs](mgmt/src/cluster/role.rs)).

[cluster.rs](mgmt/src/cluster.rs) has the list of the other files.

### Another database

What is only right where each server has a copy of the database is in [cluster/copies.rs](mgmt/src/cluster/copies.rs)
and its folder: the copying, the choice of the primary, and what happens to changes made on two sides. The rest of the
cluster uses only what that one file offers. [db/copies.rs](mgmt/src/db/copies.rs) is what the database does for it.

A database that all servers share, such as PostgreSQL, needs:

- an implementation of `Db`, without `Db::copies`. That is enough for one server.
- for several servers, a file beside `cluster/copies.rs` that answers the same questions, and the choice between the two.
  There is nothing to copy or to compare, and the primary can be chosen with the help of the database.
- an answer for the time when the database cannot be reached: PCs must still start.

Until then a server with such a database cannot join others and says so.

## Module map

Each box groups related source files. Start in [mgmt/src/](mgmt/src/) for the application
modules. The bottom row lives in [mgmt/src/iscsid/](mgmt/src/iscsid/). Within OS preparation,
`prep` and `stage` live under [winstage/](mgmt/src/winstage/).

```mermaid
flowchart TB
    subgraph Assets["Browser and client components · mgmt/"]
        UI("<b>Web UI</b><br/>static/")
        PXE("<b>Boot loader</b><br/>ipxe/")
        Agent("<b>Client tools</b><br/>scripts/ · winpe/")
    end
    subgraph Core["Application modules · mgmt/src/"]
        Entry("<b>Web and startup</b><br/>main.rs · api · setup<br/>settings · preflight · hostnet")
        Net("<b>Network boot</b><br/>boot · dhcp · tftp<br/>dns · dnsrec")
        PCs("<b>Machines</b><br/>machines · devices<br/>groups · inventory")
        Auth("<b>Access control</b><br/>auth · users · pwproof<br/>agentauth · tls · conncap")
        Images("<b>Image lifecycle</b><br/>images · golden · publish<br/>capture · export")
        Control("<b>Client control</b><br/>display · power · wol<br/>vnc · disks · license")
        Health("<b>Monitoring</b><br/>monitor · sysmon · diag<br/>metrics · logbuf · bench<br/>notices")
        Stages("<b>OS preparation</b><br/>overlay · winstage<br/>prep · stage")
        VM("<b>Maintenance</b><br/>vmmaint · onboard<br/>drivers · pkgmgr")
        Bundles("<b>Assets and utilities</b><br/>assets · archive · hash")
        Formats("<b>Disk formats</b><br/>disk · vhdx · vmdk<br/>linuxfs · ntfsread · iso9660")
        Versions("<b>Version management</b><br/>versions · dedup · pins")
        Vol("<b>Volumes and cache</b><br/>volumes · goldenram")
        DB("<b>Metadata</b><br/>db · db/sqlite")
        Targets("<b>Target management</b><br/>diskless · games · iscsi")
        UI ~~~ Entry
        PXE ~~~ Net
        Agent ~~~ PCs
        Entry ~~~ Auth ~~~ Health ~~~ Bundles ~~~ DB
        Net ~~~ Images ~~~ Stages ~~~ Formats ~~~ Targets
        PCs ~~~ Control ~~~ VM ~~~ Versions ~~~ Vol
    end
    subgraph Daemon[" "]
        Protocol("<b>Disk protocols</b><br/>conn · scsi · nbd")
        Engine("<b>iSCSI daemon</b><br/>mgmt/src/iscsid/<br/>mod.rs · golden · games")
        IO("<b>Block storage</b><br/>overlay · ramimg")
    end
    DB ~~~ Protocol
    Targets -->|Unix socket| Engine
    Vol ~~~ IO

    classDef client fill:#263447,stroke:#93a9c4,color:#f1f5f9
    classDef app fill:#163456,stroke:#60a5fa,color:#eff6ff
    classDef data fill:#31294b,stroke:#b39bea,color:#f5f3ff
    classDef daemon fill:#103d39,stroke:#2dd4bf,color:#e6fffa
    class UI,PXE,Agent client
    class Entry,Net,PCs,Auth,Images,Control,Health,Stages,VM,Bundles app
    class DB,Formats,Versions,Vol,Targets data
    class Protocol,Engine,IO daemon
    style Assets fill:transparent,stroke:#93a9c4
    style Core fill:transparent,stroke:#6099de
    style Daemon fill:transparent,stroke:#26ad9e
```

Some names appear in both processes. For example, [games.rs](mgmt/src/games.rs) manages
game disk settings and assignments. [iscsid/games.rs](mgmt/src/iscsid/games.rs) handles
the layers that back those disks. The two communicate through [iscsi.rs](mgmt/src/iscsi.rs).
The [process diagram](#process-boundary) shows how clients reach the daemon directly.

## Source and build guide

| Area | Entry points |
| --- | --- |
| Startup, routes and browser UI | [main.rs](mgmt/src/main.rs), [api.rs](mgmt/src/api.rs), [static/](mgmt/static/) |
| The server's own static address | [hostnet.rs](mgmt/src/hostnet.rs) |
| Network boot | [dhcp.rs](mgmt/src/dhcp.rs), [tftp.rs](mgmt/src/tftp.rs), [boot.rs](mgmt/src/boot.rs), [ipxe/](mgmt/ipxe/) |
| Image preparation | [capture.rs](mgmt/src/capture.rs), [publish.rs](mgmt/src/publish.rs), [winstage/](mgmt/src/winstage/) |
| Several servers | [cluster.rs](mgmt/src/cluster.rs), [cluster/](mgmt/src/cluster/) |
| Storage and writeback | [iscsi.rs](mgmt/src/iscsi.rs), [iscsid/](mgmt/src/iscsid/), [volumes.rs](mgmt/src/volumes.rs) |
| Client integration | [scripts/](mgmt/scripts/), [winpe/](mgmt/winpe/), [vnc.rs](mgmt/src/vnc.rs) |
| Tests | [Boot](mgmt/tests/boot.rs), [service lifecycle](mgmt/tests/lifecycle.rs), [storage](mgmt/tests/unit/iscsid/) |

[build.sh](build.sh) builds the static Linux executable. The [release workflow](.github/workflows/build.yml)
packages web assets, iPXE and client scripts in `broom-assets.zip` and the Windows boot stage
in `broom-stage.tar.gz`. See the [README](README.md) for deployment and
[CONTRIBUTING.md](CONTRIBUTING.md) for development and test commands.
