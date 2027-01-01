//! Read-only Linux process inspection backed by `/proc/<pid>/{fd,fdinfo,maps,task}`.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;

use crate::error::ActionError;
use crate::inspector::{Entry, Kind, MAX_ENTRIES, Report, Request};

fn clk_tck() -> u64 {
    let v = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if v > 0 { v as u64 } else { 100 }
}

fn read_fd_flags(pid: u32, fd_name: &str) -> Option<u32> {
    let text = fs::read_to_string(format!("/proc/{pid}/fdinfo/{fd_name}")).ok()?;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("flags:") {
            return u32::from_str_radix(rest.trim(), 8).ok();
        }
    }
    None
}

fn classify_fd(target: &str) -> &'static str {
    if target.starts_with("socket:") {
        "Socket"
    } else if target.starts_with("pipe:") {
        "Pipe"
    } else if target.starts_with("anon_inode:") {
        "AnonInode"
    } else if target.starts_with("/dev/") {
        "Device"
    } else if target.starts_with('/') {
        if fs::metadata(target).is_ok_and(|m| m.is_dir()) {
            "Directory"
        } else {
            "File"
        }
    } else {
        "Other"
    }
}

fn map_io_err(err: std::io::Error) -> ActionError {
    match err.kind() {
        ErrorKind::NotFound => ActionError::NotFound,
        ErrorKind::PermissionDenied => ActionError::AccessDenied,
        _ => err
            .raw_os_error()
            .map(|c| ActionError::Os { code: c as u32 })
            .unwrap_or(ActionError::Failed),
    }
}

fn query_handles(pid: u32) -> Result<(Vec<Entry>, bool), ActionError> {
    let dir = fs::read_dir(format!("/proc/{pid}/fd")).map_err(map_io_err)?;
    let mut entries = Vec::new();
    let mut incomplete = false;
    for entry in dir.flatten() {
        if entries.len() >= MAX_ENTRIES {
            incomplete = true;
            break;
        }
        let name = entry.file_name();
        let Some(fd_str) = name.to_str() else {
            continue;
        };
        let Ok(fd_num) = fd_str.parse::<u64>() else {
            continue;
        };
        let Ok(link) = fs::read_link(entry.path()) else {
            continue;
        };
        let target = link.to_string_lossy().into_owned();
        let object_type = classify_fd(&target).to_owned();
        let access = read_fd_flags(pid, fd_str).unwrap_or(0);
        entries.push(Entry::Handle {
            value: fd_num,
            object_type: Some(object_type),
            name: Some(target),
            access,
        });
    }
    entries.sort_by_key(|e| match e {
        Entry::Handle { value, .. } => *value,
        _ => 0,
    });
    Ok((entries, incomplete))
}

fn query_files(pid: u32) -> Result<(Vec<Entry>, bool), ActionError> {
    let dir = fs::read_dir(format!("/proc/{pid}/fd")).map_err(map_io_err)?;
    let mut entries = Vec::new();
    let mut incomplete = false;
    for entry in dir.flatten() {
        if entries.len() >= MAX_ENTRIES {
            incomplete = true;
            break;
        }
        let name = entry.file_name();
        let Some(fd_str) = name.to_str() else {
            continue;
        };
        let Ok(fd_num) = fd_str.parse::<u64>() else {
            continue;
        };
        let Ok(link) = fs::read_link(entry.path()) else {
            continue;
        };
        let target = link.to_string_lossy().into_owned();
        if !target.starts_with('/') {
            continue;
        }
        let access = read_fd_flags(pid, fd_str);
        entries.push(Entry::File {
            value: fd_num,
            path: Some(target),
            access,
        });
    }
    entries.sort_by_key(|e| match e {
        Entry::File { value, .. } => *value,
        _ => 0,
    });
    Ok((entries, incomplete))
}

fn parse_maps_line(line: &str) -> Option<(u64, u64, &str, &str)> {
    let (range, rest) = line.split_once(' ')?;
    let (start_s, end_s) = range.split_once('-')?;
    let start = u64::from_str_radix(start_s, 16).ok()?;
    let end = u64::from_str_radix(end_s, 16).ok()?;
    let rest = rest.trim_start();
    let (perms, rest) = rest.split_once(' ')?;
    let rest = rest.trim_start();
    let (_offset, rest) = rest.split_once(' ')?;
    let rest = rest.trim_start();
    let (_dev, rest) = rest.split_once(' ')?;
    let rest = rest.trim_start();
    let (_inode, rest) = rest.split_once(' ')?;
    let path_part = rest.trim_start();
    if !path_part.starts_with('/') {
        return None;
    }
    Some((start, end, perms, path_part))
}

fn is_module_mapping(perms: &str, path: &str, exe_path: Option<&str>) -> bool {
    perms.contains('x')
        || path.ends_with(".so")
        || path.contains(".so.")
        || exe_path.is_some_and(|exe| exe == path)
}

fn query_modules(pid: u32) -> Result<(Vec<Entry>, bool), ActionError> {
    let text = fs::read_to_string(format!("/proc/{pid}/maps")).map_err(map_io_err)?;
    let exe_path = fs::read_link(format!("/proc/{pid}/exe"))
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    let mut agg: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    for line in text.lines() {
        let Some((start, end, perms, path_part)) = parse_maps_line(line) else {
            continue;
        };
        if !is_module_mapping(perms, path_part, exe_path.as_deref()) {
            continue;
        }
        let span = end.saturating_sub(start);
        let entry = agg.entry(path_part.to_owned()).or_insert((start, 0));
        if start < entry.0 {
            entry.0 = start;
        }
        entry.1 = entry.1.saturating_add(span);
    }
    let mut rows: Vec<(u64, u32, String)> = agg
        .into_iter()
        .map(|(path, (base, size))| (base, size.min(u32::MAX as u64) as u32, path))
        .collect();
    rows.sort_by_key(|r| r.0);
    let incomplete = rows.len() > MAX_ENTRIES;
    let entries = rows
        .into_iter()
        .take(MAX_ENTRIES)
        .map(|(base, size, path)| Entry::Module {
            base,
            size: Some(size),
            path: Some(path),
        })
        .collect();
    Ok((entries, incomplete))
}

fn read_context_switches(pid: u32, tid: u32) -> u32 {
    let Ok(text) = fs::read_to_string(format!("/proc/{pid}/task/{tid}/status")) else {
        return 0;
    };
    let mut total = 0u64;
    for line in text.lines() {
        if let Some(rest) = line
            .strip_prefix("voluntary_ctxt_switches:")
            .or_else(|| line.strip_prefix("nonvoluntary_ctxt_switches:"))
            && let Ok(n) = rest.trim().parse::<u64>()
        {
            total = total.saturating_add(n);
        }
    }
    total.min(u32::MAX as u64) as u32
}

fn map_wchan(wchan: &str) -> u32 {
    let w = wchan.trim();
    if w.is_empty() || w == "0" {
        return 0; // Executive / running
    }
    if w.contains("nanosleep") || w.contains("hrtimeout") || w.contains("schedule_timeout") {
        31 // DelayExecution
    } else if w.contains("io_schedule") || w.contains("folio_wait") || w.contains("wait_on_page") {
        2 // WrPageIn
    } else if w.contains("futex")
        || w.contains("poll")
        || w.contains("select")
        || w.contains("pipe_")
        || w.contains("skb_wait")
        || w.contains("unix_stream")
        || w.contains("do_wait")
        || w.contains("wait_woken")
    {
        6 // UserRequest
    } else {
        0
    }
}

fn read_wait_reason(pid: u32, tid: u32) -> u32 {
    fs::read_to_string(format!("/proc/{pid}/task/{tid}/wchan"))
        .map(|s| map_wchan(&s))
        .unwrap_or(0)
}

fn query_threads(pid: u32) -> Result<(Vec<Entry>, bool), ActionError> {
    let dir = fs::read_dir(format!("/proc/{pid}/task")).map_err(map_io_err)?;
    let tck = clk_tck().max(1);
    let mut entries = Vec::new();
    let mut incomplete = false;
    for entry in dir.flatten() {
        if entries.len() >= MAX_ENTRIES {
            incomplete = true;
            break;
        }
        let name = entry.file_name();
        let Some(tid_str) = name.to_str() else {
            continue;
        };
        let Ok(tid) = tid_str.parse::<u32>() else {
            continue;
        };
        let Ok(stat_text) = fs::read_to_string(entry.path().join("stat")) else {
            continue;
        };
        let Some(stat) = super::process::parse_proc_pid_stat(&stat_text) else {
            continue;
        };
        let state = match stat.state {
            'R' => 2,
            'S' | 'D' | 'T' | 't' => 5,
            'Z' => 4,
            _ => 0,
        };
        let cpu_ms = stat
            .utime
            .saturating_add(stat.stime)
            .saturating_mul(1000)
            / tck;
        let switches = read_context_switches(pid, tid);
        entries.push(Entry::Thread {
            tid,
            start: 0,
            priority: stat.priority,
            state,
            wait_reason: read_wait_reason(pid, tid),
            cpu_ms,
            switches,
        });
    }
    entries.sort_by_key(|e| match e {
        Entry::Thread { tid, .. } => *tid,
        _ => 0,
    });
    Ok((entries, incomplete))
}

pub fn query(request: Request) -> Report {
    let pid = request.pid;
    if let Err(err) = fs::metadata(format!("/proc/{pid}")) {
        return Report {
            request,
            entries: Vec::new(),
            error: Some(map_io_err(err)),
            incomplete: false,
        };
    }
    if request.create_time.0 > 0 {
        let actual = fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .as_deref()
            .and_then(super::process::parse_proc_pid_stat)
            .map(|stat| {
                super::process::birth_ms_from_ticks(
                    super::system::read_boot_time_secs(),
                    stat.starttime_ticks,
                    super::process::clk_tck(),
                )
            });
        if actual != Some(request.create_time) {
            return Report {
                request,
                entries: Vec::new(),
                error: Some(ActionError::NotFound),
                incomplete: false,
            };
        }
    }
    let result = match request.kind {
        Kind::Handles => query_handles(pid),
        Kind::Files => query_files(pid),
        Kind::Modules => query_modules(pid),
        Kind::Threads => query_threads(pid),
    };
    match result {
        Ok((entries, incomplete)) => Report {
            request,
            entries,
            error: None,
            incomplete,
        },
        Err(err) => Report {
            request,
            entries: Vec::new(),
            error: Some(err),
            incomplete: false,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::ProcessBirthMs;

    #[test]
    fn linux_inspector_queries_current_process() {
        let pid = std::process::id();
        for kind in Kind::ALL {
            let report = query(Request {
                pid,
                create_time: ProcessBirthMs::PENDING,
                kind,
            });
            assert!(report.error.is_none(), "kind={kind:?} err={:?}", report.error);
            if matches!(kind, Kind::Handles | Kind::Modules | Kind::Threads) {
                assert!(!report.entries.is_empty(), "kind={kind:?} was empty");
            }
        }
    }

    #[test]
    fn parses_maps_preserving_spaces_and_filters_modules() {
        let line = "7f000000-7f001000 r-xp 00000000 08:01 12345   /opt/My  App/libfoo.so.1";
        let (start, end, perms, path) = parse_maps_line(line).unwrap();
        assert_eq!(start, 0x7f00_0000);
        assert_eq!(end, 0x7f00_1000);
        assert_eq!(perms, "r-xp");
        assert_eq!(path, "/opt/My  App/libfoo.so.1");
        assert!(is_module_mapping(perms, path, None));
        assert!(!is_module_mapping(
            "r--p",
            "/usr/share/fonts/DejaVuSans.ttf",
            None
        ));
        assert!(is_module_mapping("r--p", "/usr/lib/libc.so.6", None));
        assert!(is_module_mapping("r--p", "/usr/bin/app", Some("/usr/bin/app")));
    }

    #[test]
    fn maps_linux_wchan_wait_reasons() {
        assert_eq!(map_wchan("0"), 0);
        assert_eq!(map_wchan(""), 0);
        assert_eq!(map_wchan("hrtimer_nanosleep"), 31);
        assert_eq!(map_wchan("io_schedule"), 2);
        assert_eq!(map_wchan("futex_wait_queue_me"), 6);
        assert_eq!(map_wchan("do_sys_poll"), 6);
    }
}
