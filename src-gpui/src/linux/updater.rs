//! Linux stub for the Windows self-updater.

use crate::native_runtime::Host;
pub use crate::update_state::{InstallError, ReleaseEntry, UpdatePhase, UpdateStatus, Updates};

pub const REPO: &str = "https://github.com/PM-yanmao/argus-linux";

pub(crate) fn project_url(page: &str) -> Option<String> {
    let upstream = "https://github.com/Ray-lea/Argus";
    Some(match page {
        "download" => format!("{REPO}/releases/latest"),
        "changelog" | "releases" => format!("{REPO}/releases"),
        "issues" => format!("{REPO}/issues"),
        "discussions" => format!("{upstream}/discussions/611"),
        "languagePluginDiscussions" => format!("{upstream}/discussions/categories/language-plugins"),
        "guide" | "aiAccess" | "communityLanguagePlugins" => {
            return argus_app::commands::project_page(
                argus_app::commands::homepage(), REPO, argus_core::i18n::locale(), page,
            );
        }
        _ => return None,
    })
}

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
    crate::shell::open_url(&format!("{REPO}/releases"))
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

#[cfg(test)]
mod linux_link_tests {
    use super::*;

    #[test]
    fn linux_support_links_are_absolute_and_scoped() {
        assert_eq!(REPO, "https://github.com/PM-yanmao/argus-linux");
        for (page, path) in [("issues", "issues"), ("releases", "releases"),
            ("changelog", "releases"), ("download", "releases/latest")] {
            assert_eq!(project_url(page), Some(format!("{REPO}/{path}")));
        }
        assert_eq!(project_url("discussions").as_deref(),
            Some("https://github.com/Ray-lea/Argus/discussions/611"));
        for key in ["discord", "channel", "https://example.com"] {
            assert!(project_url(key).is_none());
        }
    }
}
