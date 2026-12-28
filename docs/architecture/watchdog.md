---
title: Broom Watchdog design
description: Proposed local supervision, signed health requests and recovery safeguards for the management process.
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
Only accept the Watchdog credential on the local transport. Reject it on
public listeners. A reverse proxy must never forward untrusted requests to
the privileged socket. No health request starts, stops or repairs a service.

## Credentials

Provision a separate 32-byte random secret per host. Give only the two
services access. With systemd, use [LoadCredential](https://www.freedesktop.org/software/systemd/man/latest/systemd.exec.html#LoadCredential=)
or its encrypted variant. Let the host inject the file path through
`BROOM_WATCHDOG_SECRET_FILE` or use `$CREDENTIALS_DIRECTORY/broom-watchdog`.
Read exactly 32 raw bytes. Do not put the secret in environment variables,
arguments, logs, the database or the API specification.

Missing or malformed credentials disable signed access. Report the
configuration fault locally and suspend automated recovery. Never use
a default secret. For rotation, pause recovery, provision the replacement
for both processes, reload the verifier first, then the signer. Confirm a
successful authenticated probe before resuming. Retire the old secret.

## Request signing

Use one header on a bodyless GET to either health path. The following
is a format illustration with placeholders.

```text
X-Broom-Watchdog: v1.<timestamp>.<nonce>.<signature>
```

The `v1` prefix versions this signing format independently of API v2.
Use decimal Unix seconds in UTC without leading zeros, a fresh random
16-byte nonce encoded as 32 lowercase hex characters and an HMAC-SHA256
tag encoded as 64 lowercase hex characters. Sign these five ASCII lines
with a single LF between lines and no final newline.

```text
v1
GET
/api/v2/health/iscsi
<timestamp>
<nonce>
```

Substitute the exact request path, timestamp and nonce. Accept only the
literal aggregate path or a single lowercase component slug. Reject query
strings, encoded path aliases, trailing slashes and duplicate headers for
signed checks. Sign every retry separately. Signatures authenticate the
request. Transport isolation protects the response.

Verify the format and allow at most 30 seconds of clock skew in either
direction. Verify the tag with a constant-time library routine, then
atomically reject reused nonces before dispatch. Keep accepted nonces
through the end of their timestamp window in a bounded local replay cache.
Reject requests if the cache cannot safely record another nonce. The cache
must survive management restarts within the window, for example through a
host-owned runtime store independent of the management database.

Return the same generic 401 for credential failures. Never fall back to a
cookie or anonymous result. See [HTTP Message Signatures, replay considerations](https://www.rfc-editor.org/rfc/rfc9421.html#section-7.2.2)
for the rationale behind binding the request and checking nonces. This
custom header is specific to Broom.

## Recovery policy

Poll every 10 seconds with a 3-second deadline. Allow 60 seconds after
startup before counting misses. These are initial tuning values.

| Observation | Action |
| --- | --- |
| 200 or 503 with a valid detailed report | Reset the reachability counter. Alert on component failures. |
| 401, 403 or a summary without components | Suspend recovery. Check the key, transport, permissions and clock. |
| Other HTTP error or malformed response | Alert on a probe or protocol failure. Do not restart on this signal. |
| Three consecutive timeouts or connection failures | Ask the host supervisor to verify process state and local socket health. |

Only request a management restart after independent confirmation that
the process exited or is unresponsive. Suppress restarts during planned
maintenance. Let the supervisor enforce a five-minute cooldown and a
limit of two attempts per hour. Escalate further failures to an operator.
Never reboot the host or restart iSCSI automatically under this policy.

Record timestamps, result categories, component names and recovery decisions
in protected local logs. Exclude request headers, keys and raw response bodies.
