---
title: API v2 health checks
description: Read the public status, interpret component states and distinguish service failures from failed checks.
permalink: /api/v2/health.html
date: 2026-12-28
last_modified_at: 2026-12-28
---

[API v2 draft](/api/v2/) | [Current v1 routes](/api/v1.html)

## Check the server

An external monitor sends `GET /api/v2/health` without credentials.
Anonymous callers and signed-in members see just one field.

```json
{"status": "healthy"}
```

| HTTP | Status | Meaning |
| --- | --- | --- |
| 200 | `healthy` | All enabled checks passed. |
| 200 | `degraded` | Some work can continue. Inspect the component map. |
| 503 | `unhealthy` | At least one required check failed or could not be confirmed. |

A monitor that checks only HTTP codes will miss warnings. Read the status
to alert on degradation. Do not use aggregate health as a restart trigger.
A 503 confirms that the management process answered the request.

## Inspect component states

An owner session or a verified [Watchdog header](/api/v2/authentication.html)
adds the complete component map. In this HTTP 200 example, the DNS service
failed and built-in DHCP was deliberately turned off.

```json
{
  "status": "degraded",
  "components": {
    "database": "healthy",
    "storage": "healthy",
    "boot-assets": "healthy",
    "iscsi": "healthy",
    "tftp": "healthy",
    "dhcp": "disabled",
    "dns": "unhealthy",
    "https": "healthy"
  }
}
```

| Component | Observation | Required for overall health |
| --- | --- | --- |
| `database` | A bounded read of management data succeeds. | Always |
| `storage` | Required volumes are mounted and accessible. Low space is a warning. | Always |
| `boot-assets` | Files needed by the configured boot modes are readable. | Always |
| `tftp` | The boot file listener is running. | Always |
| `iscsi` | The disk daemon responds to a read-only status request. Zero sessions is valid. | When configured disks depend on it |
| `dhcp` | The built-in listener is running in full mode. | When built-in DHCP is enabled |
| `dns` | Configured DNS service is active. | Optional |
| `https` | The configured TLS listener is active with a valid certificate. | Optional |

Use `disabled` only for a deliberately inactive feature. A failed startup
does not count as disabled. If a dependency's configuration cannot be
read, report `unknown` and treat an uncertain requirement as required.

A required `unhealthy` or `unknown` takes precedence. Otherwise, any
`degraded` check or an optional `unhealthy` or `unknown` yields
`degraded`. Ignore disabled services. All remaining cases are healthy.

## Check one component

An owner or Watchdog can send `GET /api/v2/health/dns`. For the example
above, that specific request returns HTTP 503.

```json
{"status": "unhealthy"}
```

A single check returns 200 for `healthy`, `degraded` or `disabled`, and
503 for `unhealthy` or `unknown`. Unknown means the component exists
but lacks a reliable observation. An unrecognized name returns 404
after authorization. Names are lowercase and case-sensitive.

All health responses use `Cache-Control: no-store`. Neither result format
contains addresses, paths, versions, counters, credentials or raw errors.
Checks are read-only. See [errors](/api/v2/errors.html) for failed requests
and [Watchdog recovery](/architecture/watchdog.html#recovery-policy) for
how to interpret an unreachable process.
