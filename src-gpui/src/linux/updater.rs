//! Linux stub for the Windows self-updater.

use crate::native_runtime::Host;
pub use crate::update_state::{InstallError, ReleaseEntry, UpdatePhase, UpdateStatus, Updates};

pub const REPO: &str = "PM-yanmao/argus-linux";
pub const UPDATED_ARG: &str = "--updated";
pub const MAX_NOTES_FILE_BYTES: usize = 512 * 1024;
pub const PROXY_PRESETS: &[&str] = &[];

pub fn init_updates(_identifier: &str, _unread: bool) -> (Updates, bool) {
    let (tx, _rx) = tokio::sync::watch::channel(true);
    let inner = crate::update_state::Inner::new(UpdateStatus::default());
    (Updates(std::sync::Mutex::new(inner), tx), false)
}
pub fn run_mode() -> Option<i32> {
    None
}
pub fn start(_host: &Host) {}
pub fn take_relaunch_hidden(_host: &Host) -> bool {
    false
}
pub fn status(host: &Host) -> UpdateStatus {
    host.updates().0.lock().unwrap().told()
}
pub async fn check(_host: &Host) {}
pub fn install(_host: &Host) -> Result<(), InstallError> {
    Err(InstallError::default())
}
pub fn reset(_host: &Host) {}
pub fn reroute(_host: &Host) {}
pub fn language_changed(_host: &Host) {}
pub fn normalize_proxy(proxy: &str) -> Result<String, String> {
    Ok(proxy.trim().to_owned())
}
pub fn open_release_page(_version: &str, _portable: bool) -> Result<(), String> {
    crate::shell::open_url("https://github.com/PM-yanmao/argus-linux/releases")
}
pub fn open_notes(
    _notes: &str,
    _keys: &crate::update_signature::TrustedKeys,
    _version: &str,
    _locale: Option<&str>,
) -> Result<Vec<ReleaseEntry>, &'static str> {
    Err("release note verification stubbed on Linux")
}
pub fn signed_notes(_raw: &serde_json::Value) -> Option<String> {
    None
}
pub fn signed_notes_in(_raw: serde_json::Value) -> Option<String> {
    None
}
pub fn unasked_checks_allowed(_check: bool, _onboarding: u32) -> bool {
    false
}
