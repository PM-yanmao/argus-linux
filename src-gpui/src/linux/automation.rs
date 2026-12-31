//! Linux stub for the Windows named-pipe MCP automation bridge.

pub use argus_app::automation::AccessStatus;
use crate::native_runtime::Host;

pub fn run_mode(_identifier: &str) -> Option<i32> {
    None
}
pub fn apply(_host: &Host, _enabled: bool) {}
pub fn status(_host: &Host) -> AccessStatus {
    AccessStatus::default()
}
pub fn shutdown() {}
