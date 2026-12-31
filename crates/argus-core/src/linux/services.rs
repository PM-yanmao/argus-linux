//! Linux systemd service enumeration and control (with graceful empty fallback
//! when systemd is absent, e.g. inside containers or sandboxes).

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
    !name.is_empty()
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
            "disabled" | "masked" | "masked-runtime" => "disabled",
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
        .args(["--no-pager", "--plain", "--no-legend", "list-units", "--type=service", "--all"])
        .output()
    else {
        return Ok(Vec::new());
    };
    if !units_out.status.success() {
        return Ok(Vec::new());
    }

    let unit_files_cache = UNIT_FILES_CACHE.get_or_init(|| Mutex::new(None));
    let cached_start_types = unit_files_cache
        .lock()
        .ok()
        .and_then(|guard| {
            guard
                .as_ref()
                .filter(|(at, _)| now.saturating_duration_since(*at) < UNIT_FILES_TTL)
                .map(|(_, map)| map.clone())
        });
    let start_types = match cached_start_types {
        Some(map) => map,
        None => {
            let map = Command::new("systemctl")
                .args(["--no-pager", "--plain", "--no-legend", "list-unit-files", "--type=service"])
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

    let pids = cgroup_service_pids();
    let text = String::from_utf8_lossy(&units_out.stdout);
    let list = parse_list_units(&text, &start_types, &pids);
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
            return Err(map_systemctl_error(&String::from_utf8_lossy(&pk_out.stderr)));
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
    let res = run_systemctl(&[verb, name]);
    if res.is_ok() {
        invalidate_caches(false);
    }
    res
}

pub fn set_start_type(name: &str, start_type: StartType) -> Result<(), ActionError> {
    if !valid_unit_name(name) {
        return Err(ActionError::Refused);
    }
    let verb = match start_type {
        StartType::Auto | StartType::AutoDelayed => "enable",
        StartType::Disabled | StartType::Manual => "disable",
    };
    let res = run_systemctl(&[verb, name]);
    if res.is_ok() {
        invalidate_caches(true);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_systemctl_units_and_files() {
        let unit_files = "\
NetworkManager.service enabled enabled
cups.service disabled disabled
dbus-broker.service static -
";
        let files = parse_unit_files(unit_files);
        assert_eq!(files.get("NetworkManager.service"), Some(&"auto"));
        assert_eq!(files.get("cups.service"), Some(&"disabled"));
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
        assert_eq!(parsed[1].start_type, Some("disabled"));
    }
}
