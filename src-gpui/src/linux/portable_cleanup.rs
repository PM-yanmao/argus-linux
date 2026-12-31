//! Linux stub for Windows portable cleanup.

use serde::{Deserialize, Serialize};
use crate::native_runtime::Host;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PortableCleanupReport {
    pub delete_pending: bool,
    pub copy_locked: bool,
    pub data_left: Vec<String>,
}

pub fn format_leftover_paths(paths: &[String]) -> String {
    paths.join("\n")
}

pub fn data_deleted() -> bool {
    false
}
pub fn run_mode() -> Option<i32> {
    None
}
pub fn run(_host: &Host, _delete_data: bool) -> Result<PortableCleanupReport, String> {
    Err("portable cleanup is only supported on Windows".into())
}
pub fn reveal_and_quit(_host: &Host) -> Result<(), String> {
    Ok(())
}
pub fn open_windows_apps_settings() -> Result<(), String> {
    Err("not supported on Linux".into())
}
