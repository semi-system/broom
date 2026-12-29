---
title: API v2 authentication
description: Access public health summaries and use browser sessions for protected operations.
permalink: /api/v2/authentication.html
date: 2026-12-28
last_modified_at: 2026-12-28
---

[API v2 draft](/api/v2/) | [Current v1 routes](/api/v1.html)

## Access matrix

| Request | Anonymous | Member | Owner |
| --- | --- | --- | --- | --- |
| Server health | Summary | Summary | Details |
| Component health | 401 | 403 | Allowed |
| List or read machines | 401 | Allowed | Allowed |
| Register a machine | 401 | 403 | Allowed |

Use the existing `broom_session` cookie for browser requests. A member is
a signed-in account without owner privileges. The draft does not issue
general-purpose API tokens.

## Health requests

Send `GET /api/v2/health` without a cookie to read the aggregate status.
An invalid session returns 401. For component requests, check the session
and owner role before looking up the component name. Missing or invalid
sessions return 401. Signed-in members receive 403.

Redact session cookies from logs and traces.
