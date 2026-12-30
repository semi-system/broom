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
API key management has four independent grants. There is no `api-keys:admin`.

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

### Rotate without disabling the replacement

1. Issue the replacement from an Owner session or from the old key's parent.
   A replacement issued by the old key would be revoked along with it.
2. Switch the application to the new credential and verify an authorized request.
3. Using the Owner session or an authorized parent, send
   `POST /api/v2/api-keys/{keyId}/revoke` with the **old** ID and no body.
   A successful response is `204 No Content`. Repeating the request with
   the same authorized session also returns `204`.

### Troubleshoot a request

| HTTP status | What to check |
| --- | --- |
| 400 | Check the ID format, field names, grants, CIDRs and expiry. |
| 401 | Check the full Bearer value and whether the key or an ancestor expired or was revoked. |
| 403 | For `https_required`, switch to HTTPS. For `forbidden`, check the grant, direct peer IP and delegation limits. |
| 404 | The ID is unknown or outside the calling key's scope. |
| 409 | Check that the server accepts writes. Only active keys can be updated. |

See [API errors](/docs/api/v2/errors.html) for size and content-type limits.

## Audit and last use

For authorized requests, Broom logs the caller, peer address, method, route and response status.
Key metadata includes the issuer and `parentKeyId` (null for account-issued
keys). Use `status` to check whether a key is active. A descendant can
have `status: revoked` with a null `revokedAt` when an ancestor was revoked.
Each server records its own `lastUsedAt` after authorization.

## Storage and failover

Key policies, revocations and BLAKE3 digests of the decoded secrets use
shared configuration. Send changes to the primary. Usage timestamps stay
local so reads do not replicate a change on every request.
