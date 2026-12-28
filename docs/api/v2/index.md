---
title: Broom API v2 draft
description: Review the proposed health checks, Watchdog access and machine management operations.
permalink: /api/v2/
redirect_from: /api/v2.html
date: 2026-12-28
last_modified_at: 2026-12-28
---

[All APIs](/api/) | [Current v1 routes](/api/v1.html)

**Design draft.** No v2 routes are mounted in the running server.
Use [v1](/api/v1.html) for an installed system. The
[OpenAPI contract](https://github.com/semi-system/broom/blob/main/api/v2/openapi.yaml)
defines the proposed requests, responses and examples.

## Choose a task

| Task | Request | Access |
| --- | --- | --- |
| [Check the server](/api/v2/health.html) | `GET /api/v2/health` | Public summary. Owners and Watchdog receive details. |
| [Check one service](/api/v2/health.html#check-one-component) | `GET /api/v2/health/{component}` | Owner or Watchdog |
| [List registrations](/api/v2/machines.html#page-through-registrations) | `GET /api/v2/machines` | Signed-in account |
| [Read a registration](/api/v2/machines.html) | `GET /api/v2/machines/{id}` | Signed-in account |
| [Register a machine](/api/v2/machines.html#register-a-machine) | `POST /api/v2/machines` | Owner |

## Design guides

- [Conventions](/api/v2/conventions.html) covers URLs, JSON fields and pagination.
- [Authentication](/api/v2/authentication.html) explains session and Watchdog credentials.
- [Errors](/api/v2/errors.html) distinguishes failed requests from negative health results.
- [Watchdog architecture](/architecture/watchdog.html) describes signing, key rotation and recovery boundaries.
