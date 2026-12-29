---
title: API v2 authentication
description: Access public health reports and use browser sessions for protected operations.
permalink: /api/v2/authentication.html
date: 2026-12-28
last_modified_at: 2026-12-28
---

[API v2 draft](/api/v2/) | [Current v1 routes](/api/v1.html)

## Access matrix

| Request | Anonymous | Member | Owner |
| --- | --- | --- | --- | --- |
| Server health | Full report | Full report | Full report |
| List or read machines | 401 | Allowed | Allowed |
| Register a machine | 401 | 403 | Allowed |

Use the existing `broom_session` cookie for browser requests. A member is
a signed-in account without owner privileges. The draft does not issue
general-purpose API tokens.

## Health requests

Every caller receives the same report from `GET /api/v2/health`.
Session cookies do not affect the result.

Redact session cookies from logs and traces.
