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
pub mod services;
pub mod startup;
pub mod system;

pub use gpu::LinuxGpuSource;
pub use hardware::LinuxHardwareSource;
pub use process::LinuxProcessSource;
pub use system::LinuxSystemSource;
