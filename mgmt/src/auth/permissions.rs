// The catalog defines valid IDs, including reserved operations. Registering an ID
// does not expose a route or make the permission assignable to an API key.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(crate) type Permissions = BTreeSet<Permission>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum StandardAction {
    Read,
    Create,
    Update,
    Delete,
    Admin,
}

pub(crate) struct PermissionDefinition {
    pub permission: Permission,
    pub id: &'static str,
    pub description: &'static str,
}

// Generate only actions supported by each resource. Resources supporting all
// five standard actions can include StandardAction as a group.
macro_rules! permission_catalog {
    ($($resource:ident($action:ident) $id:literal $(+ $standard:ident)? {
        $($variant:ident => $name:literal, $description:literal;)*
    })+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub(crate) enum Permission {
            $($resource($action)),+
        }

        $(
            #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
            pub(crate) enum $action {
                $(Standard($standard),)?
                $($variant,)*
            }
        )+

        pub(crate) const CATALOG: &[PermissionDefinition] = &[
            $(
                $(
                    PermissionDefinition {
                        permission: Permission::$resource($action::Standard($standard::Read)),
                        id: concat!($id, ":read"),
                        description: concat!("Read ", $id),
                    },
                    PermissionDefinition {
                        permission: Permission::$resource($action::Standard($standard::Create)),
                        id: concat!($id, ":create"),
                        description: concat!("Create ", $id),
                    },
                    PermissionDefinition {
                        permission: Permission::$resource($action::Standard($standard::Update)),
                        id: concat!($id, ":update"),
                        description: concat!("Update ", $id),
                    },
                    PermissionDefinition {
                        permission: Permission::$resource($action::Standard($standard::Delete)),
                        id: concat!($id, ":delete"),
                        description: concat!("Delete ", $id),
                    },
                    PermissionDefinition {
                        permission: Permission::$resource($action::Standard($standard::Admin)),
                        id: concat!($id, ":admin"),
                        description: concat!("Administer ", $id),
                    },
                )?
                $(
                    PermissionDefinition {
                        permission: Permission::$resource($action::$variant),
                        id: concat!($id, ":", $name),
                        description: $description,
                    },
                )*
            )+
        ];
    };
}

permission_catalog! {
    Machines(MachineAction) "machines" + StandardAction {
        Wake => "wake", "Turn machines on";
        Power => "power", "Restart, shut down or cancel a pending power command";
    }
    Groups(GroupAction) "groups" {
        Read => "read", "View groups and membership";
        Create => "create", "Create groups";
        Update => "update", "Edit groups and membership";
        Delete => "delete", "Delete groups";
    }
    Disks(DiskAction) "disks" {
        Read => "read", "List client disks";
        Update => "update", "Edit client disk settings";
        Broom => "broom", "Select a client disk to wipe for Broom";
        Hide => "hide", "Change client disk visibility";
    }
    Remote(RemoteAction) "remote" {
        Admin => "admin", "Manage remote access and agent credentials";
        Read => "read", "List remote agents";
        View => "view", "View and control machine screens";
        Rekey => "rekey", "Rotate agent credentials";
    }
    Images(ImageAction) "images" + StandardAction {
        Publish => "publish", "Publish an image";
        Snapshot => "snapshot", "Take an image snapshot";
        Rollback => "rollback", "Roll back an image";
        Export => "export", "Export an image";
        Dedup => "dedup", "Deduplicate images";
        FromVersion => "from-version", "Create an image from a version";
        VersionDelete => "version-delete", "Delete an image version";
    }
    Diskless(DisklessAction) "diskless" + StandardAction {
        Maint => "maint", "Select a maintenance PC or retain VM changes";
        Save => "save", "Save golden changes";
        Discard => "discard", "Discard golden changes";
        Rebuild => "rebuild", "Rebuild the startup script";
    }
    Games(GameAction) "games" + StandardAction {
        SetUpdateMachine => "set-update-machine", "Select the game disk update PC";
        Save => "save", "Save game disk changes";
        Discard => "discard", "Discard game disk changes";
    }
    Versions(VersionAction) "versions" {
        Read => "read", "View boot versions";
        Admin => "admin", "Manage boot versions and the free-space policy";
        Pin => "pin", "Choose a group's boot version";
        DropOldest => "drop-oldest", "Delete the oldest boot version";
    }
    Drivers(DriverAction) "drivers" {
        Read => "read", "View drivers";
        Create => "create", "Add drivers";
        Update => "update", "Edit driver settings";
        Delete => "delete", "Delete drivers";
    }
    Onboard(OnboardAction) "onboard" {
        Read => "read", "View hardware onboarding status";
        Start => "start", "Start hardware onboarding";
        Cancel => "cancel", "Cancel hardware onboarding";
        Retry => "retry", "Retry hardware onboarding";
    }
    Maintain(MaintainAction) "maintain" {
        Admin => "admin", "Manage golden maintenance and hardware onboarding";
    }
    Vm(VmAction) "vm" {
        Admin => "admin", "Manage maintenance VMs and sizing";
        Read => "read", "View maintenance VM status";
        Update => "update", "Change maintenance VM sizing";
        Start => "start", "Start a maintenance VM";
        Stop => "stop", "Stop a maintenance VM";
        Console => "console", "Use the maintenance VM console";
    }
    Volumes(VolumeAction) "volumes" {
        Read => "read", "View server storage";
        Create => "create", "Add a volume";
        Update => "update", "Edit volume settings";
        Delete => "delete", "Remove a volume";
        Format => "format", "Format a volume";
        Move => "move", "Move stored data";
    }
    Bench(BenchAction) "bench" {
        Read => "read", "View benchmarks";
        Request => "request", "Request or cancel a client benchmark";
        Server => "server", "Run a server benchmark";
    }
    Diag(DiagAction) "diag" {
        Read => "read", "View diagnostic reports";
        Update => "update", "Select the diagnostic golden";
        Delete => "delete", "Remove diagnostic reports";
        Start => "start", "Start a diagnostic run";
        Batch => "batch", "Schedule batch diagnostics";
        Cancel => "cancel", "Cancel a diagnostic run";
    }
    Logs(LogAction) "logs" {
        Read => "read", "Read logs";
    }
    Dhcp(DhcpAction) "dhcp" {
        Read => "read", "View DHCP settings";
        Update => "update", "Change DHCP settings";
    }
    Dns(DnsAction) "dns" {
        Read => "read", "View DNS settings";
        Update => "update", "Change DNS settings";
    }
    Hostnet(HostnetAction) "hostnet" {
        Read => "read", "View host networking";
        Apply => "apply", "Apply network changes";
        Confirm => "confirm", "Confirm network changes";
        Rollback => "rollback", "Roll back network changes";
    }
    Config(ConfigAction) "config" {
        Read => "read", "View system settings";
        Update => "update", "Edit system settings";
        Admin => "admin", "Administer system settings";
    }
    Tls(TlsAction) "tls" {
        Read => "read", "View HTTPS settings";
        Update => "update", "Edit HTTPS settings";
        Admin => "admin", "Manage certificates";
    }
    Server(ServerAction) "server" {
        Read => "read", "Read server status";
    }
    Packages(PackageAction) "packages" {
        Read => "read", "List packages";
        Install => "install", "Install packages";
    }
    Update(UpdateAction) "update" {
        Read => "read", "Read update status";
        Update => "update", "Change update settings";
        Check => "check", "Check for updates";
        Apply => "apply", "Apply updates";
        Dismiss => "dismiss", "Dismiss an update";
    }
    Notices(NoticeAction) "notices" {
        Read => "read", "Read notices";
        Dismiss => "dismiss", "Dismiss notices";
    }
    Cluster(ClusterAction) "cluster" {
        Read => "read", "Read cluster status";
        Update => "update", "Edit cluster settings";
        Admin => "admin", "Administer the cluster";
    }
    Users(UserAction) "users" + StandardAction {}
    Roles(RoleAction) "roles" {
        Read => "read", "View account roles";
        Create => "create", "Create account roles";
        Update => "update", "Change account roles";
        Delete => "delete", "Delete account roles";
    }
    ApiKeys(ApiKeyAction) "api-keys" {
        Read => "read", "View key metadata";
        Create => "create", "Issue keys";
        Update => "update", "Edit keys";
        Revoke => "revoke", "Revoke keys";
    }
}

impl Permission {
    pub(crate) const MACHINES_READ: Self =
        Self::Machines(MachineAction::Standard(StandardAction::Read));

    /// Resource administrators cover all actions in their own namespace.
    fn resource_admin(self) -> Option<Self> {
        use StandardAction::Admin;
        Some(match self {
            Self::Machines(_) => Self::Machines(MachineAction::Standard(Admin)),
            Self::Remote(_) => Self::Remote(RemoteAction::Admin),
            Self::Images(_) => Self::Images(ImageAction::Standard(Admin)),
            Self::Diskless(_) => Self::Diskless(DisklessAction::Standard(Admin)),
            Self::Games(_) => Self::Games(GameAction::Standard(Admin)),
            Self::Versions(_) => Self::Versions(VersionAction::Admin),
            Self::Maintain(_) => Self::Maintain(MaintainAction::Admin),
            Self::Vm(_) => Self::Vm(VmAction::Admin),
            Self::Config(_) => Self::Config(ConfigAction::Admin),
            Self::Tls(_) => Self::Tls(TlsAction::Admin),
            Self::Cluster(_) => Self::Cluster(ClusterAction::Admin),
            Self::Users(_) => Self::Users(UserAction::Standard(Admin)),
            _ => return None,
        })
    }

    pub(crate) fn api_key_allowed(self) -> bool {
        matches!(
            self,
            Self::MACHINES_READ | Self::Machines(MachineAction::Wake | MachineAction::Power)
        )
    }
}

impl Serialize for Permission {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let entry = CATALOG
            .iter()
            .find(|entry| entry.permission == *self)
            .expect("the catalog declares every permission");
        serializer.serialize_str(entry.id)
    }
}

impl<'de> Deserialize<'de> for Permission {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let id = String::deserialize(deserializer)?;
        CATALOG
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.permission)
            .ok_or_else(|| serde::de::Error::custom("unknown permission"))
    }
}

/// Direct grants on one key. Validate before collecting so duplicates are
/// rejected rather than silently deduplicated by BTreeSet.
#[derive(Debug, Default, Serialize)]
#[serde(transparent)]
pub(crate) struct ApiKeyGrants(Permissions);

impl<'de> Deserialize<'de> for ApiKeyGrants {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut grants = Permissions::new();
        for permission in Vec::<Permission>::deserialize(deserializer)? {
            if !permission.api_key_allowed() {
                return Err(serde::de::Error::custom(
                    "permission unavailable to API keys",
                ));
            }
            if !grants.insert(permission) {
                return Err(serde::de::Error::custom("duplicate grant"));
            }
        }
        Ok(Self(grants))
    }
}

/// Authorization context after verifying the session or key and source IP.
pub(crate) enum Principal {
    Owner,
    Account(Permissions),
    ApiKey(ApiKeyGrants),
}

impl Principal {
    pub(crate) fn can(&self, permission: Permission) -> bool {
        let permissions = match self {
            Self::Owner => return true,
            Self::Account(permissions) => permissions,
            Self::ApiKey(grants) if permission.api_key_allowed() => &grants.0,
            Self::ApiKey(_) => return false,
        };
        permissions.contains(&permission)
            || permission
                .resource_admin()
                .is_some_and(|admin| permissions.contains(&admin))
    }

    /// Use the requested mode at startup and the running mode for stop/console.
    pub(crate) fn can_use_vm(&self, action: VmAction, keep_windows_changes: bool) -> bool {
        matches!(action, VmAction::Start | VmAction::Stop | VmAction::Console)
            && self.can(Permission::Vm(action))
            && (!keep_windows_changes || self.can(Permission::Diskless(DisklessAction::Maint)))
    }
}
