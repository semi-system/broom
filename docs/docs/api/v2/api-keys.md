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

For the first key, sign in as an Owner and send `POST /api/v2/api-keys`.
Give each application a key with its own [permissions](/docs/api/v2/permissions.html),
source networks and expiry. This example allows machine queries.

```json
{
  "name": "Inventory sync",
  "grants": ["machines:read"],
  "allowedCidrs": ["192.0.2.0/24", "2001:db8:1::/64"],
  "expiresAt": null
}
```

Supply `name`, `allowedCidrs` and `expiresAt`. Omitting `grants` creates
a key with no permissions. Issuance returns `201 Created`, a `Location`
header pointing to the key metadata, and a body containing `{key, apiKey}`
with `Cache-Control: no-store`. `key` contains metadata and `apiKey` contains
the complete credential. Copy the credential from this response and keep
it in the application's secret storage. The server saves only its digest.
List and detail responses expose metadata.

## Grant permissions

Each key stores its own `grants` array using the same `Permissions` type
as account roles. See [shared permissions](/docs/api/v2/permissions.html).
A resource's `admin` grant covers every action on that resource.

New permissions require explicit grants. Send `{"grants": []}` in a
`PATCH` to clear access. Reject duplicate or unknown grants
with `400`. Validate the entire update before saving it. The next request
uses the updated grants.

## Use a key

Use this header for the credential. Prefer HTTPS.

```http
Authorization: Bearer broom_v2_<keyId>.<secret>
```

The public `keyId` is a server-assigned identifier encoded as 32 lowercase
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

## Delegation

A caller with `api-keys:create` can issue a key with a subset of its own
effective permissions. A key can see or manage only itself and its descendants.
Each child network must fit inside a parent network. A child cannot outlive
its parent. The same limits apply to updates, including edits to the caller's
own key. A key outside the caller's scope returns `404`.

Revocation and expiry invalidate descendants. Narrowing a parent policy
revokes child branches that no longer fit. Restoring the old policy does
not restore those branches.

## Manage and rotate keys

Both authentication methods use the [same permissions](/docs/api/v2/authentication.html).

| Method | Path | Result |
| --- | --- | --- |
| GET | `/api/v2/api-keys` | 200 with key metadata in `items`, including expired and revoked keys. |
| POST | `/api/v2/api-keys` | 201 with metadata and the newly issued credential. |
| GET | `/api/v2/api-keys/{keyId}` | 200 with key metadata. |
| PATCH | `/api/v2/api-keys/{keyId}` | 200 with updated metadata. |
| POST | `/api/v2/api-keys/{keyId}/revoke` | 204 after revocation, including on repeat requests. |

`PATCH` leaves omitted fields unchanged and replaces any supplied CIDR or
grant list. Assign a timestamp with an explicit offset to set an expiry,
or send `"expiresAt": null` to remove it. Expired or revoked keys return
`409` on update. To rotate a key, issue a replacement, switch the
application to it, and revoke the old key. Revocation applies to subsequent
authorization checks and retains the key's metadata.

## Audit and last use

Broom logs the caller, peer address, method, route and response status.
Key metadata includes the issuer and `parentKeyId` (null for account-issued
keys). Each server records its own `lastUsedAt` after authorization.

## Storage and failover

Key policies, revocations and BLAKE3 digests of the decoded secrets use
shared configuration. Send changes to the primary. Usage timestamps stay
local so reads do not replicate a change on every request.
