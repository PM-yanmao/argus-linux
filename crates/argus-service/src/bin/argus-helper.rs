//! Minimal root-only D-Bus privileged helper binary for Linux (`argus-helper`).
//!
//! Installed at `/usr/lib/argus/argus-helper` (root:root 0755) and activated on
//! demand by System D-Bus (`dev.argus.taskmanager.Helper1`).

#[cfg(target_os = "linux")]
fn main() {
    std::process::exit(argus_service::linux_helper::run());
}

#[cfg(not(target_os = "linux"))]
fn main() {}
