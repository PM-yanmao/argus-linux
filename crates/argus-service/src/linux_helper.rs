//! On-demand Linux privileged helper over System D-Bus + Polkit.
//!
//! The helper (`argus-helper`) runs as root via D-Bus activation, validates
//! every request against a strict operation whitelist, verifies the caller
//! with Polkit (`org.freedesktop.PolicyKit1.Authority.CheckAuthorization`),
//! executes the operation using `argus-core::linux`, and exits automatically
//! after a short idle period.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use argus_core::actions::ActionError;
use argus_core::rules::RuleActions;
use serde::{Deserialize, Serialize};
use zbus::zvariant::Value;

use crate::wire::{
    MAX_FRAME, Operation, Reply, Routed, ServiceIssue, ServiceState, ServiceStatus,
};

pub const BUS_NAME: &str = "dev.argus.taskmanager.Helper1";
pub const OBJECT_PATH: &str = "/dev/argus/taskmanager/Helper1";
pub const HELPER_PROTOCOL: u32 = 1;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const DBUS_SERVICE_FILE: &str =
    "/usr/share/dbus-1/system-services/dev.argus.taskmanager.Helper1.service";

pub const ACTION_PROCESS: &str = "dev.argus.taskmanager.process.manage";
pub const ACTION_SERVICE: &str = "dev.argus.taskmanager.service.manage";
pub const ACTION_SERVICE_DELETE: &str = "dev.argus.taskmanager.service.delete";
pub const ACTION_NETWORK: &str = "dev.argus.taskmanager.network.close";
pub const ACTION_HARDWARE: &str = "dev.argus.taskmanager.hardware.read";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperRequest {
    pub protocol: u32,
    #[serde(default = "default_interactive")]
    pub interactive: bool,
    pub operation: Operation,
}

fn default_interactive() -> bool {
    true
}

/// Maps a whitelisted operation to its fine-grained Polkit action ID.
/// Operations not supported by the Linux helper return `None` and are refused.
pub fn polkit_action_for(op: &Operation) -> Option<&'static str> {
    match op {
        Operation::Terminate { .. }
        | Operation::Priority { .. }
        | Operation::IoPriority { .. }
        | Operation::Cores { .. }
        | Operation::Suspend { .. }
        | Operation::ApplyRule { .. } => Some(ACTION_PROCESS),
        Operation::ControlService { .. } | Operation::ServiceStartType { .. } => {
            Some(ACTION_SERVICE)
        }
        Operation::DeleteService { .. } => Some(ACTION_SERVICE_DELETE),
        Operation::CloseConnection { .. } => Some(ACTION_NETWORK),
        Operation::DiskDetails { .. } => Some(ACTION_HARDWARE),
        Operation::Ping
        | Operation::RestoreTaskManager
        | Operation::NetworkSnapshot
        | Operation::SensorSnapshot {}
        | Operation::SmuTableSample {}
        | Operation::FindHandles { .. }
        | Operation::Efficiency { .. }
        | Operation::MemoryPriority { .. }
        | Operation::ServiceStartTypeRegistry { .. } => None,
    }
}

fn parse_request(request_json: &str) -> Result<HelperRequest, Reply> {
    if request_json.len() > MAX_FRAME {
        return Err(Reply::Error(ActionError::Refused));
    }
    let req: HelperRequest =
        serde_json::from_str(request_json).map_err(|_| Reply::Error(ActionError::Refused))?;
    if req.protocol != HELPER_PROTOCOL {
        return Err(Reply::ProtocolMismatch {
            protocol: HELPER_PROTOCOL,
        });
    }
    if let Err(err) = req.operation.validate() {
        return Err(Reply::Error(err));
    }
    Ok(req)
}

fn execute_operation(op: Operation) -> Reply {
    match op {
        Operation::Terminate { pid, create_time } => {
            match argus_core::linux::actions::terminate(pid, create_time, false) {
                Ok(()) => Reply::Done,
                Err(err) => Reply::Error(err),
            }
        }
        Operation::Priority {
            pid,
            create_time,
            priority,
        } => match argus_core::actions::set_priority(pid, create_time, priority) {
            Ok(applied) => Reply::Priority(applied),
            Err(err) => Reply::Error(err),
        },
        Operation::IoPriority {
            pid,
            create_time,
            priority,
        } => match argus_core::actions::set_io_priority(pid, create_time, priority) {
            Ok(_) => Reply::Done,
            Err(err) => Reply::Error(err),
        },
        Operation::Cores {
            pid,
            create_time,
            change,
        } => match argus_core::actions::set_cores(pid, create_time, &change) {
            Ok(limits) => Reply::Cores(limits),
            Err(err) => Reply::Error(err),
        },
        Operation::Suspend {
            pid,
            create_time,
            suspend,
        } => match argus_core::linux::actions::set_suspended(pid, create_time, suspend) {
            Ok(()) => Reply::Done,
            Err(err) => Reply::Error(err),
        },
        Operation::ApplyRule {
            pid,
            create_time,
            priority,
            efficiency,
            io_priority,
            memory_priority,
            cores,
        } => {
            let rule = RuleActions {
                priority,
                efficiency,
                io_priority,
                memory_priority,
                cores,
            };
            match argus_core::linux::actions::apply_rule(&rule, pid, create_time) {
                Ok(_) => Reply::Done,
                Err(err) => Reply::Error(err),
            }
        }
        Operation::ControlService { name, action } => {
            match argus_core::linux::services::control(&name, action) {
                Ok(()) => Reply::Done,
                Err(err) => Reply::Error(err),
            }
        }
        Operation::ServiceStartType { name, start_type } => {
            match argus_core::linux::services::set_start_type(&name, start_type) {
                Ok(()) => Reply::Done,
                Err(err) => Reply::Error(err),
            }
        }
        Operation::DeleteService { name } => match argus_core::linux::services::delete(&name) {
            Ok(()) => Reply::Done,
            Err(err) => Reply::Error(err),
        },
        Operation::CloseConnection {
            local_address,
            local_port,
            remote_address,
            remote_port,
        } => match argus_core::linux::connections::close_tcp(
            &local_address,
            local_port,
            &remote_address,
            remote_port,
        ) {
            Ok(()) => Reply::Done,
            Err(err) => Reply::Error(err),
        },
        Operation::DiskDetails { index } => {
            Reply::DiskDetails(Box::new(argus_core::linux::hardware::disk_details(index)))
        }
        _ => Reply::Error(ActionError::UnsupportedPlatform),
    }
}

async fn check_polkit(
    conn: &zbus::Connection,
    sender: &str,
    action_id: &str,
    interactive: bool,
) -> bool {
    let proxy = match zbus::Proxy::new(
        conn,
        "org.freedesktop.PolicyKit1",
        "/org/freedesktop/PolicyKit1/Authority",
        "org.freedesktop.PolicyKit1.Authority",
    )
    .await
    {
        Ok(p) => p,
        Err(_) => return false,
    };

    let mut subject_details: HashMap<&str, Value<'_>> = HashMap::new();
    subject_details.insert("name", Value::from(sender));
    let subject: (&str, HashMap<&str, Value<'_>>) = ("system-bus-name", subject_details);
    let details: HashMap<&str, &str> = HashMap::new();
    let flags: u32 = if interactive { 1 } else { 0 }; // 1 = AllowUserInteraction

    let result: zbus::Result<(bool, bool, HashMap<String, String>)> = proxy
        .call("CheckAuthorization", &(subject, action_id, details, flags, ""))
        .await;

    matches!(result, Ok((true, _, _)))
}

struct Activity {
    started: Instant,
    last_secs: AtomicU64,
    in_flight: AtomicUsize,
}

impl Activity {
    fn new() -> Self {
        Self {
            started: Instant::now(),
            last_secs: AtomicU64::new(0),
            in_flight: AtomicUsize::new(0),
        }
    }

    fn touch(&self) {
        self.last_secs
            .store(self.started.elapsed().as_secs(), Ordering::Release);
    }

    fn idle_for(&self) -> Duration {
        if self.in_flight.load(Ordering::Acquire) > 0 {
            return Duration::ZERO;
        }
        let now = self.started.elapsed().as_secs();
        let last = self.last_secs.load(Ordering::Acquire);
        Duration::from_secs(now.saturating_sub(last))
    }
}

struct InFlightGuard(Arc<Activity>);

impl InFlightGuard {
    fn enter(activity: &Arc<Activity>) -> Self {
        activity.in_flight.fetch_add(1, Ordering::AcqRel);
        activity.touch();
        Self(Arc::clone(activity))
    }
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.0.touch();
        self.0.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

struct HelperService {
    conn: zbus::Connection,
    activity: Arc<Activity>,
}

#[zbus::interface(name = "dev.argus.taskmanager.Helper1")]
impl HelperService {
    async fn ping(&self) -> (u32, String) {
        self.activity.touch();
        (HELPER_PROTOCOL, VERSION.to_owned())
    }

    async fn execute(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
        request_json: String,
    ) -> String {
        let _guard = InFlightGuard::enter(&self.activity);
        let req = match parse_request(&request_json) {
            Ok(req) => req,
            Err(reply) => return encode_reply(&reply),
        };
        let Some(action_id) = polkit_action_for(&req.operation) else {
            return encode_reply(&Reply::Error(ActionError::UnsupportedPlatform));
        };
        let Some(sender) = header.sender().map(|s| s.as_str().to_owned()) else {
            return encode_reply(&Reply::Error(ActionError::AccessDenied));
        };
        if !check_polkit(&self.conn, &sender, action_id, req.interactive).await {
            return encode_reply(&Reply::Error(ActionError::AccessDenied));
        }
        let reply = execute_operation(req.operation);
        encode_reply(&reply)
    }
}

fn encode_reply(reply: &Reply) -> String {
    serde_json::to_string(reply)
        .unwrap_or_else(|_| r#"{"kind":"error","value":"failed"}"#.to_owned())
}

/// Entrypoint for the `argus-helper` root binary.
pub fn run() -> i32 {
    if !argus_core::privilege::is_elevated() {
        eprintln!("argus-helper must run as root");
        return 1;
    }
    match zbus::block_on(serve()) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("argus-helper failed: {err}");
            1
        }
    }
}

async fn serve() -> zbus::Result<()> {
    let activity = Arc::new(Activity::new());
    let conn = zbus::connection::Builder::system()?
        .name(BUS_NAME)?
        .build()
        .await?;
    let service = HelperService {
        conn: conn.clone(),
        activity: Arc::clone(&activity),
    };
    conn.object_server().at(OBJECT_PATH, service).await?;

    loop {
        std::thread::sleep(Duration::from_secs(2));
        if activity.idle_for() >= IDLE_TIMEOUT {
            break;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Client side (called from unprivileged GUI / RuleRunner)
// ---------------------------------------------------------------------------

fn is_helper_absent(err: &zbus::Error) -> bool {
    match err {
        zbus::Error::MethodError(name, _, _) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.ServiceUnknown"
                | "org.freedesktop.DBus.Error.NameHasNoOwner"
                | "org.freedesktop.DBus.Error.Spawn.ServiceNotFound"
                | "org.freedesktop.DBus.Error.Spawn.ExecFailed"
                | "org.freedesktop.DBus.Error.AccessDenied"
        ),
        zbus::Error::InputOutput(_) | zbus::Error::Address(_) => true,
        _ => false,
    }
}

/// Queries whether the on-demand D-Bus helper is installed or currently active.
pub fn status() -> ServiceStatus {
    let installed = Path::new(DBUS_SERVICE_FILE).is_file();
    if !installed {
        return ServiceStatus {
            state: ServiceState::NotInstalled,
            ..Default::default()
        };
    }
    let Ok(conn) = zbus::blocking::Connection::system() else {
        return ServiceStatus {
            state: ServiceState::Unavailable,
            ..Default::default()
        };
    };
    // Check whether the helper already owns its bus name without activating it.
    let owned = zbus::blocking::fdo::DBusProxy::new(&conn)
        .ok()
        .and_then(|dbus| dbus.name_has_owner(BUS_NAME.try_into().ok()?).ok())
        .unwrap_or(false);
    if !owned {
        return ServiceStatus {
            state: ServiceState::Stopped,
            authorized: true,
            ..Default::default()
        };
    }
    let proxy = match zbus::blocking::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, BUS_NAME) {
        Ok(p) => p,
        Err(_) => {
            return ServiceStatus {
                state: ServiceState::Unavailable,
                ..Default::default()
            };
        }
    };
    match proxy.call::<_, _, (u32, String)>("Ping", &()) {
        Ok((protocol, version)) => ServiceStatus {
            state: ServiceState::Running,
            authorized: protocol == HELPER_PROTOCOL,
            version: Some(version),
            incompatible: protocol != HELPER_PROTOCOL,
            ..Default::default()
        },
        Err(_) => ServiceStatus {
            state: ServiceState::Stopped,
            authorized: true,
            ..Default::default()
        },
    }
}

/// Routes a manual interactive operation through the on-demand Linux helper.
pub fn route(operation: Operation) -> Result<Routed, ServiceIssue> {
    route_with_interaction(operation, true)
}

/// Routes an operation through the Linux helper, controlling whether Polkit
/// may display an interactive authentication prompt.
pub fn route_with_interaction(
    operation: Operation,
    interactive: bool,
) -> Result<Routed, ServiceIssue> {
    if polkit_action_for(&operation).is_none() {
        return Ok(Routed::Absent);
    }
    if let Err(err) = operation.validate() {
        return Ok(Routed::Replied(Box::new(Reply::Error(err))));
    }
    let conn = match zbus::blocking::Connection::system() {
        Ok(conn) => conn,
        Err(_) => return Ok(Routed::Absent),
    };
    let proxy = match zbus::blocking::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, BUS_NAME) {
        Ok(proxy) => proxy,
        Err(_) => return Ok(Routed::Absent),
    };
    let req = HelperRequest {
        protocol: HELPER_PROTOCOL,
        interactive,
        operation,
    };
    let payload = serde_json::to_string(&req).map_err(|e| ServiceIssue::Text {
        message: e.to_string(),
    })?;
    if payload.len() > MAX_FRAME {
        return Ok(Routed::Replied(Box::new(Reply::Error(
            ActionError::Refused,
        ))));
    }
    let reply_json: String = match proxy.call("Execute", &(payload,)) {
        Ok(json) => json,
        Err(err) if is_helper_absent(&err) => return Ok(Routed::Absent),
        Err(err) => {
            return Err(ServiceIssue::Text {
                message: err.to_string(),
            });
        }
    };
    let reply: Reply =
        serde_json::from_str(&reply_json).map_err(|_| ServiceIssue::Incompatible)?;
    if matches!(reply, Reply::ProtocolMismatch { .. }) {
        return Ok(Routed::Outdated);
    }
    Ok(Routed::Replied(Box::new(reply)))
}

/// Requests disk details via the helper (non-interactive so opening a tab
/// does not unexpectedly spam password prompts unless already authorized).
pub fn disk_details(index: u32) -> Option<argus_core::hardware::disk_details::DiskDetails> {
    match route_with_interaction(Operation::DiskDetails { index }, false) {
        Ok(Routed::Replied(reply)) => match *reply {
            Reply::DiskDetails(details) => Some(*details),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use argus_core::ProcessBirthMs;
    use argus_core::services::ServiceAction;

    #[test]
    fn maps_each_operation_to_expected_polkit_action() {
        let birth = ProcessBirthMs(1_700_000_000_000);
        assert_eq!(
            polkit_action_for(&Operation::Terminate {
                pid: 42,
                create_time: birth
            }),
            Some(ACTION_PROCESS)
        );
        assert_eq!(
            polkit_action_for(&Operation::ControlService {
                name: "cups.service".into(),
                action: ServiceAction::Restart,
            }),
            Some(ACTION_SERVICE)
        );
        assert_eq!(
            polkit_action_for(&Operation::DeleteService {
                name: "custom.service".into(),
            }),
            Some(ACTION_SERVICE_DELETE)
        );
        assert_eq!(
            polkit_action_for(&Operation::CloseConnection {
                local_address: "127.0.0.1".into(),
                local_port: 1234,
                remote_address: "127.0.0.1".into(),
                remote_port: 80,
            }),
            Some(ACTION_NETWORK)
        );
        assert_eq!(
            polkit_action_for(&Operation::DiskDetails { index: 0 }),
            Some(ACTION_HARDWARE)
        );
        assert_eq!(polkit_action_for(&Operation::RestoreTaskManager), None);
    }

    #[test]
    fn parse_request_enforces_protocol_size_and_validation() {
        let birth = ProcessBirthMs(1_700_000_000_000);
        let ok_json = serde_json::to_string(&HelperRequest {
            protocol: HELPER_PROTOCOL,
            interactive: false,
            operation: Operation::Terminate {
                pid: 99_999,
                create_time: birth,
            },
        })
        .unwrap();
        let parsed = parse_request(&ok_json).unwrap();
        assert!(!parsed.interactive);

        let wrong_proto = serde_json::to_string(&HelperRequest {
            protocol: HELPER_PROTOCOL + 1,
            interactive: true,
            operation: Operation::Ping,
        })
        .unwrap();
        assert!(matches!(
            parse_request(&wrong_proto),
            Err(Reply::ProtocolMismatch {
                protocol: HELPER_PROTOCOL
            })
        ));

        let bad_pid = serde_json::to_string(&HelperRequest {
            protocol: HELPER_PROTOCOL,
            interactive: true,
            operation: Operation::Terminate {
                pid: 1,
                create_time: birth,
            },
        })
        .unwrap();
        assert!(matches!(
            parse_request(&bad_pid),
            Err(Reply::Error(ActionError::Refused))
        ));

        let oversized = "a".repeat(MAX_FRAME + 1);
        assert!(matches!(
            parse_request(&oversized),
            Err(Reply::Error(ActionError::Refused))
        ));
    }
}
