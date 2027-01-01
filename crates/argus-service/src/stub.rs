//! Non-Windows stub for `argus-service`.
//!
//! Preserves the shared pure data types and enums used by `src-gpui/src/frontend/`
//! while reporting privileged Windows service, driver, IFEO replacement, and
//! elevation helpers as unavailable.

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

// Windows fixtures and older replies may carry a localized message in place
// of a tagged error. Keep the same wire compatibility on Linux.
#[derive(Deserialize)]
#[serde(untagged)]
enum WireMessage<T> {
    Text(String),
    Structured(T),
}

pub const SERVICE_NAME: &str = "ArgusPrivileged";

pub fn is_own_service(_name: &str) -> bool {
    false
}

pub fn run_mode() -> Option<i32> {
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UnsafeReason {
    Writable,
    Owner,
    ReparsePoint,
    Permissions,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Damage {
    Directory,
    Owner,
    Image,
    OwnerAndImage,
}

impl Damage {
    pub fn log(self) -> &'static str {
        match self {
            Self::Directory => "service folder missing",
            Self::Owner => "authorization record missing or unreadable",
            Self::Image => "registered image missing",
            Self::OwnerAndImage => "registered image and authorization record missing",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ServiceIssue {
    Busy,
    UnsafePath {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<UnsafeReason>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        item: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<u32>,
    },
    OtherOwner,
    Incompatible,
    ClientMismatch,
    ForeignService,
    TaskManagerActive,
    TaskManagerConflict,
    TaskManagerFollow,
    AdminOutdated,
    DamagedOwner,
    TaskRejected,
    Canceled,
    Timeout,
    StartDenied {
        path: String,
    },
    Damaged {
        damage: Damage,
        other_owner: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<u32>,
    },
    Os {
        code: u32,
    },
    Text {
        message: String,
    },
}

impl ServiceIssue {
    pub fn diagnostic(&self) -> Cow<'static, str> {
        match self {
            Self::Text { message } => Cow::Owned(message.clone()),
            _ => Cow::Borrowed("privileged service unavailable on this platform"),
        }
    }
}

pub fn issue_for_path(code: u32, _path: Option<String>) -> ServiceIssue {
    ServiceIssue::Os { code }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceState {
    #[default]
    NotInstalled,
    Running,
    Stopped,
    StartPending,
    StopPending,
    Broken,
    DeletePending,
    Unavailable,
}

impl ServiceState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "notInstalled",
            Self::Running => "running",
            Self::Stopped => "stopped",
            Self::StartPending => "startPending",
            Self::StopPending => "stopPending",
            Self::Broken => "broken",
            Self::DeletePending => "deletePending",
            Self::Unavailable => "unavailable",
        }
    }
}

impl fmt::Display for ServiceState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RepairAction {
    Update,
    Repair,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceStatus {
    pub state: ServiceState,
    pub authorized: bool,
    pub version: Option<String>,
    #[serde(deserialize_with = "read_service_issue")]
    pub error: Option<ServiceIssue>,
    pub incompatible: bool,
    pub damage: Option<Damage>,
    pub repair: Option<RepairAction>,
}

fn read_service_issue<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<ServiceIssue>, D::Error> {
    Ok(Option::<WireMessage<ServiceIssue>>::deserialize(d)?.map(|v| match v {
        WireMessage::Text(message) => ServiceIssue::Text { message },
        WireMessage::Structured(value) => value,
    }))
}

impl ServiceStatus {
    pub fn other_owner(&self) -> bool {
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ManageServiceAction {
    Install,
    Update,
    Start,
    Uninstall,
    Repair,
}

impl ManageServiceAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Install => "install",
            Self::Update => "update",
            Self::Start => "start",
            Self::Uninstall => "uninstall",
            Self::Repair => "repair",
        }
    }

    pub fn parse(action: &str) -> Option<Self> {
        match action {
            "install" => Some(Self::Install),
            "update" => Some(Self::Update),
            "start" => Some(Self::Start),
            "uninstall" => Some(Self::Uninstall),
            "repair" => Some(Self::Repair),
            _ => None,
        }
    }
}

pub fn status() -> Result<ServiceStatus, ServiceIssue> {
    Ok(ServiceStatus {
        state: ServiceState::Unavailable,
        ..Default::default()
    })
}

pub fn manage(_action: ManageServiceAction) -> Result<ServiceStatus, ServiceIssue> {
    Err(ServiceIssue::Text {
        message: "privileged service is not supported on Linux".into(),
    })
}

pub fn status_issue(status: &ServiceStatus) -> Option<Cow<'static, str>> {
    status.error.as_ref().map(|issue| issue.diagnostic())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceDiagnostics {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkFrame {}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Operation {
    Ping,
    RestoreTaskManager,
    NetworkSnapshot,
    SensorSnapshot {},
    DiskDetails { index: u32 },
    SmuTableSample {},
    FindHandles { paths: Vec<String> },
    Terminate {
        pid: u32,
        create_time: argus_core::ProcessBirthMs,
    },
    Priority {
        pid: u32,
        create_time: argus_core::ProcessBirthMs,
        priority: argus_core::actions::Priority,
    },
    Efficiency {
        pid: u32,
        create_time: argus_core::ProcessBirthMs,
        on: bool,
    },
    IoPriority {
        pid: u32,
        create_time: argus_core::ProcessBirthMs,
        priority: argus_core::actions::IoPriority,
    },
    MemoryPriority {
        pid: u32,
        create_time: argus_core::ProcessBirthMs,
        priority: argus_core::actions::MemoryPriority,
    },
    Cores {
        pid: u32,
        create_time: argus_core::ProcessBirthMs,
        change: argus_core::actions::CoreChange,
    },
    Suspend {
        pid: u32,
        create_time: argus_core::ProcessBirthMs,
        suspend: bool,
    },
    ControlService {
        name: String,
        action: argus_core::services::ServiceAction,
    },
    ServiceStartType {
        name: String,
        start_type: argus_core::services::StartType,
    },
    DeleteService {
        name: String,
    },
    ServiceStartTypeRegistry {
        name: String,
        start_type: argus_core::services::StartType,
    },
    CloseConnection {
        local_address: String,
        local_port: u16,
        remote_address: String,
        remote_port: u16,
    },
}

impl Operation {
    pub fn validate(&self) -> Result<(), argus_core::actions::ActionError> {
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "camelCase")]
pub enum Reply {
    Done,
    Pong {
        version: String,
        protocol: u32,
        diagnostics: Option<ServiceDiagnostics>,
        sensor_driver_version: Option<u32>,
    },
    Error(argus_core::actions::ActionError),
    Priority(argus_core::actions::Priority),
    Cores(argus_core::actions::CoreLimits),
    Handles(argus_core::handles::HandleReport),
    DiskDetails(Box<argus_core::hardware::disk_details::DiskDetails>),
    SmuTable(Box<argus_core::hardware::SmuTableSample>),
}

pub enum Routed {
    Absent,
    Outdated,
    Replied(Box<Reply>),
}

pub fn route(_operation: Operation) -> Result<Routed, ServiceIssue> {
    Ok(Routed::Absent)
}

pub fn request(_operation: Operation) -> Result<Option<Reply>, ServiceIssue> {
    Ok(None)
}

pub fn find_handle_lockers(_paths: Vec<String>) -> argus_core::handles::HandleReport {
    argus_core::handles::HandleReport::default()
}

pub fn disk_details(index: u32) -> argus_core::hardware::disk_details::DiskDetails {
    argus_core::hardware::disk_details::DiskDetails {
        index,
        ..Default::default()
    }
}

pub fn smu_table_sample() -> argus_core::hardware::SmuTableSample {
    argus_core::hardware::SmuTableSample::default()
}

#[cfg(target_os = "linux")]
#[path = "linux_rules.rs"]
mod linux_rules;
#[cfg(target_os = "linux")]
pub use linux_rules::RuleRunner;

#[cfg(not(target_os = "linux"))]
pub struct RuleRunner;

#[cfg(not(target_os = "linux"))]
impl RuleRunner {
    pub fn spawn(_elevated: bool) -> Self {
        Self
    }

    pub fn inactive() -> Self {
        Self
    }

    pub fn set_rules(&self, _rules: Vec<argus_core::rules::ProcessRule>) {}

    pub fn stats(&self) -> std::collections::HashMap<String, argus_core::rules::RuleStats> {
        std::collections::HashMap::new()
    }

    pub fn shutdown(&self) {}
}

pub struct NetworkClient;
pub struct DiskClient;
pub struct SensorClient;

pub mod admin {
    use super::*;

    pub const FALLBACK: &str = "--argus-admin-fallback";
    pub const STANDARD_ONCE: &str = "--argus-standard-once";
    pub const STARTED: &str = "--argus-admin-started";
    pub const HANDOFF: &str = "--argus-admin-handoff";

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum AdminError {
        Development,
        Busy,
        Outdated,
        StandardAccount,
        Fallback,
        RevokedRestartFailed,
        Service { issue: ServiceIssue },
        Text { message: String },
    }

    impl AdminError {
        pub fn diagnostic(&self) -> Cow<'static, str> {
            match self {
                Self::Text { message } => Cow::Owned(message.clone()),
                _ => Cow::Borrowed("administrator authorization unavailable on Linux"),
            }
        }
    }

    fn read_error<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<AdminError>, D::Error> {
        Ok(Option::<super::WireMessage<AdminError>>::deserialize(d)?.map(|v| match v {
            super::WireMessage::Text(message) => AdminError::Text { message },
            super::WireMessage::Structured(value) => value,
        }))
    }

    #[derive(Debug, Clone, Default, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    pub struct Status {
        pub supported: bool,
        pub enabled: bool,
        pub ready: bool,
        pub elevated: bool,
        pub eligible: bool,
        #[serde(deserialize_with = "read_error")]
        pub error: Option<AdminError>,
    }

    pub struct Prepared;
    impl Prepared {
        pub fn commit(self) -> Result<(), AdminError> {
            Err(AdminError::Text {
                message: "not supported on Linux".into(),
            })
        }
    }

    pub fn configure_support(_release: bool) {}
    pub fn supported() -> bool {
        false
    }
    pub fn enabled(_id: &str) -> bool {
        false
    }
    pub fn routes_this(_id: &str) -> bool {
        false
    }
    pub fn can_drop_elevation() -> bool {
        false
    }
    pub fn source(_id: &str) -> bool {
        false
    }
    pub fn is_copy(_exe: &Path, _id: &str) -> bool {
        false
    }
    pub fn is_account_copy(_exe: &Path, _id: &str) -> bool {
        false
    }
    pub fn launcher(_id: &str) -> Option<PathBuf> {
        None
    }
    pub fn launcher_arguments(_id: &str) -> Vec<String> {
        Vec::new()
    }
    pub fn handoff_args(_args: &[String]) -> Vec<String> {
        Vec::new()
    }
    pub fn prepare(_id: &str, _args: &[String], _elevated: bool) -> Result<Prepared, AdminError> {
        Err(AdminError::Text {
            message: "not supported on Linux".into(),
        })
    }
    pub fn manage(_id: &str, _enabled: bool) -> Result<Status, AdminError> {
        Err(AdminError::Text {
            message: "not supported on Linux".into(),
        })
    }
    pub fn status(_id: &str) -> Status {
        Status::default()
    }
    pub fn acknowledge(_args: &[String]) {}
    pub fn trusted_handoff(_id: &str, _args: &[String]) -> bool {
        false
    }
    pub fn run_mode(_id: &str) -> Option<i32> {
        None
    }
}

pub use admin::AdminError;

pub mod driver {
    use super::*;

    pub const SUPPORTED: bool = false;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum ForeignDriverReason {
        ServiceType,
        DriverPath,
        ThirdPartyLocation,
        VersionIdentity,
    }

    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum DriverError {
        Unsupported,
        Reboot {
            #[serde(default)]
            code: u32,
        },
        Text {
            message: String,
        },
    }

    impl DriverError {
        pub fn replaceable(&self) -> bool {
            false
        }
    }

    pub fn ensure_ready(_replace: bool) -> Result<(), DriverError> {
        Err(DriverError::Unsupported)
    }

    pub fn diagnostic_status() -> String {
        "unavailable".into()
    }
}

pub use driver::{DriverError, ForeignDriverReason};

pub mod taskmgr {
    use super::*;

    pub type Assets = (&'static [u8], &'static [u8]);

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum TaskmgrState {
        #[default]
        Disabled,
        Enabled,
        RecoveryNeeded,
        Conflict,
        Revoked,
    }

    impl TaskmgrState {
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Disabled => "disabled",
                Self::Enabled => "enabled",
                Self::RecoveryNeeded => "recoveryNeeded",
                Self::Conflict => "conflict",
                Self::Revoked => "revoked",
            }
        }
    }

    impl fmt::Display for TaskmgrState {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.as_str())
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum ManageTaskmgrAction {
        Enable,
        Restore,
    }

    impl ManageTaskmgrAction {
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Enable => "enable",
                Self::Restore => "restore",
            }
        }

        pub fn parse(action: &str) -> Option<Self> {
            match action {
                "enable" => Some(Self::Enable),
                "restore" => Some(Self::Restore),
                _ => None,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum ConflictKind {
        Conflict,
        Modified,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum ConflictDebugger {
        Empty,
        Value { value: String },
        NonText,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub struct ConflictFound {
        pub debugger: Option<ConflictDebugger>,
        pub use_filter: bool,
        pub subkey_count: u32,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub subkeys: Vec<String>,
    }

    #[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum TaskmgrDetail {
        #[default]
        Native,
        Revoked,
        NeedsService,
        ServiceDamaged,
        ServiceRemoved,
        Enabled,
        EnabledOlder {
            version: String,
        },
        Interrupted,
        RecordMissing,
        UnsafeRecovery,
        DevBuild,
        OtherAccount,
        Conflict {
            reason: ConflictKind,
            found: Option<ConflictFound>,
        },
        Service {
            issue: ServiceIssue,
        },
        Text {
            message: String,
        },
    }

    fn read_detail<'de, D: serde::Deserializer<'de>>(d: D) -> Result<TaskmgrDetail, D::Error> {
        Ok(match super::WireMessage::deserialize(d)? {
            super::WireMessage::Text(message) => TaskmgrDetail::Text { message },
            super::WireMessage::Structured(value) => value,
        })
    }

    #[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase", default)]
    pub struct Status {
        pub state: TaskmgrState,
        pub can_enable: bool,
        pub can_restore: bool,
        pub recovery_path: String,
        #[serde(deserialize_with = "read_detail")]
        pub detail: TaskmgrDetail,
    }

    impl Status {
        pub fn summary(&self) -> String {
            self.state.to_string()
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(rename_all = "camelCase")]
    pub enum Cause {
        Blocked,
        Other,
    }

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "camelCase")]
    pub enum Error {
        InvalidDirectory,
        LauncherKept,
        RestoreNeedsAdmin,
        DevBuild,
        EnableNeedsAdmin,
        OwnerMismatch,
        Conflict,
        AlreadyReplaced,
        ProgramBusy { path: String },
        RefusedWithCause { cause: Cause },
        Service { issue: ServiceIssue },
        PrepareFailed { error: Box<Error> },
        UiStartFailed { error: Box<Error> },
        DetachFailed { error: Box<Error> },
        Text { message: String },
    }

    impl Error {
        pub fn log(&self) -> Cow<'static, str> {
            Cow::Borrowed("task manager replacement unavailable on Linux")
        }
        pub fn error(&self) -> Option<&Error> {
            None
        }
    }

    pub fn run_mode(_assets: Option<Assets>) -> Option<i32> {
        None
    }
    pub fn is_interface_name(_name: &str) -> bool {
        false
    }
    pub fn is_interface_copy(_path: &Path) -> bool {
        false
    }
    pub fn status() -> Result<Status, Error> {
        Ok(Status::default())
    }
    pub fn manage(_action: ManageTaskmgrAction) -> Result<Status, Error> {
        Err(Error::Text {
            message: "task manager replacement is not supported on Linux".into(),
        })
    }
    pub fn open_native() -> Result<(), Error> {
        Err(Error::Text {
            message: "native Windows Task Manager is unavailable on Linux".into(),
        })
    }

    pub mod ready {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Entry {
            Show,
            Probe,
            Invalid,
        }

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Progress {
            Ready,
            Commit,
        }

        #[derive(Clone, Debug)]
        pub struct Completion;

        impl Completion {
            pub fn should_show(&self) -> bool {
                false
            }
            pub fn initial_probe(&self) -> bool {
                false
            }
            pub fn acknowledge(self) -> bool {
                true
            }
        }

        pub fn queue_start(_args: &[String]) -> Option<Entry> {
            None
        }
        pub fn queue(_args: &[String]) -> bool {
            false
        }
        pub fn complete<F: FnMut(Progress)>(_handshake: F) -> Vec<Completion> {
            Vec::new()
        }
        pub fn has_pending() -> bool {
            false
        }
        pub fn handover_failed() {}
    }
}

pub mod inspector {
    pub fn query(request: argus_core::inspector::Request) -> argus_core::inspector::Report {
        #[cfg(target_os = "linux")]
        {
            argus_core::linux::inspector::query(request)
        }
        #[cfg(not(target_os = "linux"))]
        {
            argus_core::inspector::Report {
                request,
                ..Default::default()
            }
        }
    }
}

pub mod instance {
    pub const MESSAGE: u32 = 0;
    pub const RETIRING: u32 = 0;
    pub const MAX_MESSAGE: usize = 0;
    pub const REPLY_WAIT: std::time::Duration = std::time::Duration::from_secs(1);
}
pub mod folder {}
pub mod platform {}
pub mod portable_cleanup {
    #[derive(Debug, Clone, Default)]
    pub struct ElevatedOutcome;
}
pub mod user_pipe {}
