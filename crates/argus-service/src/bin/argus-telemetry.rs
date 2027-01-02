//! Read-only systemd hardware telemetry binary (`argus-telemetry`).
//!
//! Managed exclusively by `argus-telemetry.service` (disabled by default).

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(argus_service::linux_telemetry::run());
}

#[cfg(not(target_os = "linux"))]
fn main() {}
