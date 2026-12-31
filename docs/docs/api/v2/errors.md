---
title: API v2 errors
description: Interpret HTTP statuses and stable JSON error codes in the management API.
permalink: /docs/api/v2/errors.html
redirect_from: /api/v2/errors.html
date: 2026-12-28
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Current v1 routes](/docs/api/v1.html)

A rejected request returns a JSON object with a stable `code` and a
human-readable `message`. For example, a registration conflict returns
HTTP 409.

```json
{
  "code": "conflict",
  "message": "Resource conflict"
}
```

| HTTP | Code | Client action |
| --- | --- | --- |
| 400 | `invalid_request` | Check the request fields, ID and pagination bounds. |
| 401 | `unauthorized` | Sign in or supply a valid API key on an operation that accepts it. |
| 403 | `https_required` | Connect over HTTPS when Broom has it enabled and listening. |
| 403 | `forbidden` | Check the session's access or the key's grant and allowed source network. |
| 404 | `not_found` | Check the ID and whether the key is visible to the caller. |
| 409 | `conflict` | Check the primary server role, registration conflicts or inactive key status. |
| 413 | `too_large` | Reduce the request size. Machine registration, key issuance, batch revocation and key updates accept up to 2 MiB. |
| 415 | `unsupported_media_type` | Send a JSON body with the appropriate content type. |
| 500 | `internal_error` | Inspect protected server logs. A failed change audit rolls back the key change. Avoid automatic retries of writes. |

Branch on the status and code. Message wording can change. Never expose
raw database errors, credentials, host paths or stack traces in an error.

## Health responses

HTTP 503 from an aggregate or individual health check carries a [health result](/docs/api/v2/health.html).
The server completed the check and reported a problem. HTTP 200 also carries
a health result. A connection failure has no HTTP status.
Track these outcomes separately.
