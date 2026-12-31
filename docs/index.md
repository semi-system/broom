---
title: Broom — open-source diskless boot server for Windows 11 and Linux
description: Free, open-source diskless boot server. Network-boot a room of Windows 11 or Linux PCs from one golden image, clean on every boot, or capture and deploy a PC's disk. Secure Boot without MOK. One static binary.
seo: { type: WebSite }
date: 2026-10-11T23:07:00+07:00
last_modified_at: 2026-12-30
---

**Broom** network-boots a room of PCs from **one golden image**: every reboot comes up clean. One static binary on
any Linux server, with DHCP, TFTP, iSCSI and the web admin built in. Free and open source (Apache-2.0), for internet
cafés, gaming centers and school labs, up to ~100 PCs per server
([sizing](https://github.com/semi-system/broom#sizing)).

[Download the latest release](https://github.com/semi-system/broom/releases/latest) ·
[Source code & full manual](https://github.com/semi-system/broom)

![Windows 11 client network-booted by Broom, with an iSCSI disk mounted as G:](images/client-games-disk.webp){: width="1280" height="720"}

![VALORANT running on a Broom network-booted PC](images/diskless-valorant.webp){: width="1600" height="975"}

![Two Broom golden SCSI disks on a diskless PC with FACEIT Anti-Cheat all green](images/diskless-faceit.webp){: width="823" height="655"}

## Guides

- [Documentation](docs/index.md): the full reference — every page of the web admin and the `set-ip` command.
- [API reference](/docs/api/) covers v1 routes, v2 health checks and machine registration and API key management.
- [User guide](user-guide.md): step by step, from an empty server to a room in daily use — network boot, server
  disks, goldens, PCs, versions and rollback, games disks, drivers, remote, backup, troubleshooting.
- [Diskless boot Windows 11 with Broom](windows-11-diskless-boot.md): how it works, from an empty server to a room
  of clean Windows 11 PCs.
- [Diskless boot for internet cafés](internet-cafe-diskless.md): a café room from scratch, games on iSCSI disks,
  remote control, health monitoring, FAQ.
- [FACEIT Anti-Cheat on diskless PCs](faceit-diskless.md): Secure Boot, TPM 2.0, IOMMU and HVCI on network-booted
  clients.

## What you get

- **Secure Boot on, no MOK**: every step of the network boot is signed through Microsoft's UEFI CA. With TPM 2.0 +
  HVCI, [FACEIT Anti-Cheat works](faceit-diskless.md).
- **Clean every boot**: Windows (tested on 11 Pro and Enterprise) or Linux clients. With a local SSD, writes land
  on it and are reset at the next boot.
- **Or no disk in the PC at all**: the whole disk comes from the server over iSCSI, each machine with its own layers,
  reset at every boot. Tested on a room of 34 PCs with Secure Boot on; FACEIT, Easy Anti-Cheat and Call of Duty's
  TPM attestation work. A new PC's network card is added from the browser.
- **UEFI or legacy BIOS (CSM)**: one golden boots both kinds of PC, no second image.
- **One file to deploy**: no dnsmasq, tftpd or targetcli. Build the golden in a VM and upload it from the browser.
- **Hardware diagnostics** without anyone at the PC: RAM, CPU, graphics card, temperatures and the network line to
  the server, started from the admin.
- **Imaging too**: capture a real PC's disk as an image, or deploy an image onto a PC's disk, from the boot menu.
- **Shared iSCSI disks** for games and apps: update once, every PC gets it at its next boot.
- **Remote in the browser**: a live wall of every PC's screen, click one to take over, full-screen games included.
  No VNC client, no port open on the PCs.
- **Health and logs**: CPU, RAM, temperatures, SMART / bad sectors for every PC and the server; live server charts;
  the server's log with filter and live follow.
- **Versions of every golden**: snapshot and roll back in a click; on XFS / btrfs versions share their common data, so
  each one costs only what changed, and whatever is served stays in one piece on the disk.
- **Machine groups, driver packages.**

![Broom web admin Remote page controlling a Windows 11 client](images/remote-control.webp){: width="1883" height="867"}

![Broom web admin Server page: live load, 10-minute charts and services](images/server-monitoring.webp){: width="1887" height="867"}

## Quick start

On a Linux server (Debian/Ubuntu or Rocky Linux), as root:

One line (installs a new server or updates an existing one; read [the script](https://broom.hainth.edu.vn/install.sh) first if you like):

```bash
curl -fsSL https://broom.hainth.edu.vn/install.sh | sudo bash
```

Or step by step:

```bash
sudo mkdir -p /opt/bootrom && cd /opt/bootrom
sudo curl -fLO https://github.com/semi-system/broom/releases/latest/download/bootrom-mgmt
sudo curl -fLO https://github.com/semi-system/broom/releases/latest/download/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS   # must say: bootrom-mgmt: OK
sudo chmod +x bootrom-mgmt
sudo ./bootrom-mgmt install-service
journalctl -u bootrom-mgmt -f      # shows the one-time setup token
```

Open `http://<server-ip>/`, enter the setup token, then follow the [user guide](user-guide.md) (or the
[full manual](https://github.com/semi-system/broom#quick-start)).
