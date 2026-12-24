---
title: Troubleshooting
description: Symptoms and what to check.
---

[← Documentation](index.md)

| Symptom | What to check |
|---|---|
| PC doesn't reach the boot menu | PXE first in the boot order; PortFast on the switch port; only one DHCP server answers; Server → Services. Settings → **Boot debug screen**: the PC then says whether iPXE found the network card, and **Logs** has the same line (`boot screen`) |
| Windows logo, then `0x7B` | iPXE already handed the disk to Windows. Settings → **Boot debug screen** covers the iPXE step only: card found or not, and whether the boot files or the server disk attached |
| Secure Boot PC stops at the start | **Secure Boot clients** ticked; "Microsoft 3rd-party UEFI CA" enabled in the firmware |
| Upload refused: "not shut down cleanly" | run the prep again and let it power off by itself |
| Publish / rollback refused: "clients are connected" | a Linux image cached on disk: shut its PCs down, or set its cache to RAM |
| Job says "needs ~N GB free" | free space, or move the image to a bigger disk |
| Versions take full size | images on ext4, or copied data: press **Dedup** |
| PC flagged "not reset" | it booted Windows without PXE; turn on **Strict reset** |
| Server address did not change | it was not confirmed in time; see Network → Server address for why |

**Logs** (warnings and errors, or the PC's name) shows what went wrong.
