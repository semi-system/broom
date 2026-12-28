---
title: API v2 authentication
description: Choose between anonymous health checks, browser sessions and the local Watchdog credential.
permalink: /api/v2/authentication.html
date: 2026-12-28
last_modified_at: 2026-12-28
---

[API v2 draft](/api/v2/) | [Current v1 routes](/api/v1.html)

## Access matrix

| Request | Anonymous | Member | Owner | Watchdog alone |
| --- | --- | --- | --- | --- |
| Server health | Summary | Summary | Details | Details |
| Component health | 401 | 403 | Allowed | Allowed |
| List or read machines | 401 | Allowed | Allowed | 401 |
| Register a machine | 401 | 403 | Allowed | 401 |

Use the existing `broom_session` cookie for browser requests. A member is
a signed-in account without owner privileges. The draft does not issue
general-purpose API tokens.

## External monitoring

Send `GET /api/v2/health` without cookies or credentials. This returns
only the aggregate status. Do not distribute local Watchdog keys to
monitoring providers.

## Local Watchdog

`X-Broom-Watchdog` is reserved for **broom-watchdog**. Each read-only
health request has a fresh signature. The header never creates a session,
changes a user role or grants access to machine operations. A Watchdog
request does not require a working database.

The OpenAPI `apiKey` scheme identifies the header location. A static
key pasted into Swagger UI cannot generate these signatures. See the
[signing protocol](/architecture/watchdog.html#request-signing).

## Credential precedence

On either health route, verify the Watchdog header first if present.
Reject duplicate, invalid, expired or replayed headers with 401, even
when a valid cookie accompanies them. Never retry as a different identity.

Otherwise verify any supplied session cookie. Invalid sessions receive
401. With neither credential, only the summary is available. Check
permissions before looking up a component, so unauthorized callers
cannot enumerate services.

On all other operations, the Watchdog header has no authority. Apply
the operation's normal session checks. Redact both credentials from
logs and traces.
