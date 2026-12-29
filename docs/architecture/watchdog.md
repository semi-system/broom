---
title: Broom Watchdog design
description: Proposed local supervision, local health probes and recovery safeguards for the management process.
permalink: /architecture/watchdog.html
date: 2026-12-28
last_modified_at: 2026-12-28
---

[API v2 draft](/api/v2/) | [Current v1 routes](/api/v1.html)

**Design proposal.** The current server has no v2 health listener or
Watchdog integration. The settings below are proposed deployment defaults.

## Process boundary

The host supervisor starts `bootrom-mgmt` and `broom-watchdog` independently.
Watchdog reads local health over a host-restricted Unix socket. The host
supervisor retains authority to restart the management process. The
separate iSCSI daemon can keep serving disks across a management restart.

External monitors use the [anonymous summary](/api/v2/health.html).
Serve the two read-only health GETs on a dedicated Unix socket. Both
use the same checks and result formats as the management API. The local
aggregate probe returns the complete component map. The host supervisor
restricts the socket directory and socket permissions to the management
and Watchdog service accounts. Watchdog sends no HTTP credentials. Keep
the local listener separate from the management HTTP and HTTPS listeners
and exclude it from reverse proxy configuration. Health requests only
observe service state.

## Recovery policy

Poll every 10 seconds with a 3-second deadline. Allow 60 seconds after
startup before counting misses. These are initial tuning values.

| Observation | Action |
| --- | --- |
| 200 or 503 with a valid detailed report | Reset the reachability counter. Alert on component failures. |
| Socket permission failure or a summary without components | Suspend recovery. Check local socket permissions and listener configuration. |
| Unexpected HTTP status or malformed response | Suspend recovery and alert on a probe or protocol failure. |
| Three consecutive timeouts or connection failures other than permission failures | Ask the host supervisor to verify process state and local socket health. |

Only request a management restart after independent confirmation that
the process exited or is unresponsive. Suppress restarts during planned
maintenance. Let the supervisor enforce a five-minute cooldown and a
limit of two attempts per hour. Escalate further failures to an operator.
Never reboot the host or restart iSCSI automatically under this policy.

Record timestamps, result categories, component names and recovery decisions
in protected local logs. Exclude request headers and raw response bodies.
