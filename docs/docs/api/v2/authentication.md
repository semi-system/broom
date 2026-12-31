---
title: API v2 authentication
description: Access public health reports, use browser sessions, and authenticate with API keys.
permalink: /docs/api/v2/authentication.html
redirect_from: /api/v2/authentication.html
date: 2026-12-28
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Current v1 routes](/docs/api/v1.html)

## Public requests

Health checks accept HTTP and HTTPS and ignore credentials. Send no cookies
or tokens.

## Authenticated requests

Protected operations require HTTPS while Broom has it enabled and listening.
A plain HTTP request then returns `403 https_required`. If HTTPS is off or
the listener failed to start, HTTP uses the same authentication and permission
checks. Prefer HTTPS whenever available. Use one of the following headers.

- API key — `Authorization: Bearer <api-key>`
- Browser session — `Cookie: broom_session=<session-id>`

Use the entire `apiKey` value from [issuance](/docs/api/v2/api-keys.html#issue-a-key)
as the Bearer token. Send exactly one Authorization header when using a key.
If both credentials are present, Broom uses the Authorization header. Invalid credentials
return `401` without falling back to the cookie. Do not log either header.

## Required permissions

Accounts inherit [permissions](/docs/api/v2/permissions.html) from their roles.
Keys have explicit grants. Both pass the same permission check.
Owners have all permissions. A missing permission returns `403 forbidden`.

| Operation | Permission |
| --- | --- |
| List or read machines | `machines:read` |
| Register a machine | `machines:create` |
| List keys or read metadata | `api-keys:read` |
| Issue a key | `api-keys:create` |
| Edit a key | `api-keys:update` |
| Revoke one or more keys | `api-keys:revoke` |
| Rotate an active key | `api-keys:rotate` |
| Search local audit events | `api-keys:audit` |

Keys also require a matching source network and a valid delegation chain.
See [delegation rules](/docs/api/v2/api-keys.html#delegation).
