# Broom deployment architecture

This proposal describes how Broom could run on multiple servers for high availability. The implementation details
are open for discussion.

Each host monitors its own VMs. The health check service restarts a failed VM. After a host failure, the host
starts its VMs again once it comes back online. About one minute of downtime for affected services is an
acceptable recovery target.

## 1. Deployment model

Broom uses a container-like deployment model with VMs as the units of deployment and isolation. Cloud Hypervisor
runs the Primary and Worker VMs using KVM on Linux. This deployment does not depend on Docker. Each Worker keeps
iSCSI, caching, and session layers in the same VM to reduce cross-VM traffic on the disk I/O path.

```mermaid
flowchart TB
    subgraph Host["Physical server (same-host example)"]
        direction TB
        Primary["Primary VM"]
        Worker["Worker VM"]
        PrimaryCH["Cloud Hypervisor process"]
        WorkerCH["Cloud Hypervisor process"]
        KVM["Linux host with KVM"]

        PrimaryCH -->|"Runs"| Primary
        WorkerCH -->|"Runs"| Worker
        KVM -->|"Provides virtualization"| PrimaryCH
        KVM -->|"Provides virtualization"| WorkerCH
    end
```

The two VMs in this example share a host, and each has its own Cloud Hypervisor process. Workers can also run on
separate physical servers, as shown in section 3.

## 2. Service responsibilities

The **Primary VM** owns the authoritative images, database, configuration, and accounts. It runs the admin UI and
API, publishes images and boot policies, and provides DHCP, TFTP, and DNS.

A **Worker VM** handles iSCSI requests, caches images and configuration in local RAM or on NVMe storage, and
handles session layers and game disk writeback. Stateless operation is a design goal. Workers can rebuild their
image and configuration caches from the Primary. How session layers and writeback persist or move between Workers
is still open.

```mermaid
flowchart TB
    Admin["Administrator"]
    PC["Client PC"]

    Primary["<b>Primary VM · Stateful</b><br/>Administration and publishing · DHCP / TFTP / DNS<br/>Authoritative images, database, and configuration"]
    Worker["<b>Worker VM · Target: stateless</b><br/>iSCSI service<br/>Local caches, session layers, and game disk writeback"]

    Admin -->|"Web UI / API"| Primary
    PC -->|"PXE boot requests"| Primary
    PC <-->|"iSCSI disk I/O"| Worker
```

The arrows show which services administrators and clients use. Section 3 shows how the Primary distributes data
to Workers, and section 4 shows how Workers serve cached reads.

## 3. Instance count and failover

One authoritative Primary instance publishes images and handles database and configuration writes. Workers can run
alongside it or on other physical servers. Different PC groups connect directly to their assigned Workers over
iSCSI, spreading the normal workload across servers.

If a Worker fails, an affected PC can switch Workers on reboot, provided another Worker has the complete image
and enough capacity. How clients select a replacement Worker and how the Primary recovers still need to be defined.

```mermaid
flowchart TB
    subgraph S1["Physical server 01"]
        P["Primary VM"]
        W1["Worker VM 01"]
    end

    subgraph S2["Physical server 02"]
        W2["Worker VM 02"]
    end

    subgraph S3["Physical server 03"]
        W3["Worker VM 03"]
    end

    P -.-> W1
    P -.-> W2
    P -.-> W3

    W1 --- G1["PC groups C and D"]
    W2 --- G2["PC groups A and B"]
    W3 --- G3["PC groups E and F"]
```

Dashed arrows show image and configuration distribution. Solid lines show client iSCSI connections. The example
keeps the three servers and PC groups from the [original diagram in issue #19](https://github.com/semi-system/broom/issues/19#issuecomment-7800514797).

## 4. Worker cache

Workers obtain images and configuration from the Primary and store the required versions in local RAM or on NVMe
storage. Clients read ready versions from a Worker over iSCSI. If the Primary is temporarily unreachable, Workers
can continue serving reads from complete cached versions. Whether and when to fetch missing data on demand is
still open.

```mermaid
flowchart LR
    P["Primary VM<br/>Publishes images and configuration"]
    Cache[("Worker cache<br/>RAM / NVMe")]
    Target["Worker iSCSI service"]
    PC["Client PC"]

    P -.->|"Sync images and configuration"| Cache
    PC -->|"Request an iSCSI read"| Target
    Target -->|"Read a ready version"| Cache
```

The dashed arrow shows cache synchronization. Solid arrows show the read path. New clients still need working
DHCP, TFTP, and boot policies to start.

## 5. VM lifecycle

The host prepares the system disks, data disks, and virtual NICs, starts a Cloud Hypervisor process for each VM,
and brings the VMs back after a host reboot. Broom services begin serving requests after passing their readiness
checks.

The deployment tooling is still open. It needs to define who creates and stores VM configuration, what starts the
VMs automatically, and how to upgrade and roll back Broom, VM system disks, and host components.

```mermaid
flowchart LR
    Boot["Host starts"] --> Prepare["Attach disks and virtual NICs"]
    Prepare --> Launch["Start one Cloud Hypervisor process per VM"]
    Launch --> Ready["Check Broom services inside each VM"]
    Ready --> Serve["Serve requests once ready"]
```

## 6. Network access

The PC network must carry DHCP/PXE traffic to the Primary VM. Clients must be able to reach the Worker VMs
directly over iSCSI. The Primary and Workers must also be able to reach each other for image and configuration
distribution. The diagram shows logical traffic paths. Whether those paths share physical NICs is still open.

The deployment design needs to specify how physical NICs connect to VMs, how DHCP broadcasts reach the Primary,
and how hosts and VMs get their addresses. If the design uses a Layer 2 bridge, verify that broadcasts reach the
Primary and that clients can obtain a reachable iSCSI address after switching Workers.

```mermaid
flowchart LR
    PC["Client PC"]
    LAN["PC network"]
    P["Primary VM"]
    W["Worker VM"]
    PC --- LAN
    LAN -->|"DHCP / PXE"| P
    LAN <-->|"iSCSI"| W
    P -.->|"Image and configuration distribution"| W
```

## 7. Storage and recovery

The Primary's authoritative images, database, and configuration need persistent storage, backups, and a way to
restore them. A rebuilt Primary VM must be able to reconnect to the existing data. The physical disk layout for
the VM system disk and authoritative data is still open.

Workers rebuild their RAM caches after a restart. They can reuse an NVMe cache if the data survives and the
Worker can verify its integrity and version. Session layers and game disk writeback can contain changes that
have yet to reach persistent storage. They need separate retention, migration, and recovery rules.

```mermaid
flowchart TB
    Data["Broom data"]
    Data --> P["Primary · Preserve<br/>Authoritative images, database, and configuration"]
    Data --> W["Worker · Rebuild as needed<br/>RAM / NVMe cache"]
    Data --> S["Worker · Recovery rules pending<br/>Session layers and game disk writeback"]
```

The diagram groups data by recovery needs. Disk counts, mount layout, and backup procedures are implementation
decisions.

## 8. Host failure and recovery

A host is a failure domain. A host failure takes its Primary and Worker VMs offline together. Workers on other
hosts can still serve reads from complete cached versions. PCs connected to a failed Worker need a way to select
another Worker that has the data and capacity to serve them.

Once the host comes back online, it starts its VMs again. The Primary reconnects to its persistent data and
restores DHCP/PXE. Workers restore their iSCSI services. The recovery target is about one minute of downtime
for affected services. Actual recovery time depends on how long the host, VMs, and services take to start.
Takeover by another host remains open for cases where the original host stays offline.

```mermaid
flowchart LR
    Down["Host fails<br/>Local VMs and services go offline"]
    Host["Host comes back online"]
    VM["Host starts its VMs again"]
    Ready["Services are ready<br/>Primary: DHCP / PXE<br/>Worker: iSCSI"]
    Down --> Host --> VM --> Ready
```

## 9. Health checks

Every physical server runs a **health check service** on the host. This is Broom's first line of service recovery.
It continuously checks that the local Cloud Hypervisor processes are alive and that the Broom services inside each
VM respond. Primary checks cover DHCP/PXE boot services. Worker checks cover iSCSI.

When the health check service confirms that a VM is unhealthy, it restarts that VM and checks it again until Broom
is ready. The probe interval, startup grace period, failure threshold, and retry backoff are still open.

```mermaid
flowchart TB
    Probe["Host health check<br/>Probe VM processes and services"]
    Result{"Probe result"}
    Watch["Wait for the next probe"]
    Restart["Restart the affected VM"]
    Wait["Allow time for startup"]

    Probe --> Result
    Result -->|"Ready or failure unconfirmed"| Watch
    Watch --> Probe
    Result -->|"Confirmed unhealthy"| Restart
    Restart --> Wait
    Wait --> Probe
```

The health check service starts with the host and resumes monitoring its VMs after a reboot. New PCs can boot
again once the Primary's DHCP/PXE services are ready.
