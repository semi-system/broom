---
title: API v2 keys and roles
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

An Owner signs in to the web admin, creates a dedicated API key role, then
issues a key with that role. One role can serve several applications. Give
each application its own key so its source networks, expiry, and revocation
can be managed independently.

For example, create a role with `POST /api/v2/api-key-roles`:

```json
{
  "name": "Inventory reader",
  "grants": ["machines:read"]
}
```

Use the role's returned `id` when sending `POST /api/v2/api-keys`:

```json
{
  "name": "Inventory sync",
  "roleId": "24a3af0c24f74e84953a7ba789106cdf",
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

A grant has the form `resource:action` or `operation:action`. The five
independent actions are `read`, `create`, `update`, `delete`, and `admin`.
Commands such as wake and power use `update`. Module-level `admin` applies
only to that module's explicitly defined operations. Account, role, and
key management require an Owner's browser session.

| Grant | Operation | Availability |
| --- | --- | --- |
| `machines:read` | List or read registered machines. | Assignable in the first draft contract. |
| `machines:create` | Register a machine. | Planned for keys and unavailable for assignment. |
| `machines:update` | Update a machine's registration. | Planned and unavailable for assignment. |
| `machines:delete` | Delete a machine registration. | Planned and unavailable for assignment. |
| `wake:update` | Wake a machine. | Planned and unavailable for assignment. |
| `power:update` | Restart or shut down a machine. | Planned and unavailable for assignment. |

Updating a role replaces its grant list when one is supplied. Assigned
keys use the updated grants on their next request. The role's
`activeKeyCount` tells an Owner how many active keys would be affected.

## Use a key

Send the credential on an HTTP or HTTPS request:

```http
Authorization: Bearer broom_v2_<keyId>.<secret>
```

Supported Bearer operations can use either listener independently of the
web panel's HTTPS redirect setting. Prefer HTTPS on shared networks to
protect the credential in transit.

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
| GET | `/api/v2/api-key-roles` | 200 with roles in `items`. |
| POST | `/api/v2/api-key-roles` | 201 with the created role. |
| GET | `/api/v2/api-key-roles/{roleId}` | 200 with the role, grants, and active key count. |
| PATCH | `/api/v2/api-key-roles/{roleId}` | 200 with updated role metadata. |
| DELETE | `/api/v2/api-key-roles/{roleId}` | 204 after deletion, or 409 while active keys still use the role. |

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
Owner for key and role management changes. Keep credentials, authentication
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
| `api_key_roles` | `id`, `name`, `grants_json`, `created_at`, `created_by`, `deleted_at` |
| `api_keys` | `id`, `name`, `role_id`, `secret_hash`, `allowed_cidrs_json`, `created_at`, `created_by`, `expires_at`, `revoked_at`, `last_used_at` |

Use `id` as each table's primary key. Index the key's `role_id` and use a
foreign key to retain its reference. Validate grants and CIDRs before
writing their JSON arrays. Store the BLAKE3 digest of the decoded secret,
and look up the key by its public ID before checking the digest. Compute
`status` from `revoked_at` and `expires_at`, with revocation taking
precedence. SQL NULL in `expires_at` means the key has no expiry.

Set the role's `deleted_at` in the same write transaction that verifies
there are no active keys assigned to it. Issuance and reassignment verify
the role is available in their write transactions. Expired and revoked
keys retain their historical role reference. Persist the most recent
`last_used_at` without allowing concurrent writes to move it backward.
Individual usage and management events go to the server's audit logs.
