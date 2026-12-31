---
title: API v2 conventions
description: Build requests, follow resource URLs and read paginated JSON responses.
permalink: /docs/api/v2/conventions.html
redirect_from: /api/v2/conventions.html
date: 2026-12-28
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Current v1 routes](/docs/api/v1.html)

## URLs and versions

Prefer HTTPS for v2 requests. The server requires HTTPS for protected
operations while Broom has it enabled and listening. The OpenAPI server URL is `/` and every
path includes `/api/v2`. For example, an SDK configured with the origin
`https://broom.example` should call `https://broom.example/api/v2/machines`.
Adding the prefix to the origin as well would duplicate it.

Existing v1 URLs remain unchanged. The major version is in the path.
The contract's `info.version` tracks draft and release revisions.
Keep operation IDs stable because generated clients can use them as method names.

## Requests and responses

- Send JSON request bodies with `Content-Type: application/json`. Use the
  field names and casing in the schema. Do not send server-assigned IDs on create.
- A missing property and an explicit `null` can have different meanings.
  Check the operation's required and nullable fields. Registration treats a
  missing or null IP as unassigned.
- For a successful creation, use the returned resource and the `Location`
  header. Resolve a relative Location against the request URL.
- Inspect the HTTP status before decoding the body. Health checks use
  a [health result](/docs/api/v2/health.html) for both 200 and 503.

## Collections

For machine lists, follow `nextAfter` until it is null. Treat IDs as
identifiers, without assuming they are consecutive. Never infer the next
page from the number of rows. Each page reflects current data.

## Compatibility

After release, preserve required inputs, existing field meanings and operation
IDs within the major version. Clients should ignore unfamiliar optional response
fields where the schema allows them. Review changes to enums and closed objects
for compatibility before release.
