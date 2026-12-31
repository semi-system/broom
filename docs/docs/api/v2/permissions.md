---
title: Shared permissions for accounts and API keys
description: How Broom maps management operations to permissions and migrates v1 accounts.
permalink: /docs/api/v2/permissions.html
redirect_from: /api/v2/permissions.html
date: 2026-12-30
last_modified_at: 2026-12-30
---

[API v2](/docs/api/v2/) | [Authentication](/docs/api/v2/authentication.html) | [API keys](/docs/api/v2/api-keys.html)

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

Once wake is available, a key with `machines:read` and `machines:wake` can
find and start a PC. Shutdown and restart require `machines:power`.
Registration edits will use `machines:update`.

[PR #51](https://github.com/semi-system/broom/pull/51#issuecomment-8184749367)
uses the existing names `wake` and `power`. This proposal keeps those action
names and adds the machine namespace to both account and key IDs. Each
operation has one canonical permission. V2 rejects bare names and the
`control` alias.

## Target machine routes

The server supports listing, reading and registering machines.
The remaining routes below are planned. A grant alone does not add an endpoint.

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

## Permission catalog

The standard actions are `read` (inspect), `create` (add), `update` (edit),
`delete` (remove) and `admin` (all actions on that resource). A check succeeds
with the requested permission or the corresponding resource's `admin`
permission. All other actions are independent. API key source and delegation restrictions still apply.

The catalog lists every grant the server recognizes. The last column shows
operations that directly require each grant. A dash means no current V2
operation directly requires that ID. For example, an `admin` grant can
satisfy related operation checks through the resource's permission rules.

<!-- BEGIN GENERATED PERMISSIONS -->

### `api-keys`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `api-keys:audit` | View API key audit events | `GET /api/v2/api-keys/audit` |
| `api-keys:rotate` | Rotate an active API key | `POST /api/v2/api-keys/{keyId}/rotate` |
| `api-keys:read` | View key metadata | `GET /api/v2/api-keys`, `GET /api/v2/api-keys/{keyId}` |
| `api-keys:create` | Issue keys | `POST /api/v2/api-keys` |
| `api-keys:update` | Edit keys | `PATCH /api/v2/api-keys/{keyId}` |
| `api-keys:revoke` | Revoke keys | `POST /api/v2/api-keys/batch-revoke`, `POST /api/v2/api-keys/{keyId}/revoke` |

### `bench`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `bench:read` | View benchmarks | — |
| `bench:request` | Request or cancel a client benchmark | — |
| `bench:server` | Run a server benchmark | — |

### `cluster`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `cluster:read` | Read cluster status | — |
| `cluster:update` | Edit cluster settings | — |
| `cluster:admin` | Administer the cluster | — |

### `config`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `config:read` | View system settings | — |
| `config:update` | Edit system settings | — |
| `config:admin` | Administer system settings | — |

### `dhcp`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `dhcp:read` | View DHCP settings | — |
| `dhcp:update` | Change DHCP settings | — |

### `diag`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `diag:read` | View diagnostic reports | — |
| `diag:update` | Select the diagnostic golden | — |
| `diag:delete` | Remove diagnostic reports | — |
| `diag:start` | Start a diagnostic run | — |
| `diag:batch` | Schedule batch diagnostics | — |
| `diag:cancel` | Cancel a diagnostic run | — |

### `diskless`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `diskless:read` | Read diskless | — |
| `diskless:create` | Create diskless | — |
| `diskless:update` | Update diskless | — |
| `diskless:delete` | Delete diskless | — |
| `diskless:admin` | Administer diskless | — |
| `diskless:maint` | Select a maintenance PC or retain VM changes | — |
| `diskless:save` | Save golden changes | — |
| `diskless:discard` | Discard golden changes | — |
| `diskless:rebuild` | Rebuild the startup script | — |

### `disks`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `disks:read` | List client disks | — |
| `disks:update` | Edit client disk settings | — |
| `disks:broom` | Select a client disk to wipe for Broom | — |
| `disks:hide` | Change client disk visibility | — |

### `dns`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `dns:read` | View DNS settings | — |
| `dns:update` | Change DNS settings | — |

### `drivers`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `drivers:read` | View drivers | — |
| `drivers:create` | Add drivers | — |
| `drivers:update` | Edit driver settings | — |
| `drivers:delete` | Delete drivers | — |

### `games`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `games:read` | Read games | — |
| `games:create` | Create games | — |
| `games:update` | Update games | — |
| `games:delete` | Delete games | — |
| `games:admin` | Administer games | — |
| `games:set-update-machine` | Select the game disk update PC | — |
| `games:save` | Save game disk changes | — |
| `games:discard` | Discard game disk changes | — |

### `groups`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `groups:read` | View groups and membership | — |
| `groups:create` | Create groups | — |
| `groups:update` | Edit groups and membership | — |
| `groups:delete` | Delete groups | — |

### `hostnet`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `hostnet:read` | View host networking | — |
| `hostnet:apply` | Apply network changes | — |
| `hostnet:confirm` | Confirm network changes | — |
| `hostnet:rollback` | Roll back network changes | — |

### `images`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `images:read` | Read images | — |
| `images:create` | Create images | — |
| `images:update` | Update images | — |
| `images:delete` | Delete images | — |
| `images:admin` | Administer images | — |
| `images:publish` | Publish an image | — |
| `images:snapshot` | Take an image snapshot | — |
| `images:rollback` | Roll back an image | — |
| `images:export` | Export an image | — |
| `images:dedup` | Deduplicate images | — |
| `images:from-version` | Create an image from a version | — |
| `images:version-delete` | Delete an image version | — |

### `logs`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `logs:read` | Read logs | — |

### `machines`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `machines:read` | Read machines | `GET /api/v2/machines`, `GET /api/v2/machines/{id}` |
| `machines:create` | Create machines | `POST /api/v2/machines` |
| `machines:update` | Update machines | — |
| `machines:delete` | Delete machines | — |
| `machines:admin` | Administer machines | — |
| `machines:wake` | Turn machines on | — |
| `machines:power` | Restart, shut down or cancel a pending power command | — |

### `maintain`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `maintain:admin` | Manage golden maintenance and hardware onboarding | — |

### `notices`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `notices:read` | Read notices | — |
| `notices:dismiss` | Dismiss notices | — |

### `onboard`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `onboard:read` | View hardware onboarding status | — |
| `onboard:start` | Start hardware onboarding | — |
| `onboard:cancel` | Cancel hardware onboarding | — |
| `onboard:retry` | Retry hardware onboarding | — |

### `packages`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `packages:read` | List packages | — |
| `packages:install` | Install packages | — |

### `remote`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `remote:admin` | Manage remote access and agent credentials | — |
| `remote:read` | List remote agents | — |
| `remote:view` | View and control machine screens | — |
| `remote:rekey` | Rotate agent credentials | — |

### `roles`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `roles:read` | View account roles | — |
| `roles:create` | Create account roles | — |
| `roles:update` | Change account roles | — |
| `roles:delete` | Delete account roles | — |

### `server`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `server:read` | Read server status | — |

### `tls`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `tls:read` | View HTTPS settings | — |
| `tls:update` | Edit HTTPS settings | — |
| `tls:admin` | Manage certificates | — |

### `update`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `update:read` | Read update status | — |
| `update:update` | Change update settings | — |
| `update:check` | Check for updates | — |
| `update:apply` | Apply updates | — |
| `update:dismiss` | Dismiss an update | — |

### `users`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `users:read` | Read users | — |
| `users:create` | Create users | — |
| `users:update` | Update users | — |
| `users:delete` | Delete users | — |
| `users:admin` | Administer users | — |

### `versions`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `versions:read` | View boot versions | — |
| `versions:admin` | Manage boot versions and the free-space policy | — |
| `versions:pin` | Choose a group's boot version | — |
| `versions:drop-oldest` | Delete the oldest boot version | — |

### `vm`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `vm:admin` | Manage maintenance VMs and sizing | — |
| `vm:read` | View maintenance VM status | — |
| `vm:update` | Change maintenance VM sizing | — |
| `vm:start` | Start a maintenance VM | — |
| `vm:stop` | Stop a maintenance VM | — |
| `vm:console` | Use the maintenance VM console | — |

### `volumes`

| Grant | Description | V2 operations requiring this grant |
| --- | --- | --- |
| `volumes:read` | View server storage | — |
| `volumes:create` | Add a volume | — |
| `volumes:update` | Edit volume settings | — |
| `volumes:delete` | Remove a volume | — |
| `volumes:format` | Format a volume | — |
| `volumes:move` | Move stored data | — |

<!-- END GENERATED PERMISSIONS -->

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
- Register each ID once with its description.
  Use that registry for serialization, input validation, panel selectors,
  schema generation and reference docs. Test uniqueness and round trips.
- Authenticate the session or Bearer credential, then resolve the caller's
  permissions. Enforce credential restrictions before checking the required
  permission.
  Key requests must also pass expiry, revocation and source checks.
- Default to no access. Reject unknown IDs, duplicate grants and unsupported combinations.
  Never add explicit grants to stored keys automatically.
- Check the actual operation, including request parameters. Validate all
  required permissions before a batch write. For example, a mixed import
  requires both create and update. Keep public health, sign-in and machine
  boot or agent protocols under their own access rules.

## Migrating accounts and the panel

V2 sessions use the existing v1 role JSON. Owners retain full access.
Other signed-in accounts get `machines:read` plus the grants listed below
for each capability in their role. API keys receive no grants from this table.

| Stored v1 capability | V2 grants |
| --- | --- |
| `remote` | `remote:view` |
| `wake` | `machines:wake` |
| `power` | `machines:power` |
| `games` | `games:set-update-machine`, `games:save`, `games:discard` |
| `vm` | `vm:start`, `vm:stop`, `vm:console` |
| `maintain` | `vm:start`, `vm:stop`, `vm:console`, `diskless:maint`, `diskless:save`, `diskless:discard`, `diskless:rebuild`, `onboard:start`, `onboard:cancel`, `onboard:retry` |
| `versions` | `versions:pin` |

The built-in Staff role combines `remote`, `wake` and `games`. No v1
capability grants resource admin access. Remove this mapping once the
panel and stored roles use v2 permissions and v1 is retired.

Require the corresponding VM permission plus `diskless:maint` to start,
stop or access a VM that retains Windows changes. For stop and console,
check the running session's mode. Preserve the current per-operation
checks for v1 callers.

Map each existing signed-in read separately, including machine queries.
Keep restricted exports separate from ordinary reads. Before switching
a panel operation to v2, compare access for Owner, Staff, empty and custom
roles against v1. Test wake-only and power-only keys, denied operations,
and new permissions on existing keys. Retire v1 after all clients migrate.
