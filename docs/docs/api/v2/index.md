---
title: Broom API v2
description: Check health, register machines and manage API keys.
permalink: /docs/api/v2/
redirect_from: [/api/v2/, /api/v2.html, /docs/api/v2.html]
date: 2026-12-28
last_modified_at: 2026-12-30
---

[All APIs](/docs/api/) | [Current v1 routes](/docs/api/v1.html)

**[Browse the API reference in Scalar](/docs/api/v2/reference/)**

Public health checks support HTTP and HTTPS. Protected requests require HTTPS
while Broom has it enabled and listening.

Download a complete OpenAPI document in [YAML](/docs/api/v2/openapi.yaml) or
[JSON](/docs/api/v2/openapi.json). Either file works on its own.


## Check a running server

Replace `broom.example` with your server hostname. No sign-in is needed.

```sh
curl -i https://broom.example/api/v2/health
curl -i http://broom.example/api/v2/health/https
```

Read the JSON even on HTTP 200. An optional failure returns `degraded`.
See [monitoring and recovery](/docs/api/v2/health.html#monitoring-and-recovery)
for alert thresholds and a shell check.

## Interactive reference

To enable interactive v2 documentation, set `BROOM_API_DOCS=1` in the
management service's environment and restart it. Sign in to the web admin
and open `/v2/docs` on the server’s origin. The Swagger page and its YAML at
`/v2/docs/openapi.yaml` are disabled by default and require a session when
enabled. Health is public with either setting.

## Available health checks

| Task | Request | Access |
| --- | --- | --- |
| [Check the server](/docs/api/v2/health.html) | `GET /api/v2/health` | Public overall status and component results. |
| [Check one component](/docs/api/v2/health.html#individual-component-checks) | `GET /api/v2/health/dns` (example) | Public status for one component. |

## Authenticated operations

Use a [Bearer token or session cookie](/docs/api/v2/authentication.html).

| Task | Request | Access |
| --- | --- | --- |
| [List registrations](/docs/api/v2/machines.html#page-through-registrations) | `GET /api/v2/machines` | `machines:read` |
| [Read a registration](/docs/api/v2/machines.html) | `GET /api/v2/machines/{id}` | `machines:read` |
| [Register a machine](/docs/api/v2/machines.html#register-a-machine) | `POST /api/v2/machines` | `machines:create` |
| [Issue a key](/docs/api/v2/api-keys.html#issue-a-key) | `POST /api/v2/api-keys` | `api-keys:create` |
| [List keys](/docs/api/v2/api-keys.html#manage-and-rotate-keys) | `GET /api/v2/api-keys` | `api-keys:read` |
| [Read key metadata](/docs/api/v2/api-keys.html#audit-and-last-use) | `GET /api/v2/api-keys/{keyId}` | `api-keys:read` |
| [Update a key](/docs/api/v2/api-keys.html#update-an-active-key) | `PATCH /api/v2/api-keys/{keyId}` | `api-keys:update` |
| [Revoke a key](/docs/api/v2/api-keys.html#revoke-one-or-more-keys) | `POST /api/v2/api-keys/{keyId}/revoke` | `api-keys:revoke` |
| [Search audit history](/docs/api/v2/api-keys.html#find-an-api-call-or-change) | `GET /api/v2/api-keys/audit` | `api-keys:audit` |
| [Rotate a key](/docs/api/v2/api-keys.html#rotate-an-active-key) | `POST /api/v2/api-keys/{keyId}/rotate` | `api-keys:rotate` |
| [Revoke multiple keys](/docs/api/v2/api-keys.html#revoke-one-or-more-keys) | `POST /api/v2/api-keys/batch-revoke` | `api-keys:revoke` |

## Design guides

- [Conventions](/docs/api/v2/conventions.html) covers URLs, JSON fields and pagination.
- [Authentication](/docs/api/v2/authentication.html) explains session and Bearer access.
- [Permissions](/docs/api/v2/permissions.html) maps v1 capabilities to shared v2 permissions.
- [API keys](/docs/api/v2/api-keys.html) covers per-key grants, issuance, source networks, and audit records.
- [Errors](/docs/api/v2/errors.html) distinguishes failed requests from negative health results.
