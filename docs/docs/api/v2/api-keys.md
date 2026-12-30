---
title: API v2 keys and grants
description: Draft API key issuance, permissions, source networks, and audit records.
permalink: /docs/api/v2/api-keys.html
redirect_from: /api/v2/api-keys.html
date: 2026-12-29
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Authentication](/docs/api/v2/authentication.html)

**Design draft.** API key management and Bearer access to v2 Machines are
planned operations. Public health checks are available on the running
management server.

## Issue a key

An Owner signs in to the web admin and sends `POST /api/v2/api-keys`.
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
as account roles. The current OpenAPI draft accepts only `machines:read`
for listing and reading registrations. The [shared permission design](/docs/api/v2/permissions.html)
also specifies independent `machines:wake` and `machines:power` permissions
for planned commands.

New permissions require explicit grants. Send `{"grants": []}` in a
`PATCH` to clear access. Reject duplicate, unknown or ineligible grants
with `400`. Validate the entire update before saving it. The next request
uses the updated grants.

## Use a key

Send the credential over HTTPS:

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
`::/0`. Use the connection's peer IP by default. A forwarded client IP
can be used for authorization only when Broom is explicitly configured
to trust the proxy that supplied it.

## Manage and rotate keys

All operations in this table require an Owner browser session.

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

Record the time, `keyId`, source IP, operation name, and final HTTP status
for every authorized key request, including requests that end in a
business error. Record denied requests separately. Record the acting
Owner for key management changes. Keep credentials, authentication
headers, query strings, and request bodies out of the logs.

The management panel reads `lastUsedAt` from the API key metadata and
formats it in the browser's time zone. Update it when a request is
authorized. A never-used key returns null, and a denied request leaves the
timestamp unchanged. The server may keep the latest value in memory and
batch database updates to limit write load. An abrupt restart can lose
recent updates that had not yet been persisted.

## Storage and failover

Store key records in replicated configuration alongside accounts and roles.
Replicate the public ID, name, grants, allowed CIDRs, creation time, creator,
expiry, revocation time and BLAKE3 digest of the decoded secret. Look up
the record by public ID before verifying the secret. Apply changes to a
record atomically and replicate revocations so a failover retains them.
Derive status from revocation and expiry, with revocation taking precedence.

Keep `lastUsedAt` local to each server so an API request does not trigger
configuration replication. Report the latest authorized use on that server.
Persist timestamps monotonically and write audit events to the server log.
