//! Shared wire protocol and status/error data types for `argus-service`.
//!
//! These pure serde types are shared by the frontend, host, and platform
//! privilege backends without pulling in OS-specific IPC or service APIs.

use std::borrow::Cow;
use std::fmt;

use argus_core::actions::{
    ActionError, CoreChange, CoreLimits, IoPriority, MemoryPriority, Priority,
};
use argus_core::services::{ServiceAction, StartType};
use argus_core::{BirthTime, ProcessBirthMs};
use serde::{Deserialize, Serialize};

pub const MAX_FRAME: usize = 16 * 1024;
pub const MAX_REPLY: usize = 1024 * 1024;

// Windows fixtures and older replies may carry a localized message in place
// of a tagged error. Keep the same wire compatibility across platforms.
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum WireMessage<T> {
    Text(String),
    Structured(T),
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
            Self::Incompatible => Cow::Borrowed("privileged helper protocol incompatible"),
            Self::Canceled => Cow::Borrowed("authorization canceled"),
            Self::Timeout => Cow::Borrowed("privileged helper timed out"),
            Self::Busy => Cow::Borrowed("privileged helper busy"),
            Self::Os { code } => Cow::Owned(format!("os error {code}")),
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

fn read_service_issue<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<ServiceIssue>, D::Error> {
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

pub fn status_issue(status: &ServiceStatus) -> Option<Cow<'static, str>> {
    status.error.as_ref().map(|issue| issue.diagnostic())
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ServiceDiagnostics {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkFrame {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
pub enum Operation {
    Ping,
    RestoreTaskManager,
    NetworkSnapshot,
    SensorSnapshot {},
    DiskDetails {
        index: u32,
    },
    SmuTableSample {},
    FindHandles {
        paths: Vec<String>,
    },
    ApplyRule {
        pid: u32,
        create_time: ProcessBirthMs,
        priority: Option<Priority>,
        efficiency: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        io_priority: Option<IoPriority>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memory_priority: Option<MemoryPriority>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cores: Option<CoreChange>,
    },
    Terminate {
        pid: u32,
        create_time: ProcessBirthMs,
    },
    Priority {
        pid: u32,
        create_time: ProcessBirthMs,
        priority: Priority,
    },
    Efficiency {
        pid: u32,
        create_time: ProcessBirthMs,
        on: bool,
    },
    IoPriority {
        pid: u32,
        create_time: ProcessBirthMs,
        priority: IoPriority,
    },
    MemoryPriority {
        pid: u32,
        create_time: ProcessBirthMs,
        priority: MemoryPriority,
    },
    Cores {
        pid: u32,
        create_time: ProcessBirthMs,
        change: CoreChange,
    },
    Suspend {
        pid: u32,
        create_time: ProcessBirthMs,
        suspend: bool,
    },
    ControlService {
        name: String,
        action: ServiceAction,
    },
    ServiceStartType {
        name: String,
        start_type: StartType,
    },
    DeleteService {
        name: String,
    },
    ServiceStartTypeRegistry {
        name: String,
        start_type: StartType,
    },
    CloseConnection {
        local_address: String,
        local_port: u16,
        remote_address: String,
        remote_port: u16,
    },
}

impl Operation {
    pub fn validate(&self) -> Result<(), ActionError> {
        let valid_pid = |pid: u32, create_time: ProcessBirthMs| -> bool {
            pid > 1
                && pid <= i32::MAX as u32
                && pid != std::process::id()
                && matches!(create_time.birth(), BirthTime::Verified(_))
        };
        match self {
            Self::Terminate { pid, create_time }
            | Self::Priority {
                pid, create_time, ..
            }
            | Self::Efficiency {
                pid, create_time, ..
            }
            | Self::MemoryPriority {
                pid, create_time, ..
            }
            | Self::Suspend {
                pid, create_time, ..
            } => {
                if !valid_pid(*pid, *create_time) {
                    return Err(ActionError::Refused);
                }
            }
            Self::IoPriority {
                pid,
                create_time,
                priority,
            } => {
                if !valid_pid(*pid, *create_time) || !priority.settable() {
                    return Err(ActionError::Refused);
                }
            }
            Self::Cores {
                pid,
                create_time,
                change,
            } => {
                if !valid_pid(*pid, *create_time) || !change.acceptable() {
                    return Err(ActionError::Refused);
                }
            }
            Self::ApplyRule {
                pid,
                create_time,
                io_priority,
                cores,
                ..
            } => {
                if !valid_pid(*pid, *create_time)
                    || io_priority.is_some_and(|p| !p.settable())
                    || cores.as_ref().is_some_and(|c| !c.acceptable())
                {
                    return Err(ActionError::Refused);
                }
            }
            Self::ControlService { name, .. }
            | Self::ServiceStartType { name, .. }
            | Self::DeleteService { name }
            | Self::ServiceStartTypeRegistry { name, .. } => {
                if name.is_empty()
                    || name.len() > 256
                    || name.contains(['\0', '/', '\\'])
                    || crate::is_own_service(name)
                {
                    return Err(ActionError::Refused);
                }
            }
            Self::CloseConnection {
                local_address,
                local_port,
                remote_address,
                remote_port,
            } => {
                if *local_port == 0
                    || *remote_port == 0
                    || local_address.parse::<std::net::Ipv4Addr>().is_err()
                    || remote_address.parse::<std::net::Ipv4Addr>().is_err()
                {
                    return Err(ActionError::Refused);
                }
            }
            Self::DiskDetails { index } => {
                if *index >= 4096 {
                    return Err(ActionError::Refused);
                }
            }
            Self::Ping
            | Self::RestoreTaskManager
            | Self::NetworkSnapshot
            | Self::SensorSnapshot {}
            | Self::SmuTableSample {}
            | Self::FindHandles { .. } => {}
        }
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        diagnostics: Option<ServiceDiagnostics>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sensor_driver_version: Option<u32>,
    },
    Error(ActionError),
    Priority(Priority),
    Cores(CoreLimits),
    Handles(argus_core::handles::HandleReport),
    DiskDetails(Box<argus_core::hardware::disk_details::DiskDetails>),
    SmuTable(Box<argus_core::hardware::SmuTableSample>),
    ProtocolMismatch {
        protocol: u32,
    },
}

pub enum Routed {
    Absent,
    Outdated,
    Replied(Box<Reply>),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_process_service_and_network_operations() {
        let birth = ProcessBirthMs(1_700_000_000_000);
        assert!(matches!(
            Operation::Terminate {
                pid: 1,
                create_time: birth
            }
            .validate(),
            Err(ActionError::Refused)
        ));
        assert!(matches!(
            Operation::Terminate {
                pid: std::process::id(),
                create_time: birth
            }
            .validate(),
            Err(ActionError::Refused)
        ));
        assert!(
            Operation::Terminate {
                pid: 99_999,
                create_time: birth
            }
            .validate()
            .is_ok()
        );
        assert!(matches!(
            Operation::ControlService {
                name: "../bad".into(),
                action: ServiceAction::Restart,
            }
            .validate(),
            Err(ActionError::Refused)
        ));
        assert!(matches!(
            Operation::CloseConnection {
                local_address: "not-an-ip".into(),
                local_port: 1234,
                remote_address: "127.0.0.1".into(),
                remote_port: 80,
            }
            .validate(),
            Err(ActionError::Refused)
        ));
        assert!(
            Operation::CloseConnection {
                local_address: "127.0.0.1".into(),
                local_port: 1234,
                remote_address: "127.0.0.1".into(),
                remote_port: 80,
            }
            .validate()
            .is_ok()
        );
    }

    #[test]
    fn operation_rejects_unknown_fields() {
        let bad = r#"{"op":"terminate","pid":42,"create_time":1700000000000,"extra":true}"#;
        assert!(serde_json::from_str::<Operation>(bad).is_err());
    }
}
