//! Direct Linux NVML (`libnvidia-ml.so.1`) loader via `dlopen`/`dlsym`.
//! Avoids spawning `nvidia-smi` subprocesses on every telemetry sample when the
//! proprietary NVIDIA driver is loaded.

use std::ffi::{CStr, c_char, c_void};
use std::sync::OnceLock;

type NvmlDevice = *mut c_void;
type NvmlReturn = i32;

const NVML_SUCCESS: NvmlReturn = 0;
const NVML_TEMPERATURE_GPU: u32 = 0;
const NVML_TEMPERATURE_THRESHOLD_SLOWDOWN: u32 = 1;
const NVML_TEMPERATURE_THRESHOLD_GPU_MAX: u32 = 3;
const NVML_PCIE_UTIL_TX_BYTES: u32 = 0;
const NVML_PCIE_UTIL_RX_BYTES: u32 = 1;
const NVML_CLOCK_GRAPHICS: u32 = 0;
const NVML_CLOCK_MEM: u32 = 2;

#[repr(C)]
struct NvmlFanSpeedInfo {
    version: u32,
    fan: u32,
    speed: u32,
}

#[repr(C)]
#[derive(Default)]
struct NvmlPciInfo {
    bus_id_legacy: [c_char; 16],
    domain: u32,
    bus: u32,
    device: u32,
    pci_device_id: u32,
    pci_sub_system_id: u32,
    bus_id: [c_char; 32],
}

#[repr(C)]
#[derive(Default)]
struct NvmlUtilization {
    gpu: u32,
    memory: u32,
}

#[repr(C)]
#[derive(Default)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

type FnInit = unsafe extern "C" fn() -> NvmlReturn;
type FnDriverVersion = unsafe extern "C" fn(*mut c_char, u32) -> NvmlReturn;
type FnDeviceGetCount = unsafe extern "C" fn(*mut u32) -> NvmlReturn;
type FnDeviceGetHandleByIndex = unsafe extern "C" fn(u32, *mut NvmlDevice) -> NvmlReturn;
type FnDeviceGetName = unsafe extern "C" fn(NvmlDevice, *mut c_char, u32) -> NvmlReturn;
type FnDeviceGetPciInfo = unsafe extern "C" fn(NvmlDevice, *mut NvmlPciInfo) -> NvmlReturn;
type FnDeviceGetUtilizationRates =
    unsafe extern "C" fn(NvmlDevice, *mut NvmlUtilization) -> NvmlReturn;
type FnDeviceGetCodecUtil = unsafe extern "C" fn(NvmlDevice, *mut u32, *mut u32) -> NvmlReturn;
type FnDeviceGetMemoryInfo = unsafe extern "C" fn(NvmlDevice, *mut NvmlMemory) -> NvmlReturn;
type FnDeviceGetTemp = unsafe extern "C" fn(NvmlDevice, u32, *mut u32) -> NvmlReturn;
type FnDeviceGetU32 = unsafe extern "C" fn(NvmlDevice, *mut u32) -> NvmlReturn;
type FnDeviceGetFanRpm =
    unsafe extern "C" fn(NvmlDevice, *mut NvmlFanSpeedInfo) -> NvmlReturn;
type FnDeviceGetPcieThroughput = unsafe extern "C" fn(NvmlDevice, u32, *mut u32) -> NvmlReturn;
type FnDeviceGetClock = unsafe extern "C" fn(NvmlDevice, u32, *mut u32) -> NvmlReturn;

struct LinuxNvml {
    _handle: *mut c_void,
    driver_version: String,
    get_count: FnDeviceGetCount,
    get_handle: FnDeviceGetHandleByIndex,
    get_name: Option<FnDeviceGetName>,
    get_pci_info: Option<FnDeviceGetPciInfo>,
    get_util: Option<FnDeviceGetUtilizationRates>,
    get_enc_util: Option<FnDeviceGetCodecUtil>,
    get_dec_util: Option<FnDeviceGetCodecUtil>,
    get_mem_info: Option<FnDeviceGetMemoryInfo>,
    get_temp: Option<FnDeviceGetTemp>,
    get_temp_threshold: Option<FnDeviceGetTemp>,
    get_fan: Option<FnDeviceGetU32>,
    get_fan_rpm: Option<FnDeviceGetFanRpm>,
    get_power: Option<FnDeviceGetU32>,
    get_power_limit: Option<FnDeviceGetU32>,
    get_clock: Option<FnDeviceGetClock>,
    get_max_clock: Option<FnDeviceGetClock>,
    get_pcie_gen: Option<FnDeviceGetU32>,
    get_pcie_width: Option<FnDeviceGetU32>,
    get_pcie_throughput: Option<FnDeviceGetPcieThroughput>,
    get_pcie_replay: Option<FnDeviceGetU32>,
}

// NVML is thread-safe and the dlopen handle stays valid for the lifetime of the process.
unsafe impl Send for LinuxNvml {}
unsafe impl Sync for LinuxNvml {}

#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct NvmlGpuRow {
    pub index: usize,
    pub bus_id: String,
    pub name: String,
    pub driver_version: String,
    pub util: Option<f32>,
    pub mem_util: Option<f32>,
    pub enc_util: f32,
    pub dec_util: f32,
    pub mem_used: u64,
    pub mem_total: u64,
    pub temp: Option<f32>,
    pub temp_max: Option<f32>,
    pub fan_pct: Option<f32>,
    pub fan_rpm: Option<u32>,
    pub power_w: Option<f32>,
    pub power_limit_w: Option<f32>,
    pub clock_mhz: Option<f32>,
    pub clock_max_mhz: Option<f32>,
    pub mem_clock_mhz: Option<f32>,
    pub pcie_gen: Option<u32>,
    pub pcie_width: Option<u32>,
    pub pcie_tx_kbps: Option<u32>,
    pub pcie_rx_kbps: Option<u32>,
    pub pcie_replays: Option<u32>,
}

unsafe fn sym<F: Copy>(handle: *mut c_void, name: &CStr) -> Option<F> {
    let ptr = unsafe { libc::dlsym(handle, name.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    debug_assert_eq!(std::mem::size_of::<F>(), std::mem::size_of_val(&ptr));
    Some(unsafe { std::mem::transmute_copy(&ptr) })
}

unsafe fn sym_any<F: Copy>(handle: *mut c_void, names: &[&CStr]) -> Option<F> {
    for name in names {
        if let Some(f) = unsafe { sym::<F>(handle, name) } {
            return Some(f);
        }
    }
    None
}

fn c_buf_to_string(buf: &[c_char]) -> String {
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .trim()
        .to_owned()
}

pub(super) fn has_devices() -> bool {
    std::fs::read_dir("/proc/driver/nvidia/gpus")
        .is_ok_and(|entries| entries.flatten().any(|e| e.path().is_dir()))
}

fn load_nvml() -> Option<LinuxNvml> {
    if !has_devices() {
        return None;
    }
    let handle =
        unsafe { libc::dlopen(c"libnvidia-ml.so.1".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    if handle.is_null() {
        return None;
    }
    let Some(init): Option<FnInit> = (unsafe { sym_any(handle, &[c"nvmlInit_v2", c"nvmlInit"]) })
    else {
        unsafe {
            libc::dlclose(handle);
        }
        return None;
    };
    if unsafe { init() } != NVML_SUCCESS {
        unsafe {
            libc::dlclose(handle);
        }
        return None;
    }
    let Some(get_count): Option<FnDeviceGetCount> =
        (unsafe { sym_any(handle, &[c"nvmlDeviceGetCount_v2", c"nvmlDeviceGetCount"]) })
    else {
        unsafe {
            libc::dlclose(handle);
        }
        return None;
    };
    let Some(get_handle): Option<FnDeviceGetHandleByIndex> = (unsafe {
        sym_any(
            handle,
            &[c"nvmlDeviceGetHandleByIndex_v2", c"nvmlDeviceGetHandleByIndex"],
        )
    }) else {
        unsafe {
            libc::dlclose(handle);
        }
        return None;
    };

    let get_drv: Option<FnDriverVersion> =
        unsafe { sym(handle, c"nvmlSystemGetDriverVersion") };
    let mut driver_version = String::new();
    if let Some(f) = get_drv {
        let mut buf = [0 as c_char; 80];
        if unsafe { f(buf.as_mut_ptr(), buf.len() as u32) } == NVML_SUCCESS {
            driver_version = c_buf_to_string(&buf);
        }
    }

    Some(LinuxNvml {
        _handle: handle,
        driver_version,
        get_count,
        get_handle,
        get_name: unsafe { sym(handle, c"nvmlDeviceGetName") },
        get_pci_info: unsafe {
            sym_any(
                handle,
                &[
                    c"nvmlDeviceGetPciInfo_v3",
                    c"nvmlDeviceGetPciInfo_v2",
                    c"nvmlDeviceGetPciInfo",
                ],
            )
        },
        get_util: unsafe { sym(handle, c"nvmlDeviceGetUtilizationRates") },
        get_enc_util: unsafe { sym(handle, c"nvmlDeviceGetEncoderUtilization") },
        get_dec_util: unsafe { sym(handle, c"nvmlDeviceGetDecoderUtilization") },
        get_mem_info: unsafe { sym(handle, c"nvmlDeviceGetMemoryInfo") },
        get_temp: unsafe { sym(handle, c"nvmlDeviceGetTemperature") },
        get_temp_threshold: unsafe { sym(handle, c"nvmlDeviceGetTemperatureThreshold") },
        get_fan: unsafe { sym(handle, c"nvmlDeviceGetFanSpeed") },
        get_fan_rpm: unsafe { sym(handle, c"nvmlDeviceGetFanSpeedRPM") },
        get_power: unsafe { sym(handle, c"nvmlDeviceGetPowerUsage") },
        get_power_limit: unsafe { sym(handle, c"nvmlDeviceGetPowerManagementLimit") },
        get_clock: unsafe { sym(handle, c"nvmlDeviceGetClockInfo") },
        get_max_clock: unsafe { sym(handle, c"nvmlDeviceGetMaxClockInfo") },
        get_pcie_gen: unsafe { sym(handle, c"nvmlDeviceGetCurrPcieLinkGeneration") },
        get_pcie_width: unsafe { sym(handle, c"nvmlDeviceGetCurrPcieLinkWidth") },
        get_pcie_throughput: unsafe { sym(handle, c"nvmlDeviceGetPcieThroughput") },
        get_pcie_replay: unsafe { sym(handle, c"nvmlDeviceGetPcieReplayCounter") },
    })
}

fn nvml() -> Option<&'static LinuxNvml> {
    // Do not permanently cache an initialization failure before an eGPU connects.
    static NVML: OnceLock<LinuxNvml> = OnceLock::new();
    static INIT: std::sync::Mutex<()> = std::sync::Mutex::new(());
    if let Some(lib) = NVML.get() {
        return Some(lib);
    }
    let _guard = INIT.lock().ok()?;
    if NVML.get().is_none() {
        NVML.set(load_nvml()?).ok()?;
    }
    NVML.get()
}

/// Queries all NVIDIA GPUs directly via `libnvidia-ml.so.1`.
/// Returns `None` if NVML is unavailable so callers can fall back to `nvidia-smi`.
pub(crate) fn query_gpus() -> Option<Vec<NvmlGpuRow>> {
    let lib = nvml()?;
    let mut count = 0u32;
    if unsafe { (lib.get_count)(&mut count) } != NVML_SUCCESS {
        return None;
    }
    let mut rows = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let mut dev: NvmlDevice = std::ptr::null_mut();
        if unsafe { (lib.get_handle)(idx, &mut dev) } != NVML_SUCCESS || dev.is_null() {
            continue;
        }
        let mut row = NvmlGpuRow {
            index: idx as usize,
            driver_version: lib.driver_version.clone(),
            ..Default::default()
        };
        if let Some(f) = lib.get_name {
            let mut buf = [0 as c_char; 96];
            if unsafe { f(dev, buf.as_mut_ptr(), buf.len() as u32) } == NVML_SUCCESS {
                row.name = c_buf_to_string(&buf);
            }
        }
        if let Some(f) = lib.get_pci_info {
            let mut pci = NvmlPciInfo::default();
            if unsafe { f(dev, &mut pci) } == NVML_SUCCESS {
                let raw = c_buf_to_string(&pci.bus_id);
                let chosen = if raw.is_empty() {
                    c_buf_to_string(&pci.bus_id_legacy)
                } else {
                    raw
                };
                row.bus_id = super::hardware::normalize_pci_bus_id(&chosen);
            }
        }
        if let Some(f) = lib.get_util {
            let mut u = NvmlUtilization::default();
            if unsafe { f(dev, &mut u) } == NVML_SUCCESS {
                row.util = (u.gpu <= 100).then_some(u.gpu as f32);
                row.mem_util = (u.memory <= 100).then_some(u.memory as f32);
            }
        }
        if let Some(f) = lib.get_enc_util {
            let (mut u, mut period) = (0u32, 0u32);
            if unsafe { f(dev, &mut u, &mut period) } == NVML_SUCCESS {
                row.enc_util = (u as f32).clamp(0.0, 100.0);
            }
        }
        if let Some(f) = lib.get_dec_util {
            let (mut u, mut period) = (0u32, 0u32);
            if unsafe { f(dev, &mut u, &mut period) } == NVML_SUCCESS {
                row.dec_util = (u as f32).clamp(0.0, 100.0);
            }
        }
        if let Some(f) = lib.get_mem_info {
            let mut m = NvmlMemory::default();
            if unsafe { f(dev, &mut m) } == NVML_SUCCESS {
                row.mem_total = m.total;
                row.mem_used = m.used;
            }
        }
        if let Some(f) = lib.get_temp {
            let mut t = 0u32;
            if unsafe { f(dev, NVML_TEMPERATURE_GPU, &mut t) } == NVML_SUCCESS {
                row.temp = Some(t as f32);
            }
        }
        if let Some(f) = lib.get_temp_threshold {
            let mut t = 0u32;
            if unsafe { f(dev, NVML_TEMPERATURE_THRESHOLD_SLOWDOWN, &mut t) } == NVML_SUCCESS
                && t > 0
            {
                row.temp_max = Some(t as f32);
            } else if unsafe { f(dev, NVML_TEMPERATURE_THRESHOLD_GPU_MAX, &mut t) } == NVML_SUCCESS
                && t > 0
            {
                row.temp_max = Some(t as f32);
            }
        }
        if let Some(f) = lib.get_fan {
            let mut pct = 0u32;
            if unsafe { f(dev, &mut pct) } == NVML_SUCCESS {
                row.fan_pct = Some((pct as f32).clamp(0.0, 100.0));
            }
        }
        if let Some(f) = lib.get_fan_rpm {
            let mut info = NvmlFanSpeedInfo {
                version: (1u32 << 24) | std::mem::size_of::<NvmlFanSpeedInfo>() as u32,
                fan: 0,
                speed: 0,
            };
            if unsafe { f(dev, &mut info) } == NVML_SUCCESS {
                row.fan_rpm = Some(info.speed);
            }
        }
        if let Some(f) = lib.get_power {
            let mut mw = 0u32;
            if unsafe { f(dev, &mut mw) } == NVML_SUCCESS {
                row.power_w = Some(mw as f32 / 1000.0);
            }
        }
        if let Some(f) = lib.get_power_limit {
            let mut mw = 0u32;
            if unsafe { f(dev, &mut mw) } == NVML_SUCCESS {
                row.power_limit_w = Some(mw as f32 / 1000.0);
            }
        }
        if let Some(f) = lib.get_clock {
            let mut clk = 0u32;
            if unsafe { f(dev, NVML_CLOCK_GRAPHICS, &mut clk) } == NVML_SUCCESS {
                row.clock_mhz = Some(clk as f32);
            }
            let mut mclk = 0u32;
            if unsafe { f(dev, NVML_CLOCK_MEM, &mut mclk) } == NVML_SUCCESS {
                row.mem_clock_mhz = Some(mclk as f32);
            }
        }
        if let Some(f) = lib.get_max_clock {
            let mut clk = 0u32;
            if unsafe { f(dev, NVML_CLOCK_GRAPHICS, &mut clk) } == NVML_SUCCESS {
                row.clock_max_mhz = Some(clk as f32);
            }
        }
        if let Some(f) = lib.get_pcie_gen {
            let mut g = 0u32;
            if unsafe { f(dev, &mut g) } == NVML_SUCCESS && g > 0 {
                row.pcie_gen = Some(g);
            }
        }
        if let Some(f) = lib.get_pcie_width {
            let mut w = 0u32;
            if unsafe { f(dev, &mut w) } == NVML_SUCCESS && w > 0 && w <= 64 {
                row.pcie_width = Some(w);
            }
        }
        if let Some(f) = lib.get_pcie_throughput {
            let mut tx = 0u32;
            if unsafe { f(dev, NVML_PCIE_UTIL_TX_BYTES, &mut tx) } == NVML_SUCCESS {
                row.pcie_tx_kbps = Some(tx);
            }
            let mut rx = 0u32;
            if unsafe { f(dev, NVML_PCIE_UTIL_RX_BYTES, &mut rx) } == NVML_SUCCESS {
                row.pcie_rx_kbps = Some(rx);
            }
        }
        if let Some(f) = lib.get_pcie_replay {
            let mut r = 0u32;
            if unsafe { f(dev, &mut r) } == NVML_SUCCESS {
                row.pcie_replays = Some(r);
            }
        }
        rows.push(row);
    }
    Some(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_live_nvml_when_nvidia_gpu_present() {
        if !has_devices() {
            return;
        }
        let rows = query_gpus().expect("NVML should load when a GPU is registered with the NVIDIA driver");
        assert!(!rows.is_empty(), "expected at least one NVIDIA GPU from NVML");
        for r in &rows {
            println!("NVML live: {r:?}");
            assert!(!r.name.is_empty());
            assert!(!r.bus_id.is_empty());
            assert!(!r.driver_version.is_empty());
            assert!(r.mem_total > 0);
        }
    }
}
