---
title: API v2 health checks
description: Monitor the whole server or check individual components.
permalink: /docs/api/v2/health.html
redirect_from: /api/v2/health.html
date: 2026-12-28
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Current v1 routes](/docs/api/v1.html)

## What health means

Broom reports whether a server can support client boots and which services
need attention. External monitors can read the same public report without
an account. Detailed errors stay in server logs so the report can be shared
without exposing credentials, filesystem paths or internal diagnostics.

A health check observes the server. The process supervisor handles restarts,
and the HA subsystem decides when to fail over. Keeping those decisions
separate prevents a persistent dependency failure from causing a restart loop.

## HTTP and HTTPS

The server accepts both HTTP and HTTPS for the aggregate check and every
individual check. Send no credentials. For example, a monitor can request
`http://broom.example/api/v2/health/https` even when the HTTPS listener is down.
The URL scheme controls how the monitor connects. The final `https` selects
the component to check.

## Overall health

A dependency is required when losing it prevents this server from supplying
a configured boot capability. Its importance can therefore vary by installation.

- **Unavailable** means at least one required capability has failed.
- **Degraded** means all required capabilities still work, but an optional
  dependency has failed.
- **OK** means every enabled check passed. Disabled features do not count
  as failures.

For example, a standalone installation has no cluster peers to monitor.
In a cluster, losing a peer warrants an alert even if the local server can
still boot PCs. Treating that situation as degraded lets operators distinguish
a loss of redundancy from an outage.

## Individual component checks

Use the overall report to decide whether a server can serve clients. Use a
component check when an alert should fire for a particular dependency even
while the server remains usable. A monitor that only checks the aggregate
HTTP status can miss a degradation.

The [Health operations in Scalar](/docs/api/v2/reference/)
describe each probe, its impact on the report, response codes and examples.
For the interactive reference on an installed server, see the
[Swagger UI instructions](/docs/api/v2/).

## One snapshot for all monitors

Polling a single component and polling the whole server use the same
snapshot. This keeps results comparable when several monitors poll at once.
The first request after expiry starts one round of probes. Concurrent callers
share it, and a disconnected caller cannot cancel it for everyone else.

Broom caches failed rounds as well as successful ones to limit load during
an outage. Each probe has a deadline so a stalled dependency cannot hold up
the report indefinitely. Clients should record their own observation time
and latency. Several quick requests can observe the same probe round.

## Planned changes

If a future PostgreSQL backend can keep booting PCs from a local cache,
a database outage should degrade the report for as long as the cache is
sufficient. Losing the ability to boot should make the server unavailable.

For HA, distinguish a healthy standby that leaves DHCP replies to the
primary from a failed listener. The planned DNS check should verify both
local listeners without depending on internet connectivity.
