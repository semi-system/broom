---
title: Broom API reference
description: Compare API versions and find the Swagger UI on your Broom server.
permalink: /docs/api/
redirect_from: /api/
date: 2026-12-28
last_modified_at: 2026-12-30
---

[Documentation](/docs/)

**Use [API v2](/docs/api/v2/) for external integrations.** It provides full
OpenAPI support. [Browse the v2 reference in Scalar](/docs/api/v2/reference/).
[Health checks](/docs/api/v2/health.html) are available now.
Check your installed version for machine registration and API key support.

We designed v1 for the Broom web admin panel, not for external services.
The panel still uses v1, and we're gradually moving it to v2.
Once v2 is stable, we'll begin phasing out v1.

## Where do I send requests?

Send requests to your Broom server over HTTPS. Public v2 health checks
also support HTTP. Replace `broom.example`
with your server's hostname in the examples below.

| Version | Example request | Swagger UI |
| --- | --- | --- |
| [v2](/docs/api/v2/) | `GET https://broom.example/api/v2/health` | `/v2/docs` |
| [v1](/docs/api/v1/) | `GET https://broom.example/api/status` | `/api-docs` |

To open Swagger UI, sign in to the web admin and visit the path above on
the same server. For v2, [enable Swagger UI](/docs/api/v2/#interactive-reference)
first. You can also browse the [v1 route catalog](/docs/api/v1.html) here.
