//! Linux open-file / lock inspection by scanning `/proc/<pid>/{fd,cwd,maps}`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::ActionError;
use crate::filelock::{LockReport, Locker};
use crate::identity::ProcessBirthMs;

fn path_matches(candidate: &Path, targets: &[PathBuf]) -> bool {
    targets
        .iter()
        .any(|target| candidate == target || candidate.starts_with(target))
}

fn process_birth(pid: u32, btime_secs: u64) -> ProcessBirthMs {
    let Ok(stat_text) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return ProcessBirthMs::PENDING;
    };
    let Some(stat) = super::process::parse_proc_pid_stat(&stat_text) else {
        return ProcessBirthMs::PENDING;
    };
    let ticks_per_sec = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    let ms = btime_secs
        .saturating_mul(1000)
        .saturating_add(stat.starttime_ticks.saturating_mul(1000) / ticks_per_sec);
    ProcessBirthMs::from_raw(ms as i64)
}

pub fn find_lockers(paths: &[String]) -> Result<LockReport, ActionError> {
    let mut targets = Vec::with_capacity(paths.len());
    for raw in paths {
        let path = Path::new(raw);
        if !path.exists() {
            return Err(ActionError::NotFound);
        }
        targets.push(fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()));
    }

    let btime_secs = super::system::read_boot_time_secs();
    let mut hits: HashMap<u32, (usize, Option<String>)> = HashMap::new();

    if let Ok(procs) = fs::read_dir("/proc") {
        for entry in procs.flatten() {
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
            let pdir = entry.path();
            if let Ok(fds) = fs::read_dir(pdir.join("fd")) {
                for fd in fds.flatten() {
                    if let Ok(target) = fs::read_link(fd.path())
                        && path_matches(&target, &targets)
                    {
                        let rec = hits.entry(pid).or_insert((0, None));
                        rec.0 += 1;
                        if rec.1.is_none() {
                            rec.1 = Some(target.to_string_lossy().into_owned());
                        }
                    }
                }
            }
            if let Ok(cwd) = fs::read_link(pdir.join("cwd"))
                && path_matches(&cwd, &targets)
            {
                let rec = hits.entry(pid).or_insert((0, None));
                rec.0 += 1;
                if rec.1.is_none() {
                    rec.1 = Some(cwd.to_string_lossy().into_owned());
                }
            }
        }
    }

    let mut lockers: Vec<Locker> = hits
        .into_iter()
        .map(|(pid, (count, sample_path))| {
            let app_name = fs::read_to_string(format!("/proc/{pid}/comm"))
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("PID {pid}"));
            Locker {
                pid,
                create_time: process_birth(pid, btime_secs),
                app_name,
                service: None,
                kind: "other".into(),
                handle_count: count,
                handle_path: sample_path,
            }
        })
        .collect();
    lockers.sort_by_key(|l| l.pid);

    Ok(LockReport {
        lockers,
        files_checked: targets.len(),
        unchecked: 0,
        truncated: false,
        handles: None,
        restart_error: None,
    })
}
