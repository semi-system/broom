---
title: API v2 errors
description: Interpret HTTP statuses and stable JSON error codes in the management API.
permalink: /api/v2/errors.html
date: 2026-12-28
last_modified_at: 2026-12-29
---

[API v2 draft](/api/v2/) | [Current v1 routes](/api/v1.html)

A rejected request returns a JSON object with a stable `code` and a
human-readable `message`. For example, a registration conflict returns
HTTP 409.

```json
{
  "code": "conflict",
  "message": "MAC, hostname or IP already in use"
}
```

| HTTP | Code | Client action |
| --- | --- | --- |
| 400 | `invalid_request` | Check the request fields, ID and pagination bounds. |
| 401 | `unauthorized` | Sign in or supply a valid API key on an operation that accepts it. |
| 403 | `forbidden` | Check the session's access or the key's grant and allowed source network. |
| 404 | `not_found` | Check the machine, key, or grant set ID. |
| 409 | `conflict` | Resolve a conflicting registration or lease, replace an inactive key, or clear a grant set's active key assignments. |
| 413 | `too_large` | Reduce the request size. Machine registration accepts up to 2 MiB. |
| 415 | `unsupported_media_type` | Send a JSON body with the appropriate content type. |
| 500 | `internal_error` | Inspect protected server logs. Avoid automatic retries of writes. |

Branch on the status and code. Message wording can change. Never expose
raw database errors, credentials, host paths or stack traces in an error.

## Health responses

HTTP 503 from `GET /api/v2/health` carries a [health result](/api/v2/health.html).
The server completed the check and reported a problem. HTTP 500 means
it could not produce a result. A connection failure has no HTTP status.
Track these outcomes separately.
