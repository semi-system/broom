---
title: Broom API v2 draft
description: Use the public health check and review proposed machine management operations.
permalink: /api/v2/
redirect_from: /api/v2.html
date: 2026-12-28
last_modified_at: 2026-12-29
---

[All APIs](/api/) | [Current v1 routes](/api/v1.html)

Health is available in the management server. Machine management in v2
is a design draft. Use [v1](/api/v1.html) for machine requests on an
installed system. The [v2 OpenAPI contract](https://github.com/semi-system/broom/blob/main/api/v2/openapi.yaml)
covers both.

To enable interactive v2 documentation, set `BROOM_V2_DOCS=1` in the
management service's environment and restart it. Sign in to the web admin
and open `/v2/docs` on the same server. The Swagger page and its YAML at
`/v2/docs/openapi.yaml` are disabled by default and require a session when
enabled. Health is public with either setting.

## Choose a task

| Task | Request | Access |
| --- | --- | --- |
| [Check the server](/api/v2/health.html) | `GET /api/v2/health` | Public overall status and component results. |
| [List registrations](/api/v2/machines.html#page-through-registrations) | `GET /api/v2/machines` | Signed-in account |
| [Read a registration](/api/v2/machines.html) | `GET /api/v2/machines/{id}` | Signed-in account |
| [Register a machine](/api/v2/machines.html#register-a-machine) | `POST /api/v2/machines` | Owner |

## Design guides

- [Conventions](/api/v2/conventions.html) covers URLs, JSON fields and pagination.
- [Authentication](/api/v2/authentication.html) explains session access.
- [Errors](/api/v2/errors.html) distinguishes failed requests from negative health results.
