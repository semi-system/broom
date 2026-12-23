---
title: Server
description: Install Broom, give it a fixed address, manage its disks and watch its load.
---

[← Documentation](index.md)

## Install {#install}

As root on a Linux server with systemd (checks the download, installs the service, prints the setup token; read
[the script](https://broom.hainth.edu.vn/install.sh) first if you like):

```bash
curl -fsSL https://broom.hainth.edu.vn/install.sh | sudo bash
```

Running it again upgrades. Or by hand:

Use a fixed directory: the binary keeps its database and images next to itself.

```bash
sudo mkdir -p /opt/bootrom && cd /opt/bootrom
sudo curl -fLO https://github.com/semi-system/broom/releases/latest/download/bootrom-mgmt
sudo curl -fLO https://github.com/semi-system/broom/releases/latest/download/SHA256SUMS
sha256sum --ignore-missing -c SHA256SUMS
sudo chmod +x bootrom-mgmt
sudo ./bootrom-mgmt install-service
journalctl -u bootrom-mgmt -f      # the one-time setup token
```

Open `http://<server-ip>/`, enter the setup token and set the owner password.

## Server address {#address}

![Network page: the Server address card](../images/ui/network.webp)

**Network → Server address** shows the distribution and what manages its network, and sets a static IPv4 address
(netplan, NetworkManager, systemd-networkd, ifupdown). Bond, bridge, VLAN and Wi-Fi interfaces are not supported.

1. Fill in interface, IP / prefix (`10.0.0.5/24`), gateway and DNS, then **Apply**.
2. The browser moves to the new address and confirms (with HTTPS: accept the certificate warning first). Sign in again.
3. Not confirmed within 60 s (120 s with HTTPS): the previous configuration comes back, also if Broom stops or the
   server restarts meanwhile. **Roll back now** does it at once.

The previous files stay in `hostnet-backup/` next to the binary. A confirmed change also moves Broom's server IP,
subnet and netmask when they are on that interface. If the DHCP server is on, check its range on the Network page.

```bash
sudo ./bootrom-mgmt set-ip --status
sudo ./bootrom-mgmt set-ip --iface ens18 --ip 10.0.0.5/24 --gateway 10.0.0.1 --dns 10.0.0.1,1.1.1.1
sudo ./bootrom-mgmt set-ip --rollback
```

The command waits for you to type `yes`. `--yes` skips that (no safety net); `--timeout 10..600` changes the window.

## Server disks {#disks}

**Disks** lists the disks with their health. An image or iSCSI disk can live on any of them.

- **Format** a free disk (type its name to confirm): it is erased, formatted XFS with reflink (ext4 when
  `mkfs.xfs` is missing: install `xfsprogs`) and mounted by Broom at every start.
- **Add a folder** you mounted yourself (LVM, RAID).
- Pick the disk when creating an image, or move one later with its **Server disk** column.

On XFS with reflink or btrfs, versions share their common data. On ext4 every version takes its full size.

### Which disk gets new data {#priority}

Under the disks, one card each for **Hybrid** images, **iSCSI disks** and **Diskless goldens** holds an ordered list of disks.
A new image, games disk or golden is created on the **first disk of its list that has room**: more than the drive's
reserve (Diskless → *Drive keeps free, %*) and at least 1 GB. Move the disks up and down to set the order.

- Nothing moves by itself afterwards: an existing item stays where it is. Move one with its **Server disk** column.
- If no disk of the list has room, or none is mounted, creating is refused and says so. It never falls back to
  Broom's folder on its own.
- A disk picked when creating an image or games disk (or *broom folder*) wins over the list.
- An empty list means Broom's own folder, as before: servers upgraded from earlier versions keep working untouched.
- One disk failing loses only what is on it. A disk holding data cannot be removed.

Two more cards cover the machines and the ISO library:

- **Machines' writeback:** a machine's layers go to the first disk with room the first time the machine boots a golden.
  They stay there, and go with the machine (or the golden) when it is deleted. If that disk fills up, the machine's
  session is stopped by the usual limit until you move its layers by hand.
- **ISO library:** an installer is uploaded to the first disk with room and kept there; the library holds a link to it.

Both lists empty: Diskless → *Storage* decides, as before.

## Live load and alerts {#load}

![Server page: live load, services, disks](../images/ui/server.webp)

The **Server** page shows load now and over the last 10 minutes (kept by the browser tab, one sample every 2 s),
the services (DHCP, TFTP, iSCSI), and iSCSI sessions.

- **Resource alert:** a banner on every page while CPU, RAM, network or the image disk stays at or above the value.
- **RAM reserved for the server:** kept free when an image or iSCSI disk is loaded into RAM.

## Logs and benchmark {#tools}

- **Logs:** the newest 2000 lines; filter by level, search a MAC or hostname, follow live.
- **Benchmark:** server disk speed (sequential, random 4K). **Measure at next boot** records a PC's boot time, disk
  read and network speed; history is kept per machine.
