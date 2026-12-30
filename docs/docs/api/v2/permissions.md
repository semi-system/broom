---
title: Shared permissions for accounts and API keys
description: How Broom maps management operations to permissions and migrates v1 accounts.
permalink: /docs/api/v2/permissions.html
redirect_from: /api/v2/permissions.html
date: 2026-12-30
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Authentication](/docs/api/v2/authentication.html) | [API keys](/docs/api/v2/api-keys.html)

**Design proposal.** The shared catalog exists in `mgmt/src/auth/permissions.rs`.
The management server still uses v1 access rules for machine operations.

Accounts and API keys share one permission catalog and
one check for each protected operation. An account inherits permissions from
its role. Each API key stores its own explicit list in `grants`. Creating a
key as an Owner gives the key only the permissions selected at issuance.

## From v1 capabilities to resource permissions

The v1 panel uses seven assignable capabilities in `mgmt/src/auth.rs`.
The guard also allows some requests from any signed-in account and reserves
others for an Owner. For example, a member can read machine details while
only an Owner can change a registration. Administrators cannot grant those
data operations individually through the current `Perm` enum.

V2 identifies each permission as `resource:action`. The resource names the
object being managed. The action names a capability that can be granted
independently. The same ID has the same meaning for both credentials.

| Machine permission | Scope |
| --- | --- |
| `machines:read` | List machines and fetch registration details. |
| `machines:create` | Register a machine. |
| `machines:update` | Edit registration data such as a name or IP address. |
| `machines:delete` | Remove a registration. |
| `machines:admin` | All machine operations, including registration and power commands. |
| `machines:wake` | Turn on a PC using Wake-on-LAN. |
| `machines:power` | Restart or shut down a PC, or cancel a pending power command. |

An application with `["machines:read", "machines:wake"]` can find and start
a PC. It cannot interrupt a customer by shutting down the PC. The `machines:update` grant alone only permits registration edits.

[PR #51](https://github.com/semi-system/broom/pull/51#issuecomment-8184749367)
uses the existing names `wake` and `power`. This proposal keeps those action
names and adds the machine namespace to both account and key IDs. Each
operation has one canonical permission. V2 rejects bare names and the
`control` alias.

## Target machine routes

The v2 panel and external applications will use the same routes. The
initial key permissions proposed here are `machines:read`, `machines:wake`
and `machines:power`. The current contract documents only the two reads
for keys and reserves registration for an Owner session.

| Method | Target path | Required permission |
| --- | --- | --- |
| GET | `/api/v2/machines` or `/api/v2/machines/{id}` | `machines:read` |
| POST | `/api/v2/machines` | `machines:create` |
| PATCH | `/api/v2/machines/{id}` | `machines:update` |
| DELETE | `/api/v2/machines/{id}` | `machines:delete` |
| POST | `/api/v2/machines/{id}/wake` | `machines:wake` |
| POST | `/api/v2/machines/{id}/restart` | `machines:power` |
| POST | `/api/v2/machines/{id}/shutdown` | `machines:power` |
| POST | `/api/v2/machines/{id}/cancel` | `machines:power` |

## Proposed management catalog

The standard actions are `read` (inspect), `create` (add), `update` (edit),
`delete` (remove) and `admin` (all actions on that resource). A check succeeds
with the requested permission or the corresponding resource's `admin`
permission. All other actions are independent. Credential restrictions
and Owner-session requirements still apply.

The table maps the [v1 route catalog](/docs/api/v1.html) to proposed v2 permissions.
It describes the target design. The [access matrix](/docs/api/v2/authentication.html)
describes operations currently specified in OpenAPI. Reserve entries with
unresolved scope until their operations and authorization checks are defined.

| Resource | Purpose | Standard actions | Resource-specific actions |
| --- | --- | --- | --- |
| `machines` | PC registrations and power | read, create, update, delete, admin | wake, power |
| `groups` | Groups and membership | read, create, update, delete | — |
| `disks` | Client disk configuration | read, update | broom, hide |
| `remote` | Agent status and interactive remote access | read, admin | view, rekey |
| `images` | System images and snapshots | read, create, update, delete, admin | publish, snapshot, rollback, export, dedup, from-version, version-delete |
| `diskless` | Golden images and boot environment | read, create, update, delete, admin | maint, save, discard, rebuild |
| `games` | Game disks and update sessions | read, create, update, delete, admin | set-update-machine, save, discard |
| `versions` | Boot versions and free-space policy | read, admin | pin, drop-oldest |
| `drivers` | Driver packages | read, create, update, delete | — |
| `onboard` | Hardware onboarding | read | start, cancel, retry |
| `maintain` | Legacy maintenance administration | admin | — |
| `vm` | Maintenance VM status and sizing | read, update, admin | start, stop, console |
| `volumes` | Server storage | read, create, update, delete | format, move |
| `bench` | Client and server benchmarks | read | request, server |
| `diag` | Diagnostic runs and reports | read, update, delete | start, batch, cancel |
| `logs` | System logs | read | — |
| `dhcp` | DHCP settings | read, update | — |
| `dns` | DNS settings | read, update | — |
| `hostnet` | Host networking | read | apply, confirm, rollback |
| `config` | System settings | read, update, admin | — |
| `tls` | HTTPS settings and certificates | read, update, admin | — |
| `server` | Server status | read | — |
| `packages` | System packages | read | install |
| `update` | Broom releases and update settings | read, update | check, apply, dismiss |
| `notices` | System notifications | read | dismiss |
| `cluster` | HA management, pending review against the HA implementation | read, update, admin | — |
| `users` | Accounts | read, create, update, delete, admin | — |
| `roles` | Account roles | read, create, update, delete | — |
| `api-keys` | Key metadata and issuance | read, create, update | revoke |

The proposed `games:set-update-machine` covers the narrow v1 operation at
`/api/games/update`. This preserves the ability to select an update PC
without also granting disk configuration changes. `remote:view` includes remote
input. `disks:broom` selects a disk that Broom will wipe. Keep both commands
separate from ordinary reads and edits.

## Shared checks

- Represent a `Permission` as a resource with a typed action. Reuse
  `StandardAction` where all five apply. Enumerate the supported subset
  and dedicated commands for other resources. A machine action cannot be
  constructed for a game disk. Use `Permissions = BTreeSet<Permission>`.
- Register each ID once with its description and eligibility for API keys.
  Use that registry for serialization, input validation, panel selectors,
  schema generation and reference docs. Test uniqueness and round trips.
- Authenticate the session or Bearer credential, then resolve the caller's
  permissions. Enforce credential restrictions before checking the required
  permission. Only an Owner account can pass an Owner-session check.
  Key requests must also pass expiry, revocation and source checks.
- Default to no access. Reject unknown IDs, unsupported combinations and
  grants outside the key allowlist. Adding an operation or permission never
  adds grants to stored keys. Recheck eligibility when authorizing requests.
- Check the actual operation, including request parameters. Validate all
  required permissions before a batch write. For example, a mixed import
  requires both create and update. Keep public health, sign-in and machine
  boot or agent protocols under their own access rules.

## Migrating accounts and the panel

Keep the existing role JSON and v1 API format. Resolve legacy account
capabilities when constructing the v2 identity. A known bare resource
name maps to `resource:admin`. The two power commands map individually.
V2 requests and API key grants require canonical IDs.

| Stored v1 capability | V2 permission |
| --- | --- |
| `remote` | `remote:admin` |
| `games` | `games:admin` |
| `vm` | `vm:admin` |
| `maintain` | `maintain:admin` |
| `versions` | `versions:admin` |
| `wake` | `machines:wake` |
| `power` | `machines:power` |

Legacy `maintain` also covers commands in three other resources. The
account adapter carries those over explicitly as `vm:start`, `vm:stop`,
`vm:console`, `diskless:maint`, `diskless:save`, `diskless:discard`,
`diskless:rebuild`, `onboard:start`, `onboard:cancel` and `onboard:retry`.

Require the corresponding VM permission plus `diskless:maint` to start,
stop or access a VM that retains Windows changes. For stop and console,
check the running session's mode. Preserve the current per-operation
checks for v1 callers.

Map each existing signed-in read separately, including machine queries.
Keep restricted exports separate from ordinary reads. Before switching
a panel operation to v2, compare access for Owner, Staff, empty and custom
roles against v1. Test wake-only and power-only keys, denied operations,
and new permissions on existing keys. Retire v1 after all clients migrate.
