#![cfg_attr(windows, windows_subsystem = "windows")]
#[cfg(windows)]
fn main() {
    if let Some(code) = argus_service::admin::launcher_mode() {
        std::process::exit(code);
    }
    std::process::exit(argus_service::taskmgr::launcher_main(
        argus_service::admin::enabled,
    ));
}
#[cfg(not(windows))]
fn main() {}
