---
title: API v2 health checks
description: Check overall health and every component through one public endpoint.
permalink: /api/v2/health.html
date: 2026-12-28
last_modified_at: 2026-12-29
---

[API v2 draft](/api/v2/) | [Current v1 routes](/api/v1.html)

`GET /api/v2/health` returns the same report to every caller. Each response
contains the overall `status`, the state of every component, and the
`Cache-Control: no-store` header.

```json
{
  "status": "degraded",
  "components": {
    "database": "ok",
    "storage": "ok",
    "boot-assets": "ok",
    "tftp": "ok",
    "iscsi": "ok",
    "dhcp": "disabled",
    "dns": "unavailable",
    "https": "ok"
  }
}
```

| HTTP | Status | Meaning |
| --- | --- | --- |
| 200 | `ok` | All enabled components passed. |
| 200 | `degraded` | A component is unavailable, but required capabilities still work. |
| 503 | `unavailable` | At least one required component is unavailable. |

Alert on `degraded` in the response body even when the HTTP code is 200.
HTTP 503 signals that a required capability is unavailable. Monitoring
clients record check time and measure response time from request start to
response completion.

## Report caching

Broom keeps the complete report in memory, including the HTTP status and
JSON body, for five seconds after the probe round finishes. The same
lifetime applies to `ok`, `degraded`, and `unavailable` reports.

The first request after startup or expiry starts a probe round. Concurrent
requests share that round and receive the same completed report. Refreshes
happen on demand, so an idle endpoint does not run probes. Each probe has
a timeout, and all waiting requests share the round's overall deadline.
Any unfinished probe at that deadline is reported as `unavailable`.

Responses carry `Cache-Control: no-store` for clients and proxies. The
five-second cache is internal to Broom.

## Component probes

Each module runs a server-side probe. The public endpoint aggregates all
results into one response. The server allows up to 500 ms for configuration
reads, up to one second per probe, and up to two seconds for the round.
A probe reports `ok` on success, `unavailable` on
failure or timeout, and `disabled` for an explicitly turned-off feature.
Disabled components do not affect overall health. If configuration is
unreadable, treat the affected check as required and unavailable.

| Component | Probe | Required when |
| --- | --- | --- |
| `database` | Run a lightweight read-only query. | Required boot operations cannot continue from cache if PostgreSQL is unavailable. |
| `storage` | Check that configured volumes are mounted and accessible. | Always |
| `boot-assets` | Check the iPXE loaders, published Linux and Windows boot assets, and diskless goldens assigned to groups. | Always |
| `tftp` | Check that the boot listener started and is running. | Always |
| `iscsi` | Request read-only status from the local daemon. | Configured disks depend on it |
| `dhcp` | Check that the built-in listener started and is running. | Built-in DHCP is enabled |
| `dns` | Query the local DNS listener and validate its policy response. | Optional |
| `https` | Check that the HTTPS listener is running and its current certificate is valid. | Optional |

If PostgreSQL is unavailable but the cache still lets clients boot,
report `database: unavailable` and return `200 degraded` as long as no other
required check fails. If clients cannot boot from cache, the database
failure makes the report `503 unavailable`.

Health checks only observe and report. They do not restart services or VMs,
change DHCP state, or trigger HA failover.

Keep diagnostic details in server logs. The public result exposes only
component names and states. A 503 confirms that the management process
answered. Use the report to alert on dependency failures and let the host
supervisor handle process exits.
