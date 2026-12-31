#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
fn main() {
    std::process::exit(argus_service::taskmgr::recover_main());
}
#[cfg(not(windows))]
fn main() {}
