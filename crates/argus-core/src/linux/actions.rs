//! Linux process control operations (`SIGTERM`/`SIGKILL`, `SIGSTOP`/`SIGCONT`,
//! `setpriority`, `sched_setaffinity`, `sched_getaffinity`, `ioprio_set`/`ioprio_get`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

use crate::error::ActionError;
use crate::identity::ProcessBirthMs;
use crate::process::{CoreLimits, IoPriority};

pub fn is_protected_session_process(pid: u32, comm: &str) -> bool {
    if pid <= 1 {
        return true;
    }
    let lower = comm.trim().to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "kwin_wayland"
            | "kwin_x11"
            | "plasmashell"
            | "ksmserver"
            | "gnome-shell"
            | "mutter"
            | "sway"
            | "hyprland"
            | "wayfire"
            | "labwc"
            | "river"
            | "niri"
            | "i3"
            | "openbox"
            | "xfwm4"
            | "xfce4-session"
            | "cinnamon"
            | "marco"
            | "mate-session"
            | "xorg"
            | "xwayland"
    ) {
        return true;
    }
    if lower == "systemd"
        && let Ok(cmdline) = fs::read_to_string(format!("/proc/{pid}/cmdline"))
        && cmdline.split('\0').any(|arg| arg == "--user")
    {
        return true;
    }
    false
}

fn check_not_protected(pid: u32) -> Result<(), ActionError> {
    if pid <= 1 {
        return Err(ActionError::DesktopShell);
    }
    let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
    if is_protected_session_process(pid, comm.trim()) {
        return Err(ActionError::DesktopShell);
    }
    Ok(())
}

fn pkexec_kill(pids: &[u32], sig_flag: &str) -> Result<(), ActionError> {
    if pids.is_empty() {
        return Ok(());
    }
    let pid_args: Vec<String> = pids.iter().map(u32::to_string).collect();
    let out = Command::new("pkexec")
        .arg("kill")
        .arg(sig_flag)
        .args(&pid_args)
        .output()
        .map_err(|_| ActionError::Failed)?;
    if out.status.success() {
        Ok(())
    } else if matches!(out.status.code(), Some(126 | 127)) {
        Err(ActionError::AccessDenied)
    } else {
        Err(ActionError::Failed)
    }
}

fn map_errno(errno: i32) -> ActionError {
    match errno {
        libc::ESRCH => ActionError::NotFound,
        libc::EPERM | libc::EACCES => ActionError::AccessDenied,
        _ => ActionError::Os { code: errno as u32 },
    }
}

fn send_signal(pid: u32, sig: libc::c_int) -> Result<(), ActionError> {
    if pid == 0 {
        return Err(ActionError::AccessDenied);
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, sig) };
    if rc == 0 {
        Ok(())
    } else {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        Err(map_errno(errno))
    }
}

pub fn terminate(pid: u32, _expected: ProcessBirthMs, force: bool) -> Result<(), ActionError> {
    check_not_protected(pid)?;
    let sig = if force { libc::SIGKILL } else { libc::SIGTERM };
    match send_signal(pid, sig) {
        Err(ActionError::AccessDenied) if !crate::privilege::is_elevated() => {
            pkexec_kill(&[pid], if force { "-KILL" } else { "-TERM" })
        }
        other => other,
    }
}

pub fn set_suspended(pid: u32, _expected: ProcessBirthMs, suspend: bool) -> Result<(), ActionError> {
    check_not_protected(pid)?;
    let sig = if suspend { libc::SIGSTOP } else { libc::SIGCONT };
    match send_signal(pid, sig) {
        Err(ActionError::AccessDenied) if !crate::privilege::is_elevated() => {
            pkexec_kill(&[pid], if suspend { "-STOP" } else { "-CONT" })
        }
        other => other,
    }
}

pub fn set_nice(pid: u32, nice: i32) -> Result<(), ActionError> {
    let clamped = nice.clamp(-20, 19);
    let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, clamped) };
    if rc == 0 {
        Ok(())
    } else {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        let err = map_errno(errno);
        if err == ActionError::AccessDenied && !crate::privilege::is_elevated() {
            let out = Command::new("pkexec")
                .args(["renice", "-n", &clamped.to_string(), "-p", &pid.to_string()])
                .output()
                .map_err(|_| ActionError::Failed)?;
            if out.status.success() {
                return Ok(());
            }
            if matches!(out.status.code(), Some(126 | 127)) {
                return Err(ActionError::AccessDenied);
            }
            return Err(ActionError::Failed);
        }
        Err(err)
    }
}

pub fn set_affinity(pid: u32, limits: &CoreLimits) -> Result<(), ActionError> {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let masks: Vec<u64> = limits.affinity.clone().into();
    for (group, mask) in masks.into_iter().enumerate() {
        for bit in 0..64 {
            if mask & (1u64 << bit) != 0 {
                let cpu = group * 64 + bit;
                if cpu < libc::CPU_SETSIZE as usize {
                    unsafe { libc::CPU_SET(cpu, &mut set) };
                }
            }
        }
    }
    let rc = unsafe {
        libc::sched_setaffinity(pid as libc::pid_t, std::mem::size_of_val(&set), &set)
    };
    if rc == 0 {
        Ok(())
    } else {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        Err(map_errno(errno))
    }
}

const IOPRIO_WHO_PROCESS: libc::c_int = 1;
const IOPRIO_CLASS_SHIFT: u32 = 13;
const IOPRIO_CLASS_BE: i32 = 2;
const IOPRIO_CLASS_IDLE: i32 = 3;

pub fn set_io_priority(pid: u32, priority: IoPriority) -> Result<(), ActionError> {
    let ioprio: i32 = match priority {
        IoPriority::VeryLow => IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
        IoPriority::Low => (IOPRIO_CLASS_BE << IOPRIO_CLASS_SHIFT) | 6,
        IoPriority::Normal => (IOPRIO_CLASS_BE << IOPRIO_CLASS_SHIFT) | 4,
        IoPriority::High | IoPriority::Critical => return Err(ActionError::Refused),
    };
    let rc = unsafe {
        libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            pid as libc::c_int,
            ioprio as libc::c_int,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        Err(map_errno(errno))
    }
}

pub fn get_io_priority(pid: u32) -> Option<IoPriority> {
    let raw = unsafe {
        libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, pid as libc::c_int)
    };
    if raw < 0 {
        return None;
    }
    let class = (raw as i32) >> IOPRIO_CLASS_SHIFT;
    let data = (raw as i32) & ((1 << IOPRIO_CLASS_SHIFT) - 1);
    match class {
        IOPRIO_CLASS_IDLE => Some(IoPriority::VeryLow),
        IOPRIO_CLASS_BE if data >= 5 => Some(IoPriority::Low),
        _ => Some(IoPriority::Normal),
    }
}

pub fn get_affinity(pid: u32) -> Result<CoreLimits, ActionError> {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::sched_getaffinity(pid as libc::pid_t, std::mem::size_of_val(&set), &mut set)
    };
    if rc != 0 {
        let errno = std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        return Err(map_errno(errno));
    }
    let groups = (libc::CPU_SETSIZE as usize).div_ceil(64);
    let mut masks = vec![0u64; groups];
    for cpu in 0..libc::CPU_SETSIZE as usize {
        if unsafe { libc::CPU_ISSET(cpu, &set) } {
            masks[cpu / 64] |= 1u64 << (cpu % 64);
        }
    }
    Ok(CoreLimits {
        sets: Default::default(),
        affinity: masks.into(),
    })
}

pub fn end_and_wait(targets: &[(u32, ProcessBirthMs)], wait: Duration) -> usize {
    let mut sent = 0usize;
    let mut pending = Vec::new();
    let mut denied_pids = Vec::new();
    for &(pid, _birth) in targets {
        if check_not_protected(pid).is_err() {
            continue;
        }
        match send_signal(pid, libc::SIGKILL) {
            Ok(()) => {
                sent += 1;
                pending.push(pid);
            }
            Err(ActionError::AccessDenied) if !crate::privilege::is_elevated() => {
                denied_pids.push(pid);
            }
            _ => {}
        }
    }
    if !denied_pids.is_empty() && pkexec_kill(&denied_pids, "-KILL").is_ok() {
        sent += denied_pids.len();
        pending.extend(denied_pids);
    }
    let deadline = Instant::now() + wait;
    while !pending.is_empty() && Instant::now() < deadline {
        pending.retain(|&pid| fs::metadata(format!("/proc/{pid}")).is_ok());
        if !pending.is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    sent
}

/// Lists all descendant PIDs of `root_pid` in post-order (children first).
pub fn descendants_post_order(root_pid: u32) -> Vec<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            if !s.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            if let Ok(text) = fs::read_to_string(entry.path().join("stat"))
                && let Some(stat) = super::process::parse_proc_pid_stat(&text)
            {
                children.entry(stat.ppid).or_default().push(stat.pid);
            }
        }
    }
    let mut order = Vec::new();
    let mut visited = HashSet::new();
    fn visit(
        pid: u32,
        children: &HashMap<u32, Vec<u32>>,
        visited: &mut HashSet<u32>,
        order: &mut Vec<u32>,
    ) {
        if !visited.insert(pid) {
            return;
        }
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                visit(kid, children, visited, order);
            }
        }
        order.push(pid);
    }
    visit(root_pid, &children, &mut visited, &mut order);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_current_process_io_priority() {
        assert!(get_io_priority(std::process::id()).is_some());
    }

    #[test]
    fn protects_desktop_and_session_managers() {
        assert!(is_protected_session_process(0, "swapper"));
        assert!(is_protected_session_process(1, "systemd"));
        assert!(is_protected_session_process(1200, "kwin_wayland"));
        assert!(is_protected_session_process(1201, "plasmashell"));
        assert!(is_protected_session_process(1202, "gnome-shell"));
        assert!(is_protected_session_process(1203, "Hyprland"));
        assert!(!is_protected_session_process(2345, "firefox"));
        assert!(!is_protected_session_process(2346, "python3"));
        assert!(!is_protected_session_process(2347, "argus"));
    }
}
