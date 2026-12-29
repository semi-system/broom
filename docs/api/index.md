---
title: Broom API reference
description: Choose the management API for a running Broom server or review the next version.
permalink: /api/
date: 2026-12-28
last_modified_at: 2026-12-29
---

[Documentation](/docs/)

| Version | Status | Where to start |
| --- | --- | --- |
| [v1 overview](/api/v1/) | Current server | Browse the [route catalog](/api/v1.html) or inspect schemas on your server. |
| [v2 management API](/api/v2/) | Health available, Machines and API keys draft | Check server health or review draft management operations. |

## Which URL should I use?

Use the origin of your **Broom server** for API calls. This documentation
site only hosts reference pages. Sign in to the web admin and open
`/api-docs` on the same server for the interactive v1 reference. See the
[v2 guide](/api/v2/) to enable its interactive reference at `/v2/docs`.

The version labels organize this guide. Existing clients keep their original
paths, such as `GET /api/status`. Version 2 uses a version prefix
in requests.
