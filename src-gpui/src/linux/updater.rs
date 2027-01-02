//! Linux release checks. Packages are installed through the distribution or release page.

use crate::native_runtime::Host;
pub use crate::update_state::{InstallError, ReleaseEntry, UpdatePhase, UpdateStatus, Updates};

pub const REPO: &str = "https://github.com/PM-yanmao/argus-linux";

pub(crate) fn project_url(page: &str) -> Option<String> {
    let upstream = "https://github.com/Ray-lea/Argus";
    Some(match page {
        "download" | "changelog" | "releases" => format!("{REPO}/releases"),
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
fn linux_version(tag: &str) -> Option<semver::Version> {
    let v = semver::Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    let revision = v.pre.as_str().strip_prefix("linux.")?.parse::<u32>().ok()?;
    (revision > 0 && v.build.is_empty()).then_some(v)
}

fn release_entries(bytes: &[u8]) -> Result<(semver::Version, Vec<ReleaseEntry>), String> {
    let releases: Vec<serde_json::Value> =
        serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let mut parsed: Vec<(semver::Version, ReleaseEntry)> = releases
        .iter()
        .filter(|r| r["draft"] == false && r["assets"].as_array().is_some_and(|a| !a.is_empty()))
        .filter_map(|r| {
            let v = linux_version(r["tag_name"].as_str()?)?;
            let date = r["published_at"]
                .as_str()
                .and_then(|s| s.get(..10))
                .unwrap_or_default()
                .to_owned();
            let notes = r["body"].as_str().unwrap_or_default().trim().to_owned();
            Some((
                v.clone(),
                ReleaseEntry {
                    version: v.to_string(),
                    date,
                    notes,
                    translations: Default::default(),
                },
            ))
        })
        .collect();
    parsed.sort_by(|a, b| b.0.cmp_precedence(&a.0));
    let Some((newest, _)) = parsed.first() else {
        return Err("No published Linux packages found".into());
    };
    let newest = newest.clone();
    let entries = parsed
        .into_iter()
        .filter(|(_, entry)| !entry.notes.is_empty())
        .map(|(_, entry)| entry)
        .collect();
    Ok((newest, entries))
}

#[cfg(test)]
fn release_version(bytes: &[u8]) -> Result<semver::Version, String> {
    release_entries(bytes).map(|(v, _)| v)
}

// The public release page remains available when the anonymous API quota is
// exhausted. The Atom feed also lists bare tags while packages are building.
fn page_version(bytes: &[u8]) -> Result<semver::Version, String> {
    let html = std::str::from_utf8(bytes).map_err(|e| e.to_string())?;
    let prefix = format!("src=\"{REPO}/releases/expanded_assets/");
    html.split("<include-fragment ")
        .skip(1)
        .filter_map(|part| {
            let (attrs, _) = part.split_once('>')?;
            let (_, link) = attrs.split_once(&prefix)?;
            linux_version(link.split_once('"')?.0)
        })
        .max()
        .ok_or_else(|| "No published Linux packages found".into())
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, String> {
    let mut response = client
        .get(url)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err("Release metadata too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn latest() -> Result<(semver::Version, Vec<ReleaseEntry>), String> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("Argus/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let api = "https://api.github.com/repos/PM-yanmao/argus-linux/releases?per_page=10";
    if let Ok(result) = fetch(&client, api)
        .await
        .and_then(|data| release_entries(&data))
    {
        return Ok(result);
    }
    let version = page_version(&fetch(&client, &format!("{REPO}/releases")).await?)?;
    Ok((version, Vec::new()))
}

fn newer_than_build(version: &semver::Version, build: &str) -> bool {
    semver::Version::parse(build).is_ok_and(|local| version.cmp_precedence(&local).is_gt())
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
                Ok((v, entries)) => {
                    report.state = if newer_than_build(&v, env!("ARGUS_VERSION")) {
                        UpdatePhase::Available
                    } else {
                        UpdatePhase::UpToDate
                    };
                    report.version = Some(v.to_string());
                    report.releases = (!entries.is_empty()).then_some(entries);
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
pub fn open_release_page(version: &str, _portable: bool) -> Result<(), String> {
    let url = linux_version(version).map_or_else(
        || format!("{REPO}/releases"),
        |v| format!("{REPO}/releases/tag/v{v}"),
    );
    crate::shell::open_url(&url)
}
#[path = "../updater/notes.rs"]
mod notes;
pub(crate) use notes::{open_notes, signed_notes, signed_notes_in};
pub fn unasked_checks_allowed(check: bool, onboarding: u32) -> bool {
    check && onboarding > 0
}

#[test]
fn release_tags() {
    let v = release_version(
        br#"[
        {"tag_name":"v0.10.1-linux.9","draft":false,"assets":[{}]},
        {"tag_name":"v0.10.1-linux.12","draft":false,"prerelease":true,"assets":[{}]},
        {"tag_name":"v0.10.1-linux.13","draft":true,"assets":[{}]},
        {"tag_name":"v0.10.1-linux.14","draft":false,"assets":[]},
        {"tag_name":"v9.0.0","draft":false,"assets":[{}]}
    ]"#,
    )
    .unwrap();
    assert_eq!(v.to_string(), "0.10.1-linux.12");
    assert!(newer_than_build(&v, "0.10.1-linux.11+dev"));
    assert!(!newer_than_build(&v, "0.10.1-linux.12+dev"));
    assert!(!newer_than_build(&v, "0.10.1-linux.13"));
    assert!(linux_version("v0.10.1-linux.12/other").is_none());
}

#[test]
fn parses_release_entries_with_notes() {
    let (v, entries) = release_entries(
        br#"[
        {"tag_name":"v0.10.1-linux.15","draft":false,"published_at":"2027-01-01T10:00:00Z","body":"notes 15","assets":[{}]},
        {"tag_name":"v0.10.1-linux.16","draft":false,"published_at":"2027-01-02T12:00:00Z","body":"  notes 16  ","assets":[{}]},
        {"tag_name":"v0.10.1-linux.17","draft":false,"published_at":"2027-01-03T12:00:00Z","body":"","assets":[{}]},
        {"tag_name":"v0.10.1-linux.18","draft":true,"published_at":"2027-01-04T12:00:00Z","body":"draft","assets":[{}]}
    ]"#,
    )
    .unwrap();
    assert_eq!(v.to_string(), "0.10.1-linux.17");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].version, "0.10.1-linux.16");
    assert_eq!(entries[0].date, "2027-01-02");
    assert_eq!(entries[0].notes, "notes 16");
    assert_eq!(entries[1].version, "0.10.1-linux.15");
}

#[test]
fn release_page_ignores_bare_tags_and_other_repositories() {
    let page = format!(
        r#"<a href="{REPO}/releases/tag/v0.10.1-linux.99"></a>
        <include-fragment src="https://github.com/other/repo/releases/expanded_assets/v9.0.0-linux.1">
        <include-fragment loading="lazy" src="{REPO}/releases/expanded_assets/v0.10.1-linux.11">"#
    );
    assert_eq!(
        page_version(page.as_bytes()).unwrap().to_string(),
        "0.10.1-linux.11"
    );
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
            ("download", "releases"),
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

#[test]
#[ignore = "requires network access to GitHub"]
fn published_linux_release_is_discoverable() {
    crate::async_runtime::block_on(async {
        let version = latest().await.unwrap();
        let client = reqwest::Client::builder()
            .user_agent("Argus update integration test")
            .timeout(std::time::Duration::from_secs(20))
            .build()
            .unwrap();
        let page = fetch(&client, &format!("{REPO}/releases")).await.unwrap();
        let fallback = page_version(&page).unwrap();
        println!("Update check {version}, public release page {fallback}");
        assert!(version >= linux_version("0.10.1-linux.11").unwrap());
        assert!(fallback >= linux_version("0.10.1-linux.11").unwrap());
    });
}
