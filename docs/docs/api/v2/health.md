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

A health check observes the server. The process supervisor handles restarts. HA uses its own
failover rules independently of this report. Keeping those decisions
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

Append the component name to `/api/v2/health/`. All ten endpoints accept
anonymous GET and HEAD requests on either active listener. HEAD returns the
same status without the JSON body. The normal Host check still applies.
Enabling the optional Swagger UI does not change access.

| GET result | HTTP 200 | HTTP 503 |
|---|---|---|
| Overall | `ok` or `degraded` | `unavailable` |
| One component | `ok` or `disabled` | `unavailable` |

For example, a server with a failed DNS probe and working required services
returns HTTP 200 from `GET /api/v2/health` with this body.

```json
{
  "status": "degraded",
  "components": {
    "database": "ok", "storage": "ok", "boot-assets": "ok",
    "tftp": "ok", "iscsi": "ok", "dhcp": "disabled",
    "dns": "unavailable", "https": "ok", "cluster": "disabled"
  }
}
```

The same snapshot returns HTTP 503 and `{"status":"unavailable"}` from
`GET /api/v2/health/dns`. The DHCP endpoint returns HTTP 200 and
`{"status":"disabled"}`. Alert separately if a service you expect to be
enabled is disabled. See [Scalar](/docs/api/v2/reference/) for every path
and the complete response schemas.

### Probe and recovery matrix

A required failure takes precedence over any optional failure. A check
can pass even when a remote client cannot reach the service.

| Component | What it checks and when it is required | If unavailable |
|---|---|---|
| `database` | Required. Reads SQLite settings and published image metadata. | Check database access, lock contention and disk latency first. Retry after the blocked operation finishes. |
| `storage` | Required. Opens the images directory and configured volumes. Managed volumes need a mount point. No write or free-space test. | Check mounts against the configured paths and permissions. Restore the intended volume before retrying. |
| `boot-assets` | Required. Checks embedded or bundled iPXE loaders, signed loaders when configured, published Linux and Windows boot files, Windows serving state and assigned diskless goldens. File checks read one byte. | Restore missing or empty assets from the matching release or republish the affected image. Verify a client boot separately. |
| `tftp` | Required. Checks the listener task without transferring a file. | Check UDP 69 conflicts and the selected interface. Reapply the network settings after resolving the conflict. |
| `iscsi` | Checks the local daemon version. Required with game disks, diskless goldens or published Linux images. Otherwise reports `disabled` even if the daemon is unreachable. | Check daemon logs and control socket availability. Restore daemon access. Verify target login separately. |
| `dhcp` | Required in full mode and on every secondary, even with local mode off. A waiting secondary is healthy. Off elsewhere means disabled. No lease request is sent. | Check the node role, interface and UDP 67 ownership. Restore the listener without forcing a role change. |
| `dns` | Optional when enabled. Both UDP and TCP on port 53 must answer the local canary with NXDOMAIN or REFUSED. No upstream lookup. | Verify the configured server IP and both listeners. Correct the bind or resolver settings and reapply. Test upstream resolution separately. |
| `https` | Optional. Checks the listener task, certificate dates and local TCP connection. Disabled when off or port zero. | Check the clock, certificate and port. Renew the certificate if needed. Test the full handshake, name and trust chain from the monitor. |
| `cluster` | Disabled on standalone servers. Optional in a cluster. Every peer needs a heartbeat on either link within six seconds. An empty peer list fails. | Check membership and both links. Restore connectivity and verify new heartbeats on both nodes. |

Invalid DHCP, DNS or HTTPS modes, a malformed DNS server address when enabled
or unreadable iSCSI dependency lists can make the report unavailable.
When SQLite inputs cannot be read, storage, boot assets, DHCP, DNS and
configured HTTPS may all report unavailable together. Start with the database.
TFTP, iSCSI and peer state can still be observed independently.

## One snapshot for all monitors

All URLs share one snapshot for five seconds from completion, including
failed results. The first request after expiry starts all probes. Other
requests share the work even if the first client disconnects.
`Cache-Control: no-store` prevents HTTP caching outside the service.

Configuration reads have a 500 ms budget. Each probe has up to one second,
including both DNS transports together. The whole round has two seconds.
An individual timeout fails that check. If the round times out or panics,
all nine results are unavailable. A blocked filesystem or database worker
keeps its slot until it returns. The next round can still fail while it runs.

## Monitoring and recovery

Poll each server directly, including each standby. Start with a 10-second
interval and a 3-second request timeout. Alert after three consecutive
unhealthy samples and clear after two healthy samples. These are suggested
monitor settings. Record sample time and latency. Consecutive requests
within five seconds can represent the same observation.

This shell check uses curl and jq. Supply the server origin as the first
argument. For a private CA, set `CURL_CA_BUNDLE` to its trusted PEM file.
It preserves 503 bodies and distinguishes failed requests from health results.

```sh
#!/bin/sh
origin=${1:?Pass the server origin}
response=$(curl -sS --max-time 3 -w '\n%{http_code}' "${origin%/}/api/v2/health") || exit 3
code=$(printf '%s\n' "$response" | tail -n 1)
body=$(printf '%s\n' "$response" | sed '$d')
status=$(printf '%s\n' "$body" | jq -er '.status') || exit 3
printf '%s\n' "$body" | jq -c '{status, failed: [.components | to_entries[] | select(.value=="unavailable") | .key]}' || exit 3
case "$code/$status" in
  200/ok) exit 0 ;;
  200/degraded) exit 1 ;;
  503/unavailable) exit 2 ;;
  *) exit 3 ;;
esac
```

Treat exit 1 as a warning, 2 as a boot capability outage, and 3 as a
transport or response error. A refused connection has no HTTP status.
If HTTPS fails, check the HTTPS component over HTTP from a trusted network.

```sh
curl -i --max-time 3 http://broom.example/api/v2/health/https
curl -i --max-time 3 https://broom.example/api/v2/health
```

On the server, inspect `journalctl -u bootrom-mgmt` locally. Probe details
use `RUST_LOG=debug`. Keep logs private. After repair, wait for a fresh
snapshot, recheck the component and the aggregate, then verify a client boot.
A remaining optional fault can keep the aggregate degraded.

## Acceptance checklist

From a Linux development checkout with the normal build prerequisites and
iPXE assets, run `bash api/v2/check-health.sh`. It repeats the unit checks,
HTTP and HTTPS requests, isolated service faults and a two-server heartbeat
test three times. The integration tests need user, network, mount and PID
namespaces. A namespace setup failure leaves the service tests unverified.

Record real hardware separately with the build ID, host role, time, expected
and observed HTTP code and JSON status, and recovery time. Use a dedicated
test network for fault drills.

1. Verify both schemes, enabled services and the expected disabled services on each node.
2. Confirm the standby reports DHCP ready while only the primary offers leases.
3. Interrupt one DNS transport at a time and verify the component fails and the aggregate degrades. Restore both.
4. Disconnect a test peer on both links. Verify the surviving node reports a cluster failure and recovers after reconnection.
5. Make a required test image unavailable, confirm HTTP 503, restore it and verify a new client boot and two healthy samples.

## Planned changes

If a future PostgreSQL backend can keep booting PCs from a local cache,
a database outage should degrade the report for as long as the cache is
sufficient. Losing the ability to boot should make the server unavailable.
