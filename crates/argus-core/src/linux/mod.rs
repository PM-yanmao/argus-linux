//! Linux data collection backend built on `/proc` and `/sys`.

pub mod actions;
pub mod connections;
pub mod details;
pub mod filelock;
pub mod gpu;
pub mod hardware;
pub mod icons;
pub mod inspector;
pub mod nvml;
pub mod pci_ids;
pub mod privilege;
pub mod process;
mod tcp;
mod package;
mod service_details;
pub mod services;
pub mod startup;
pub mod spd;
pub mod system;
mod xe_pmu;
mod zram;
pub mod windows;
mod plasma;

pub use gpu::LinuxGpuSource;
pub use hardware::LinuxHardwareSource;
pub use process::LinuxProcessSource;
pub use system::LinuxSystemSource;
