//! One-shot privileged write-action helper (`argus-action`) invoked via `pkexec`.
//!
//! Security boundary:
//! - Runs strictly as a short-lived root process invoked by `/usr/bin/pkexec`.
//! - Accepts only fixed whitelisted subcommands and validates every argument
//!   (PID + birth timestamp + protected session check, unit name validation,
//!   exact IPv4 TCP tuple, hardcoded systemd unit / polkit rule paths).
//! - Exits immediately after performing a single operation; never listens on
//!   D-Bus or any socket.

use std::fs;
use std::net::Ipv4Addr;
use std::path::Path;
use std::process::Command;

use argus_core::actions::{ActionError, IoPriority};
use argus_core::services::{ServiceAction, StartType};
use argus_core::{BirthTime, ProcessBirthMs};

use crate::linux_telemetry::{ACTION_BIN, POLKIT_CACHE_RULE, UNIT_NAME};
use crate::wire::{Operation, Reply, Routed, ServiceIssue};

const POLKIT_CACHE_CONTENT: &str = r#"// Managed by Argus: allow short-lived Polkit authorization caching for argus-action.
polkit.addRule(function(action, subject) {
    if (action.id === "dev.argus.taskmanager.pkexec.action" &&
        subject.active &&
        subject.local &&
        (subject.isInGroup("wheel") || subject.isInGroup("sudo") || subject.isInGroup("admin"))) {
        return polkit.Result.AUTH_ADMIN_KEEP;
    }
});
"#;

const SYSTEMCTL_BIN: &str = "/usr/bin/systemctl";
const PKEXEC_BIN: &str = "/usr/bin/pkexec";

fn map_exit_code(code: Option<i32>) -> ActionError {
    match code {
        Some(0) => unreachable!("handled by caller"),
        Some(2) => ActionError::NotFound,
        Some(3) => ActionError::Refused,
        Some(126 | 127) => ActionError::AccessDenied,
        _ => ActionError::Failed,
    }
}

fn error_exit_code(err: ActionError) -> i32 {
    match err {
        ActionError::NotFound => 2,
        ActionError::Refused | ActionError::DesktopShell | ActionError::Critical => 3,
        ActionError::AccessDenied => 126,
        _ => 1,
    }
}

/// Runs the installed `/usr/lib/argus/argus-action` helper via `/usr/bin/pkexec`.
pub fn run_pkexec(args: &[&str]) -> Result<(), ServiceIssue> {
    if !Path::new(ACTION_BIN).is_file() {
        return Err(ServiceIssue::Text {
            message: "argus-action is not installed".into(),
        });
    }
    let status = Command::new(PKEXEC_BIN)
        .arg(ACTION_BIN)
        .args(args)
        .status()
        .map_err(|e| ServiceIssue::Text {
            message: e.to_string(),
        })?;
    if status.success() {
        return Ok(());
    }
    match status.code() {
        Some(126) => Err(ServiceIssue::Canceled),
        Some(127) => Err(ServiceIssue::Text {
            message: "pkexec is unavailable".into(),
        }),
        Some(code) => Err(ServiceIssue::Os { code: code as u32 }),
        None => Err(ServiceIssue::Canceled),
    }
}

/// Routes a manual write operation through one-shot `pkexec argus-action`.
/// Automatic rules and read-only queries never call this function.
pub fn route(operation: Operation) -> Result<Routed, ServiceIssue> {
    if let Err(err) = operation.validate() {
        return Ok(Routed::Replied(Box::new(Reply::Error(err))));
    }
    if !Path::new(ACTION_BIN).is_file() {
        return Ok(Routed::Absent);
    }
    let args = match encode_args(&operation) {
        Some(args) => args,
        None => return Ok(Routed::Absent),
    };
    let status = match Command::new(PKEXEC_BIN)
        .arg(ACTION_BIN)
        .args(&args)
        .status()
    {
        Ok(status) => status,
        Err(_) => return Ok(Routed::Absent),
    };
    if status.success() {
        let reply = match operation {
            Operation::Priority { priority, .. } => Reply::Priority(priority),
            _ => Reply::Done,
        };
        Ok(Routed::Replied(Box::new(reply)))
    } else {
        match status.code() {
            Some(126) | None => Err(ServiceIssue::Canceled),
            Some(127) => Err(ServiceIssue::Text {
                message: "pkexec is unavailable".into(),
            }),
            code => Ok(Routed::Replied(Box::new(Reply::Error(map_exit_code(code))))),
        }
    }
}

fn encode_args(op: &Operation) -> Option<Vec<String>> {
    match op {
        Operation::Terminate { pid, create_time } => Some(vec![
            "process".into(),
            "terminate".into(),
            pid.to_string(),
            create_time.0.to_string(),
        ]),
        Operation::Suspend {
            pid,
            create_time,
            suspend,
        } => Some(vec![
            "process".into(),
            if *suspend { "suspend" } else { "resume" }.into(),
            pid.to_string(),
            create_time.0.to_string(),
        ]),
        Operation::Priority {
            pid,
            create_time,
            priority,
        } => {
            let level = match priority {
                argus_core::actions::Priority::Idle => "idle",
                argus_core::actions::Priority::BelowNormal => "belowNormal",
                argus_core::actions::Priority::Normal => "normal",
                argus_core::actions::Priority::AboveNormal => "aboveNormal",
                argus_core::actions::Priority::High => "high",
                argus_core::actions::Priority::Realtime => "realtime",
            };
            Some(vec![
                "process".into(),
                "priority".into(),
                pid.to_string(),
                create_time.0.to_string(),
                level.into(),
            ])
        }
        Operation::IoPriority {
            pid,
            create_time,
            priority,
        } => {
            let level = match priority {
                IoPriority::VeryLow => "veryLow",
                IoPriority::Low => "low",
                IoPriority::Normal => "normal",
                _ => return None,
            };
            Some(vec![
                "process".into(),
                "ioprio".into(),
                pid.to_string(),
                create_time.0.to_string(),
                level.into(),
            ])
        }
        Operation::Cores {
            pid,
            create_time,
            change,
        } => {
            let affinity = change.affinity.as_ref()?;
            let masks: Vec<u64> = affinity.clone().into();
            let encoded = masks
                .into_iter()
                .map(|m| format!("{m:x}"))
                .collect::<Vec<_>>()
                .join(",");
            Some(vec![
                "process".into(),
                "affinity".into(),
                pid.to_string(),
                create_time.0.to_string(),
                encoded,
            ])
        }
        Operation::ControlService { name, action } => {
            let verb = match action {
                ServiceAction::Start => "start",
                ServiceAction::Stop => "stop",
                ServiceAction::Restart => "restart",
            };
            Some(vec![
                "service".into(),
                "control".into(),
                name.clone(),
                verb.into(),
            ])
        }
        Operation::ServiceStartType { name, start_type } => {
            let mode = match start_type {
                StartType::Auto => "auto",
                StartType::Manual => "manual",
                StartType::Disabled => "disabled",
                StartType::AutoDelayed => "autoDelayed",
            };
            Some(vec![
                "service".into(),
                "start-type".into(),
                name.clone(),
                mode.into(),
            ])
        }
        Operation::DeleteService { name } => {
            Some(vec!["service".into(), "delete".into(), name.clone()])
        }
        Operation::CloseConnection {
            local_address,
            local_port,
            remote_address,
            remote_port,
        } => Some(vec![
            "tcp-close".into(),
            local_address.clone(),
            local_port.to_string(),
            remote_address.clone(),
            remote_port.to_string(),
        ]),
        _ => None,
    }
}

/// Entrypoint for the `/usr/lib/argus/argus-action` binary.
pub fn run(args: &[String]) -> i32 {
    if !argus_core::privilege::is_elevated() {
        eprintln!("argus-action must run as root via pkexec");
        return 126;
    }
    match dispatch(args) {
        Ok(()) => 0,
        Err(err) => error_exit_code(err),
    }
}

fn parse_pid_birth(pid: &str, birth: &str) -> Result<(u32, ProcessBirthMs), ActionError> {
    let pid = pid.parse::<u32>().map_err(|_| ActionError::Refused)?;
    let birth = ProcessBirthMs(birth.parse::<i64>().map_err(|_| ActionError::Refused)?);
    if pid <= 1
        || pid > i32::MAX as u32
        || pid == std::process::id()
        || !matches!(birth.birth(), BirthTime::Verified(_))
    {
        return Err(ActionError::Refused);
    }
    Ok((pid, birth))
}

fn dispatch(args: &[String]) -> Result<(), ActionError> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    match refs.as_slice() {
        ["process", "terminate", pid, birth] => {
            let (pid, birth) = parse_pid_birth(pid, birth)?;
            argus_core::linux::actions::terminate(pid, birth, false)
        }
        ["process", "suspend", pid, birth] => {
            let (pid, birth) = parse_pid_birth(pid, birth)?;
            argus_core::linux::actions::set_suspended(pid, birth, true)
        }
        ["process", "resume", pid, birth] => {
            let (pid, birth) = parse_pid_birth(pid, birth)?;
            argus_core::linux::actions::set_suspended(pid, birth, false)
        }
        ["process", "priority", pid, birth, level] => {
            let (pid, birth) = parse_pid_birth(pid, birth)?;
            let priority = match *level {
                "idle" => argus_core::actions::Priority::Idle,
                "belowNormal" => argus_core::actions::Priority::BelowNormal,
                "normal" => argus_core::actions::Priority::Normal,
                "aboveNormal" => argus_core::actions::Priority::AboveNormal,
                "high" => argus_core::actions::Priority::High,
                "realtime" => argus_core::actions::Priority::Realtime,
                _ => return Err(ActionError::Refused),
            };
            argus_core::actions::set_priority(pid, birth, priority).map(drop)
        }
        ["process", "ioprio", pid, birth, level] => {
            let (pid, birth) = parse_pid_birth(pid, birth)?;
            let priority = match *level {
                "veryLow" => IoPriority::VeryLow,
                "low" => IoPriority::Low,
                "normal" => IoPriority::Normal,
                _ => return Err(ActionError::Refused),
            };
            argus_core::actions::set_io_priority(pid, birth, priority).map(drop)
        }
        ["process", "affinity", pid, birth, masks_csv] => {
            let (pid, birth) = parse_pid_birth(pid, birth)?;
            let masks: Vec<u64> = if masks_csv.is_empty() {
                Vec::new()
            } else {
                masks_csv
                    .split(',')
                    .map(|part| u64::from_str_radix(part, 16))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| ActionError::Refused)?
            };
            if masks.len() > 64 {
                return Err(ActionError::Refused);
            }
            let change = argus_core::actions::CoreChange {
                sets: None,
                affinity: Some(masks.into()),
            };
            argus_core::actions::set_cores(pid, birth, &change).map(drop)
        }
        ["service", "control", name, verb] => {
            let action = match *verb {
                "start" => ServiceAction::Start,
                "stop" => ServiceAction::Stop,
                "restart" => ServiceAction::Restart,
                _ => return Err(ActionError::Refused),
            };
            argus_core::linux::services::control(name, action)
        }
        ["service", "start-type", name, mode] => {
            let start_type = match *mode {
                "auto" => StartType::Auto,
                "manual" => StartType::Manual,
                "disabled" => StartType::Disabled,
                "autoDelayed" => StartType::AutoDelayed,
                _ => return Err(ActionError::Refused),
            };
            argus_core::linux::services::set_start_type(name, start_type)
        }
        ["service", "delete", name] => argus_core::linux::services::delete(name),
        ["tcp-close", local_ip, local_port, remote_ip, remote_port] => {
            let _: Ipv4Addr = local_ip.parse().map_err(|_| ActionError::Refused)?;
            let _: Ipv4Addr = remote_ip.parse().map_err(|_| ActionError::Refused)?;
            let lp: u16 = local_port.parse().map_err(|_| ActionError::Refused)?;
            let rp: u16 = remote_port.parse().map_err(|_| ActionError::Refused)?;
            if lp == 0 || rp == 0 {
                return Err(ActionError::Refused);
            }
            argus_core::linux::connections::close_tcp(local_ip, lp, remote_ip, rp)
        }
        ["telemetry", verb] if matches!(*verb, "enable" | "disable") => {
            let status = Command::new(SYSTEMCTL_BIN)
                .args([*verb, "--now", UNIT_NAME])
                .status()
                .map_err(|_| ActionError::Failed)?;
            if status.success() {
                Ok(())
            } else {
                Err(ActionError::Failed)
            }
        }
        ["polkit-cache", "on"] => {
            write_rule_atomic(Path::new(POLKIT_CACHE_RULE), POLKIT_CACHE_CONTENT)
        }
        ["polkit-cache", "off"] => {
            let path = Path::new(POLKIT_CACHE_RULE);
            match fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(_) => Err(ActionError::Failed),
            }
        }
        ["inspect", pid, birth, kind_str] => {
            let (pid, create_time) = parse_pid_birth(pid, birth)?;
            let kind = match *kind_str {
                "handles" => argus_core::inspector::Kind::Handles,
                "files" => argus_core::inspector::Kind::Files,
                "modules" => argus_core::inspector::Kind::Modules,
                "threads" => argus_core::inspector::Kind::Threads,
                _ => return Err(ActionError::Refused),
            };
            let report = argus_core::linux::inspector::query(argus_core::inspector::Request {
                pid,
                create_time,
                kind,
            });
            write_bounded_json(&report)
        }
        ["filelock", path] => {
            if !valid_abs_path(path) {
                return Err(ActionError::Refused);
            }
            let report = argus_core::linux::filelock::find_lockers(&[(*path).to_owned()])?;
            write_bounded_json(&report)
        }
        _ => Err(ActionError::Refused),
    }
}

fn valid_abs_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 4096
        && !path.contains('\0')
        && Path::new(path).is_absolute()
        && !Path::new(path)
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
}

fn write_rule_atomic(path: &Path, content: &str) -> Result<(), ActionError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;

    let parent = path.parent().ok_or(ActionError::Failed)?;
    fs::create_dir_all(parent).map_err(|_| ActionError::Failed)?;
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or(ActionError::Failed)?;
    let tmp = parent.join(format!(".{file_name}.{}.tmp", std::process::id()));

    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&tmp)?;
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();

    if write_result.is_err() {
        let _ = fs::remove_file(&tmp);
        return Err(ActionError::Failed);
    }
    Ok(())
}

fn write_bounded_json<T: serde::Serialize>(value: &T) -> Result<(), ActionError> {
    use std::io::Write;
    let json = serde_json::to_vec(value).map_err(|_| ActionError::Failed)?;
    if json.len() > crate::wire::MAX_REPLY {
        return Err(ActionError::Failed);
    }
    std::io::stdout()
        .write_all(&json)
        .map_err(|_| ActionError::Failed)
}

fn run_pkexec_json<T: serde::de::DeserializeOwned>(args: &[&str]) -> Result<T, ServiceIssue> {
    use std::io::Read;
    use std::process::Stdio;

    if !Path::new(ACTION_BIN).is_file() {
        return Err(ServiceIssue::Text {
            message: "argus-action is not installed".into(),
        });
    }
    let mut child = Command::new(PKEXEC_BIN)
        .arg(ACTION_BIN)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ServiceIssue::Text {
            message: e.to_string(),
        })?;
    let mut stdout = Vec::new();
    let read_res = child
        .stdout
        .take()
        .map(|pipe| {
            pipe.take((crate::wire::MAX_REPLY + 1) as u64)
                .read_to_end(&mut stdout)
        })
        .unwrap_or(Ok(0));
    if stdout.len() > crate::wire::MAX_REPLY {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ServiceIssue::Incompatible);
    }
    let status = child.wait().map_err(|e| ServiceIssue::Text {
        message: e.to_string(),
    })?;
    if !status.success() {
        return match status.code() {
            Some(126) => Err(ServiceIssue::Canceled),
            Some(127) => Err(ServiceIssue::Text {
                message: "pkexec is unavailable".into(),
            }),
            Some(code) => Err(ServiceIssue::Os { code: code as u32 }),
            None => Err(ServiceIssue::Canceled),
        };
    }
    if read_res.is_err() || stdout.len() > crate::wire::MAX_REPLY {
        return Err(ServiceIssue::Incompatible);
    }
    serde_json::from_slice(&stdout).map_err(|_| ServiceIssue::Incompatible)
}

/// Runs a one-shot privileged process inspection (`handles`/`files`/`modules`/`threads`)
/// via `pkexec argus-action`. Call only after explicit user action.
pub fn inspect_process(
    request: argus_core::inspector::Request,
) -> Result<argus_core::inspector::Report, ServiceIssue> {
    let kind = match request.kind {
        argus_core::inspector::Kind::Handles => "handles",
        argus_core::inspector::Kind::Files => "files",
        argus_core::inspector::Kind::Modules => "modules",
        argus_core::inspector::Kind::Threads => "threads",
    };
    let pid = request.pid.to_string();
    let birth = request.create_time.0.to_string();
    run_pkexec_json(&["inspect", &pid, &birth, kind])
}

/// Runs a one-shot privileged file-lock scan via `pkexec argus-action`.
/// Call only after explicit user action.
pub fn find_file_lockers(path: &str) -> Result<argus_core::filelock::LockReport, ServiceIssue> {
    if !valid_abs_path(path) {
        return Err(ServiceIssue::Text {
            message: "invalid absolute path".into(),
        });
    }
    run_pkexec_json(&["filelock", path])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_whitelisted_operations() {
        let birth = ProcessBirthMs(1_700_000_000_000);
        assert_eq!(
            encode_args(&Operation::Terminate {
                pid: 42,
                create_time: birth,
            })
            .unwrap(),
            vec!["process", "terminate", "42", "1700000000000"]
        );
        assert_eq!(
            encode_args(&Operation::ControlService {
                name: "cups.service".into(),
                action: ServiceAction::Restart,
            })
            .unwrap(),
            vec!["service", "control", "cups.service", "restart"]
        );
        assert_eq!(
            encode_args(&Operation::DeleteService {
                name: "custom.service".into(),
            })
            .unwrap(),
            vec!["service", "delete", "custom.service"]
        );
        assert_eq!(
            encode_args(&Operation::CloseConnection {
                local_address: "127.0.0.1".into(),
                local_port: 1234,
                remote_address: "127.0.0.1".into(),
                remote_port: 80,
            })
            .unwrap(),
            vec!["tcp-close", "127.0.0.1", "1234", "127.0.0.1", "80"]
        );
        assert!(encode_args(&Operation::DiskDetails { index: 0 }).is_none());
        assert!(encode_args(&Operation::RestoreTaskManager).is_none());
        assert_eq!(
            encode_args(&Operation::Cores {
                pid: 42,
                create_time: birth,
                change: argus_core::actions::CoreChange {
                    sets: None,
                    affinity: Some(vec![0x0fu64].into()),
                },
            })
            .unwrap(),
            vec!["process", "affinity", "42", "1700000000000", "f"]
        );
    }

    #[test]
    fn rejects_invalid_pid_and_birth() {
        assert!(parse_pid_birth("1", "1700000000000").is_err());
        assert!(parse_pid_birth("42", "0").is_err());
        assert!(parse_pid_birth("abc", "1700000000000").is_err());
        assert!(parse_pid_birth("99999", "1700000000000").is_ok());
    }

    #[test]
    fn rejects_unsafe_filelock_paths() {
        assert!(!valid_abs_path(""));
        assert!(!valid_abs_path("relative/file"));
        assert!(!valid_abs_path("/tmp/../etc/shadow"));
        assert!(!valid_abs_path("/tmp/foo\0bar"));
        assert!(valid_abs_path("/tmp/test.lock"));
    }

    #[test]
    fn writes_rule_atomically_with_0644_mode() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("argus-rule-test-{}", std::process::id()));
        let path = dir.join("50-argus-taskmanager.rules");
        write_rule_atomic(&path, "test rule").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "test rule");
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644);
        let _ = fs::remove_dir_all(&dir);
    }
}
