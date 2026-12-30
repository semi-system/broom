---
title: API v2 machines
description: Review the proposed machine management endpoints and their request and response formats.
permalink: /docs/api/v2/machines.html
redirect_from: /api/v2/machines.html
date: 2026-12-28
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Current v1 routes](/docs/api/v1.html)

The machine API is a draft. Listing and reading registrations support a
browser session or an [API key](/docs/api/v2/api-keys.html) with `machines:read`
from an allowed source. Registration requires an Owner session.

| Method | Path | Account | Success |
| --- | --- | --- | --- |
| GET | `/api/v2/machines` | Session or API key with `machines:read` | 200 with a page |
| GET | `/api/v2/machines/{id}` | Session or API key with `machines:read` | 200 with a machine |
| POST | `/api/v2/machines` | Owner session | 201 with the created machine |

## Register a machine

Send `POST /api/v2/machines` with `Content-Type: application/json`.

```json
{
  "mac": "02:00:00:00:00:2A",
  "hostname": "PC-42"
}
```

Only the MAC is required. Omit the hostname or reserved IPv4 address to
leave it unassigned. A successful response includes
`Location: /api/v2/machines/42` and the registered resource.

```json
{
  "id": 42,
  "mac": "02:00:00:00:00:2a",
  "hostname": "PC-42",
  "ip": null
}
```

Use the Location path with GET to read the registration again. The IP field
describes a reservation, so it can be null even when the PC has a DHCP lease.

## Page through registrations

Start with `GET /api/v2/machines?limit=50`. The server returns an `items`
array in ascending ID order. If `nextAfter` is 42, the next request is
`GET /api/v2/machines?limit=50&after=42`. Stop when `nextAfter` is null.
The page size defaults to 50 and accepts 1 through 200.

See [error codes](/docs/api/v2/errors.html) for conflicts and request validation.
