---
title: Broom API v2
description: Use the public health check and review draft machine management and API key operations.
permalink: /docs/api/v2/
redirect_from: [/api/v2/, /api/v2.html, /docs/api/v2.html]
date: 2026-12-28
last_modified_at: 2026-12-30
---

[All APIs](/docs/api/) | [Current v1 routes](/docs/api/v1.html)

**[Browse the API reference in Scalar](/docs/api/v2/reference/)**

Public health checks support HTTP and HTTPS. All other v2 requests require HTTPS.

Health is available in the management server. V2 machine management and
API keys are design drafts. Use [v1](/docs/api/v1.html) for machine requests
on an installed system. The [v2 OpenAPI contract](/docs/api/v2/openapi.yaml)
covers both the health checks and the draft operations.

## Check a running server

Replace `broom.example` with your server hostname. No sign-in is needed.

```sh
curl -i https://broom.example/api/v2/health
curl -i http://broom.example/api/v2/health/https
```

## Interactive reference

To enable interactive v2 documentation, set `BROOM_V2_DOCS=1` in the
management service's environment and restart it. Sign in to the web admin
and open `/v2/docs` on the server’s HTTPS origin. The Swagger page and its YAML at
`/v2/docs/openapi.yaml` are disabled by default and require a session when
enabled. Health is public with either setting.

## Available health checks

| Task | Request | Access |
| --- | --- | --- |
| [Check the server](/docs/api/v2/health.html) | `GET /api/v2/health` | Public overall status and component results. |
| [Check one component](/docs/api/v2/health.html#individual-component-checks) | `GET /api/v2/health/dns` (example) | Public status for one component. |

## Draft operations

These operations appear in Swagger UI but are unavailable on the management server.

| Task | Request | Access |
| --- | --- | --- |
| [List registrations](/docs/api/v2/machines.html#page-through-registrations) | `GET /api/v2/machines` | Session or API key with `machines:read` |
| [Read a registration](/docs/api/v2/machines.html) | `GET /api/v2/machines/{id}` | Session or API key with `machines:read` |
| [Register a machine](/docs/api/v2/machines.html#register-a-machine) | `POST /api/v2/machines` | Owner session |
| [Manage API keys](/docs/api/v2/api-keys.html#manage-and-rotate-keys) | `/api/v2/api-keys` | Owner session |

## Design guides

- [Conventions](/docs/api/v2/conventions.html) covers URLs, JSON fields and pagination.
- [Authentication](/docs/api/v2/authentication.html) explains session and draft Bearer access.
- [Permissions](/docs/api/v2/permissions.html) maps v1 capabilities to shared v2 permissions.
- [API keys](/docs/api/v2/api-keys.html) covers per-key grants, issuance, source networks, and audit records.
- [Errors](/docs/api/v2/errors.html) distinguishes failed requests from negative health results.
