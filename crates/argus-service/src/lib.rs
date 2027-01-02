#[cfg(windows)]
#[path = "windows_lib.rs"]
mod imp;

#[cfg(not(windows))]
mod wire;

#[cfg(target_os = "linux")]
pub mod linux_action;
#[cfg(target_os = "linux")]
pub mod linux_telemetry;

#[cfg(not(windows))]
mod stub;

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
pub use stub::*;
#[cfg(not(windows))]
pub use wire::*;
