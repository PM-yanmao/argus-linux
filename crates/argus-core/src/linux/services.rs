//! Linux systemd service enumeration and control (with graceful empty fallback
//! when systemd is absent, e.g. inside containers or sandboxes).

mod managed;
pub use managed::{can_delete, delete, run as run_service_action};

use std::collections::HashMap;
use std::fs;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::error::ActionError;
use crate::services::{ServiceAction, ServiceInfo, StartType};

const UNIT_FILES_TTL: Duration = Duration::from_secs(60);
const SERVICES_TTL: Duration = Duration::from_secs(5);

type UnitFilesCache = Mutex<Option<(Instant, HashMap<String, &'static str>)>>;
type ServicesCache = Mutex<Option<(Instant, Vec<ServiceInfo>)>>;

static UNIT_FILES_CACHE: OnceLock<UnitFilesCache> = OnceLock::new();
static SERVICES_CACHE: OnceLock<ServicesCache> = OnceLock::new();

fn invalidate_caches(include_unit_files: bool) {
    if let Some(cache) = SERVICES_CACHE.get()
        && let Ok(mut guard) = cache.lock()
    {
        *guard = None;
    }
    if include_unit_files
        && let Some(cache) = UNIT_FILES_CACHE.get()
        && let Ok(mut guard) = cache.lock()
    {
        *guard = None;
    }
}

fn valid_unit_name(name: &str) -> bool {
    name.ends_with(".service")
        && name.len() > ".service".len()
        && !name.starts_with('-')
        && name.len() <= 256
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'@' | b'.' | b'_' | b'-' | b':'))
}

pub fn parse_unit_files(text: &str) -> HashMap<String, &'static str> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(unit) = parts.next() else { continue };
        let Some(state) = parts.next() else { continue };
        let start_type = match state {
            "enabled" | "enabled-runtime" => "auto",
            "masked" | "masked-runtime" => "disabled",
            _ => "manual",
        };
        map.insert(unit.to_owned(), start_type);
    }
    map
}

pub fn parse_list_units(
    text: &str,
    start_types: &HashMap<String, &'static str>,
    unit_pids: &HashMap<String, u32>,
) -> Vec<ServiceInfo> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut it = trimmed.splitn(5, char::is_whitespace);
        let Some(unit) = it.next().filter(|s| s.ends_with(".service")) else {
            continue;
        };
        let rest: String = it.collect::<Vec<_>>().join(" ");
        let mut fields = rest.split_whitespace();
        let _load = fields.next().unwrap_or("");
        let active = fields.next().unwrap_or("");
        let sub = fields.next().unwrap_or("");
        let description = fields.collect::<Vec<_>>().join(" ");

        let state = match (active, sub) {
            ("active", "running") => "running",
            ("activating", _) => "startPending",
            ("deactivating", _) => "stopPending",
            _ => "stopped",
        };
        let can_stop = state == "running";
        let display_name = unit.strip_suffix(".service").unwrap_or(unit).to_owned();
        let start_type = start_types.get(unit).copied();
        let pid = if state == "running" {
            unit_pids.get(unit).copied().unwrap_or(0)
        } else {
            0
        };
        out.push(ServiceInfo {
            name: unit.to_owned(),
            display_name,
            description: (!description.is_empty()).then(|| Arc::from(description)),
            state,
            start_type,
            pending_start_type: None,
            registry_start_type_allowed: false,
            pid,
            path: None,
            account: None,
            can_stop,
            shared: false,
        });
    }
    out
}

fn cgroup_service_pids() -> HashMap<String, u32> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return map;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if let Ok(cg) = fs::read_to_string(entry.path().join("cgroup"))
            && let Some(unit) = cg
                .lines()
                .filter_map(|l| l.rsplit('/').next())
                .find(|seg| seg.ends_with(".service"))
        {
            map.entry(unit.to_owned()).or_insert(pid);
        }
    }
    map
}

pub(crate) fn config_memory() -> Option<crate::diagnostics::memory::Estimate> {
    use crate::diagnostics::memory::Estimate;
    let cache = SERVICES_CACHE.get()?.try_lock().ok()?;
    let (_, list) = cache.as_ref()?;
    let mut size = Estimate::vector(list);
    for s in list {
        size.bytes += s.name.capacity() + s.display_name.capacity();
        size.bytes += [&s.description, &s.path, &s.account]
            .into_iter()
            .flatten()
            .map(|v| v.len())
            .sum::<usize>();
    }
    Some(size)
}

fn unit_details() -> HashMap<String, super::service_details::UnitDetails> {
    Command::new("systemctl")
        .args([
            "show",
            "--all",
            "--no-pager",
            "--property=Id,MainPID,User,DynamicUser,LoadState,ExecStart",
            "--",
            "*.service",
        ])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| super::service_details::parse_show(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default()
}

pub fn list() -> Result<Vec<ServiceInfo>, ActionError> {
    let now = Instant::now();
    let services_cache = SERVICES_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = services_cache.lock()
        && let Some((at, cached)) = guard.as_ref()
        && now.saturating_duration_since(*at) < SERVICES_TTL
    {
        return Ok(cached.clone());
    }

    let Ok(units_out) = Command::new("systemctl")
        .args([
            "--no-pager",
            "--plain",
            "--no-legend",
            "list-units",
            "--type=service",
            "--all",
        ])
        .output()
    else {
        return Ok(Vec::new());
    };
    if !units_out.status.success() {
        return Ok(Vec::new());
    }

    let unit_files_cache = UNIT_FILES_CACHE.get_or_init(|| Mutex::new(None));
    let cached_start_types = unit_files_cache.lock().ok().and_then(|guard| {
        guard
            .as_ref()
            .filter(|(at, _)| now.saturating_duration_since(*at) < UNIT_FILES_TTL)
            .map(|(_, map)| map.clone())
    });
    let start_types = match cached_start_types {
        Some(map) => map,
        None => {
            let map = Command::new("systemctl")
                .args([
                    "--no-pager",
                    "--plain",
                    "--no-legend",
                    "list-unit-files",
                    "--type=service",
                ])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| parse_unit_files(&String::from_utf8_lossy(&o.stdout)))
                .unwrap_or_default();
            if let Ok(mut guard) = unit_files_cache.lock() {
                *guard = Some((now, map.clone()));
            }
            map
        }
    };

    let mut details = unit_details();
    let pids = if details.is_empty() {
        cgroup_service_pids()
    } else {
        HashMap::new()
    };
    let text = String::from_utf8_lossy(&units_out.stdout);
    let mut list = parse_list_units(&text, &start_types, &pids);
    // Inactive units may have been garbage-collected by the manager.
    let loaded: std::collections::HashSet<_> = list.iter().map(|s| s.name.clone()).collect();
    let mut extra: Vec<_> = start_types
        .keys()
        .filter(|name| {
            !loaded.contains(*name)
                && valid_unit_name(name)
                && !name.contains('@')
                && (managed::delayed(name) || managed::can_delete(name))
        })
        .collect();
    extra.sort();
    for name in extra {
        list.extend(parse_list_units(
            &format!("{name} loaded inactive dead"),
            &start_types,
            &pids,
        ));
    }
    let users = super::process::load_passwd_users();
    for service in &mut list {
        if service.start_type == Some("manual") && managed::enabled_timer(&service.name) {
            service.start_type = Some("autoDelayed");
        }
        if let Some(info) = details.remove(&service.name) {
            if service.state == "running" {
                service.pid = info.pid;
            }
            service.path = info.path.map(Arc::from);
            service.account = info.account.map(Arc::from);
        }
        if service.pid == 0 {
            continue;
        }
        use std::os::unix::fs::MetadataExt;
        let dir = std::path::PathBuf::from(format!("/proc/{}", service.pid));
        service.path = std::fs::read_link(dir.join("exe"))
            .ok()
            .map(|path| path.to_string_lossy().into_owned().into())
            .or_else(|| service.path.take());
        service.account = std::fs::metadata(dir)
            .ok()
            .map(|m| {
                users
                    .get(&m.uid())
                    .cloned()
                    .unwrap_or_else(|| m.uid().to_string().into())
            })
            .or_else(|| service.account.take());
    }
    if let Ok(mut guard) = services_cache.lock() {
        *guard = Some((now, list.clone()));
    }
    Ok(list)
}

fn map_systemctl_error(stderr: &str) -> ActionError {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("access denied")
        || lower.contains("interactive authentication")
        || lower.contains("permission denied")
        || lower.contains("not authorized")
    {
        ActionError::AccessDenied
    } else if lower.contains("not found") || lower.contains("could not be found") {
        ActionError::NotFound
    } else {
        ActionError::Failed
    }
}

fn run_systemctl(args: &[&str]) -> Result<(), ActionError> {
    let output = Command::new("systemctl")
        .args(args)
        .output()
        .map_err(|_| ActionError::Failed)?;
    if output.status.success() {
        return Ok(());
    }
    let err = map_systemctl_error(&String::from_utf8_lossy(&output.stderr));
    if err == ActionError::AccessDenied && !crate::privilege::is_elevated() {
        let mut pk_args = Vec::with_capacity(args.len() + 1);
        pk_args.push("systemctl");
        pk_args.extend_from_slice(args);
        if let Ok(pk_out) = Command::new("pkexec").args(&pk_args).output() {
            if pk_out.status.success() {
                return Ok(());
            }
            if matches!(pk_out.status.code(), Some(126 | 127)) {
                return Err(ActionError::AccessDenied);
            }
            return Err(map_systemctl_error(&String::from_utf8_lossy(
                &pk_out.stderr,
            )));
        }
    }
    Err(err)
}

pub fn control(name: &str, action: ServiceAction) -> Result<(), ActionError> {
    if !valid_unit_name(name) {
        return Err(ActionError::Refused);
    }
    let verb = match action {
        ServiceAction::Start => "start",
        ServiceAction::Stop => "stop",
        ServiceAction::Restart => "restart",
    };
    let res = run_systemctl(&[verb, "--", name]);
    if res.is_ok() {
        invalidate_caches(false);
    }
    res
}

pub fn set_start_type(name: &str, start_type: StartType) -> Result<(), ActionError> {
    if !valid_unit_name(name) {
        return Err(ActionError::Refused);
    }
    if start_type == StartType::AutoDelayed || managed::delayed(name) {
        return managed::change(name, start_type);
    }
    let (verb, expected) = start_change(start_type)?;
    let current = unit_file_state(name)?;
    if current == expected {
        return Ok(());
    }
    let masked = matches!(current.as_str(), "masked" | "masked-runtime");
    let runtime = current == "masked-runtime";
    if masked && start_type != StartType::Disabled {
        if runtime {
            run_systemctl(&["unmask", "--runtime", "--", name])?;
        } else {
            run_systemctl(&["unmask", "--", name])?;
        }
        invalidate_caches(true);
    }
    let result = (|| {
        if masked && unit_file_state(name)? == expected {
            return Ok(());
        }
        run_systemctl(&[verb, "--", name])?;
        if unit_file_state(name)? == expected {
            Ok(())
        } else {
            Err(ActionError::Failed)
        }
    })();
    if result.is_err() && masked && start_type != StartType::Disabled {
        // Unmask and enable/disable are separate systemd operations.
        let restored = if runtime {
            run_systemctl(&["mask", "--runtime", "--", name])
        } else {
            run_systemctl(&["mask", "--", name])
        };
        if restored.is_err() {
            crate::diagnostics::warn("service start mode", "previous mask could not be restored");
        }
    }
    invalidate_caches(true);
    result
}

fn start_change(kind: StartType) -> Result<(&'static str, &'static str), ActionError> {
    match kind {
        StartType::Auto => Ok(("enable", "enabled")),
        StartType::Manual => Ok(("disable", "disabled")),
        StartType::Disabled => Ok(("mask", "masked")),
        StartType::AutoDelayed => Err(ActionError::UnsupportedPlatform),
    }
}

fn unit_file_state(name: &str) -> Result<String, ActionError> {
    let out = Command::new("systemctl")
        .args(["is-enabled", "--", name])
        .output()
        .map_err(|_| ActionError::Failed)?;
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    match state.as_str() {
        "" | "not-found" => Err(ActionError::NotFound),
        "enabled" | "disabled" | "enabled-runtime" | "masked" | "masked-runtime" => Ok(state),
        _ => Err(ActionError::UnsupportedPlatform),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_modes_are_distinct() {
        assert!(!valid_unit_name("--force.service"));
        assert!(!valid_unit_name("other.socket"));
        assert_eq!(
            start_change(StartType::Manual).unwrap(),
            ("disable", "disabled")
        );
        assert_eq!(
            start_change(StartType::Disabled).unwrap(),
            ("mask", "masked")
        );
        assert!(start_change(StartType::AutoDelayed).is_err());
        assert_eq!(
            parse_unit_files("demo.service masked -")["demo.service"],
            "disabled"
        );
    }

    #[test]
    #[ignore = "requires a running systemd system manager"]
    fn live_system_services() {
        let list = list().unwrap();
        assert!(
            list.iter()
                .any(|s| s.pid > 0 && s.account.is_some() && s.path.is_some())
        );
        assert!(
            list.iter()
                .any(|s| s.state == "stopped" && s.path.is_some() && s.account.is_some())
        );
        assert_eq!(config_memory().unwrap().count, list.len());
    }

    #[test]
    fn parses_systemctl_units_and_files() {
        let unit_files = "\
NetworkManager.service enabled enabled
cups.service disabled disabled
dbus-broker.service static -
";
        let files = parse_unit_files(unit_files);
        assert_eq!(files.get("NetworkManager.service"), Some(&"auto"));
        assert_eq!(files.get("cups.service"), Some(&"manual"));
        assert_eq!(files.get("dbus-broker.service"), Some(&"manual"));

        let units = "\
NetworkManager.service loaded active running Network Manager
cups.service loaded inactive dead CUPS Scheduler
";
        let mut pids = HashMap::new();
        pids.insert("NetworkManager.service".into(), 912);
        let parsed = parse_list_units(units, &files, &pids);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "NetworkManager.service");
        assert_eq!(parsed[0].state, "running");
        assert_eq!(parsed[0].start_type, Some("auto"));
        assert_eq!(parsed[0].pid, 912);
        assert_eq!(parsed[1].state, "stopped");
        assert_eq!(parsed[1].start_type, Some("manual"));
    }
}
