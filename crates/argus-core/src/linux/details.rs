//! On-demand Linux process details from `/proc/<pid>` and ELF headers.

use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use crate::details::{Architecture, PriorityClass, ProcessDetails};
use crate::identity::ProcessBirthMs;

fn format_cmdline(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    let parts: Vec<String> = bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let text = String::from_utf8_lossy(s);
            if text.contains(' ') || text.contains('\t') {
                format!("\"{text}\"")
            } else {
                text.into_owned()
            }
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

fn lookup_username(uid: u32) -> Option<String> {
    let text = fs::read_to_string("/etc/passwd").ok()?;
    for line in text.lines() {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let _pw = fields.next()?;
        let uid_str = fields.next()?;
        if uid_str.parse::<u32>().ok() == Some(uid) {
            return Some(name.to_owned());
        }
    }
    None
}

fn parse_status_uids(text: &str) -> Option<(u32, u32)> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let mut it = rest
                .split_whitespace()
                .filter_map(|s| s.parse::<u32>().ok());
            let ruid = it.next()?;
            let euid = it.next().unwrap_or(ruid);
            return Some((ruid, euid));
        }
    }
    None
}

fn nice_to_priority_class(nice: i64) -> PriorityClass {
    match nice {
        n if n >= 15 => PriorityClass::Idle,
        n if n >= 5 => PriorityClass::BelowNormal,
        n if n <= -15 => PriorityClass::Realtime,
        n if n <= -8 => PriorityClass::High,
        n if n <= -1 => PriorityClass::AboveNormal,
        _ => PriorityClass::Normal,
    }
}

fn read_nice(stat_text: &str) -> Option<i64> {
    let close = stat_text.rfind(')')?;
    let after = stat_text.get(close + 2..)?;
    // Field 19 in /proc/<pid>/stat is nice (0-indexed after comm+space: index 16).
    after.split_whitespace().nth(16)?.parse::<i64>().ok()
}

fn read_elf_arch(path: &Path) -> Option<Architecture> {
    let mut file = File::open(path).ok()?;
    let mut header = [0u8; 20];
    let n = file.read(&mut header).ok()?;
    if n < 20 || &header[..4] != b"\x7fELF" {
        return None;
    }
    let little = header[5] != 2;
    let e_machine = if little {
        u16::from_le_bytes([header[18], header[19]])
    } else {
        u16::from_be_bytes([header[18], header[19]])
    };
    match e_machine {
        0x3e => Some(Architecture::X64),
        0x03 => Some(Architecture::X86),
        0xb7 => Some(Architecture::Arm64),
        0x28 => Some(Architecture::Arm),
        _ => None,
    }
}

pub fn query(pid: u32, path: Option<&str>) -> ProcessDetails {
    query_instance(pid, ProcessBirthMs::PENDING, path)
}

#[test]
fn stale_instance_hides_process_details() {
    let info = query_instance(std::process::id(), ProcessBirthMs(1), None);
    assert!(!info.accessible && info.command_line.is_none() && info.version.file_version.is_none());
}

pub fn query_instance(pid: u32, create_time: ProcessBirthMs, path: Option<&str>) -> ProcessDetails {
    let dir = format!("/proc/{pid}");
    let stat_text = fs::read_to_string(format!("{dir}/stat")).ok();
    let accessible = stat_text.is_some();
    if create_time.0 > 0 {
        let actual = stat_text
            .as_deref()
            .and_then(super::process::parse_proc_pid_stat)
            .map(|stat| {
                super::process::birth_ms_from_ticks(
                    super::system::read_boot_time_secs(),
                    stat.starttime_ticks,
                    super::process::clk_tck(),
                )
            });
        if actual != Some(create_time) {
            return ProcessDetails {
                pid,
                ..Default::default()
            };
        }
    }

    let command_line = fs::read(format!("{dir}/cmdline"))
        .ok()
        .and_then(|bytes| format_cmdline(&bytes));

    let (user, elevated) = fs::read_to_string(format!("{dir}/status"))
        .ok()
        .and_then(|text| parse_status_uids(&text))
        .map(|(ruid, euid)| {
            let name = lookup_username(euid)
                .or_else(|| lookup_username(ruid))
                .or_else(|| Some(euid.to_string()));
            (name, Some(euid == 0))
        })
        .unwrap_or((None, None));

    let priority_class = stat_text
        .as_deref()
        .and_then(read_nice)
        .map(nice_to_priority_class);

    let exe_path = fs::read_link(format!("{dir}/exe")).ok();
    let version = exe_path
        .as_deref()
        .map(super::package::package_version)
        .unwrap_or_default();
    let exe_path = exe_path.or_else(|| path.map(std::path::PathBuf::from));
    let architecture = exe_path.as_deref().and_then(read_elf_arch);

    ProcessDetails {
        pid,
        accessible,
        command_line,
        user,
        integrity: None,
        elevated,
        architecture,
        priority_class,
        version,
    }
}
