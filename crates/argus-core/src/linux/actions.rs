//! Linux process control operations (`SIGTERM`/`SIGKILL`, `SIGSTOP`/`SIGCONT`,
//! `setpriority`, `sched_setaffinity`, `sched_getaffinity`, `ioprio_set`/`ioprio_get`).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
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
    let comm = fs::read_to_string(format!("/proc/{pid}/comm"))
        .map_err(|_| ActionError::CriticalityUnknown)?;
    if is_protected_session_process(pid, comm.trim()) {
        return Err(ActionError::DesktopShell);
    }
    Ok(())
}

fn map_errno(errno: i32) -> ActionError {
    match errno {
        libc::ESRCH => ActionError::NotFound,
        libc::EPERM | libc::EACCES => ActionError::AccessDenied,
        _ => ActionError::Os { code: errno as u32 },
    }
}

fn last_error() -> ActionError {
    map_errno(
        std::io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO),
    )
}

fn birth(ticks: u64, boot: u64) -> ProcessBirthMs {
    super::process::birth_ms_from_ticks(boot, ticks, super::process::clk_tck())
}

pub(crate) fn verify(pid: u32, expected: ProcessBirthMs) -> Result<(), ActionError> {
    if pid <= 1 || pid > i32::MAX as u32 || pid == std::process::id() {
        return Err(ActionError::Refused);
    }
    let text =
        fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|_| ActionError::NotFound)?;
    let stat = super::process::parse_proc_pid_stat(&text).ok_or(ActionError::NotFound)?;
    if expected.0 <= 0
        || stat.starttime_ticks == 0
        || stat.pid != pid
        || birth(stat.starttime_ticks, super::system::read_boot_time_secs()) != expected
    {
        return Err(ActionError::NotFound);
    }
    Ok(())
}

// Open first so a PID recycled after verification never receives our signal.
pub(crate) fn checked_fd(pid: u32, expected: ProcessBirthMs) -> Result<OwnedFd, ActionError> {
    if pid <= 1 || pid > i32::MAX as u32 {
        return Err(ActionError::Refused);
    }
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0u32) };
    if raw < 0 {
        return Err(last_error());
    }
    // SAFETY: pidfd_open returned a new descriptor owned by this call.
    let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
    verify(pid, expected)?;
    check_not_protected(pid)?;
    Ok(fd)
}

fn signal(fd: &OwnedFd, sig: i32) -> Result<(), ActionError> {
    let rc = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            sig,
            std::ptr::null::<libc::siginfo_t>(),
            0u32,
        )
    };
    if rc == 0 { Ok(()) } else { Err(last_error()) }
}

// Repeat all checks after the authorization dialog. Never delegate a bare PID to kill/renice.
fn elevate(pid: u32, expected: ProcessBirthMs, op: &str, value: i32) -> Result<(), ActionError> {
    let exe = std::env::current_exe().map_err(|_| ActionError::Failed)?;
    let status = Command::new("/usr/bin/pkexec")
        .arg(exe)
        .args([
            "--argus-process-action",
            op,
            &pid.to_string(),
            &expected.0.to_string(),
            &value.to_string(),
        ])
        .status()
        .map_err(|_| ActionError::AccessDenied)?;
    match status.code() {
        Some(0) => Ok(()),
        Some(3) => Err(ActionError::NotFound),
        _ => Err(ActionError::AccessDenied),
    }
}

pub fn run_process_action(args: &[String]) -> Result<(), ActionError> {
    let [op, pid, expected, value] = args else {
        return Err(ActionError::Refused);
    };
    let pid = pid.parse().map_err(|_| ActionError::Refused)?;
    let expected = ProcessBirthMs(expected.parse().map_err(|_| ActionError::Refused)?);
    let value = value.parse::<i32>().map_err(|_| ActionError::Refused)?;
    let fd = checked_fd(pid, expected)?;
    match (op.as_str(), value) {
        ("signal", libc::SIGTERM | libc::SIGKILL | libc::SIGCONT | libc::SIGSTOP) => {
            signal(&fd, value)
        }
        ("nice", -20..=19) => apply_nice(pid, value),
        _ => Err(ActionError::Refused),
    }
}

fn send_signal(pid: u32, expected: ProcessBirthMs, sig: i32) -> Result<OwnedFd, ActionError> {
    let fd = checked_fd(pid, expected)?;
    match signal(&fd, sig) {
        Err(ActionError::AccessDenied) if !crate::privilege::is_elevated() => {
            elevate(pid, expected, "signal", sig)?
        }
        other => other?,
    }
    Ok(fd)
}

pub fn terminate(pid: u32, expected: ProcessBirthMs, force: bool) -> Result<(), ActionError> {
    send_signal(
        pid,
        expected,
        if force { libc::SIGKILL } else { libc::SIGTERM },
    )
    .map(drop)
}

pub fn set_suspended(pid: u32, expected: ProcessBirthMs, suspend: bool) -> Result<(), ActionError> {
    send_signal(
        pid,
        expected,
        if suspend {
            libc::SIGSTOP
        } else {
            libc::SIGCONT
        },
    )
    .map(drop)
}

fn apply_nice(pid: u32, nice: i32) -> Result<(), ActionError> {
    if unsafe { libc::setpriority(libc::PRIO_PROCESS, pid, nice) } == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// Automatic rules must never invoke the interactive elevation helper.
pub fn apply_rule(
    rule: &crate::rules::RuleActions,
    pid: u32,
    expected: ProcessBirthMs,
) -> Result<crate::rules::RuleOutcome, ActionError> {
    use crate::rules::RuleOutcome;
    let _fd = checked_fd(pid, expected)?;
    if rule.efficiency.is_some() || rule.memory_priority.is_some() {
        return Err(ActionError::Refused);
    }
    if let Some(priority) = rule.priority {
        apply_nice(pid, priority.nice())?;
    }
    if let Some(priority) = rule.io_priority {
        crate::actions::set_io_priority(pid, expected, priority)?;
    }
    if let Some(change) = &rule.cores {
        let limits = crate::actions::set_cores(pid, expected, change)?;
        if !rule.kept(Some(&limits)) {
            return Ok(RuleOutcome::Limited);
        }
    }
    Ok(RuleOutcome::Applied)
}

pub fn set_nice(pid: u32, expected: ProcessBirthMs, nice: i32) -> Result<(), ActionError> {
    let _fd = checked_fd(pid, expected)?;
    let nice = nice.clamp(-20, 19);
    match apply_nice(pid, nice) {
        Err(ActionError::AccessDenied) if !crate::privilege::is_elevated() => {
            elevate(pid, expected, "nice", nice)
        }
        other => other,
    }
}

pub fn set_affinity(pid: u32, limits: &CoreLimits) -> Result<(), ActionError> {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    if limits.affinity.is_empty() {
        let online = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.max(1) as usize;
        let count = online.min(libc::CPU_SETSIZE as usize);
        for cpu in 0..count {
            unsafe { libc::CPU_SET(cpu, &mut set) };
        }
    } else {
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
    }
    let rc =
        unsafe { libc::sched_setaffinity(pid as libc::pid_t, std::mem::size_of_val(&set), &set) };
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
        IoPriority::High => IOPRIO_CLASS_BE << IOPRIO_CLASS_SHIFT,
        IoPriority::Critical => 1 << IOPRIO_CLASS_SHIFT,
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
    let raw =
        unsafe { libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, pid as libc::c_int) };
    if raw < 0 {
        return None;
    }
    let class = (raw as i32) >> IOPRIO_CLASS_SHIFT;
    let data = (raw as i32) & ((1 << IOPRIO_CLASS_SHIFT) - 1);
    match class {
        IOPRIO_CLASS_IDLE => Some(IoPriority::VeryLow),
        1 => Some(IoPriority::Critical),
        IOPRIO_CLASS_BE if data < 4 => Some(IoPriority::High),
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
    let online = (unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.max(1) as usize)
        .min(libc::CPU_SETSIZE as usize);
    let mut online_set = 0usize;
    let groups = (libc::CPU_SETSIZE as usize).div_ceil(64);
    let mut masks = vec![0u64; groups];
    for cpu in 0..libc::CPU_SETSIZE as usize {
        if unsafe { libc::CPU_ISSET(cpu, &set) } {
            masks[cpu / 64] |= 1u64 << (cpu % 64);
            if cpu < online {
                online_set += 1;
            }
        }
    }
    if online_set == online {
        return Ok(CoreLimits::default());
    }
    Ok(CoreLimits {
        sets: Default::default(),
        affinity: masks.into(),
    })
}

pub fn end_and_wait(targets: &[(u32, ProcessBirthMs)], wait: Duration) -> usize {
    let mut pending: Vec<_> = targets
        .iter()
        .filter_map(|&(pid, b)| send_signal(pid, b, libc::SIGKILL).ok())
        .collect();
    let sent = pending.len();
    let deadline = Instant::now() + wait;
    while !pending.is_empty() && Instant::now() < deadline {
        pending.retain(|fd| {
            let mut poll = libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            unsafe { libc::poll(&mut poll, 1, 0) == 0 }
        });
        if !pending.is_empty() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    sent
}

/// Lists all descendant PIDs of `root_pid` in post-order (children first).
pub fn descendants_post_order(root_pid: u32) -> Vec<(u32, ProcessBirthMs)> {
    let mut births = HashMap::new();
    let boot = super::system::read_boot_time_secs();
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
                births.insert(stat.pid, birth(stat.starttime_ticks, boot));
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
        .into_iter()
        .filter_map(|pid| Some((pid, *births.get(&pid)?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_stale_birth_and_checks_live_pidfd() {
        let mut child = Command::new("/usr/bin/sleep").arg("5").spawn().unwrap();
        let pid = child.id();
        let (_, b) = descendants_post_order(pid).pop().unwrap();
        assert!(matches!(
            checked_fd(pid, ProcessBirthMs(b.0 + 1)),
            Err(ActionError::NotFound)
        ));
        assert!(verify(pid, ProcessBirthMs(0)).is_err());
        let stale = [
            "signal".to_owned(),
            pid.to_string(),
            (b.0 + 1).to_string(),
            libc::SIGTERM.to_string(),
        ];
        assert!(matches!(
            run_process_action(&stale),
            Err(ActionError::NotFound)
        ));
        assert_eq!(
            end_and_wait(&[(pid, ProcessBirthMs(b.0 + 1))], Duration::ZERO),
            0
        );
        let fd = checked_fd(pid, b).unwrap();
        signal(&fd, 0).unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(signal(&fd, 0).is_err());
    }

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

    #[test]
    fn empty_affinity_resets_to_all_online_cpus() {
        assert_eq!(set_affinity(std::process::id(), &CoreLimits::default()), Ok(()));
        assert_eq!(get_affinity(std::process::id()), Ok(CoreLimits::default()));
    }
}
