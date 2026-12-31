//! Linux environment diagnostics logging.

use argus_core::Snapshot;

pub fn log_environment(elevated: bool) {
    log::info!(
        "environment: Linux, arch {}, renderer GPUI/wgpu, {}",
        std::env::consts::ARCH,
        if elevated { "root" } else { "standard user" },
    );
}

pub(crate) fn windows_version() -> Option<&'static str> {
    static OS_NAME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let name = OS_NAME.get_or_init(|| {
        std::fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    line.strip_prefix("PRETTY_NAME=")
                        .map(|v| v.trim().trim_matches('"').to_owned())
                })
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Linux".into())
    });
    Some(name.as_str())
}

pub(crate) fn log_hardware_once(_snapshot: &Snapshot) {}

pub(crate) fn log_privileged_state() {}

pub(crate) fn windows_failure(_label: &str, _code: u32) {}

pub(crate) fn capture_helper_failures() {}

pub(crate) fn take_helper_failures() -> Vec<String> {
    Vec::new()
}
