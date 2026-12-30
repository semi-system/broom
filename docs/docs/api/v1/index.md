---
title: Broom API v1 overview
description: Identify the API used by current Broom servers and find the reference for your installed release.
permalink: /docs/api/v1/
redirect_from: /api/v1/
date: 2026-12-28
last_modified_at: 2026-12-30
---

[All APIs](/docs/api/) | [v1 route catalog](/docs/api/v1.html) | [v2](/docs/api/v2/)

**v1 is the API used by the current Broom web admin.** The name was
introduced when work began on v2. Existing clients keep their original
URLs. For example, use `GET /api/status` to read machine status.
There is no `/api/v1/` prefix on the server.

## Find the reference for your server

Browse the [route catalog](/docs/api/v1.html) to find an operation by feature.
For the exact request fields, responses and permissions in your installed
release, sign in to the web admin and open either path on the same server.

| Path | Reference |
| --- | --- |
| `/api-docs` | Interactive Swagger UI |
| `/api/openapi.json` | OpenAPI document for the running release |

The server generates the v1 document from Rust handler annotations and
access rules. [API v2](/docs/api/v2/) uses a separate OpenAPI contract.
Use the [v2 guide](/docs/api/v2/) for health checks, machine registrations
and API key management. Existing v1 clients can continue using their current URLs.
