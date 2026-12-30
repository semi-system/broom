---
title: API v2 keys and grant sets
description: Draft API key issuance, permissions, source networks, and audit records.
permalink: /api/v2/api-keys.html
date: 2026-12-29
last_modified_at: 2026-12-29
---

[API v2 draft](/api/v2/) | [Authentication](/api/v2/authentication.html)

**Design draft.** API key management and Bearer access to v2 Machines are
planned operations. The public health endpoint is available on the running
management server.

## Issue a key

An Owner signs in to the web admin, creates a dedicated API key grant set, then
issues a key with that grant set. One grant set can serve several applications. Give
each application its own key so its source networks, expiry, and revocation
can be managed independently.

For example, create a grant set with `POST /api/v2/api-key-grant-sets`:

```json
{
  "name": "Inventory reader",
  "grants": ["machines:read"]
}
```

Use the grant set's returned `id` when sending `POST /api/v2/api-keys`:

```json
{
  "name": "Inventory sync",
  "grantSetId": "24a3af0c24f74e84953a7ba789106cdf",
  "allowedCidrs": ["192.0.2.0/24", "2001:db8:1::/64"],
  "expiresAt": null
}
```

All four fields are required on issuance. Both creation operations return
`201 Created` with a `Location` header. Key issuance returns `{key, apiKey}`
with `Cache-Control: no-store`. `key` contains metadata and `apiKey` contains
the complete credential. Copy the credential from this response and keep
it in the application's secret storage. The server saves only its digest.
List and detail responses expose metadata.

## Grant permissions

API key grants reuse account permissions. Each entry in `grants` is a
`Perm` value from the same permission set (`Perms`) used by accounts.
This draft allows only `machines:read`, which permits listing and reading
registered machines. The current account permission catalog does not yet
include it. Add it as the shared `Perm::MachinesRead` when implementing
the draft. Managing accounts, account roles, API keys, and grant sets
requires an Owner's browser session.

Updating a grant set replaces its grant list when one is supplied. Assigned
keys use the updated grants on their next request. The grant set's
`activeKeyCount` tells an Owner how many active keys would be affected.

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
| GET | `/api/v2/api-key-grant-sets` | 200 with grant sets in `items`. |
| POST | `/api/v2/api-key-grant-sets` | 201 with the created grant set. |
| GET | `/api/v2/api-key-grant-sets/{grantSetId}` | 200 with the grant set, grants, and active key count. |
| PATCH | `/api/v2/api-key-grant-sets/{grantSetId}` | 200 with updated grant set metadata. |
| DELETE | `/api/v2/api-key-grant-sets/{grantSetId}` | 204 after deletion, or 409 while active keys still use the grant set. |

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
Owner for key and grant set management changes. Keep credentials, authentication
headers, query strings, and request bodies out of the logs.

The management panel reads `lastUsedAt` from the API key metadata and
formats it in the browser's time zone. Update it when a request is
authorized. A never-used key returns null, and a denied request leaves the
timestamp unchanged. The server may keep the latest value in memory and
batch database updates to limit write load. An abrupt restart can lose
recent updates that had not yet been persisted.

## Planned SQLite storage

Add two tables to the existing SQLite database when implementing the
contract. Keep all timestamps as UTC Unix seconds and convert them to
date-time strings with an offset in API responses.

| Table | Stored fields |
| --- | --- |
| `api_key_grant_sets` | `id`, `name`, `grants_json`, `created_at`, `created_by`, `deleted_at` |
| `api_keys` | `id`, `name`, `grant_set_id`, `secret_hash`, `allowed_cidrs_json`, `created_at`, `created_by`, `expires_at`, `revoked_at`, `last_used_at` |

Use `id` as each table's primary key. Index the key's `grant_set_id` and use a
foreign key to retain its reference. Validate grants and CIDRs before
writing their JSON arrays. Store the BLAKE3 digest of the decoded secret,
and look up the key by its public ID before checking the digest. Compute
`status` from `revoked_at` and `expires_at`, with revocation taking
precedence. SQL NULL in `expires_at` means the key has no expiry.

Set the grant set's `deleted_at` in the same write transaction that verifies
there are no active keys assigned to it. Issuance and reassignment verify
the grant set is available in their write transactions. Expired and revoked
keys retain their historical grant set reference. Persist the most recent
`last_used_at` without allowing concurrent writes to move it backward.
Individual usage and management events go to the server's audit logs.
