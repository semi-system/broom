---
title: Diskless and maintenance
description: PCs without a disk, maintenance sessions and adding hardware.
---

[← Documentation](index.md)

## Diskless goldens {#goldens}

![Diskless page](../images/ui/diskless.webp)

Machines with no disk boot a golden from the server.

1. **ISO library:** upload a Windows or Ubuntu installer.
2. **New golden:** name, OS, size, ISO, groups. It is a blank disk.
3. Start a [maintenance session](#maintenance) for it on a PC with **Windows (C:)** ticked, pick **Install … from …**
   in the boot menu, then **Maintain …** for drivers and software. Shut down and **Save**.

- Windows, before the first Save, on that PC (PowerShell as Administrator):
  `irm http://SERVER/broom-diskless.ps1 | iex`. Each PC then takes its own name at its first boot.
- Linux: an Ubuntu ISO sets the golden up by itself (the machine needs about 4 GB of RAM more than the ISO). Another
  Debian / Ubuntu install: `curl -fsS http://SERVER/broom-diskless.sh | sudo sh` before the first Save.

**Or start from a disk made elsewhere** (always a new golden, never one that exists):

- **New golden from a disk image:** name, OS, groups, then a VM folder or one `.vmdk` / `.img` / `.zip`, the same
  formats as the [Hybrid](images.md#publish) page. In the VM, run `broom-diskless.ps1` and shut down first. Do not run
  `broom-prep-win`: that one is for Hybrid, and Sysprep generalizes Windows.
- **A PC's own disk:** network-boot it, **[C] Capture / deploy → 3) Capture for Diskless**. The disk is only read. It
  warns when Windows on it has not run `broom-diskless.ps1`, or was prepared for Hybrid.

A PC whose network card the golden has not seen yet (the VM's card is not the PCs') needs
[Add hardware](#add-hardware) before it boots the golden.

Each diskless machine keeps a **base** (its own first-boot setup, while the golden version stays) and a **session**
(its writes, dropped at its next boot). **Set up again** rebuilds the base.

## Maintenance sessions {#maintenance}

![Maintenance page: start a session](../images/ui/maintenance.webp)

One session updates Windows and the games disks, on a PC or in the VM on this server:

- **A PC:** real hardware, the fastest.
- **The VM:** its screen in the browser, internet through the server, no PC leaves the room. Set its CPU and memory
  under **Size of the VM**.

**Save** makes the work the version every machine gets at its next start; **Discard** drops it.


In a session of a PC with **Windows (C:)** ticked, Remote has no screen for that PC. With it unticked, what is done to
Windows is discarded.

## Server packages {#packages}

The VM and Add hardware need QEMU with KVM and OVMF; formatting a disk as XFS needs `xfsprogs`. The card lists what is
missing and can install it.

## Add hardware (network card) {#add-hardware}

A Windows golden boots only on network cards it has seen. For a PC with a new card: pick the golden and the PC, press
**Start**, let the PC network-boot. It starts Windows PE, reports the card, and the server installs it into the golden
in a small VM, then saves the next version. Identical PCs need it once. The golden needs `broom-diskless.ps1` and no
maintenance machine. **Retry** runs the server side again with the cards already reported.

## Storage and Windows behaviour {#options}

- **Where things are kept:** pick the server disk for goldens and machines' layers (only while empty).
- **Keep older versions** until a drive has less than N % free; off (default) merges old versions away once machines
  run the newest. A version a group is held on is always kept, with every newer one.
- **Session limit:** GB per disk per machine (0 = none) and % the drive keeps free; Windows pagefile size. A machine
  that reaches its limit cannot write more (Windows restarts itself); the session is dropped at its next boot. A
  group can have its own limit: see [Groups](machines.md#groups).
- **Windows on the machines:** no Windows Update, no browser self-update, no driver search, games drives before the
  desktop (on by default); Defender skips games drives, Firewall off, no UAC prompts, Game Mode (off by default).
  A change makes each PC set itself up again (one extra restart).
- **Your own step:** PowerShell run once per machine as SYSTEM while it sets itself up (10 minutes; output kept). Use it
  for what is bound to one machine, such as a TPM registration. The golden's `C:\broom\base-hook.ps1` runs the same way.
