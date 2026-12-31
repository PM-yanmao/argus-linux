#[cfg(windows)]
#[path = "windows_lib.rs"]
mod imp;

#[cfg(not(windows))]
mod stub;

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
pub use stub::*;
