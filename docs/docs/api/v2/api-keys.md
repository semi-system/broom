---
title: API v2 keys and grants
description: API key issuance, permissions, source networks, and audit records.
permalink: /docs/api/v2/api-keys.html
redirect_from: /api/v2/api-keys.html
date: 2026-12-29
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Authentication](/docs/api/v2/authentication.html)

## Issue a key

Sign in as an Owner on the primary server. In the [server's Swagger UI](/docs/api/v2/#interactive-reference),
open **API Keys → Issue an API key** and use your browser session.
Leave Bearer authorization empty. If you send an Authorization header,
Broom uses it even when you have a valid session.

Send `POST /api/v2/api-keys` with `Content-Type: application/json`.
This example lets an inventory application list and read machines.
Replace `192.0.2.10/32` with the application's source address as seen by
Broom. If a proxy connects to Broom, Broom sees the proxy's address.

```json
{
  "name": "Inventory sync",
  "grants": ["machines:read"],
  "allowedCidrs": ["192.0.2.10/32"],
  "expiresAt": null
}
```

| Field | What to send |
| --- | --- |
| `name` | Required. A display name with at least one non-whitespace character. |
| `grants` | Optional list of [permission IDs](/docs/api/v2/permissions.html#permission-catalog). Omit it or send `[]` for no permissions. |
| `allowedCidrs` | Required. One or more IPv4 or IPv6 networks. Use `/32` for one IPv4 address or `/128` for one IPv6 address. |
| `expiresAt` | Required. Send a future timestamp with a time zone, such as `2030-01-01T00:00:00Z`, or `null` for no expiry. |

On `201 Created`, save two values from the JSON response.

- **`apiKey`** is the full credential. Save it in the application's secret store now.
  Broom stores a digest of the secret and cannot show it again.
- **`key.id`** is the public ID. Use it for metadata, updates and revocation.
  The `Location` header points to the metadata URL.

The response includes `Cache-Control: no-store`. If you lose the credential,
issue a replacement and revoke the lost key.

## Use a key

On the allowed host, load the full `apiKey` value into `BROOM_API_KEY`
from your secret store. Replace `broom.example` with your server's hostname.

```sh
curl -i -H "Authorization: Bearer $BROOM_API_KEY" https://broom.example/api/v2/machines
```

Expect `200 OK` with an `items` array. This key can read machines.
Listing keys requires a separate `api-keys:read` grant. Use your Owner
session for the management examples below.

The credential has the form `broom_v2_<keyId>.<secret>`. The server assigns
each key a public `keyId` encoded as 32 lowercase
hexadecimal characters. The secret is 32 random bytes encoded as 43
unpadded Base64URL characters.

A request needs an active key, a matching source network, and the grant
required by the operation. With a Bearer credential present, the server
makes the authorization decision using that credential alone. Invalid,
expired, or revoked keys receive `401`. A valid key with insufficient
permissions or a disallowed source receives `403`.

`allowedCidrs` accepts one or more IPv4 or IPv6 CIDRs. A request may come
from any listed network. Use `/32` or `/128` for a single IP address. To
allow every source in an address family, explicitly enter `0.0.0.0/0` or
`::/0`. Broom checks the direct peer address and ignores forwarded IP headers.

## Grant permissions

Use the [permission catalog](/docs/api/v2/permissions.html#permission-catalog).
For example, `machines:admin` includes `machines:read` and `machines:create`.
API key management has six independent grants. There is no `api-keys:admin`.

## Delegation

When key A issues key B, A is the parent and B is its child. If B issues
key C, both B and C are descendants of A. Revoking A disables all three.

A caller with `api-keys:create` can issue a key with a subset of its own
effective permissions. A key can see or manage only itself and its descendants.
Each child network must fit inside a parent network. A child cannot outlive
its parent. The same limits apply to updates, including edits to the caller's
own key. A key outside the caller's scope returns `404`.

Revocation and expiry invalidate descendants. Narrowing a parent policy
revokes child branches that no longer fit. Restoring the old policy does
not restore those branches.

## Manage and rotate keys

Replace `{keyId}` with the public ID. Send writes to the primary server.

| Method | Path | Permission | Result |
| --- | --- | --- | --- |
| GET | `/api/v2/api-keys` | `api-keys:read` | 200 with key metadata in `items`, including expired and revoked keys. |
| POST | `/api/v2/api-keys` | `api-keys:create` | 201 with metadata and the newly issued credential. |
| GET | `/api/v2/api-keys/{keyId}` | `api-keys:read` | 200 with key metadata. |
| PATCH | `/api/v2/api-keys/{keyId}` | `api-keys:update` | 200 with updated metadata. |
| POST | `/api/v2/api-keys/{keyId}/revoke` | `api-keys:revoke` | 204 after revocation, including on repeat requests. |
| GET | `/api/v2/api-keys/audit` | `api-keys:audit` | 200 with local events and a cursor. |
| POST | `/api/v2/api-keys/{keyId}/rotate` | `api-keys:rotate` | 201 with a new credential. Old access ends immediately. |
| POST | `/api/v2/api-keys/batch-revoke` | `api-keys:revoke` | 200 with direct revocation counts. |

### Update an active key

For example, send this JSON body to `PATCH /api/v2/api-keys/{keyId}` to
change the name and clear all permissions. The source networks and expiry
stay the same.

```json
{"name": "Inventory paused", "grants": []}
```

Supply at least one field. Each supplied list replaces the entire old list.
Use `{"expiresAt": null}` to remove an expiry if the parent policy permits it.
Broom checks the full update before saving it. Duplicate or unknown grants
return `400` and leave the key unchanged. Changes apply on the next request.

### Revoke one or more keys

Send `POST /api/v2/api-keys/{keyId}/revoke` with no body. Repeating it
with a still-authorized caller returns `204` and preserves the original time.

For a batch, send `POST /api/v2/api-keys/batch-revoke` with JSON.

```json
{
  "keyIds": [
    "87d200fba20540cb955bbaa02336fae4",
    "091b93081ebe42649539b4bf6a845f08"
  ]
}
```

Replace the examples with 1–100 distinct IDs. If any ID is invalid, unknown
or outside your scope, nothing changes. A response of
`{"revoked":1,"alreadyRevoked":1}` means one new direct revocation and one
previous direct revocation. Descendants lose access without being counted
unless you explicitly included them.

### Rotate an active key

**Plan for an immediate cutover.** Send
`POST /api/v2/api-keys/{keyId}/rotate` with no body. The caller needs
`api-keys:rotate` and must be able to grant the existing policy.
A key can rotate itself. The replacement keeps the same parent, name,
grants, networks and expiry. Rotation does not extend its lifetime.

On `201`, save the new `key.id` and one-time `apiKey`, update the application
and repeat an authorized request. The old credential and its descendants
have already lost access on the issuing server. Reissue any needed children.
Other nodes receive the change through normal replication.

If you lose the response, use an independent authorized session to inspect
the audit trail. Match the `rotate` and `issue` events by `requestId`.
Revoke any replacement you cannot retrieve and issue a fresh key.
For an overlap period, issue a separate key from the parent or an Owner
session, switch clients, then revoke the old ID manually.

### Troubleshoot a request

| HTTP status | What to check |
| --- | --- |
| 400 | Check the ID format, field names, grants, CIDRs and expiry. |
| 401 | Check the full Bearer value and whether the key or an ancestor expired or was revoked. |
| 403 | For `https_required`, switch to HTTPS. For `forbidden`, check the grant, direct peer IP and delegation limits. |
| 404 | The ID is unknown or outside the calling key's scope. |
| 409 | Check that the server accepts writes. Only active keys can be updated or rotated. |

See [API errors](/docs/api/v2/errors.html) for size and content-type limits.

## Audit and last use

For authorized requests, Broom logs the caller, peer address, method, route and response status.
Key metadata includes the issuer and `parentKeyId` (null for account-issued
keys). Use `status` to check whether a key is active. A descendant can
have `status: revoked` with a null `revokedAt` when an ancestor was revoked.
Each server records its own `lastUsedAt` after authorization.


### Find an API call or change

Use **Logs** to search recent server messages by public key ID. For stored
history, use an Owner session or a caller with `api-keys:audit`. Query
the server that handled the request. Each node keeps its own history.

```text
GET /api/v2/api-keys/audit?keyId=87d200fba20540cb955bbaa02336fae4&limit=50
```

The ID matches the caller or the target. A Bearer caller sees only records
within its own branch. Inspect `authResult`, `authorizationResult` and
`statusCode` to distinguish a failed login from a denied operation or a
business error. Unverified credentials are never attributed to a caller.

- Filter by `actor`, `action`, `result` (`success` or `failure`) or `statusCode`.
- Use inclusive RFC 3339 timestamps for `from` and `to`.
- Read `items` newest first. Keep the filters and pass `nextCursor` as
  `cursor` until it is null. The default page size is 50, maximum 200.
- A `request` records a call. Match its `requestId` to any `issue`, `update`,
  `revoke`, `batchRevoke`, `rotate` or `cascade` changes. A policy update
  includes the changed fields and their previous and new values.

If recording a request fails, the server logs a warning and keeps the
ordinary request result. A key change requires its change record to commit
in the same transaction. If that fails, the server rolls back and returns
`500`. A failure writing the separate request summary cannot undo a commit.

### Set audit retention

Set `BROOM_API_AUDIT_RETENTION_DAYS=30` in the management service environment
on each relevant server and restart to keep 30 days. The default is **90 days**.
Invalid values, including zero and negative numbers, trigger a warning and
use the default. Cleanup runs at startup and hourly in batches. Shortening
the period can permanently remove old history on the next restart.

## Storage and failover

Key policies, revocations and BLAKE3 digests of the decoded secrets use
shared configuration. Send changes to the primary. Usage timestamps stay
local so reads do not replicate a change on every request.
