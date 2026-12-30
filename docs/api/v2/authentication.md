---
title: API v2 authentication
description: Access public health reports, use browser sessions, and review draft API key access.
permalink: /api/v2/authentication.html
date: 2026-12-28
last_modified_at: 2026-12-30
---

[API v2 draft](/api/v2/) | [Current v1 routes](/api/v1.html)

The [shared permission design](/api/v2/permissions.html) describes how
accounts inherit permissions from roles and API keys receive grants directly.
The following matrix covers the current OpenAPI draft.

## Access matrix

| Request | Anonymous | Member session | Owner session | API key |
| --- | --- | --- | --- | --- |
| Server health | Full report | Full report | Full report | Full report |
| List or read machines (draft) | 401 | Allowed | Allowed | Allowed with `machines:read` |
| Register a machine (draft) | 401 | 403 | Allowed | Owner session required |
| Manage API keys (draft) | 401 | 403 | Allowed | Owner session required |

Use the existing `broom_session` cookie for browser requests. A member is
a signed-in account without owner privileges. The [API key draft](/api/v2/api-keys.html)
describes Bearer authentication for the two v2 Machines reads, including
source restrictions and credential precedence. HTTPS is required for
session, Bearer, and anonymous requests.

## Health requests

Every caller receives the same report from `GET /api/v2/health`.
Session cookies do not affect the result.

Redact session cookies and Authorization headers from logs and traces.
