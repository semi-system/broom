---
title: Broom API reference
description: Choose the management API for a running Broom server or review the next version.
permalink: /api/
date: 2026-12-28
last_modified_at: 2026-12-28
---

[Documentation](/docs/)

| Version | Status | Where to start |
| --- | --- | --- |
| [v1 route catalog](/api/v1.html) | Current server | Look up HTTP methods and paths by feature, then inspect schemas on your server. |
| [v2 management API](/api/v2.html) | Design draft | Review machine registration, lookup, pagination and errors. |

## Which URL should I use?

Use the origin of your **Broom server** for API calls. This documentation
site only hosts reference pages. Sign in to the web admin and open
`/api-docs` on the same server for the interactive v1 reference.

The version labels organize this guide. Existing clients keep their original
paths, such as `GET /api/status`. Only the v2 draft uses a version prefix
in requests.
