---
title: API v2 authentication
description: Access public health reports, use browser sessions, and review draft API key access.
permalink: /docs/api/v2/authentication.html
redirect_from: /api/v2/authentication.html
date: 2026-12-28
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Current v1 routes](/docs/api/v1.html)

The [shared permission design](/docs/api/v2/permissions.html) describes how
accounts inherit permissions from roles and API keys receive grants directly.
The following matrix covers the current OpenAPI draft.

## Access matrix

| Request | Anonymous | Member session | Owner session | API key |
| --- | --- | --- | --- | --- |
| Component health | Status only | Status only | Status only | Status only |
| Server health | Full report | Full report | Full report | Full report |
| List or read machines (draft) | 401 | Allowed | Allowed | Allowed with `machines:read` |
| Register a machine (draft) | 401 | 403 | Allowed | Owner session required |
| Manage API keys (draft) | 401 | 403 | Allowed | Owner session required |

Use the existing `broom_session` cookie for browser requests. A member is
a signed-in account without owner privileges. The [API key draft](/docs/api/v2/api-keys.html)
describes Bearer authentication for the two v2 Machines reads, including
source restrictions and credential precedence. Send session cookies and Bearer
tokens only over HTTPS.

## Health requests

Use HTTP or HTTPS without credentials for public health checks.
Every caller receives the same report from `GET /api/v2/health`.
Individual checks such as `GET /api/v2/health/dns` return only the component
status. Session cookies do not affect either response.

Redact session cookies and Authorization headers from logs and traces.
