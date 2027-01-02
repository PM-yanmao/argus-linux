//! Non-Windows facade for `argus-service`.
//!
//! Shared wire protocol and status types live in `crate::wire`. On Linux,
//! read-only hardware telemetry uses `crate::linux_telemetry` and one-shot
//! privileged write actions use `crate::linux_action` via `pkexec`, while
//! Windows-only features (driver setup, IFEO task manager replacement,
//! scheduled-task elevation) stay stubbed.

use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(not(target_os = "linux"))]
use crate::wire::ServiceState;
use crate::wire::{
    ManageServiceAction, Operation, Reply, Routed, ServiceIssue, ServiceStatus, WireMessage,
};

pub const SERVICE_NAME: &str = "ArgusPrivileged";

pub fn is_own_service(_name: &str) -> bool {
    false
}

pub fn run_mode() -> Option<i32> {
    None
}

pub fn status() -> Result<ServiceStatus, ServiceIssue> {
    #[cfg(target_os = "linux")]
    {
        Ok(crate::linux_telemetry::status())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(ServiceStatus {
            state: ServiceState::Unavailable,
            ..Default::default()
        })
    }
}

pub fn manage(action: ManageServiceAction) -> Result<ServiceStatus, ServiceIssue> {
    #[cfg(target_os = "linux")]
    {
        match action {
            ManageServiceAction::Install | ManageServiceAction::Start => {
                crate::linux_telemetry::set_enabled(true)
            }
            ManageServiceAction::Uninstall => crate::linux_telemetry::set_enabled(false),
            ManageServiceAction::Update | ManageServiceAction::Repair => {
                Ok(crate::linux_telemetry::status())
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = action;
        Err(ServiceIssue::Text {
            message: "privileged service is not supported on this platform".into(),
        })
    }
}

pub fn route(operation: Operation) -> Result<Routed, ServiceIssue> {
    #[cfg(target_os = "linux")]
    {
        crate::linux_action::route(operation)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = operation;
        Ok(Routed::Absent)
    }
}

pub fn request(operation: Operation) -> Result<Option<Reply>, ServiceIssue> {
    match route(operation)? {
        Routed::Replied(reply) => Ok(Some(*reply)),
        Routed::Absent | Routed::Outdated => Ok(None),
    }
}

pub fn find_handle_lockers(_paths: Vec<String>) -> argus_core::handles::HandleReport {
    argus_core::handles::HandleReport::default()
}

pub fn disk_details(index: u32) -> argus_core::hardware::disk_details::DiskDetails {
    #[cfg(target_os = "linux")]
    {
        if let Some(details) = crate::linux_telemetry::disk_details(index) {
            return details;
        }
    }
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
            let report = argus_core::linux::inspector::query(request);
            if report.error == Some(argus_core::actions::ActionError::AccessDenied)
                && !argus_core::privilege::is_elevated()
                && let Ok(privileged) = crate::linux_action::inspect_process(request)
            {
                return privileged;
            }
            report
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
