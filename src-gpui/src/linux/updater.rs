//! Linux release checks. Packages are installed through the distribution or release page.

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
        "languagePluginDiscussions" => {
            format!("{upstream}/discussions/categories/language-plugins")
        }
        "guide" | "aiAccess" | "communityLanguagePlugins" => {
            return argus_app::commands::project_page(
                argus_app::commands::homepage(),
                REPO,
                argus_core::i18n::locale(),
                page,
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
    let inner = crate::update_state::Inner::new(UpdateStatus {
        portable: true,
        state: if _unread {
            UpdatePhase::Disabled
        } else {
            UpdatePhase::Idle
        },
        ..Default::default()
    });
    (Updates(std::sync::Mutex::new(inner), tx), false)
}
pub fn run_mode() -> Option<i32> {
    None
}
pub fn start(host: &Host) {
    if host.settings().unread() {
        return;
    }
    let host = host.clone();
    let _ = std::thread::Builder::new()
        .name("argus-update".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(30));
            loop {
                let settings = host.settings().get();
                if unasked_checks_allowed(settings.update_check, settings.onboarding) {
                    crate::async_runtime::block_on(check(&host));
                }
                std::thread::sleep(std::time::Duration::from_secs(6 * 3600));
            }
        });
}
pub fn take_relaunch_hidden(_host: &Host) -> bool {
    false
}
pub fn status(host: &Host) -> UpdateStatus {
    host.updates().0.lock().unwrap().told()
}
fn release_version(bytes: &[u8]) -> Result<semver::Version, String> {
    let raw: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let tag = raw["tag_name"].as_str().ok_or("Missing release tag")?;
    semver::Version::parse(tag.strip_prefix('v').unwrap_or(tag)).map_err(|e| e.to_string())
}

async fn latest() -> Result<semver::Version, String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("Argus/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| e.to_string())?;
    let mut response = client
        .get("https://api.github.com/repos/PM-yanmao/argus-linux/releases/latest")
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len() + chunk.len() > MAX_NOTES_FILE_BYTES {
            return Err("Release metadata too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    release_version(&bytes)
}

fn publish(host: &Host) {
    host.emit(crate::native_runtime::HostEvent::UpdateStatus(status(host)));
}

pub async fn check(host: &Host) {
    let mut next = {
        let mut state = host.updates().0.lock().unwrap();
        if state.status.state == UpdatePhase::Disabled {
            return;
        }
        let generation = state.begin_check();
        if generation.is_some() {
            state.status.state = UpdatePhase::Checking;
        }
        generation
    };
    while let Some(generation) = next {
        publish(host);
        let result = latest().await;
        let mut state = host.updates().0.lock().unwrap();
        if state.current(generation) {
            let mut report = UpdateStatus {
                portable: true,
                source: Some("GitHub".into()),
                checked_at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .ok()
                    .map(|d| d.as_millis() as i64),
                ..Default::default()
            };
            match result {
                Ok(v) => {
                    report.state = if v > semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap()
                    {
                        UpdatePhase::Available
                    } else {
                        UpdatePhase::UpToDate
                    };
                    report.version = Some(v.to_string());
                }
                Err(e) => {
                    report.state = UpdatePhase::Error;
                    report.error = Some(e);
                }
            }
            state.status = report;
        }
        next = state.end_check(generation);
    }
    publish(host);
}
pub fn install(_host: &Host) -> Result<(), InstallError> {
    Err(InstallError::default())
}
pub fn reset(host: &Host) {
    if host.updates().0.lock().unwrap().reset() {
        publish(host);
    }
}
pub fn reroute(host: &Host) {
    reset(host);
}
pub fn language_changed(_host: &Host) {}
pub fn normalize_proxy(proxy: &str) -> Result<String, String> {
    Ok(proxy.trim().to_owned())
}
pub fn open_release_page(_version: &str, _portable: bool) -> Result<(), String> {
    crate::shell::open_url(&format!("{REPO}/releases"))
}
#[path = "../updater/notes.rs"]
mod notes;
pub(crate) use notes::{open_notes, signed_notes, signed_notes_in};
pub fn unasked_checks_allowed(check: bool, onboarding: u32) -> bool {
    check && onboarding > 0
}

#[test]
fn release_tags() {
    assert_eq!(
        release_version(br#"{"tag_name":"v1.2.3"}"#)
            .unwrap()
            .to_string(),
        "1.2.3"
    );
    assert!(release_version(br#"{"tag_name":"not-a-version"}"#).is_err());
}

#[cfg(test)]
mod linux_link_tests {
    use super::*;

    #[test]
    fn linux_support_links_are_absolute_and_scoped() {
        assert_eq!(REPO, "https://github.com/PM-yanmao/argus-linux");
        for (page, path) in [
            ("issues", "issues"),
            ("releases", "releases"),
            ("changelog", "releases"),
            ("download", "releases/latest"),
        ] {
            assert_eq!(project_url(page), Some(format!("{REPO}/{path}")));
        }
        assert_eq!(
            project_url("discussions").as_deref(),
            Some("https://github.com/Ray-lea/Argus/discussions/611")
        );
        for key in ["discord", "channel", "https://example.com"] {
            assert!(project_url(key).is_none());
        }
    }
}
