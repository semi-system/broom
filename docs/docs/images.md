---
title: Hybrid images, iSCSI disks and drivers
description: Goldens, upload, versions, shared game disks and driver packages.
---

[← Documentation](index.md)

## Prepare a golden {#prepare}

Set the guest user first ([Windows](windows.md#guest)): it is baked in.

- **Windows 11 Pro / Enterprise**, in a VM in Audit Mode (Ctrl+Shift+F3 at the first setup screen), PowerShell as
  Administrator: `irm http://<server-ip>/broom-prep-win | iex`. It syspreps and powers off.
- **Linux:** `curl -fsSL http://<server-ip>/broom-prep | sudo bash`, then power off.
- **A real PC:** prepare it the same way, network-boot it, **[C] Capture / deploy → Capture**, sign in as owner.
  Turn BitLocker off first. **Deploy** writes an image back onto a PC (the disk is erased).

## Upload and publish {#publish}

![Hybrid page: list, upload and prep commands](../images/ui/images.webp)

**Hybrid:** name, OS, cache (disk or RAM compressed), server disk, then the powered-off VM folder (only `.vmx` and
`.vmdk` are sent) or one `.vmdk` / `.img` / `.zip`. **Create + Upload + Publish**.

| Column / button | Meaning |
|---|---|
| Groups | who sees it in the boot menu (none = every machine) |
| Cache | served from the disk, or a compressed copy in RAM |
| Default | what a PC boots when it has no own choice |
| SSD (Linux) | cache and writes on the PC's SSD, or writes in RAM |
| Preload (Windows) | PCs fetch it ahead of use |
| Server disk | which server disk holds it |
| Republish | publish again after an upgrade or a settings change |

## Versions {#versions}

- **+ Snapshot now** saves the current golden. **Rollback** serves a version again (Broom first rebuilds a scattered
  one in one piece). **→ New image**, **Export** (a VMware VM) and **Delete** work on any version.
- **Dedup** shares common data between versions saved before an upgrade, moved or restored.
- A Linux image cached on disk cannot be republished or rolled back while PCs run from it.

## iSCSI disks {#games}

Games and large software go on shared disks every Windows PC mounts as a drive.

1. **iSCSI Disks → Add / change a disk:** name, drive letter, size, groups (none = all machines), server disk.
2. Update it in a [maintenance session](diskless.md#maintenance) and **Save**: the new version reaches each PC at its
   next boot. **Discard** drops the changes.

## Drivers {#drivers}

**Drivers → Upload**: a `.zip` of the *extracted* driver folder (`.inf`, `.sys`, `.cat`), not the vendor's `.exe`.
The same name replaces the package. Assign it by hardware ID, group or all machines; a change is installed once into
each PC's driver layer (one extra restart). Packages marked **network card** are also given to Windows PE by
[Add hardware](diskless.md#add-hardware).

**Common network cards → Download and install** adds the signed drivers of Realtek RTL8111/8168, 8125, 8126, 8127 and
Intel I217, I218, I219, I225, I226: the server downloads them from Microsoft's Update Catalog and checks their sha256.
PCs that boot from their SSD and have one of these cards install the driver at their next boot (one extra restart). A
server without internet: upload a `.zip` as above.
