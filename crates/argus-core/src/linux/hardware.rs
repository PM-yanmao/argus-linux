//! Linux hardware telemetry from `/proc`, `/sys`, `hwmon`, `powercap`, `drm`,
//! `power_supply`, and `getifaddrs`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::CStr;
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::collector::HardwareSource;
use crate::gpu_process::{GpuAdapters, GpuMemoryLayout};
use crate::hardware::disk_details::{
    DiskDetails, DiskIdentity, DiskQuery, DiskQueryState, DiskQueryStatus, PcieLink, PcieLinkRate,
};
use crate::hardware::{
    BatteryInfo, BatteryStats, CcdTemperature, CoreTemperature, CpuCoreSensors, CpuFanReading,
    CpuIdle, CpuInfo, CpuMetric, CpuMetricKind, CpuPower, CpuSensorSource, CpuSensors, CpuThread,
    DiskInfo, DiskStats, GpuDetails, GpuInfo, GpuPowerSource, GpuStats, GpuUtilSource, Hardware,
    IntegratedGpuSensors, L3Cache, MemoryInfo, MemorySensors, MemorySlot, MemoryTemperature,
    NicInfo, NicStats, NpuStats, SensorState,
};

#[derive(Default)]
struct DiskPrev {
    read_sectors: u64,
    write_sectors: u64,
    io_ms: u64,
    ios_completed: u64,
    request_ms: u64,
}

#[derive(Default)]
struct NicPrev {
    rx_bytes: u64,
    tx_bytes: u64,
}

#[derive(Default)]
struct RaplDomain {
    path: PathBuf,
    prev_uj: Option<u64>,
    max_uj: u64,
}

struct XeGt {
    freq_dir: PathBuf,
    idle_path: Option<PathBuf>,
    prev_idle_ms: Option<u64>,
}

struct AccelNpu {
    id: String,
    name: String,
    dev_path: PathBuf,
    driver: Option<String>,
    pci_slot: Option<String>,
    max_freq_mhz: Option<u32>,
    busy_us_path: Option<PathBuf>,
    prev_busy_us: Option<u64>,
    last_sample_at: Option<Instant>,
}

struct DrmGpu {
    luid: u64,
    dev_path: PathBuf,
    pci_slot: Option<String>,
    driver: String,
    vendor_hex: String,
    info: Arc<GpuInfo>,
    hwmon_dir: Option<PathBuf>,
    xe_gts: Vec<XeGt>,
    pmu: super::xe_pmu::Probe,
    reported_source: Option<GpuUtilSource>,
    last_sample_at: Option<Instant>,
    is_nvidia: bool,
}

struct CpuDiscovery {
    info: Arc<CpuInfo>,
    /// Maps `(package_id, hw_core_id)` -> `(dense_core_index, first_logical_cpu)`.
    hw_core_map: HashMap<(u32, u32), (u32, u8)>,
    /// Maps `hw_core_id` -> `(dense_core_index, first_logical_cpu)` (single-socket fallback).
    hw_core_fallback: HashMap<u32, (u32, u8)>,
}

struct CoreTempNode {
    package_id: u32,
    hw_core_id: u32,
    path: PathBuf,
}

struct MemoryTempNode {
    address: u8,
    path: PathBuf,
}

pub struct LinuxHardwareSource {
    cpu_info: Arc<CpuInfo>,
    hw_core_map: HashMap<(u32, u32), (u32, u8)>,
    hw_core_fallback: HashMap<u32, (u32, u8)>,
    memory_info: Arc<MemoryInfo>,
    mem_total: u64,
    hwmon_cpu_temp: Option<PathBuf>,
    hwmon_cpu_crit: Option<PathBuf>,
    hwmon_core_temps: Vec<CoreTempNode>,
    hwmon_ccd_temps: Vec<(u8, PathBuf)>,
    hwmon_fans: Vec<(String, PathBuf)>,
    hwmon_mem_temps: Vec<MemoryTempNode>,
    spd: Vec<super::spd::Profile>,
    hwmon_cpu_power_uw: Option<PathBuf>,
    hwmon_soc_power_uw: Option<PathBuf>,
    rapl_pkg: Option<RaplDomain>,
    rapl_cores: Option<RaplDomain>,
    rapl_uncore: Option<RaplDomain>,
    rapl_dram: Option<RaplDomain>,
    rapl_psys: Option<RaplDomain>,
    rapl_last_at: Option<Instant>,
    prev_disks: HashMap<String, DiskPrev>,
    disk_infos: HashMap<String, Arc<DiskInfo>>,
    disk_hwmons: HashMap<String, (Option<PathBuf>, Option<PathBuf>)>,
    mounts_at: Option<Instant>,
    cached_mounts: HashMap<String, Vec<String>>,
    prev_nics: HashMap<String, NicPrev>,
    nic_infos: HashMap<String, Arc<NicInfo>>,
    nic_addrs_at: Option<Instant>,
    cached_nic_addrs: HashMap<String, (Vec<String>, Vec<String>)>,
    wifi_speeds_at: Option<Instant>,
    cached_wifi_speeds: HashMap<String, (u64, u64)>,
    pci_net_names: HashMap<String, String>,
    gpu_cards: Vec<DrmGpu>,
    gpu_topology: BTreeSet<PathBuf>,
    gpu_changed: bool,
    npu_devices: Vec<AccelNpu>,
    fdinfo_at: Option<Instant>,
    cached_fdinfo: HashMap<String, (u64, u64)>,
    prev_fdinfo_engines: super::gpu::Devices,
    cached_fdinfo_util: HashMap<String, [f32; 5]>,
    prev_cpu_idle: Vec<Option<[u64; 3]>>,
    cpu_idle_at: Option<Instant>,
    last_io_at: Option<Instant>,
}

impl LinuxHardwareSource {
    pub fn new() -> Self {
        let cpu = read_cpu_info();
        let mem_total = fs::read_to_string("/proc/meminfo")
            .ok()
            .map(|t| super::system::parse_proc_meminfo(&t).mem_total)
            .unwrap_or(0);
        let (
            hwmon_cpu_temp,
            hwmon_cpu_crit,
            hwmon_core_temps,
            hwmon_ccd_temps,
            hwmon_fans,
            hwmon_mem_temps,
            has_spd5118,
            hwmon_cpu_power_uw,
            hwmon_soc_power_uw,
        ) = discover_hwmon();
        let mut spd = Vec::new();
        let memory_info = Arc::new(read_memory_info(mem_total, has_spd5118, &mut spd));
        let (rapl_pkg, rapl_cores, rapl_uncore, rapl_dram, rapl_psys) = discover_rapl();
        let gpu_topology = gpu_topology();
        let gpu_cards = discover_drm_gpus(mem_total);
        let npu_devices = discover_accel_npus();
        Self {
            cpu_info: cpu.info,
            hw_core_map: cpu.hw_core_map,
            hw_core_fallback: cpu.hw_core_fallback,
            memory_info,
            spd,
            mem_total,
            hwmon_cpu_temp,
            hwmon_cpu_crit,
            hwmon_core_temps,
            hwmon_ccd_temps,
            hwmon_fans,
            hwmon_mem_temps,
            hwmon_cpu_power_uw,
            hwmon_soc_power_uw,
            rapl_pkg,
            rapl_cores,
            rapl_uncore,
            rapl_dram,
            rapl_psys,
            rapl_last_at: None,
            prev_disks: HashMap::new(),
            disk_infos: HashMap::new(),
            disk_hwmons: HashMap::new(),
            mounts_at: None,
            cached_mounts: HashMap::new(),
            prev_nics: HashMap::new(),
            nic_infos: HashMap::new(),
            nic_addrs_at: None,
            cached_nic_addrs: HashMap::new(),
            wifi_speeds_at: None,
            cached_wifi_speeds: HashMap::new(),
            pci_net_names: HashMap::new(),
            gpu_cards,
            gpu_topology,
            gpu_changed: false,
            npu_devices,
            fdinfo_at: None,
            cached_fdinfo: HashMap::new(),
            prev_fdinfo_engines: HashMap::new(),
            cached_fdinfo_util: HashMap::new(),
            prev_cpu_idle: Vec::new(),
            cpu_idle_at: None,
            last_io_at: None,
        }
    }
}

impl Default for LinuxHardwareSource {
    fn default() -> Self {
        Self::new()
    }
}

/// Parses systemd-udevd DMI memory properties (`MEMORY_ARRAY_NUM_DEVICES` / `MEMORY_DEVICE_<N>_*`).
pub fn parse_udev_dmi_memory(text: &str, info: &mut MemoryInfo) {
    let mut num_devices = 0usize;
    let mut devs: HashMap<usize, HashMap<String, String>> = HashMap::new();
    for line in text.lines() {
        let line = line.strip_prefix("E:").unwrap_or(line).trim();
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        if k == "MEMORY_ARRAY_NUM_DEVICES" {
            if let Ok(n) = v.parse::<usize>() {
                num_devices = num_devices.max(n);
            }
        } else if let Some(rest) = k.strip_prefix("MEMORY_DEVICE_")
            && let Some((idx_s, field)) = rest.split_once('_')
            && let Ok(idx) = idx_s.parse::<usize>()
        {
            num_devices = num_devices.max(idx + 1);
            devs.entry(idx)
                .or_default()
                .insert(field.to_owned(), v.to_owned());
        }
    }
    if num_devices == 0 || devs.is_empty() {
        return;
    }

    let mut installed = 0u64;
    let mut min_configured: Option<u32> = None;
    let mut min_speed: Option<u32> = None;
    let mut slots = Vec::with_capacity(num_devices);

    for idx in 0..num_devices {
        let Some(props) = devs.get(&idx) else {
            slots.push(MemorySlot::default());
            continue;
        };
        let size = props
            .get("SIZE")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let populated = size > 0;
        let locator = props
            .get("LOCATOR")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("unknown"))
            .map(str::to_owned);
        let mut slot = MemorySlot {
            locator,
            populated,
            ..Default::default()
        };
        if populated {
            info.slots_used += 1;
            installed = installed.saturating_add(size);
            slot.capacity = Some(size);
            slot.speed = props
                .get("SPEED_MTS")
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&v| v > 0);
            slot.configured_speed = props
                .get("CONFIGURED_MEMORY_SPEED_MTS")
                .or_else(|| props.get("CONFIGURED_SPEED_MTS"))
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|&v| v > 0);
            slot.data_width = props
                .get("DATA_WIDTH")
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|&v| v > 0);
            slot.total_width = props
                .get("TOTAL_WIDTH")
                .and_then(|s| s.parse::<u16>().ok())
                .filter(|&v| v > 0);
            slot.ranks = props
                .get("RANK")
                .and_then(|s| s.parse::<u8>().ok())
                .filter(|&v| v > 0);
            slot.configured_mv = props.get("CONFIGURED_VOLTAGE").and_then(|s| {
                if let Ok(v) = s.parse::<f64>() {
                    if v > 0.0 && v < 10.0 {
                        Some((v * 1000.0).round() as u16)
                    } else if v >= 100.0 && v < 10_000.0 {
                        Some(v.round() as u16)
                    } else {
                        None
                    }
                } else {
                    None
                }
            });
            if let Some(cs) = slot.configured_speed {
                min_configured = Some(min_configured.map_or(cs, |cur| cur.min(cs)));
            }
            if let Some(sp) = slot.speed {
                min_speed = Some(min_speed.map_or(sp, |cur| cur.min(sp)));
            }
            if info.kind.is_none()
                && let Some(kind) = props
                    .get("TYPE")
                    .map(|s| s.trim())
                    .filter(|s| {
                        !s.is_empty()
                            && !s.eq_ignore_ascii_case("unknown")
                            && !s.eq_ignore_ascii_case("other")
                    })
            {
                info.kind = Some(kind.to_owned());
            }
            if info.form_factor.is_none()
                && let Some(ff) = props.get("FORM_FACTOR").map(|s| s.trim()).filter(|s| valid_form_factor(s))
            {
                let norm = if ff.eq_ignore_ascii_case("Row of Chips")
                    || ff.eq_ignore_ascii_case("Chip")
                    || ff.eq_ignore_ascii_case("Die")
                {
                    "onboard".to_owned()
                } else {
                    ff.to_owned()
                };
                info.form_factor = Some(norm);
            }
        }
        slots.push(slot);
    }

    info.slots_total = num_devices as u32;
    info.slots = slots;
    if installed > 0 {
        info.installed = installed;
    }
    if info.speed.is_none() {
        info.speed = min_configured.or(min_speed);
    }
}

/// Decodes JEDEC SPD5118 header bytes `[0..4]` into `(dram_kind, module_form_factor)`.
pub fn parse_spd5118_header(bytes: &[u8]) -> (Option<&'static str>, Option<&'static str>) {
    if bytes.len() < 4 {
        return (None, None);
    }
    let kind = match bytes[2] {
        0x12 => Some("DDR5"),
        0x13 => Some("LPDDR5"),
        0x15 => Some("LPDDR5X"),
        _ => None,
    };
    let form = match bytes[3] & 0x0f {
        0x02 => Some("UDIMM"),
        0x03 => Some("SODIMM"),
        0x07 => Some("CAMM2"),
        0x08 => Some("LPCAMM2"),
        0x0b => Some("onboard"),
        0x0c => Some("CUDIMM"),
        0x0d => Some("CSODIMM"),
        _ => None,
    };
    (kind, form)
}

fn read_spd5118_eeproms(profiles: &mut Vec<super::spd::Profile>) -> (Option<String>, Option<String>, u32) {
    use std::io::Read;
    let Ok(entries) = fs::read_dir("/sys/bus/i2c/devices") else {
        return (None, None, 0);
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.contains("-005") && read_trimmed(&e.path().join("name")).as_deref() == Some("spd5118") {
                let p = e.path().join("eeprom");
                p.exists().then_some(p)
            } else {
                None
            }
        })
        .collect();
    paths.sort();

    let mut kind = None;
    let mut form = None;
    let mut count = 0u32;
    for path in paths {
        let Ok(mut file) = fs::File::open(&path) else {
            continue;
        };
        let mut buf = [0u8; 512];
        let mut n = 0usize;
        while n < 128 {
            match file.read(&mut buf[n..128]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if n < 4 {
            continue;
        }
        count += 1;
        let (k, f) = parse_spd5118_header(&buf[..n]);
        let len = if n == 128 && buf[2] == 0x12 && file.read_exact(&mut buf[128..]).is_ok() {
            512
        } else {
            n
        };
        if let Some(device) = path.parent().and_then(|p| p.file_name()).and_then(|s| s.to_str())
            && let Some(profile) = super::spd::parse(device.to_owned(), &buf[..len])
        {
            profiles.push(profile);
        }
        if kind.is_none()
            && let Some(k) = k
        {
            kind = Some(k.to_owned());
        }
        if form.is_none()
            && let Some(f) = f
        {
            form = Some(f.to_owned());
        }
    }
    (kind, form, count)
}

#[test]
#[ignore = "requires readable SPD5118 memory"]
fn live_spd_timings() {
    let mut profiles = Vec::new();
    read_spd5118_eeproms(&mut profiles);
    assert!(!profiles.is_empty());
    for p in profiles {
        println!("CRC={} {:?}", p.verified, p.minimum_ps);
        assert!(p.minimum_ps.iter().any(|(k, _)| k == "tRCD"));
    }
}

fn valid_form_factor(value: &str) -> bool {
    !matches!(value.trim().to_ascii_lowercase().as_str(),
        "" | "<out of spec>" | "out of spec" | "unknown" | "other" | "unspecified")
}

fn merge_memory_form(info: &mut MemoryInfo, spd_form: Option<String>) {
    info.form_factor = info.form_factor.take().filter(|f| valid_form_factor(f));
    if let Some(sf) = spd_form
        && info.form_factor.as_deref().is_none_or(|f| matches!(f, "CAMM" | "onboard"))
    {
        info.form_factor = Some(sf);
    }
    if matches!(info.form_factor.as_deref(), Some("CAMM" | "CAMM2"))
        && info.kind.as_deref().is_some_and(|k| k.starts_with("LPDDR"))
    {
        info.form_factor = Some("LPCAMM2".to_owned());
    }
}

fn read_memory_info(mem_total: u64, has_spd5118: bool, profiles: &mut Vec<super::spd::Profile>) -> MemoryInfo {
    let mut info = MemoryInfo::default();
    if let Ok(bytes) = fs::read("/sys/firmware/dmi/tables/DMI") {
        crate::hardware::parse_smbios_raw_dmi(&bytes, &mut info);
    }
    if info.slots_total == 0
        && let Ok(text) = fs::read_to_string("/run/udev/data/+dmi:id")
    {
        parse_udev_dmi_memory(&text, &mut info);
    }
    if info.slots_total == 0
        && let Ok(out) = Command::new("udevadm")
            .args(["info", "-q", "property", "-p", "/devices/virtual/dmi/id"])
            .output()
        && out.status.success()
    {
        parse_udev_dmi_memory(&String::from_utf8_lossy(&out.stdout), &mut info);
    }
    let (spd_kind, spd_form, spd_count) = read_spd5118_eeproms(profiles);
    if let Some(sk) = spd_kind
        && (info.kind.is_none() || sk == "LPDDR5X")
    {
        info.kind = Some(sk);
    }
    merge_memory_form(&mut info, spd_form);
    if info.slots_total == 0 && spd_count > 0 {
        info.slots_used = spd_count;
        info.slots_total = spd_count;
    }
    if info.installed == 0 {
        info.installed = mem_total;
    }
    if info.kind.is_none() && has_spd5118 {
        info.kind = Some("DDR5".to_owned());
    }
    info
}

fn read_trimmed(path: &Path) -> Option<String> {
    let s = fs::read_to_string(path).ok()?;
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn read_u64(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

fn read_i64(path: &Path) -> Option<i64> {
    read_trimmed(path)?.parse().ok()
}

fn kernel_release_short() -> String {
    let raw = read_trimmed(Path::new("/proc/sys/kernel/osrelease")).unwrap_or_default();
    raw.split('-').next().unwrap_or(&raw).to_owned()
}

/// Parses Linux cpulist syntax like `"0-3,8,12-15"`.
pub fn parse_cpu_list(text: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in text.trim().split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((a, b)) = part.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
                && start <= end
                && end.saturating_sub(start) <= 4096
            {
                out.extend(start..=end);
            }
        } else if let Ok(v) = part.parse::<u32>() {
            out.push(v);
        }
    }
    out
}

/// Parses sysfs cache size strings like `"48K"`, `"3072K"`, `"18M"`.
pub fn parse_cache_size(text: &str) -> Option<u64> {
    let s = text.trim();
    if s.is_empty() {
        return None;
    }
    let last = s.as_bytes().last().copied()?;
    let (num, mult) = match last {
        b'K' | b'k' => (&s[..s.len() - 1], 1024u64),
        b'M' | b'm' => (&s[..s.len() - 1], 1024u64 * 1024),
        b'G' | b'g' => (&s[..s.len() - 1], 1024u64 * 1024 * 1024),
        b'0'..=b'9' => (s, 1u64),
        _ => return None,
    };
    num.trim().parse::<u64>().ok().map(|v| v.saturating_mul(mult))
}

fn parse_microcode(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if let Some(hex) = trimmed.strip_prefix("0x").or_else(|| trimmed.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        trimmed.parse::<u32>().ok()
    }
}

fn collect_instructions(flags: &HashSet<&str>) -> (Vec<&'static str>, bool) {
    let mapping: &[(&str, &'static str)] = &[
        ("sse", "SSE"),
        ("sse2", "SSE2"),
        ("pni", "SSE3"),
        ("ssse3", "SSSE3"),
        ("sse4_1", "SSE4.1"),
        ("sse4_2", "SSE4.2"),
        ("sse4a", "SSE4a"),
        ("avx", "AVX"),
        ("fma", "FMA"),
        ("aes", "AES"),
        ("f16c", "F16C"),
        ("popcnt", "POPCNT"),
        ("pclmulqdq", "PCLMULQDQ"),
        ("avx2", "AVX2"),
        ("bmi1", "BMI1"),
        ("bmi2", "BMI2"),
        ("adx", "ADX"),
        ("sha_ni", "SHA"),
        ("abm", "LZCNT"),
        ("avx512f", "AVX-512F"),
        ("avx512dq", "AVX-512DQ"),
        ("avx512cd", "AVX-512CD"),
        ("avx512bw", "AVX-512BW"),
        ("avx512vl", "AVX-512VL"),
        ("avx512_vnni", "AVX-512VNNI"),
        ("vaes", "VAES"),
        ("vpclmulqdq", "VPCLMULQDQ"),
        ("avx512_fp16", "AVX-512FP16"),
        ("avx512_bf16", "AVX-512BF16"),
        ("avx_vnni", "AVX-VNNI"),
        ("amx_tile", "AMX-TILE"),
        ("amx_bf16", "AMX-BF16"),
        ("amx_int8", "AMX-INT8"),
        ("neon", "NEON"),
        ("asimd", "NEON"),
        ("crc32", "CRC32"),
        ("atomics", "LSE"),
        ("asimddp", "DotProd"),
        ("jscvt", "JSCVT"),
        ("lrcpc", "LRCPC"),
        ("sve", "SVE"),
        ("sve2", "SVE2"),
        ("uscat", "LSE2"),
        ("sha3", "SHA3"),
        ("sha512", "SHA512"),
        ("fphp", "FP16"),
        ("bf16", "BF16"),
        ("i8mm", "I8MM"),
    ];
    let mut out = Vec::new();
    for &(flag, name) in mapping {
        if flags.contains(flag) && !out.contains(&name) {
            out.push(name);
        }
    }
    let virt = flags.contains("vmx") || flags.contains("svm");
    (out, virt)
}

// AArch64 often omits "model name". Keep the implementer and all
// distinct part IDs instead of naming a heterogeneous SoC after core 0.
fn cpu_fallback_name(text: &str, arch: &str) -> String {
    let mut parts = BTreeSet::new();
    let mut implementer = None;
    for (key, value) in text.lines().filter_map(|line| line.split_once(':')) {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key.trim() {
            "Processor" => return value.to_owned(),
            "processor" => implementer = None,
            "CPU implementer" => implementer = Some(value),
            "CPU part" => {
                if let Some(vendor) = implementer {
                    parts.insert(format!("{vendor}:{value}"));
                }
            }
            _ => {}
        }
    }
    let name = if arch == "aarch64" { "ARM64" } else { arch };
    if parts.is_empty() {
        format!("{name} CPU")
    } else {
        format!("{name} CPU ({})", parts.into_iter().collect::<Vec<_>>().join(", "))
    }
}

fn read_cpu_info() -> CpuDiscovery {
    let mut info = CpuInfo::default();
    let mut sockets = HashSet::new();
    let mut physical_cores = HashSet::new();
    let mut logical = 0u32;
    let mut first_flags = String::new();

    let text = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    {
        let mut cur_phys = 0u32;
        for line in text.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            match k {
                "processor" => logical = logical.saturating_add(1),
                "model name" if info.name.is_empty() => info.name = v.to_owned(),
                "vendor_id" if info.vendor.is_empty() => info.vendor = v.to_owned(),
                "cpu family" if info.family == 0 => info.family = v.parse().unwrap_or(0),
                "model" if info.model == 0 => info.model = v.parse().unwrap_or(0),
                "stepping" if info.stepping == 0 => info.stepping = v.parse().unwrap_or(0),
                "microcode" if info.microcode.is_none() => info.microcode = parse_microcode(v),
                "flags" | "Features" if first_flags.is_empty() => first_flags = v.to_owned(),
                "physical id" => {
                    cur_phys = v.parse().unwrap_or(0);
                    sockets.insert(cur_phys);
                }
                "core id" => {
                    let cur_core: u32 = v.parse().unwrap_or(0);
                    physical_cores.insert((cur_phys, cur_core));
                }
                "cpu MHz" if info.base_mhz == 0 => {
                    if let Ok(mhz) = v.parse::<f64>() {
                        info.base_mhz = mhz.round() as u32;
                    }
                }
                _ => {}
            }
        }
    }

    if info.name.is_empty() {
        info.name = cpu_fallback_name(&text, std::env::consts::ARCH);
    }

    if !first_flags.is_empty() {
        let flag_set: HashSet<&str> = first_flags.split_whitespace().collect();
        let (instructions, virt) = collect_instructions(&flag_set);
        info.instructions = instructions;
        info.virtualization = virt;
    }

    if let Some(khz) = read_u64(Path::new(
        "/sys/devices/system/cpu/cpu0/cpufreq/base_frequency",
    )) {
        info.base_mhz = ((khz + 500) / 1000) as u32;
        info.base_source = Some("windows");
    } else if let Some(brand_mhz) = parse_brand_base_mhz(&info.name) {
        info.base_mhz = brand_mhz;
    } else if let Some(khz) = read_u64(Path::new(
        "/sys/devices/system/cpu/cpu0/cpufreq/cpuinfo_max_freq",
    )) && info.base_mhz == 0
    {
        info.base_mhz = ((khz + 500) / 1000) as u32;
        info.base_source = Some("windows");
    }

    info.logical = logical.max(1);
    info.sockets = (sockets.len() as u32).max(1);

    // Hybrid P/E sets from kernel PMU topology.
    let p_cpus: HashSet<u32> = read_trimmed(Path::new("/sys/devices/cpu_core/cpus"))
        .map(|s| parse_cpu_list(&s).into_iter().collect())
        .unwrap_or_default();
    let e_cpus: HashSet<u32> = read_trimmed(Path::new("/sys/devices/cpu_atom/cpus"))
        .map(|s| parse_cpu_list(&s).into_iter().collect())
        .unwrap_or_default();
    let is_hybrid = !p_cpus.is_empty() && !e_cpus.is_empty();
    info.hybrid = is_hybrid;

    // Topology + deduplicated caches.
    let mut hw_core_map: HashMap<(u32, u32), (u32, u8)> = HashMap::new();
    let mut hw_core_fallback: HashMap<u32, (u32, u8)> = HashMap::new();
    let mut core_sockets: Vec<u16> = Vec::new();
    let mut seen_caches: HashSet<(u32, String, String)> = HashSet::new();
    let mut l3_list_to_idx: HashMap<String, u16> = HashMap::new();
    let mut l3_caches: Vec<L3Cache> = Vec::new();
    let mut threads: Vec<CpuThread> = Vec::with_capacity(info.logical as usize);
    let mut core_has_l3: HashMap<u32, bool> = HashMap::new();
    let mut core_is_atom: HashMap<u32, bool> = HashMap::new();
    let mut core_is_p: HashMap<u32, bool> = HashMap::new();

    for cpu in 0..info.logical {
        let base = PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}"));
        let pkg = read_u64(&base.join("topology/physical_package_id")).unwrap_or(0) as u32;
        let hw_core = read_u64(&base.join("topology/core_id")).unwrap_or(cpu as u64) as u32;
        let (dense_core, _) = *hw_core_map.entry((pkg, hw_core)).or_insert_with(|| {
            let idx = core_sockets.len() as u32;
            core_sockets.push(pkg as u16);
            (idx, cpu.min(u8::MAX as u32) as u8)
        });
        hw_core_fallback
            .entry(hw_core)
            .or_insert((dense_core, cpu.min(u8::MAX as u32) as u8));

        let mut thread_l3: Option<u16> = None;
        if let Ok(entries) = fs::read_dir(base.join("cache")) {
            let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            dirs.sort();
            for cdir in dirs {
                let Some(level) = read_u64(&cdir.join("level")).map(|v| v as u32) else {
                    continue;
                };
                let ctype = read_trimmed(&cdir.join("type")).unwrap_or_default();
                let shared = read_trimmed(&cdir.join("shared_cpu_list")).unwrap_or_else(|| cpu.to_string());
                let Some(bytes) = read_trimmed(&cdir.join("size")).and_then(|s| parse_cache_size(&s))
                else {
                    continue;
                };
                let key = (level, ctype.clone(), shared.clone());
                if seen_caches.insert(key) {
                    match level {
                        1 => info.l1 = info.l1.saturating_add(bytes),
                        2 => info.l2 = info.l2.saturating_add(bytes),
                        3 => {
                            info.l3 = info.l3.saturating_add(bytes);
                            let idx = l3_caches.len() as u16;
                            l3_caches.push(L3Cache { bytes, ccd: false });
                            l3_list_to_idx.insert(shared.clone(), idx);
                        }
                        _ => {}
                    }
                }
                if level == 3 {
                    thread_l3 = l3_list_to_idx.get(&shared).copied();
                }
            }
        }

        if thread_l3.is_some() {
            core_has_l3.insert(dense_core, true);
        }
        if is_hybrid {
            if e_cpus.contains(&cpu) {
                core_is_atom.insert(dense_core, true);
            } else if p_cpus.contains(&cpu) {
                core_is_p.insert(dense_core, true);
            }
        }

        threads.push(CpuThread {
            group: 0,
            processor: cpu.min(u8::MAX as u32) as u8,
            core: dense_core,
            efficient: false,
            low_power: false,
            l3: thread_l3,
        });
    }

    let core_count = core_sockets.len() as u32;
    info.cores = if core_count > 0 {
        core_count
    } else if !physical_cores.is_empty() {
        physical_cores.len() as u32
    } else {
        info.logical
    };
    if info.sockets > 1 {
        info.core_sockets = core_sockets;
    }

    if is_hybrid {
        let p_shares_l3 = core_is_p
            .keys()
            .any(|c| core_has_l3.get(c).copied().unwrap_or(false));
        let intel = info.vendor == "GenuineIntel";
        let mut p_count = 0u32;
        let mut e_count = 0u32;
        let mut lp_count = 0u32;
        let mut core_eff: HashMap<u32, (bool, bool)> = HashMap::new();
        for c in 0..info.cores {
            if core_is_atom.get(&c).copied().unwrap_or(false) {
                let has_l3 = core_has_l3.get(&c).copied().unwrap_or(false);
                if intel && p_shares_l3 && !has_l3 {
                    lp_count += 1;
                    core_eff.insert(c, (true, true));
                } else {
                    e_count += 1;
                    core_eff.insert(c, (true, false));
                }
            } else {
                p_count += 1;
                core_eff.insert(c, (false, false));
            }
        }
        for t in &mut threads {
            if let Some(&(eff, lp)) = core_eff.get(&t.core) {
                t.efficient = eff;
                t.low_power = lp;
            }
        }
        info.performance_cores = p_count;
        info.efficiency_cores = e_count;
        info.low_power_cores = lp_count;
    } else if info.cores >= 2 {
        // Fallback hybrid detection for AMD Zen 4c/5c and ARM big.LITTLE via max freq / capacity.
        let mut core_score: HashMap<u32, u64> = HashMap::new();
        for t in &threads {
            let cpu = t.processor as u32;
            let base = format!("/sys/devices/system/cpu/cpu{cpu}");
            let score = read_u64(Path::new(&format!("{base}/cpufreq/cpuinfo_max_freq")))
                .or_else(|| read_u64(Path::new(&format!("{base}/cpu_capacity"))))
                .unwrap_or(0);
            if score > 0 {
                core_score
                    .entry(t.core)
                    .and_modify(|s| *s = (*s).max(score))
                    .or_insert(score);
            }
        }
        if core_score.len() == info.cores as usize {
            let min_s = core_score.values().copied().min().unwrap_or(0);
            let max_s = core_score.values().copied().max().unwrap_or(0);
            if max_s > min_s {
                let mut p_count = 0u32;
                let mut e_count = 0u32;
                for c in 0..info.cores {
                    if core_score.get(&c).copied().unwrap_or(max_s) < max_s {
                        e_count += 1;
                    } else {
                        p_count += 1;
                    }
                }
                if p_count > 0 && e_count > 0 {
                    info.hybrid = true;
                    info.performance_cores = p_count;
                    info.efficiency_cores = e_count;
                    for t in &mut threads {
                        t.efficient = core_score.get(&t.core).copied().unwrap_or(max_s) < max_s;
                    }
                }
            }
        }
    }

    info.l3_caches = l3_caches;
    info.threads = threads;
    CpuDiscovery {
        info: Arc::new(info),
        hw_core_map,
        hw_core_fallback,
    }
}

fn parse_brand_base_mhz(name: &str) -> Option<u32> {
    let (_, after_at) = name.rsplit_once('@')?;
    let mut parts = after_at.trim().split_whitespace();
    let token = parts.next()?;
    let lower = token.to_ascii_lowercase();
    if let Some(ghz) = lower.strip_suffix("ghz") {
        let v = ghz.parse::<f64>().ok()?;
        (v.is_finite() && v > 0.0 && v < 20.0).then(|| (v * 1000.0).round() as u32)
    } else if let Some(mhz) = lower.strip_suffix("mhz") {
        let v = mhz.parse::<f64>().ok()?;
        (v.is_finite() && v > 100.0 && v < 20_000.0).then(|| v.round() as u32)
    } else {
        let v = token.parse::<f64>().ok()?;
        let unit = parts.next()?.to_ascii_lowercase();
        match unit.as_str() {
            "ghz" if v.is_finite() && v > 0.0 && v < 20.0 => Some((v * 1000.0).round() as u32),
            "mhz" if v.is_finite() && v > 100.0 && v < 20_000.0 => Some(v.round() as u32),
            _ => None,
        }
    }
}

fn bucket_cpuidle_state(state_idx: u32, name: &str) -> usize {
    let upper = name.trim().to_ascii_uppercase();
    if upper.starts_with("C10")
        || upper.starts_with("C3")
        || upper.starts_with("C4")
        || upper.starts_with("C6")
        || upper.starts_with("C8")
    {
        2
    } else if upper.starts_with("C1E") || upper.starts_with("C2") {
        1
    } else if upper.starts_with("C1") {
        0
    } else if state_idx >= 3 {
        2
    } else if state_idx == 2 {
        1
    } else {
        0
    }
}

fn read_cpu_idle_us(logical: u32) -> Vec<Option<[u64; 3]>> {
    let mut out = Vec::with_capacity(logical as usize);
    for cpu in 0..logical {
        let dir = format!("/sys/devices/system/cpu/cpu{cpu}/cpuidle");
        let Ok(entries) = fs::read_dir(&dir) else {
            out.push(None);
            continue;
        };
        let mut buckets = [0u64; 3];
        let mut found = false;
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            let Some(idx_s) = fname.strip_prefix("state") else {
                continue;
            };
            let Ok(idx) = idx_s.parse::<u32>() else {
                continue;
            };
            if idx == 0 {
                continue;
            }
            let path = entry.path();
            let Some(time_us) = read_u64(&path.join("time")) else {
                continue;
            };
            let name = read_trimmed(&path.join("name")).unwrap_or_default();
            let slot = bucket_cpuidle_state(idx, &name);
            buckets[slot] = buckets[slot].saturating_add(time_us);
            found = true;
        }
        out.push(found.then_some(buckets));
    }
    out
}

fn sample_cpu_idle(
    logical: u32,
    prev: &mut Vec<Option<[u64; 3]>>,
    last_at: &mut Option<Instant>,
    now: Instant,
) -> Vec<CpuIdle> {
    let cur = read_cpu_idle_us(logical);
    let dt_us = last_at.map(|t| now.saturating_duration_since(t).as_micros() as f64);
    *last_at = Some(now);
    let old = std::mem::replace(prev, cur.clone());
    let Some(dt_us) = dt_us.filter(|&d| d >= 1000.0) else {
        return Vec::new();
    };
    if old.len() != cur.len() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(cur.len());
    let mut any = false;
    for (p, c) in old.into_iter().zip(cur.into_iter()) {
        if let (Some(pv), Some(cv)) = (p, c) {
            let pct = |i: usize| -> Option<f32> {
                if cv[i] < pv[i] {
                    return None;
                }
                let d = (cv[i] - pv[i]) as f64;
                Some(((d / dt_us) * 100.0).clamp(0.0, 100.0) as f32)
            };
            let idle = CpuIdle {
                c1: pct(0),
                c2: pct(1),
                c3: pct(2),
            };
            if idle.c1.is_some() || idle.c2.is_some() || idle.c3.is_some() {
                any = true;
            }
            out.push(idle);
        } else {
            out.push(CpuIdle::default());
        }
    }
    if any { out } else { Vec::new() }
}

fn read_core_mhz(logical: u32) -> (Option<u32>, Vec<u32>) {
    let mut cores = Vec::with_capacity(logical as usize);
    let mut sum = 0u64;
    let mut count = 0u64;
    for cpu in 0..logical {
        let p1 = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/scaling_cur_freq");
        let p2 = format!("/sys/devices/system/cpu/cpu{cpu}/cpufreq/cpuinfo_cur_freq");
        let mhz = read_u64(Path::new(&p1))
            .or_else(|| read_u64(Path::new(&p2)))
            .map(|khz| ((khz + 500) / 1000) as u32)
            .unwrap_or(0);
        if mhz > 0 {
            sum += mhz as u64;
            count += 1;
        }
        cores.push(mhz);
    }
    if count == 0
        && let Ok(text) = fs::read_to_string("/proc/cpuinfo")
    {
        let mut idx = 0usize;
        for line in text.lines() {
            if let Some((k, v)) = line.split_once(':')
                && k.trim() == "cpu MHz"
                && let Ok(mhz) = v.trim().parse::<f64>()
                && mhz > 0.0
            {
                let m = mhz.round() as u32;
                if idx < cores.len() {
                    cores[idx] = m;
                }
                sum += m as u64;
                count += 1;
                idx += 1;
            }
        }
    }
    let avg = (count > 0).then(|| (sum / count) as u32);
    (avg, cores)
}

pub fn parse_hwmon_temp_millic(text: &str) -> Option<f32> {
    let mc: i64 = text.trim().parse().ok()?;
    let c = mc as f32 / 1000.0;
    (c.is_finite() && (-20.0..=150.0).contains(&c)).then_some(c)
}

fn parse_i2c_address(dir: &Path) -> Option<u8> {
    let target = fs::read_link(dir.join("device")).ok()?;
    let base = target.file_name()?.to_str()?;
    let (_, hex) = base.rsplit_once('-')?;
    u8::from_str_radix(hex, 16).ok()
}

fn discover_hwmon() -> (
    Option<PathBuf>,
    Option<PathBuf>,
    Vec<CoreTempNode>,
    Vec<(u8, PathBuf)>,
    Vec<(String, PathBuf)>,
    Vec<MemoryTempNode>,
    bool,
    Option<PathBuf>,
    Option<PathBuf>,
) {
    let mut cpu_temp: Option<(u8, PathBuf, Option<PathBuf>)> = None;
    let mut core_temps = Vec::new();
    let mut ccd_temps = Vec::new();
    let mut fans = Vec::new();
    let mut mem_temps = Vec::new();
    let mut has_spd5118 = false;
    let mut cpu_power_uw: Option<PathBuf> = None;
    let mut soc_power_uw: Option<PathBuf> = None;

    let Ok(entries) = fs::read_dir("/sys/class/hwmon") else {
        return (
            None,
            None,
            core_temps,
            ccd_temps,
            fans,
            mem_temps,
            has_spd5118,
            cpu_power_uw,
            soc_power_uw,
        );
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    dirs.sort();

    for dir in dirs {
        let name = read_trimmed(&dir.join("name")).unwrap_or_default();
        let priority = match name.as_str() {
            "coretemp" | "k10temp" | "zenpower" | "zenpower3" | "zenpower5"
            | "amd_energy" | "zenergy" | "fam15h_power" | "cpu_thermal" => 3,
            "acpitz" | "thinkpad" | "asus" => 1,
            _ => 0,
        };
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        let mut fpaths: Vec<PathBuf> = files.flatten().map(|e| e.path()).collect();
        fpaths.sort();

        for fpath in fpaths {
            let fname = fpath
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if (name.starts_with("zenpower")
                || name == "fam15h_power"
                || name == "amd_energy"
                || name == "zenergy")
                && fname.starts_with("power")
                && (fname.ends_with("_input") || fname.ends_with("_average"))
            {
                let prefix = fname
                    .trim_end_matches("_input")
                    .trim_end_matches("_average");
                let label = read_trimmed(&dir.join(format!("{prefix}_label")))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if label.contains("soc") {
                    if soc_power_uw.is_none() {
                        soc_power_uw = Some(fpath.clone());
                    }
                } else if (label.contains("core")
                    || label.contains("pkg")
                    || label.contains("package")
                    || label.contains("svi2_p_core")
                    || fname.starts_with("power1_"))
                    && cpu_power_uw.is_none()
                {
                    cpu_power_uw = Some(fpath.clone());
                }
                continue;
            }
            if fname.starts_with("fan") && fname.ends_with("_input") {
                let prefix = fname.trim_end_matches("_input");
                let label = read_trimmed(&dir.join(format!("{prefix}_label")))
                    .unwrap_or_else(|| format!("{name} {prefix}"));
                fans.push((label, fpath));
                continue;
            }
            if !(fname.starts_with("temp") && fname.ends_with("_input")) {
                continue;
            }
            let prefix = fname.trim_end_matches("_input");
            let label = read_trimmed(&dir.join(format!("{prefix}_label"))).unwrap_or_default();
            let lower = label.to_ascii_lowercase();

            if matches!(name.as_str(), "spd5118" | "jc42") {
                if name == "spd5118" {
                    has_spd5118 = true;
                }
                let address = parse_i2c_address(&dir).unwrap_or(mem_temps.len() as u8);
                mem_temps.push(MemoryTempNode {
                    address,
                    path: fpath,
                });
                continue;
            }

            if priority > 0 {
                let bonus = if lower.contains("tdie") {
                    3
                } else if lower.contains("package") || lower.contains("tctl") {
                    2
                } else if lower.contains("cpu") {
                    1
                } else {
                    0
                };
                let score = priority * 10 + bonus;
                let crit = dir.join(format!("{prefix}_crit"));
                let crit_opt = crit.is_file().then_some(crit);
                if cpu_temp.as_ref().is_none_or(|(best, _, _)| score > *best) {
                    cpu_temp = Some((score, fpath.clone(), crit_opt));
                }

                if name == "coretemp"
                    && let Some(core_str) = label.strip_prefix("Core ")
                    && let Ok(hw_core_id) = core_str.trim().parse::<u32>()
                {
                    // Match Package id from directory name/device or default to 0.
                    let package_id = dir
                        .file_name()
                        .and_then(|_| read_trimmed(&dir.join("temp1_label")))
                        .and_then(|l| l.strip_prefix("Package id ").and_then(|s| s.parse().ok()))
                        .unwrap_or(0);
                    core_temps.push(CoreTempNode {
                        package_id,
                        hw_core_id,
                        path: fpath,
                    });
                } else if (name == "k10temp" || name.starts_with("zenpower"))
                    && let Some(ccd_str) = label.strip_prefix("Tccd")
                    && let Ok(ccd_idx) = ccd_str.trim().parse::<u32>()
                    && ccd_idx >= 1
                {
                    ccd_temps.push(((ccd_idx - 1) as u8, fpath));
                }
            }
        }
    }

    let (mut pkg_path, crit_path) = match cpu_temp {
        Some((_, p, c)) => (Some(p), c),
        None => (None, None),
    };
    if pkg_path.is_none()
        && let Ok(entries) = fs::read_dir("/sys/class/thermal")
    {
        let mut zones: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        zones.sort();
        for z in zones {
            let Some(fname) = z.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !fname.starts_with("thermal_zone") {
                continue;
            }
            let ztype = read_trimmed(&z.join("type")).unwrap_or_default();
            if matches!(
                ztype.as_str(),
                "x86_pkg_temp" | "cpu-thermal" | "soc_thermal" | "soc-thermal"
            ) {
                let temp = z.join("temp");
                if temp.is_file() {
                    pkg_path = Some(temp);
                    break;
                }
            }
        }
    }
    (
        pkg_path,
        crit_path,
        core_temps,
        ccd_temps,
        fans,
        mem_temps,
        has_spd5118,
        cpu_power_uw,
        soc_power_uw,
    )
}

fn discover_rapl() -> (
    Option<RaplDomain>,
    Option<RaplDomain>,
    Option<RaplDomain>,
    Option<RaplDomain>,
    Option<RaplDomain>,
) {
    let base = Path::new("/sys/class/powercap");
    let Ok(entries) = fs::read_dir(base) else {
        return (None, None, None, None, None);
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    // Prefer `intel-rapl:` over `intel-rapl-mmio:` so counters stay consistent.
    paths.sort_by_key(|p| {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        (name.starts_with("intel-rapl-mmio"), name.to_owned())
    });

    let mut pkg = None;
    let mut cores = None;
    let mut uncore = None;
    let mut dram = None;
    let mut psys = None;

    for dir in paths {
        let energy = dir.join("energy_uj");
        if !energy.exists() || fs::read_to_string(&energy).is_err() {
            continue;
        }
        let max_uj = read_u64(&dir.join("max_energy_range_uj")).unwrap_or(0);
        let name = read_trimmed(&dir.join("name")).unwrap_or_default();
        let domain = RaplDomain {
            path: energy,
            prev_uj: None,
            max_uj,
        };
        if name.starts_with("package-") && pkg.is_none() {
            pkg = Some(domain);
        } else if name == "core" && cores.is_none() {
            cores = Some(domain);
        } else if (name == "uncore" || name == "graphics") && uncore.is_none() {
            uncore = Some(domain);
        } else if name == "dram" && dram.is_none() {
            dram = Some(domain);
        } else if name == "psys" && psys.is_none() {
            psys = Some(domain);
        }
    }
    (pkg, cores, uncore, dram, psys)
}

fn sample_rapl(domain: &mut RaplDomain, dt_secs: Option<f64>) -> Option<f32> {
    let cur = read_u64(&domain.path)?;
    let prev = domain.prev_uj.replace(cur)?;
    let dt = dt_secs?;
    if dt <= 0.05 || dt > 60.0 {
        return None;
    }
    let delta_uj = if cur >= prev {
        cur - prev
    } else if domain.max_uj >= prev {
        domain.max_uj - prev + cur
    } else {
        return None;
    };
    let watts = (delta_uj as f64 / 1_000_000.0 / dt) as f32;
    (watts.is_finite() && (0.0..=1000.0).contains(&watts)).then_some(watts)
}

fn parse_uevent(path: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if let Ok(text) = fs::read_to_string(path) {
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                map.insert(k.trim().to_owned(), v.trim().to_owned());
            }
        }
    }
    map
}

fn parse_pcie_gen(speed: &str) -> Option<u32> {
    let s = speed.trim();
    if s.starts_with("2.5") {
        Some(1)
    } else if s.starts_with("5.0") || s.starts_with("5 ") {
        Some(2)
    } else if s.starts_with("8.0") || s.starts_with("8 ") {
        Some(3)
    } else if s.starts_with("16.0") || s.starts_with("16 ") {
        Some(4)
    } else if s.starts_with("32.0") || s.starts_with("32 ") {
        Some(5)
    } else if s.starts_with("64.0") || s.starts_with("64 ") {
        Some(6)
    } else {
        None
    }
}

fn first_hwmon_dir(device_dir: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = fs::read_dir(device_dir.join("hwmon"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .collect();
    entries.sort();
    entries.into_iter().next()
}

// Include the DRM card number and the backing PCI path: either may change
// when a device is replaced. Headless NVIDIA GPUs may have no DRM node.
fn gpu_topology() -> BTreeSet<PathBuf> {
    let mut devices = BTreeSet::new();
    if let Ok(entries) = fs::read_dir("/sys/class/drm") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().strip_prefix("card").is_some_and(|n| n.parse::<u32>().is_ok())
                && let Ok(target) = entry.path().canonicalize()
            {
                devices.insert(target);
            }
        }
    }
    if let Ok(entries) = fs::read_dir("/proc/driver/nvidia/gpus") {
        devices.extend(entries.flatten().map(|entry| entry.path()));
    }
    devices
}

fn discover_drm_gpus(mem_total: u64) -> Vec<DrmGpu> {
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    let mut names: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("card") && name[4..].bytes().all(|b| b.is_ascii_digit()) {
                Some((name, e.path()))
            } else {
                None
            }
        })
        .collect();
    names.sort_by(|a, b| a.0.cmp(&b.0));

    let mut raw_cards = Vec::new();
    let mut pci_queries = Vec::new();
    for (name, card_path) in names {
        let dev = card_path.join("device");
        if !dev.exists() {
            continue;
        }
        let vendor = read_trimmed(&dev.join("vendor")).unwrap_or_default();
        let device = read_trimmed(&dev.join("device")).unwrap_or_default();
        if !vendor.is_empty() && !device.is_empty() {
            pci_queries.push((vendor.clone(), device.clone()));
        }
        raw_cards.push((name, dev, vendor, device));
    }

    let pci_names = super::pci_ids::lookup_pci_devices(&pci_queries);
    let kernel_ver = kernel_release_short();
    let mut gpus = Vec::new();
    let mut seen_pci_slots: HashSet<String> = HashSet::new();
    let has_nvidia_proc = super::nvml::has_devices();
    let nv_discovery_rows = if has_nvidia_proc
        || raw_cards.iter().any(|(_, _, v, _)| v == "0x10de")
    {
        query_nvidia_smi()
    } else {
        Vec::new()
    };

    for (name, dev, vendor, device) in raw_cards {
        let uevent = parse_uevent(&dev.join("uevent"));
        let driver = uevent.get("DRIVER").cloned().unwrap_or_default();
        let pci_slot = uevent
            .get("PCI_SLOT_NAME")
            .map(|s| normalize_pci_bus_id(s));
        if let Some(slot) = &pci_slot {
            seen_pci_slots.insert(slot.clone());
        }
        let is_nvidia = vendor == "0x10de" && driver != "nouveau";
        let nv_match = if is_nvidia {
            pci_slot
                .as_deref()
                .and_then(|s| nv_discovery_rows.iter().find(|r| r.bus_id == s))
        } else {
            None
        };

        let norm_v = vendor
            .strip_prefix("0x")
            .unwrap_or(&vendor)
            .to_ascii_lowercase();
        let norm_d = device
            .strip_prefix("0x")
            .unwrap_or(&device)
            .to_ascii_lowercase();
        let label = nv_match
            .and_then(|r| (!r.name.is_empty()).then(|| r.name.clone()))
            .or_else(|| {
                pci_names
                    .get(&(norm_v.clone(), norm_d))
                    .map(|(vn, dn)| super::pci_ids::format_pci_label(vn, dn))
            })
            .unwrap_or_else(|| {
                let vendor_name = match vendor.as_str() {
                    "0x1002" => "AMD GPU",
                    "0x8086" => "Intel GPU",
                    "0x10de" => "NVIDIA GPU",
                    _ => "GPU",
                };
                if device.is_empty() {
                    format!("{vendor_name} ({name})")
                } else {
                    format!("{vendor_name} {device} ({name})")
                }
            });

        let vram_total = read_u64(&dev.join("mem_info_vram_total"))
            .filter(|&v| v > 0)
            .or_else(|| nv_match.map(|r| r.mem_total).filter(|&v| v > 0))
            .unwrap_or(0);
        let gtt_total = read_u64(&dev.join("mem_info_gtt_total")).unwrap_or(0);
        let intel_integrated = vendor == "0x8086"
            && vram_total == 0
            && pci_slot
                .as_deref()
                .is_none_or(|s| s.ends_with(":00:02.0"));
        let shared_total = if gtt_total > 0 {
            gtt_total
        } else if intel_integrated {
            mem_total / 2
        } else {
            0
        };

        let mut xe_gts = Vec::new();
        let mut engines = Vec::new();
        if driver == "xe" {
            let gt0 = dev.join("tile0/gt0");
            if gt0.is_dir() {
                let idle = gt0.join("gtidle/idle_residency_ms");
                xe_gts.push(XeGt {
                    freq_dir: gt0.join("freq0"),
                    idle_path: idle.is_file().then_some(idle),
                    prev_idle_ms: None,
                });
            }
            let gt1 = dev.join("tile0/gt1");
            if gt1.is_dir() {
                let idle = gt1.join("gtidle/idle_residency_ms");
                if idle.is_file() {
                    xe_gts.push(XeGt {
                        freq_dir: gt1.join("freq0"),
                        idle_path: Some(idle),
                        prev_idle_ms: None,
                    });
                }
            }
        }
        if matches!(driver.as_str(), "xe" | "i915" | "amdgpu") {
            engines = super::gpu::LABELS.iter().map(|s| s.to_string()).collect();
            if driver == "amdgpu" {
                engines.truncate(4);
            }
        } else if is_nvidia {
            engines = vec![
                "GPU".to_owned(),
                "Video Encode".to_owned(),
                "Video Decode".to_owned(),
            ];
        }
        if engines.is_empty() {
            engines.push("3D".to_owned());
        }

        let driver_version = nv_match
            .and_then(|r| (!r.driver_version.is_empty()).then(|| format!("NVIDIA {}", r.driver_version)))
            .or_else(|| {
                if !driver.is_empty() {
                    read_trimmed(&PathBuf::from(format!("/sys/module/{driver}/version"))).or_else(
                        || (!kernel_ver.is_empty()).then(|| format!("{driver} (Linux {kernel_ver})")),
                    )
                } else {
                    None
                }
            });

        let hwmon_dir = first_hwmon_dir(&dev);
        let temp_max = nv_match
            .and_then(|r| r.temp_max)
            .or_else(|| {
                hwmon_dir
                    .as_ref()
                    .and_then(|h| read_trimmed(&h.join("temp1_crit")))
                    .and_then(|s| parse_hwmon_temp_millic(&s))
            });

        let luid = name
            .strip_prefix("card")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(gpus.len() as u64);
        gpus.push(DrmGpu {
            luid,
            dev_path: dev,
            pci_slot: pci_slot.clone(),
            driver,
            vendor_hex: vendor,
            info: Arc::new(GpuInfo {
                id: luid.to_string(),
                history_id: pci_slot.map(|slot| format!("pci:{slot}")),
                name: label,
                dedicated_total: vram_total,
                shared_total,
                engines,
                temperature_max: temp_max,
                intel_integrated,
                driver_version,
                ..Default::default()
            }),
            hwmon_dir,
            xe_gts,
            pmu: Default::default(),
            reported_source: None,
            last_sample_at: None,
            is_nvidia,
        });
    }

    // Synthesize headless/modeset=0 NVIDIA GPUs reported by nvidia-smi.
    for row in &nv_discovery_rows {
        if !row.bus_id.is_empty() && seen_pci_slots.contains(&row.bus_id) {
            continue;
        }
        let luid = 100u64 + gpus.len() as u64;
        let name = if row.name.is_empty() {
            format!("NVIDIA GPU ({})", row.bus_id)
        } else {
            row.name.clone()
        };
        let driver_version = (!row.driver_version.is_empty())
            .then(|| format!("NVIDIA {}", row.driver_version));
        let dev_path = if !row.bus_id.is_empty() {
            let candidate = PathBuf::from("/sys/bus/pci/devices").join(&row.bus_id);
            if candidate.exists() {
                candidate
            } else {
                PathBuf::new()
            }
        } else {
            PathBuf::new()
        };
        gpus.push(DrmGpu {
            luid,
            dev_path,
            pci_slot: (!row.bus_id.is_empty()).then(|| row.bus_id.clone()),
            driver: "nvidia".to_owned(),
            vendor_hex: "0x10de".to_owned(),
            info: Arc::new(GpuInfo {
                id: luid.to_string(),
                history_id: (!row.bus_id.is_empty()).then(|| format!("pci:{}", row.bus_id)),
                name,
                dedicated_total: row.mem_total,
                shared_total: 0,
                engines: vec![
                    "GPU".to_owned(),
                    "Video Encode".to_owned(),
                    "Video Decode".to_owned(),
                ],
                driver_version,
                ..Default::default()
            }),
            hwmon_dir: None,
            xe_gts: Vec::new(),
            pmu: Default::default(),
            reported_source: None,
            last_sample_at: None,
            is_nvidia: true,
        });
    }
    if let Ok(mut mapping) = NVIDIA_LUIDS.lock() {
        *mapping = Some(nv_discovery_rows.iter().filter_map(|row| {
            if row.bus_id.is_empty() || row.index == usize::MAX { return None; }
            let card = gpus.iter().find(|c| c.is_nvidia && c.pci_slot.as_ref() == Some(&row.bus_id))?;
            Some((row.index, card.luid))
        }).collect());
    }
    gpus
}

static NVIDIA_LUIDS: std::sync::Mutex<Option<HashMap<usize,u64>>> = std::sync::Mutex::new(None);

pub(super) fn nvidia_luids() -> HashMap<usize,u64> {
    NVIDIA_LUIDS.lock().ok().and_then(|map| map.clone()).unwrap_or_default()
}

/// Computes active utilization % from monotonically increasing idle residency ms.
pub fn idle_residency_busy_pct(prev_idle_ms: u64, cur_idle_ms: u64, dt_ms: f64) -> Option<f32> {
    if dt_ms <= 10.0 {
        return None;
    }
    let delta_idle = cur_idle_ms.checked_sub(prev_idle_ms)? as f64;
    let busy = (1.0 - (delta_idle / dt_ms)) * 100.0;
    Some(busy.clamp(0.0, 100.0) as f32)
}

/// Parses `drm-pdev`, `drm-client-id`, `drm-resident-vram`, `drm-resident-system`,
/// `drm-resident-gtt`, `drm-total-system` from `/proc/<pid>/fdinfo/<fd>`.
pub fn parse_drm_fdinfo(text: &str) -> Option<(String, String, u64, u64)> {
    let parsed = super::gpu::parse_process_drm_fdinfo(text)?;
    Some((parsed.pdev, parsed.client_id, parsed.dedicated, parsed.shared))
}

/// Normalizes a PCI bus ID (e.g. `"00000000:01:00.0"` -> `"0000:01:00.0"`).
pub fn normalize_pci_bus_id(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    if let Some((domain, rest)) = lower.split_once(':')
        && domain.len() > 4
        && domain.bytes().all(|b| b == b'0' || b.is_ascii_hexdigit())
    {
        let trimmed = domain.trim_start_matches('0');
        let norm_dom = if trimmed.len() <= 4 {
            format!("{trimmed:0>4}")
        } else {
            domain.to_owned()
        };
        return format!("{norm_dom}:{rest}");
    }
    lower
}

/// Parses `amdgpu` `pp_dpm_sclk` / `pp_dpm_mclk` text into `(current_mhz, max_mhz)`.
pub fn parse_amdgpu_dpm_clocks(text: &str) -> (Option<f32>, Option<f32>) {
    let mut cur = None;
    let mut max: Option<f32> = None;
    for line in text.lines() {
        let active = line.contains('*');
        for tok in line.split_whitespace() {
            let Some(num_s) = tok.strip_suffix("Mhz").or_else(|| tok.strip_suffix("MHz")) else {
                continue;
            };
            if let Ok(mhz) = num_s.parse::<f32>()
                && mhz.is_finite()
                && mhz > 0.0
            {
                if active {
                    cur = Some(mhz);
                }
                max = Some(max.map_or(mhz, |m| m.max(mhz)));
            }
        }
    }
    (cur, max)
}

#[derive(Debug, Default, PartialEq, Clone)]
struct NvidiaSmiRow {
    index: usize,
    bus_id: String,
    name: String,
    driver_version: String,
    util: Option<f32>,
    mem_util: Option<f32>,
    enc_util: f32,
    dec_util: f32,
    mem_used: u64,
    mem_total: u64,
    temp: Option<f32>,
    temp_max: Option<f32>,
    fan_pct: Option<f32>,
    fan_rpm: Option<u32>,
    power_w: Option<f32>,
    power_limit_w: Option<f32>,
    clock_mhz: Option<f32>,
    clock_max_mhz: Option<f32>,
    mem_clock_mhz: Option<f32>,
    pcie_gen: Option<u32>,
    pcie_width: Option<u32>,
    pcie_tx_kbps: Option<u32>,
    pcie_rx_kbps: Option<u32>,
    pcie_replays: Option<u32>,
}

fn parse_nvidia_smi_csv(text: &str) -> Vec<NvidiaSmiRow> {
    let parse_f = |s: &str| {
        let t = s.trim();
        if t.is_empty() || t == "[N/A]" || t == "N/A" || t.contains("Not Supported") {
            None
        } else {
            t.parse::<f32>().ok().filter(|v| v.is_finite())
        }
    };
    let parse_f64 = |s: &str| {
        let t = s.trim();
        if t.is_empty() || t == "[N/A]" || t == "N/A" || t.contains("Not Supported") {
            None
        } else {
            t.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)
        }
    };
    let parse_u = |s: &str| {
        let t = s.trim();
        if t.is_empty() || t == "[N/A]" || t == "N/A" || t.contains("Not Supported") {
            None
        } else {
            t.parse::<u32>().ok()
        }
    };
    text.lines()
        .filter_map(|line| {
            let cols: Vec<&str> = line.split(',').collect();
            if cols.len() < 18 {
                return None;
            }
            Some(NvidiaSmiRow {
                index: cols.get(18).and_then(|v| v.trim().parse().ok()).unwrap_or(usize::MAX),
                bus_id: normalize_pci_bus_id(cols[0]),
                name: cols[1].trim().to_owned(),
                driver_version: cols[2].trim().to_owned(),
                util: parse_f(cols[3]).filter(|v| (0.0..=100.0).contains(v)),
                mem_util: parse_f(cols[4]).map(|v| v.clamp(0.0, 100.0)),
                enc_util: parse_f(cols[5]).unwrap_or(0.0).clamp(0.0, 100.0),
                dec_util: parse_f(cols[6]).unwrap_or(0.0).clamp(0.0, 100.0),
                mem_used: parse_f64(cols[7])
                    .map(|mb| (mb * 1024.0 * 1024.0).round() as u64)
                    .unwrap_or(0),
                mem_total: parse_f64(cols[8])
                    .map(|mb| (mb * 1024.0 * 1024.0).round() as u64)
                    .unwrap_or(0),
                temp: parse_f(cols[9]),
                temp_max: None,
                fan_pct: parse_f(cols[10]),
                fan_rpm: None,
                power_w: parse_f(cols[11]),
                power_limit_w: parse_f(cols[12]),
                clock_mhz: parse_f(cols[13]),
                clock_max_mhz: parse_f(cols[14]),
                mem_clock_mhz: parse_f(cols[15]),
                pcie_gen: parse_u(cols[16]).filter(|&g| g > 0),
                pcie_width: parse_u(cols[17]).filter(|&w| w > 0 && w <= 64),
                pcie_tx_kbps: None,
                pcie_rx_kbps: None,
                pcie_replays: None,
            })
        })
        .collect()
}

fn query_nvidia_smi() -> Vec<NvidiaSmiRow> {
    if let Some(rows) = super::nvml::query_gpus()
        && !rows.is_empty()
    {
        return rows
            .into_iter()
            .map(|r| NvidiaSmiRow {
                index: r.index,
                bus_id: r.bus_id,
                name: r.name,
                driver_version: r.driver_version,
                util: r.util,
                mem_util: r.mem_util,
                enc_util: r.enc_util,
                dec_util: r.dec_util,
                mem_used: r.mem_used,
                mem_total: r.mem_total,
                temp: r.temp,
                temp_max: r.temp_max,
                fan_pct: r.fan_pct,
                fan_rpm: r.fan_rpm,
                power_w: r.power_w,
                power_limit_w: r.power_limit_w,
                clock_mhz: r.clock_mhz,
                clock_max_mhz: r.clock_max_mhz,
                mem_clock_mhz: r.mem_clock_mhz,
                pcie_gen: r.pcie_gen,
                pcie_width: r.pcie_width,
                pcie_tx_kbps: r.pcie_tx_kbps,
                pcie_rx_kbps: r.pcie_rx_kbps,
                pcie_replays: r.pcie_replays,
            })
            .collect();
    }
    let Some(text) = super::gpu::smi(&[
            "--query-gpu=pci.bus_id,name,driver_version,utilization.gpu,utilization.memory,utilization.encoder,utilization.decoder,memory.used,memory.total,temperature.gpu,fan.speed,power.draw,power.limit,clocks.gr,clocks.max.gr,clocks.mem,pcie.link.gen.current,pcie.link.width.current,index",
            "--format=csv,noheader,nounits",
        ]) else { return Vec::new() };
    parse_nvidia_smi_csv(&text)
}

fn nvidia_engines(row: &NvidiaSmiRow) -> [f32; 3] {
    [row.util.unwrap_or_default(), row.enc_util, row.dec_util]
}

pub fn is_pci_device_suspended(dev_path: &Path) -> bool {
    if dev_path.as_os_str().is_empty() {
        return false;
    }
    read_trimmed(&dev_path.join("power/runtime_status")).as_deref() == Some("suspended")
}

pub fn any_nvidia_gpu_awake() -> bool {
    let Ok(entries) = fs::read_dir("/sys/bus/pci/drivers/nvidia") else {
        return true;
    };
    let mut found = false;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if !s.contains(':') {
            continue;
        }
        found = true;
        if !is_pci_device_suspended(&entry.path()) {
            return true;
        }
    }
    !found
}

fn sample_gpus(
    cards: &mut [DrmGpu],
    now: Instant,
    fdinfo_mem: &HashMap<String, (u64, u64)>,
    fdinfo_util: &HashMap<String, [f32; 5]>,
) -> Vec<GpuStats> {
    let any_awake_nvidia = cards
        .iter()
        .any(|c| c.is_nvidia && !is_pci_device_suspended(&c.dev_path));
    static CACHE: std::sync::OnceLock<std::sync::Mutex<super::gpu::Snapshot<NvidiaSmiRow>>> =
        std::sync::OnceLock::new();
    let nvidia_rows = if any_awake_nvidia {
        super::gpu::snapshot(
            &CACHE,
            std::time::Duration::from_millis(500),
            query_nvidia_smi,
        )
    } else {
        Vec::new()
    };

    cards
        .iter_mut()
        .map(|card| {
            let dt_ms = card
                .last_sample_at
                .map(|t| now.saturating_duration_since(t).as_secs_f64() * 1000.0);
            card.last_sample_at = Some(now);

            let mut stats = GpuStats {
                info: card.info.clone(),
                util_source: GpuUtilSource::Unavailable,
                engines: vec![0.0; card.info.engines.len()],
                ..Default::default()
            };
            if is_pci_device_suspended(&card.dev_path) {
                card.pmu.stop();
                for gt in &mut card.xe_gts {
                    gt.prev_idle_ms = None;
                }
                stats.low_power = true;
                return stats;
            }
            let mut details = GpuDetails::default();
            let mut has_details = false;

            let mut loads = card
                .pci_slot
                .as_ref()
                .and_then(|slot| fdinfo_util.get(slot))
                .copied()
                .unwrap_or_default();
            if matches!(card.driver.as_str(), "xe" | "i915" | "amdgpu") {
                if card
                    .pci_slot
                    .as_ref()
                    .is_some_and(|s| fdinfo_util.contains_key(s))
                {
                    stats.util_source = GpuUtilSource::Process;
                }
                if card.driver == "xe"
                    && let Some(slot) = &card.pci_slot
                    && card.pmu.update(slot, &mut loads)
                {
                    stats.util_source = GpuUtilSource::XePmu;
                }
                stats
                    .engines
                    .copy_from_slice(&loads[..card.info.engines.len()]);
                stats.util = stats.engines.iter().copied().fold(0f32, f32::max);
            }
            if card.driver == "xe"
                && let Some(gt0) = card.xe_gts.first()
            {
                let freq_dir = gt0.freq_dir.clone();
                let gt_busy: Vec<_> = card
                    .xe_gts
                    .iter_mut()
                    .map(|gt| {
                        let cur = gt.idle_path.as_deref().and_then(read_u64);
                        let prev = std::mem::replace(&mut gt.prev_idle_ms, cur);
                        idle_residency_busy_pct(prev?, cur?, dt_ms?)
                    })
                    .collect();
                stats.clock_mhz = read_u64(&freq_dir.join("act_freq"))
                    .or_else(|| read_u64(&freq_dir.join("cur_freq")))
                    .map(|v| v as f32);
                stats.clock_max_mhz = read_u64(&freq_dir.join("max_freq"))
                    .or_else(|| read_u64(&freq_dir.join("rp0_freq")))
                    .map(|v| v as f32);
                if let Some(min_f) = read_u64(&freq_dir.join("min_freq"))
                    .or_else(|| read_u64(&freq_dir.join("rpn_freq")))
                    .map(|v| v as f32)
                {
                    stats.integrated_sensors = Some(IntegratedGpuSensors {
                        state: SensorState::Ready,
                        clock_mhz: stats.clock_mhz,
                        minimum_clock_mhz: Some(min_f),
                        maximum_clock_mhz: stats.clock_max_mhz,
                        gt_activity_percent: gt_busy.first().copied().flatten(),
                        media_activity_percent: gt_busy.get(1).copied().flatten(),
                        ..Default::default()
                    });
                }
            } else if card.driver == "i915" {
                stats.clock_mhz = read_u64(&card.dev_path.join("gt_act_freq_mhz"))
                    .or_else(|| read_u64(&card.dev_path.join("gt/gt0/rps_act_freq_mhz")))
                    .map(|v| v as f32);
                stats.clock_max_mhz = read_u64(&card.dev_path.join("gt_max_freq_mhz"))
                    .or_else(|| read_u64(&card.dev_path.join("gt/gt0/rps_max_freq_mhz")))
                    .map(|v| v as f32);
                if !card
                    .pci_slot
                    .as_ref()
                    .is_some_and(|s| fdinfo_util.contains_key(s))
                    && let Some(v) = read_u64(&card.dev_path.join("gpu_busy_percent"))
                {
                    stats.util = v.min(100) as f32;
                    stats.util_source = GpuUtilSource::Sysfs;
                }
            } else if card.driver == "amdgpu" {
                let busy = read_u64(&card.dev_path.join("gpu_busy_percent"));
                let video = read_u64(&card.dev_path.join("vcn_busy_percent"))
                    .or_else(|| read_u64(&card.dev_path.join("mm_busy_percent")));
                if let Some(v) = video {
                    stats.engines[3] = v.min(100) as f32;
                }
                if let Some(v) = busy {
                    stats.util_source = GpuUtilSource::Sysfs;
                    stats.util = v.min(100) as f32;
                } else {
                    stats.util = stats.engines.iter().copied().fold(0f32, f32::max);
                }
                stats.dedicated_used =
                    read_u64(&card.dev_path.join("mem_info_vram_used")).unwrap_or(0);
                stats.shared_used = read_u64(&card.dev_path.join("mem_info_gtt_used")).unwrap_or(0);
                if let Ok(sclk) = fs::read_to_string(card.dev_path.join("pp_dpm_sclk")) {
                    let (cur, max) = parse_amdgpu_dpm_clocks(&sclk);
                    stats.clock_mhz = stats.clock_mhz.or(cur);
                    stats.clock_max_mhz = stats.clock_max_mhz.or(max);
                }
                if let Ok(mclk) = fs::read_to_string(card.dev_path.join("pp_dpm_mclk")) {
                    let (cur, _) = parse_amdgpu_dpm_clocks(&mclk);
                    stats.memory_clock_mhz = stats.memory_clock_mhz.or(cur);
                }
            } else {
                if let Some(busy) = read_u64(&card.dev_path.join("gpu_busy_percent")) {
                    stats.util = busy.min(100) as f32;
                    stats.util_source = GpuUtilSource::Sysfs;
                    if let Some(slot) = stats.engines.first_mut() {
                        *slot = stats.util;
                    }
                }
                stats.dedicated_used =
                    read_u64(&card.dev_path.join("mem_info_vram_used")).unwrap_or(0);
                stats.shared_used = read_u64(&card.dev_path.join("mem_info_gtt_used")).unwrap_or(0);
            }

            if let Some(slot) = &card.pci_slot
                && let Some(&(fd_vram, fd_shared)) = fdinfo_mem.get(slot)
            {
                if stats.dedicated_used == 0 && fd_vram > 0 {
                    stats.dedicated_used = fd_vram;
                }
                if stats.shared_used == 0 && fd_shared > 0 {
                    stats.shared_used = fd_shared;
                }
            }

            if let Some(h) = &card.hwmon_dir {
                for idx in 1..=4 {
                    let input = h.join(format!("temp{idx}_input"));
                    let Some(temp_c) =
                        read_trimmed(&input).and_then(|s| parse_hwmon_temp_millic(&s))
                    else {
                        continue;
                    };
                    let label = read_trimmed(&h.join(format!("temp{idx}_label")))
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    if label.contains("junction") || label.contains("hotspot") {
                        details.hotspot_c = details.hotspot_c.or(Some(temp_c));
                        has_details = true;
                    } else if label.contains("mem") {
                        details.memory_c = details.memory_c.or(Some(temp_c));
                        has_details = true;
                    } else if label.contains("edge") || idx == 1 {
                        stats.temperature = stats.temperature.or(Some(temp_c));
                    } else if idx == 2 && details.hotspot_c.is_none() {
                        details.hotspot_c = Some(temp_c);
                        has_details = true;
                    }
                }
                stats.fan_rpm = stats
                    .fan_rpm
                    .or_else(|| read_u64(&h.join("fan1_input")).map(|v| v as u32));
                if details.fan_percent.is_none()
                    && let Some(pwm) = read_u64(&h.join("pwm1"))
                {
                    let pwm_max = read_u64(&h.join("pwm1_max"))
                        .filter(|&m| m > 0)
                        .unwrap_or(255);
                    details.fan_percent =
                        Some(((pwm as f32 / pwm_max as f32) * 100.0).clamp(0.0, 100.0));
                    has_details = true;
                }
                if let Some(uw) = read_u64(&h.join("power1_average"))
                    .or_else(|| read_u64(&h.join("power1_input")))
                {
                    stats.board_power = Some(uw as f32 / 1_000_000.0);
                }
                if let Some(cap) = read_u64(&h.join("power1_cap")) {
                    stats.board_power_limit = Some(cap as f32 / 1_000_000.0);
                }
                if stats.voltage_mv.is_none()
                    && let Some(mv) = read_u64(&h.join("in0_input"))
                {
                    stats.voltage_mv = u32::try_from(mv).ok().filter(|&v| v > 0);
                }
                if stats.clock_mhz.is_none()
                    && let Some(hz) = read_u64(&h.join("freq1_input"))
                {
                    stats.clock_mhz = Some(hz as f32 / 1_000_000.0);
                }
                if stats.memory_clock_mhz.is_none()
                    && let Some(hz) = read_u64(&h.join("freq2_input"))
                {
                    stats.memory_clock_mhz = Some(hz as f32 / 1_000_000.0);
                }
            }

            if let Some(speed) = read_trimmed(&card.dev_path.join("current_link_speed"))
                && let Some(pcie_gen) = parse_pcie_gen(&speed)
            {
                details.generation = Some(pcie_gen);
                has_details = true;
            }
            if let Some(width) =
                read_u64(&card.dev_path.join("current_link_width")).filter(|&w| w > 0 && w <= 64)
            {
                details.lanes = Some(width as u32);
                has_details = true;
            }

            if card.is_nvidia
                && let Some(row) = card
                    .pci_slot
                    .as_deref()
                    .and_then(|s| nvidia_rows.iter().find(|r| r.bus_id == s))
            {
                if let Some(util) = row.util {
                    stats.util = util;
                    stats.util_source = GpuUtilSource::Nvml;
                }
                stats.engines = nvidia_engines(row).to_vec();
                stats.dedicated_used = row.mem_used;
                if row.mem_total > 0 && card.info.dedicated_total == 0 {
                    let mut updated = (*card.info).clone();
                    updated.dedicated_total = row.mem_total;
                    card.info = Arc::new(updated);
                    stats.info = card.info.clone();
                }
                stats.temperature = stats.temperature.or(row.temp);
                stats.fan_rpm = stats.fan_rpm.or(row.fan_rpm);
                if row.power_w.is_some() && stats.board_power.is_none() {
                    stats.board_power = row.power_w;
                    stats.power_source = Some(GpuPowerSource::Nvml);
                }
                stats.board_power_limit = stats.board_power_limit.or(row.power_limit_w);
                stats.clock_mhz = stats.clock_mhz.or(row.clock_mhz);
                stats.clock_max_mhz = stats.clock_max_mhz.or(row.clock_max_mhz);
                stats.memory_clock_mhz = stats.memory_clock_mhz.or(row.mem_clock_mhz);
                if let (Some(tmax), Some(tcur)) = (row.temp_max.or(card.info.temperature_max), stats.temperature) {
                    details.thermal_margin_c = details.thermal_margin_c.or(Some((tmax - tcur).max(0.0)));
                    has_details = true;
                }
                if let Some(mu) = row.mem_util {
                    details.memory_activity = Some(mu);
                    has_details = true;
                }
                if let Some(fp) = row.fan_pct {
                    details.fan_percent = Some(fp);
                    has_details = true;
                }
                if let Some(tx) = row.pcie_tx_kbps {
                    details.tx_kbps = Some(tx);
                    has_details = true;
                }
                if let Some(rx) = row.pcie_rx_kbps {
                    details.rx_kbps = Some(rx);
                    has_details = true;
                }
                if let Some(rep) = row.pcie_replays {
                    details.replays = Some(rep);
                    has_details = true;
                }
                if let Some(pcie_gen) = row.pcie_gen {
                    details.generation = details.generation.or(Some(pcie_gen));
                    has_details = true;
                }
                if let Some(lanes) = row.pcie_width {
                    details.lanes = details.lanes.or(Some(lanes));
                    has_details = true;
                }
            }

            if stats.power.is_none()
                && let (Some(p), Some(limit)) = (stats.board_power, stats.board_power_limit)
                && limit > 0.0
            {
                stats.power = Some((p / limit * 100.0).clamp(0.0, 200.0));
            }

            if super::gpu::global_monitor() && card.reported_source != Some(stats.util_source) {
                eprintln!("GPU {}: {}", card.info.name, stats.util_source.as_str());
                card.reported_source = Some(stats.util_source);
            }
            let _ = &card.vendor_hex;
            if has_details {
                stats.details = Some(Arc::new(details));
            }
            stats
        })
        .collect()
}

fn is_whole_disk(name: &str) -> bool {
    if name.starts_with("loop")
        || name.starts_with("ram")
        || name.starts_with("dm-")
        || name.starts_with("sr")
        || name.starts_with("zram")
    {
        return false;
    }
    Path::new("/sys/block").join(name).join("device").exists()
}

fn partition_to_disk(dev_name: &str, whole_disks: &HashSet<String>) -> Option<String> {
    if whole_disks.contains(dev_name) {
        return Some(dev_name.to_owned());
    }
    for disk in whole_disks {
        if let Some(suffix) = dev_name.strip_prefix(disk.as_str())
            && !suffix.is_empty()
            && (suffix.bytes().all(|b| b.is_ascii_digit())
                || (suffix.starts_with('p')
                    && suffix.len() > 1
                    && suffix[1..].bytes().all(|b| b.is_ascii_digit())))
        {
            return Some(disk.clone());
        }
    }
    None
}

fn unescape_mount_path(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

fn collect_underlying_disks(
    dev_name: &str,
    disk_set: &HashSet<String>,
    depth: u8,
    out: &mut Vec<String>,
) {
    if depth == 0 {
        return;
    }
    if dev_name.starts_with("dm-") || dev_name.starts_with("md") {
        if let Ok(slaves) = fs::read_dir(format!("/sys/block/{dev_name}/slaves")) {
            for slave in slaves.flatten() {
                let sname = slave.file_name().to_string_lossy().into_owned();
                collect_underlying_disks(&sname, disk_set, depth - 1, out);
            }
        }
    } else if let Some(disk) = partition_to_disk(dev_name, disk_set) {
        out.push(disk);
    }
}

fn detect_disk_bus(name: &str) -> &'static str {
    if name.starts_with("nvme") {
        "nvme"
    } else if name.starts_with("mmcblk") {
        "sd"
    } else if name.starts_with("vd") || name.starts_with("xvd") {
        "virtual"
    } else if fs::canonicalize(Path::new("/sys/block").join(name))
        .ok()
        .is_some_and(|p| p.to_string_lossy().contains("/usb"))
    {
        "usb"
    } else {
        "sata"
    }
}

fn read_disk_mounts(whole_disks: &[String]) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, BTreeSet<String>> = HashMap::new();
    let disk_set: HashSet<String> = whole_disks.iter().cloned().collect();
    let Ok(text) = fs::read_to_string("/proc/mounts") else {
        return HashMap::new();
    };
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(src) = fields.next() else { continue };
        let Some(mount_raw) = fields.next() else {
            continue;
        };
        if !src.starts_with("/dev/") {
            continue;
        }
        let mount = unescape_mount_path(mount_raw);
        let resolved = fs::canonicalize(src)
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| src.trim_start_matches("/dev/").to_owned());

        let mut disks = Vec::new();
        collect_underlying_disks(&resolved, &disk_set, 4, &mut disks);
        for disk in disks {
            map.entry(disk).or_default().insert(mount.clone());
        }
    }
    map.into_iter()
        .map(|(k, v)| {
            let mut short: Vec<String> = v
                .iter()
                .filter(|m| {
                    let comps = m.split('/').filter(|s| !s.is_empty()).count();
                    comps <= 2 && !m.starts_with("/run/") && !m.starts_with("/snap/")
                })
                .cloned()
                .collect();
            if short.is_empty() {
                short = v.into_iter().take(3).collect();
            } else {
                short.sort_by_key(|m| (m.matches('/').count(), m.len()));
                short.truncate(4);
            }
            (k, short)
        })
        .collect()
}

fn nvme_controller(name: &str) -> Option<&str> {
    let (ctrl, ns) = name.rsplit_once('n')?;
    let index = ctrl.strip_prefix("nvme")?;
    let numeric = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    (numeric(index) && numeric(ns)).then_some(ctrl)
}

fn find_disk_hwmon_temps(disk_name: &str) -> (Option<PathBuf>, Option<PathBuf>) {
    let sys_dev = Path::new("/sys/block").join(disk_name).join("device");
    let mut candidates = vec![sys_dev.clone()];
    if let Some(ctrl) = nvme_controller(disk_name) {
        candidates.push(Path::new("/sys/class/nvme").join(ctrl));
    }
    for base in candidates {
        if let Ok(entries) = fs::read_dir(&base) {
            for e in entries.flatten() {
                let fname = e.file_name().to_string_lossy().into_owned();
                if fname.starts_with("hwmon") {
                    let t1 = e.path().join("temp1_input");
                    if t1.is_file() {
                        let tmax = e.path().join("temp1_max");
                        return (Some(t1), tmax.is_file().then_some(tmax));
                    }
                }
            }
        }
        if let Some(h) = first_hwmon_dir(&base) {
            let t1 = h.join("temp1_input");
            if t1.is_file() {
                let tmax = h.join("temp1_max");
                return (Some(t1), tmax.is_file().then_some(tmax));
            }
        }
    }
    (None, None)
}

fn disk_driver_name(disk_name: &str) -> Option<String> {
    let sys_dev = Path::new("/sys/block").join(disk_name).join("device");
    for candidate in [sys_dev.join("driver"), sys_dev.join("../driver")] {
        if let Ok(target) = fs::read_link(candidate)
            && let Some(name) = target.file_name()
        {
            return Some(name.to_string_lossy().into_owned());
        }
    }
    if disk_name.starts_with("nvme") {
        Some("nvme".into())
    } else {
        None
    }
}

// diskstats fields 4 and 8 accumulate request duration, including overlap.
// Field 10 counts busy wall time and belongs only in the activity graph.
fn disk_counters(fields: &[&str]) -> Option<DiskPrev> {
    let get = |i: usize| fields.get(i)?.parse::<u64>().ok();
    Some(DiskPrev {
        read_sectors: get(5)?,
        write_sectors: get(9)?,
        io_ms: get(12)?,
        ios_completed: get(3)?.checked_add(get(7)?)?,
        request_ms: get(6)?.checked_add(get(10)?)?,
    })
}

fn response_time(now: &DiskPrev, prev: &DiskPrev) -> Option<f32> {
    let count = now.ios_completed.checked_sub(prev.ios_completed)?;
    let elapsed = now.request_ms.checked_sub(prev.request_ms)?;
    (count > 0).then(|| elapsed as f32 / count as f32)
}

fn list_whole_disks() -> Vec<(String, DiskPrev)> {
    let Ok(text) = fs::read_to_string("/proc/diskstats") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 14 {
            continue;
        }
        let name = fields[2];
        if !is_whole_disk(name) {
            continue;
        }
        if let Some(counters) = disk_counters(&fields) {
            out.push((name.to_owned(), counters));
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn sample_disks(
    prev_map: &mut HashMap<String, DiskPrev>,
    infos: &mut HashMap<String, Arc<DiskInfo>>,
    hwmons: &mut HashMap<String, (Option<PathBuf>, Option<PathBuf>)>,
    mounts: &HashMap<String, Vec<String>>,
    dt_secs: Option<f64>,
) -> Vec<DiskStats> {
    let disks = list_whole_disks();
    let mut out = Vec::with_capacity(disks.len());
    let connected: HashSet<_> = disks.iter().map(|(name, _)| name.as_str()).collect();
    prev_map.retain(|name, _| connected.contains(name.as_str()));
    infos.retain(|name, _| connected.contains(name.as_str()));
    hwmons.retain(|name, _| connected.contains(name.as_str()));
    for (disk_idx, (name, counters)) in disks.into_iter().enumerate() {
        let DiskPrev { read_sectors, write_sectors, io_ms, .. } = counters;
        let volumes = mounts
            .get(&name)
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| vec![format!("/dev/{name}")]);

        let info = match infos.get(&name) {
            Some(existing) if existing.index == disk_idx as u32 && existing.volumes == volumes => {
                existing.clone()
            }
            _ => {
                let sys = Path::new("/sys/block").join(&name);
                let model =
                    read_trimmed(&sys.join("device/model")).unwrap_or_else(|| name.clone());
                let size = read_u64(&sys.join("size"))
                    .map(|sectors| sectors.saturating_mul(512))
                    .unwrap_or(0);
                let rotational = read_u64(&sys.join("queue/rotational"));
                let ssd = rotational.map(|r| r == 0);
                let removable = read_u64(&sys.join("removable")).is_some_and(|r| r != 0);
                let bus = detect_disk_bus(&name);
                let info = Arc::new(DiskInfo {
                    index: disk_idx as u32,
                    model,
                    size,
                    bus,
                    ssd,
                    removable,
                    volumes,
                    driver: disk_driver_name(&name),
                    ..Default::default()
                });
                infos.insert(name.clone(), info.clone());
                info
            }
        };

        let (temp_path, max_path) = hwmons
            .entry(name.clone())
            .or_insert_with(|| find_disk_hwmon_temps(&name));
        let temperature = temp_path
            .as_ref()
            .and_then(|p| read_trimmed(p))
            .and_then(|s| parse_hwmon_temp_millic(&s))
            .map(|c| c.round());
        let temperature_warning = max_path
            .as_ref()
            .and_then(|p| read_trimmed(p))
            .and_then(|s| parse_hwmon_temp_millic(&s))
            .map(|c| c.round());

        let (read, write, active, response_ms) = match (prev_map.get(&name), dt_secs) {
            (Some(p), Some(dt)) if dt > 0.05 => {
                let dr = read_sectors.saturating_sub(p.read_sectors).saturating_mul(512);
                let dw = write_sectors.saturating_sub(p.write_sectors).saturating_mul(512);
                let d_io = io_ms.saturating_sub(p.io_ms);
                let active_pct = ((d_io as f64 / (dt * 1000.0)) * 100.0).clamp(0.0, 100.0) as f32;
                let resp = response_time(&counters, p);
                (
                    Some((dr as f64 / dt).round() as u64),
                    Some((dw as f64 / dt).round() as u64),
                    Some(active_pct),
                    resp,
                )
            }
            _ => (None, None, None, None),
        };

        prev_map.insert(name, counters);

        out.push(DiskStats {
            info,
            active,
            read,
            write,
            response_ms,
            temperature,
            temperature_warning,
            ..Default::default()
        });
    }
    out
}

/// On-demand Linux disk identity from sysfs. Live temperatures come from sample_disks.
fn parse_scsi_vpd_pg80(data: &[u8]) -> Option<String> {
    if data.len() < 4 || data[1] != 0x80 {
        return None;
    }
    let page_len = u16::from_be_bytes([data[2], data[3]]) as usize;
    let end = 4usize.checked_add(page_len)?.min(data.len());
    let s = String::from_utf8_lossy(&data[4..end]).trim().to_owned();
    (!s.is_empty() && !s.chars().any(char::is_control)).then_some(s)
}

#[repr(C)]
#[derive(Default)]
struct NvmeAdminCmd {
    opcode: u8,
    flags: u8,
    rsvd1: u16,
    nsid: u32,
    cdw2: u32,
    cdw3: u32,
    metadata: u64,
    addr: u64,
    metadata_len: u32,
    data_len: u32,
    cdw10: u32,
    cdw11: u32,
    cdw12: u32,
    cdw13: u32,
    cdw14: u32,
    cdw15: u32,
    timeout_ms: u32,
    result: u32,
}

const NVME_IOCTL_ADMIN_CMD: libc::c_ulong = 0xC048_4E41;

fn map_nvme_err(err: &std::io::Error) -> DiskQueryState {
    if matches!(
        err.kind(),
        std::io::ErrorKind::PermissionDenied
    ) || matches!(err.raw_os_error(), Some(libc::EACCES | libc::EPERM))
    {
        DiskQueryState::AccessDenied
    } else {
        DiskQueryState::Unavailable
    }
}

fn query_nvme_admin(
    ctrl_name: &str,
) -> (
    Option<crate::hardware::disk_details::NvmeIdentity>,
    Option<crate::hardware::disk_details::NvmeHealth>,
    Vec<DiskQueryStatus>,
) {
    use std::os::unix::io::AsRawFd;
    let dev_path = format!("/dev/{ctrl_name}");
    let file = match fs::File::open(&dev_path) {
        Ok(f) => f,
        Err(err) => {
            let state = map_nvme_err(&err);
            return (
                None,
                None,
                vec![
                    DiskQueryStatus {
                        query: DiskQuery::NvmeIdentity,
                        state,
                        win32_error: None,
                    },
                    DiskQueryStatus {
                        query: DiskQuery::NvmeHealth,
                        state,
                        win32_error: None,
                    },
                ],
            );
        }
    };
    let fd = file.as_raw_fd();
    let mut queries = Vec::new();

    // Identify Controller (CNS = 1, 4096 bytes)
    let mut id_buf = vec![0u8; 4096];
    let mut id_cmd = NvmeAdminCmd {
        opcode: 0x06,
        addr: id_buf.as_mut_ptr() as u64,
        data_len: id_buf.len() as u32,
        cdw10: 1,
        ..Default::default()
    };
    let rc = unsafe { libc::ioctl(fd, NVME_IOCTL_ADMIN_CMD, &mut id_cmd) };
    let nvme_identity = if rc == 0 {
        let id = crate::hardware::disk_details::nvme::identify(&id_buf);
        queries.push(DiskQueryStatus {
            query: DiskQuery::NvmeIdentity,
            state: if id.is_some() {
                DiskQueryState::Ready
            } else {
                DiskQueryState::InvalidData
            },
            win32_error: None,
        });
        id
    } else {
        let err = std::io::Error::last_os_error();
        queries.push(DiskQueryStatus {
            query: DiskQuery::NvmeIdentity,
            state: map_nvme_err(&err),
            win32_error: None,
        });
        None
    };

    // SMART / Health Log Page 02h (512 bytes = 128 dwords -> numdl = 127)
    let mut log_buf = [0u8; 512];
    let mut log_cmd = NvmeAdminCmd {
        opcode: 0x02,
        nsid: 0xFFFF_FFFF,
        addr: log_buf.as_mut_ptr() as u64,
        data_len: log_buf.len() as u32,
        cdw10: 0x02 | (127 << 16),
        ..Default::default()
    };
    let rc = unsafe { libc::ioctl(fd, NVME_IOCTL_ADMIN_CMD, &mut log_cmd) };
    let nvme_health = if rc == 0 {
        let ver = nvme_identity.as_ref().and_then(|i| i.version);
        let h = crate::hardware::disk_details::nvme::health(&log_buf, ver);
        queries.push(DiskQueryStatus {
            query: DiskQuery::NvmeHealth,
            state: if h.is_some() {
                DiskQueryState::Ready
            } else {
                DiskQueryState::InvalidData
            },
            win32_error: None,
        });
        h
    } else {
        let err = std::io::Error::last_os_error();
        queries.push(DiskQueryStatus {
            query: DiskQuery::NvmeHealth,
            state: map_nvme_err(&err),
            win32_error: None,
        });
        None
    };

    (nvme_identity, nvme_health, queries)
}

pub fn disk_details(index: u32) -> DiskDetails {
    let queried_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    let disks = list_whole_disks();
    let Some((name, ..)) = disks.get(index as usize) else {
        return DiskDetails {
            index,
            queried_at,
            queries: vec![DiskQueryStatus {
                query: DiskQuery::Open,
                state: DiskQueryState::Unavailable,
                win32_error: None,
            }],
            ..Default::default()
        };
    };

    let sys = Path::new("/sys/block").join(name);
    let nvme_ctrl = nvme_controller(name).map(|c| Path::new("/sys/class/nvme").join(c));

    let model = read_trimmed(&sys.join("device/model"))
        .or_else(|| nvme_ctrl.as_ref().and_then(|c| read_trimmed(&c.join("model"))));
    let serial_number = nvme_ctrl
        .as_ref()
        .and_then(|c| read_trimmed(&c.join("serial")))
        .or_else(|| read_trimmed(&sys.join("device/serial")))
        .or_else(|| fs::read(sys.join("device/vpd_pg80")).ok().and_then(|b| parse_scsi_vpd_pg80(&b)));
    let firmware_revision = nvme_ctrl
        .as_ref()
        .and_then(|c| read_trimmed(&c.join("firmware_rev")))
        .or_else(|| read_trimmed(&sys.join("device/rev")));
    let bus = detect_disk_bus(name);
    let removable = read_u64(&sys.join("removable")).is_some_and(|r| r != 0);
    let solid_state = read_u64(&sys.join("queue/rotational")).map(|r| r == 0);
    let capacity_bytes = read_u64(&sys.join("size")).map(|s| s.saturating_mul(512));
    let logical_sector_bytes = read_u64(&sys.join("queue/logical_block_size")).map(|v| v as u32);
    let physical_sector_bytes = read_u64(&sys.join("queue/physical_block_size")).map(|v| v as u32);
    let trim_enabled = read_u64(&sys.join("queue/discard_max_bytes")).map(|v| v > 0);
    let whole_names: Vec<String> = disks.iter().map(|d| d.0.clone()).collect();
    let mounts = read_disk_mounts(&whole_names);
    let volumes = mounts
        .get(name)
        .filter(|v| !v.is_empty())
        .cloned()
        .unwrap_or_else(|| vec![format!("/dev/{name}")]);

    let pcie_link = nvme_ctrl.as_ref().and_then(|c| {
        let pci_dir = c.join("device");
        let cur_gen = read_trimmed(&pci_dir.join("current_link_speed")).and_then(|s| parse_pcie_gen(&s));
        let cur_lanes = read_u64(&pci_dir.join("current_link_width"))
            .filter(|&w| w > 0 && w <= 64)
            .map(|w| w as u32);
        let max_gen = read_trimmed(&pci_dir.join("max_link_speed")).and_then(|s| parse_pcie_gen(&s));
        let max_lanes = read_u64(&pci_dir.join("max_link_width"))
            .filter(|&w| w > 0 && w <= 64)
            .map(|w| w as u32);
        let current = cur_gen.zip(cur_lanes).map(|(generation, lanes)| PcieLinkRate {
            generation,
            lanes,
        });
        let maximum = max_gen.zip(max_lanes).map(|(generation, lanes)| PcieLinkRate {
            generation,
            lanes,
        });
        (current.is_some() || maximum.is_some()).then_some(PcieLink {
            current,
            maximum,
            tunneled: false,
        })
    });

    let mut queries = vec![DiskQueryStatus {
        query: DiskQuery::Identity,
        state: DiskQueryState::Ready,
        win32_error: None,
    }];
    let (nvme_identity, nvme_health) = if let Some(ctrl) = nvme_controller(name) {
        let (id, health, nvme_q) = query_nvme_admin(ctrl);
        queries.extend(nvme_q);
        (id, health)
    } else {
        (None, None)
    };

    DiskDetails {
        index,
        queried_at,
        identity: Some(DiskIdentity {
            model,
            serial_number,
            firmware_revision,
            bus: bus.to_owned(),
            bus_code: 0,
            removable,
        }),
        capacity_bytes,
        volumes,
        solid_state,
        logical_sector_bytes,
        physical_sector_bytes,
        trim_enabled,
        pcie_link,
        nvme_identity,
        nvme_health,
        driver: disk_driver_name(name),
        via_service: false,
        queries,
        ..Default::default()
    }
}

fn read_interface_addresses() -> HashMap<String, (Vec<String>, Vec<String>)> {
    let mut map: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    let mut addrs: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut addrs) } != 0 || addrs.is_null() {
        return map;
    }
    let mut cur = addrs;
    while !cur.is_null() {
        let ifa = unsafe { &*cur };
        cur = ifa.ifa_next;
        if ifa.ifa_name.is_null() || ifa.ifa_addr.is_null() {
            continue;
        }
        let Ok(name) = unsafe { CStr::from_ptr(ifa.ifa_name) }.to_str() else {
            continue;
        };
        if name == "lo" {
            continue;
        }
        let family = unsafe { (*ifa.ifa_addr).sa_family as libc::c_int };
        match family {
            libc::AF_INET => {
                let sa = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in) };
                let ip = Ipv4Addr::from(u32::from_be(sa.sin_addr.s_addr));
                if !ip.is_unspecified() {
                    let s = ip.to_string();
                    let entry = map.entry(name.to_owned()).or_default();
                    if !entry.0.contains(&s) {
                        entry.0.push(s);
                    }
                }
            }
            libc::AF_INET6 => {
                let sa = unsafe { &*(ifa.ifa_addr as *const libc::sockaddr_in6) };
                let ip = Ipv6Addr::from(sa.sin6_addr.s6_addr);
                if !ip.is_unspecified() {
                    let s = ip.to_string();
                    let entry = map.entry(name.to_owned()).or_default();
                    if !entry.1.contains(&s) {
                        entry.1.push(s);
                    }
                }
            }
            _ => {}
        }
    }
    unsafe { libc::freeifaddrs(addrs) };
    map
}

fn read_wifi_link_speeds(iface: &str) -> Option<(u64, u64)> {
    let out = Command::new("iw")
        .args(["dev", iface, "link"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let parse_bps = |line: &str| -> Option<u64> {
        let rest = line.split_once(':')?.1.trim();
        let mut parts = rest.split_whitespace();
        let num = parts.next()?.parse::<f64>().ok()?;
        let scale = match parts.next().map(|u| u.to_ascii_lowercase()).as_deref() {
            Some("gbit/s") => 1_000_000_000.0,
            Some("kbit/s") => 1_000.0,
            _ => 1_000_000.0,
        };
        (num.is_finite() && num > 0.0).then(|| (num * scale).round() as u64)
    };
    let mut rx = 0u64;
    let mut tx = 0u64;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("rx bitrate:") {
            rx = parse_bps(trimmed).unwrap_or(0);
        } else if trimmed.starts_with("tx bitrate:") {
            tx = parse_bps(trimmed).unwrap_or(0);
        }
    }
    (rx > 0 || tx > 0).then_some((rx, tx))
}

fn read_all_wifi_speeds() -> HashMap<String, (u64, u64)> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir("/sys/class/net") else {
        return map;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.join("wireless").exists() || path.join("phy80211").exists() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(speeds) = read_wifi_link_speeds(&name) {
                map.insert(name, speeds);
            }
        }
    }
    map
}

fn resolve_nic_description(name: &str, sys: &Path) -> String {
    let dev = sys.join("device");
    if let (Some(v), Some(d)) = (
        read_trimmed(&dev.join("vendor")),
        read_trimmed(&dev.join("device")),
    ) {
        let sv = read_trimmed(&dev.join("subsystem_vendor"));
        let sd = read_trimmed(&dev.join("subsystem_device"));
        if let Some(known) =
            super::pci_ids::known_intel_cnvi_wifi(&v, &d, sv.as_deref(), sd.as_deref())
        {
            return known.to_owned();
        }
        if let Some((vn, dn)) =
            super::pci_ids::lookup_pci_device_with_subsys(&v, &d, sv.as_deref(), sd.as_deref())
        {
            return super::pci_ids::format_pci_label(&vn, &dn);
        }
    }
    if let Ok(real_dev) = fs::canonicalize(&dev)
        && let Some(parent) = real_dev.parent()
    {
        let mfg = read_trimmed(&parent.join("manufacturer"));
        let prod = read_trimmed(&parent.join("product"));
        match (mfg, prod) {
            (Some(m), Some(p)) if !p.is_empty() => {
                if p.to_ascii_lowercase().starts_with(&m.to_ascii_lowercase()) {
                    return p;
                }
                return format!("{m} {p}");
            }
            (_, Some(p)) if !p.is_empty() => return p,
            _ => {}
        }
    }
    if name.starts_with("tailscale") {
        return "Tailscale VPN".to_owned();
    }
    if name.starts_with("docker") || name.starts_with("br-") {
        return "Docker Bridge".to_owned();
    }
    let uevent = parse_uevent(&dev.join("uevent"));
    if let Some(driver) = uevent.get("DRIVER").filter(|s| !s.is_empty()) {
        return format!("{name} ({driver})");
    }
    if sys.join("tun_flags").exists() {
        return "Virtual Adapter".to_owned();
    }
    name.to_owned()
}

fn sample_nics(
    prev_map: &mut HashMap<String, NicPrev>,
    infos: &mut HashMap<String, Arc<NicInfo>>,
    addrs: &HashMap<String, (Vec<String>, Vec<String>)>,
    wifi_speeds: &HashMap<String, (u64, u64)>,
    pci_names: &mut HashMap<String, String>,
    dt_secs: Option<f64>,
) -> Vec<NicStats> {
    let Ok(text) = fs::read_to_string("/proc/net/dev") else {
        prev_map.clear();
        return Vec::new();
    };
    let mut raw_nics = Vec::new();
    for line in text.lines().skip(2) {
        let Some((name_raw, rest)) = line.split_once(':') else {
            continue;
        };
        let name = name_raw.trim();
        if name == "lo" {
            continue;
        }
        let fields: Vec<&str> = rest.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let (Ok(rx_bytes), Ok(tx_bytes)) = (fields[0].parse::<u64>(), fields[8].parse::<u64>()) else {
            continue;
        };
        let sys = Path::new("/sys/class/net").join(name);
        if read_trimmed(&sys.join("operstate"))
            .is_some_and(|s| s.eq_ignore_ascii_case("down"))
        {
            continue;
        }
        let is_wifi = sys.join("wireless").exists() || sys.join("phy80211").exists();
        let has_device = sys.join("device").exists();
        let kind = if is_wifi {
            "wifi"
        } else if !has_device
            || name.starts_with("vir")
            || name.starts_with("docker")
            || name.starts_with("veth")
            || name.starts_with("br-")
            || name.starts_with("tun")
            || name.starts_with("tailscale")
            || name.starts_with("wg")
            || name.starts_with("utun")
            || name.starts_with("zt")
        {
            "virtual"
        } else {
            "ethernet"
        };
        let wired_bps = read_u64(&sys.join("speed"))
            .filter(|&mbps| mbps > 0 && mbps < 1_000_000)
            .map(|mbps| mbps.saturating_mul(1_000_000))
            .unwrap_or(0);
        let (receive_link_speed, transmit_link_speed, speed_bps) = if wired_bps > 0 {
            (wired_bps, wired_bps, wired_bps)
        } else if is_wifi
            && let Some(&(rx_w, tx_w)) = wifi_speeds.get(name)
        {
            (rx_w, tx_w, rx_w.max(tx_w))
        } else {
            (0, 0, 0)
        };
        raw_nics.push((
            name.to_owned(),
            rx_bytes,
            tx_bytes,
            kind,
            receive_link_speed,
            transmit_link_speed,
            speed_bps,
        ));
    }

    // Recreated interfaces can reuse the old name and start at any counter.
    let connected: HashSet<_> = raw_nics.iter().map(|nic| nic.0.as_str()).collect();
    prev_map.retain(|name, _| connected.contains(name.as_str()));
    infos.retain(|name, _| connected.contains(name.as_str()));
    pci_names.retain(|name, _| connected.contains(name.as_str()));

    // Sort deterministically before numbering Windows-style friendly names.
    raw_nics.sort_by_key(|item| {
        let kind_rank = match item.3 {
            "ethernet" => 0,
            "wifi" => 1,
            _ => 2,
        };
        (kind_rank, std::cmp::Reverse(item.6), item.0.clone())
    });

    let wifi_label = crate::i18n::text("performance.network.kind.wifi");
    let eth_label = crate::i18n::text("performance.network.kind.ethernet");
    let mut wifi_idx = 0usize;
    let mut eth_idx = 0usize;

    let mut out = Vec::with_capacity(raw_nics.len());
    for (name, rx_bytes, tx_bytes, kind, receive_link_speed, transmit_link_speed, speed_bps) in
        raw_nics
    {
        let sys = Path::new("/sys/class/net").join(&name);
        let (ipv4, ipv6) = addrs.get(&name).cloned().unwrap_or_default();
        let description = pci_names
            .entry(name.clone())
            .or_insert_with(|| resolve_nic_description(&name, &sys))
            .clone();

        let friendly_name = match kind {
            "wifi" => {
                wifi_idx += 1;
                if wifi_idx == 1 {
                    wifi_label.clone()
                } else {
                    format!("{wifi_label} {wifi_idx}")
                }
            }
            "ethernet" => {
                eth_idx += 1;
                if eth_idx == 1 {
                    eth_label.clone()
                } else {
                    format!("{eth_label} {eth_idx}")
                }
            }
            _ if name.starts_with("tailscale") => "Tailscale".to_owned(),
            _ if name == "docker0" => "Docker".to_owned(),
            _ => name.clone(),
        };

        let info = match infos.get(&name) {
            Some(existing)
                if existing.name == friendly_name
                    && existing.ipv4 == ipv4
                    && existing.ipv6 == ipv6
                    && existing.receive_link_speed == receive_link_speed
                    && existing.transmit_link_speed == transmit_link_speed
                    && existing.description == description =>
            {
                existing.clone()
            }
            _ => {
                let mac = read_trimmed(&sys.join("address")).map(|m| m.to_ascii_uppercase());
                let info = Arc::new(NicInfo {
                    id: name.clone(),
                    name: friendly_name,
                    description,
                    kind,
                    link_speed: speed_bps,
                    receive_link_speed,
                    transmit_link_speed,
                    mac,
                    ipv4,
                    ipv6,
                    ..Default::default()
                });
                infos.insert(name.clone(), info.clone());
                info
            }
        };

        let (rx, tx) = match (prev_map.get(&name), dt_secs) {
            (Some(p), Some(dt)) if dt > 0.05 => (
                (rx_bytes.saturating_sub(p.rx_bytes) as f64 / dt).round() as u64,
                (tx_bytes.saturating_sub(p.tx_bytes) as f64 / dt).round() as u64,
            ),
            _ => (0, 0),
        };
        prev_map.insert(name, NicPrev { rx_bytes, tx_bytes });

        out.push(NicStats { info, rx, tx });
    }
    out
}

const MAX_BATTERY_REMAINING_SECS: u64 = 7 * 24 * 3600;
const MIN_ESTIMATE_DISCHARGE_MW: u64 = 500;

// Some firmware exposes battery strings as space-separated hex bytes.
fn battery_text(raw: String) -> String {
    let mut decoded = String::new();
    for token in raw.split_ascii_whitespace() {
        let Some(hex) = token.strip_prefix("0x").filter(|v| v.len() == 2) else {
            return raw;
        };
        match u8::from_str_radix(hex, 16) {
            Ok(0) => break,
            Ok(byte @ 32..=126) => decoded.push(char::from(byte)),
            _ => return raw,
        }
    }
    if decoded.trim().is_empty() {
        return raw;
    }
    decoded.truncate(decoded.trim_end().len());
    decoded
}

fn normalize_battery_chemistry(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "li-ion" | "lion" => "LION".to_owned(),
        "li-poly" | "lipo" | "lip" => "LiP".to_owned(),
        "nimh" => "NiMH".to_owned(),
        "nicd" => "NiCd".to_owned(),
        "pbac" | "lead acid" => "PbAc".to_owned(),
        "unknown" | "" => String::new(),
        _ => trimmed.to_owned(),
    }
}

fn read_battery_temp_c(dir: &Path) -> Option<f32> {
    let valid = |c: f32| (c.is_finite() && c > 0.0 && c < 100.0).then_some(c);
    if let Some(c) = read_i64(&dir.join("temp")).and_then(|t| valid(t as f32 / 10.0)) {
        return Some(c);
    }
    let mut hwmons: Vec<(String, PathBuf)> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            (name.starts_with("hwmon") && path.is_dir()).then_some((name, path))
        })
        .collect();
    hwmons.sort_by(|a, b| a.0.cmp(&b.0));
    for (_, hwmon) in hwmons {
        if let Some(c) =
            read_i64(&hwmon.join("temp1_input")).and_then(|mc| valid(mc as f32 / 1000.0))
        {
            return Some(c);
        }
    }
    None
}

fn read_battery_manufactured(dir: &Path) -> Option<String> {
    let y = read_u64(&dir.join("manufacture_year"))?;
    let m = read_u64(&dir.join("manufacture_month"))?;
    let d = read_u64(&dir.join("manufacture_day"))?;
    if (1990..=2100).contains(&y) && (1..=12).contains(&m) && (1..=31).contains(&d) {
        Some(format!("{y:04}-{m:02}-{d:02}"))
    } else {
        None
    }
}

fn charge_uah_to_mwh(uah: u64, voltage_uv: u64) -> Option<u32> {
    if voltage_uv == 0 {
        return None;
    }
    u32::try_from((u128::from(uah) * u128::from(voltage_uv)) / 1_000_000_000).ok()
}

pub(crate) fn sample_batteries_in(root: &Path) -> Vec<BatteryStats> {
    let Ok(read) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut entries: Vec<(String, PathBuf)> = read
        .flatten()
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let is_device = |dir: &Path| {
        read_trimmed(&dir.join("scope")).is_some_and(|s| s.eq_ignore_ascii_case("Device"))
    };

    let mut saw_external = false;
    let mut external_any_online = false;
    for (_, dir) in &entries {
        if is_device(dir) {
            continue;
        }
        let Some(kind) = read_trimmed(&dir.join("type")) else {
            continue;
        };
        if (kind.eq_ignore_ascii_case("Mains")
            || kind.len() >= 3 && kind[..3].eq_ignore_ascii_case("USB"))
            && let Some(online) = read_u64(&dir.join("online"))
        {
            saw_external = true;
            external_any_online |= online > 0;
        }
    }
    let external_online = saw_external.then_some(external_any_online);

    let mut out = Vec::new();
    for (id, dir) in entries {
        if read_trimmed(&dir.join("type")).as_deref() != Some("Battery") {
            continue;
        }
        if is_device(&dir) || read_trimmed(&dir.join("present")).as_deref() == Some("0") {
            continue;
        }

        let name = read_trimmed(&dir.join("model_name"))
            .map(battery_text)
            .unwrap_or_else(|| id.clone());
        let manufacturer = read_trimmed(&dir.join("manufacturer"))
            .map(battery_text)
            .unwrap_or_default();
        let serial = read_trimmed(&dir.join("serial_number")).unwrap_or_default();
        let chemistry = normalize_battery_chemistry(
            read_trimmed(&dir.join("technology")).as_deref().unwrap_or(""),
        );
        let cycle_count = read_i64(&dir.join("cycle_count"))
            .and_then(|v| (v > 0).then_some(v as u32));
        let manufactured = read_battery_manufactured(&dir);

        let voltage_now_uv = read_u64(&dir.join("voltage_now")).filter(|v| *v > 0);
        let voltage_design_uv = read_u64(&dir.join("voltage_min_design")).filter(|v| *v > 0);
        let voltage = voltage_now_uv
            .map(|uv| (uv / 1000) as u32)
            .filter(|mv| *mv > 0);
        let nominal_voltage_uv = voltage_design_uv.or(voltage_now_uv);
        let live_voltage_uv = voltage_now_uv.or(voltage_design_uv);

        let energy_now_uwh = read_u64(&dir.join("energy_now"));
        let energy_full_uwh = read_u64(&dir.join("energy_full")).filter(|v| *v > 0);
        let energy_design_uwh = read_u64(&dir.join("energy_full_design")).filter(|v| *v > 0);

        let charge_now_uah = read_u64(&dir.join("charge_now"));
        let charge_full_uah = read_u64(&dir.join("charge_full")).filter(|v| *v > 0);
        let charge_design_uah = read_u64(&dir.join("charge_full_design")).filter(|v| *v > 0);

        let capacity = energy_now_uwh
            .and_then(|v| u32::try_from(v / 1000).ok())
            .or_else(|| {
                charge_now_uah
                    .zip(nominal_voltage_uv)
                    .and_then(|(q, v)| charge_uah_to_mwh(q, v))
            });
        let full_capacity = energy_full_uwh
            .and_then(|v| u32::try_from(v / 1000).ok())
            .or_else(|| {
                charge_full_uah
                    .zip(nominal_voltage_uv)
                    .and_then(|(q, v)| charge_uah_to_mwh(q, v))
            })
            .filter(|v| *v > 0);
        let designed_capacity = energy_design_uwh
            .and_then(|v| u32::try_from(v / 1000).ok())
            .or_else(|| {
                charge_design_uah
                    .zip(nominal_voltage_uv)
                    .and_then(|(q, v)| charge_uah_to_mwh(q, v))
            })
            .filter(|v| *v > 0);

        let percent = read_u64(&dir.join("capacity"))
            .map(|v| v.min(100) as f32)
            .or_else(|| {
                energy_now_uwh
                    .zip(energy_full_uwh)
                    .map(|(n, f)| (n as f64 / f as f64 * 100.0) as f32)
            })
            .or_else(|| {
                charge_now_uah
                    .zip(charge_full_uah)
                    .map(|(n, f)| (n as f64 / f as f64 * 100.0) as f32)
            })
            .unwrap_or(0.0)
            .clamp(0.0, 100.0);

        let status = read_trimmed(&dir.join("status")).unwrap_or_default();
        let plugged_in =
            if status.eq_ignore_ascii_case("Charging") || status.eq_ignore_ascii_case("Full") {
                true
            } else if status.eq_ignore_ascii_case("Discharging") {
                external_online.unwrap_or(false)
            } else {
                external_online.unwrap_or(false)
            };
        let state = if status.eq_ignore_ascii_case("Charging") {
            "charging"
        } else if status.eq_ignore_ascii_case("Discharging") {
            "discharging"
        } else if status.eq_ignore_ascii_case("Full") || (plugged_in && percent >= 99.5) {
            "full"
        } else {
            "idle"
        };

        let raw_rate_mw = read_i64(&dir.join("power_now"))
            .and_then(|uw| {
                let mag = i32::try_from(uw.unsigned_abs() / 1000).ok()?;
                Some((mag, uw < 0))
            })
            .or_else(|| {
                read_i64(&dir.join("current_now"))
                    .zip(live_voltage_uv)
                    .and_then(|(ua, uv)| {
                        let mag = i32::try_from(
                            (u128::from(ua.unsigned_abs()) * u128::from(uv)) / 1_000_000_000,
                        )
                        .ok()?;
                        Some((mag, ua < 0))
                    })
            });
        let rate_mw = raw_rate_mw.map(|(mag, _)| mag);
        let signed_rate = raw_rate_mw.map(|(mag, neg)| {
            if state == "discharging" || (state == "idle" && neg) {
                -mag
            } else {
                mag
            }
        });

        let remaining = if state == "discharging" {
            read_u64(&dir.join("time_to_empty_now"))
                .filter(|s| (1..=MAX_BATTERY_REMAINING_SECS).contains(s))
                .map(|s| s as u32)
                .or_else(|| {
                    if plugged_in {
                        return None;
                    }
                    let (cap, mw) = capacity.zip(rate_mw)?;
                    if cap == 0 || (mw as u64) < MIN_ESTIMATE_DISCHARGE_MW {
                        return None;
                    }
                    let secs = u64::from(cap) * 3600 / (mw as u64);
                    (1..=MAX_BATTERY_REMAINING_SECS)
                        .contains(&secs)
                        .then_some(secs as u32)
                })
        } else {
            None
        };

        let temperature = read_battery_temp_c(&dir);
        let critical = read_trimmed(&dir.join("capacity_level"))
            .is_some_and(|l| l.eq_ignore_ascii_case("Critical"));

        out.push(BatteryStats {
            info: Arc::new(BatteryInfo {
                id,
                name,
                manufacturer,
                serial,
                chemistry,
                designed_capacity,
                full_capacity,
                cycle_count,
                manufactured,
            }),
            percent,
            capacity,
            rate: signed_rate,
            voltage,
            state,
            plugged_in,
            critical,
            remaining,
            temperature,
        });
    }
    out
}

fn sample_batteries() -> Vec<BatteryStats> {
    sample_batteries_in(Path::new("/sys/class/power_supply"))
}

impl HardwareSource for LinuxHardwareSource {
    fn sample(&mut self, _busy_gpus: &[u64]) -> Hardware {
        let now = Instant::now();
        let dt_io = self
            .last_io_at
            .map(|at| now.saturating_duration_since(at).as_secs_f64());
        self.last_io_at = Some(now);

        let (cpu_mhz, core_mhz) = read_core_mhz(self.cpu_info.logical);

        let dt_rapl = self
            .rapl_last_at
            .map(|at| now.saturating_duration_since(at).as_secs_f64());
        self.rapl_last_at = Some(now);
        let power = CpuPower {
            package: self
                .rapl_pkg
                .as_mut()
                .and_then(|d| sample_rapl(d, dt_rapl))
                .or_else(|| {
                    self.hwmon_cpu_power_uw
                        .as_deref()
                        .and_then(read_u64)
                        .map(|uw| uw as f32 / 1_000_000.0)
                }),
            cores: self
                .rapl_cores
                .as_mut()
                .and_then(|d| sample_rapl(d, dt_rapl)),
            graphics: self
                .rapl_uncore
                .as_mut()
                .and_then(|d| sample_rapl(d, dt_rapl))
                .or_else(|| {
                    self.hwmon_soc_power_uw
                        .as_deref()
                        .and_then(read_u64)
                        .map(|uw| uw as f32 / 1_000_000.0)
                }),
            memory: self
                .rapl_dram
                .as_mut()
                .and_then(|d| sample_rapl(d, dt_rapl)),
        };
        let psys_watts = self
            .rapl_psys
            .as_mut()
            .and_then(|d| sample_rapl(d, dt_rapl));

        let cpu_temp = self
            .hwmon_cpu_temp
            .as_ref()
            .and_then(|p| read_trimmed(p))
            .and_then(|s| parse_hwmon_temp_millic(&s));
        let cpu_crit = self
            .hwmon_cpu_crit
            .as_ref()
            .and_then(|p| read_trimmed(p))
            .and_then(|s| parse_hwmon_temp_millic(&s));

        let mut core_temperatures = Vec::new();
        let mut core_sensors = Vec::new();
        for node in &self.hwmon_core_temps {
            let Some(celsius) = read_trimmed(&node.path).and_then(|s| parse_hwmon_temp_millic(&s))
            else {
                continue;
            };
            let mapped = self
                .hw_core_map
                .get(&(node.package_id, node.hw_core_id))
                .or_else(|| self.hw_core_fallback.get(&node.hw_core_id))
                .copied();
            if let Some((dense_core, first_cpu)) = mapped {
                core_temperatures.push(CoreTemperature {
                    group: 0,
                    processor: first_cpu,
                    celsius,
                });
                let clock = core_mhz
                    .get(first_cpu as usize)
                    .copied()
                    .filter(|&m| m > 0)
                    .map(|m| m as f32);
                core_sensors.push(CpuCoreSensors {
                    core: dense_core,
                    group: 0,
                    processor: first_cpu,
                    celsius: Some(celsius),
                    clock_mhz: clock,
                    distance_to_limit: cpu_crit.map(|c| (c - celsius).max(0.0)),
                    ..Default::default()
                });
            }
        }
        core_sensors.sort_by_key(|c| c.core);

        let mut metrics = Vec::new();
        if let Some(w) = power.cores {
            metrics.push(CpuMetric {
                kind: CpuMetricKind::CoresWatts,
                value: w,
                source: CpuSensorSource::Msr,
            });
        }
        if let Some(w) = power.graphics {
            metrics.push(CpuMetric {
                kind: CpuMetricKind::GraphicsWatts,
                value: w,
                source: CpuSensorSource::Msr,
            });
        }
        if let Some(w) = power.memory {
            metrics.push(CpuMetric {
                kind: CpuMetricKind::MemoryWatts,
                value: w,
                source: CpuSensorSource::Msr,
            });
        }
        if let Some(w) = psys_watts {
            metrics.push(CpuMetric {
                kind: CpuMetricKind::PlatformWatts,
                value: w,
                source: CpuSensorSource::Msr,
            });
        }
        if let Some(c) = cpu_crit {
            metrics.push(CpuMetric {
                kind: CpuMetricKind::ThermalLimitCelsius,
                value: c,
                source: CpuSensorSource::Msr,
            });
        }

        let board_fans: Vec<CpuFanReading> = self
            .hwmon_fans
            .iter()
            .enumerate()
            .filter_map(|(i, (label, path))| {
                let rpm = read_u64(path)? as f32;
                Some(CpuFanReading {
                    channel: i as u8,
                    rpm,
                    header: Some(label.clone()),
                })
            })
            .collect();

        let ccd_temperatures: Vec<CcdTemperature> = self
            .hwmon_ccd_temps
            .iter()
            .filter_map(|(index, path)| {
                let celsius = read_trimmed(path).and_then(|s| parse_hwmon_temp_millic(&s))?;
                Some(CcdTemperature {
                    index: *index,
                    celsius,
                })
            })
            .collect();

        let cpu_sensors = (cpu_temp.is_some()
            || !core_temperatures.is_empty()
            || !ccd_temperatures.is_empty()
            || !board_fans.is_empty()
            || !metrics.is_empty())
        .then_some(CpuSensors {
            state: SensorState::Ready,
            package_celsius: cpu_temp,
            core_temperatures,
            ccd_temperatures,
            package_watts: power.package,
            metrics,
            cores: core_sensors,
            board_fans,
            ..Default::default()
        });

        let mem_temps: Vec<MemoryTemperature> = self
            .hwmon_mem_temps
            .iter()
            .filter_map(|node| {
                let celsius = read_trimmed(&node.path).and_then(|s| parse_hwmon_temp_millic(&s))?;
                Some(MemoryTemperature {
                    address: node.address,
                    celsius,
                })
            })
            .collect();
        let memory_sensors = (!mem_temps.is_empty() || !self.spd.is_empty()).then(|| {
            Arc::new(MemorySensors {
                spd: self.spd.clone(),
                timings: Vec::new(),
                temperature_state: if mem_temps.is_empty() { SensorState::NoData } else { SensorState::Ready },
                temperatures: mem_temps,
                timing_state: SensorState::Unsupported,
            })
        });

        if self
            .mounts_at
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(10))
        {
            let disk_names: Vec<String> = list_whole_disks().into_iter().map(|d| d.0).collect();
            self.cached_mounts = read_disk_mounts(&disk_names);
            self.mounts_at = Some(now);
        }

        if self
            .nic_addrs_at
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(10))
        {
            self.cached_nic_addrs = read_interface_addresses();
            self.nic_addrs_at = Some(now);
        }

        if self
            .wifi_speeds_at
            .is_none_or(|t| now.saturating_duration_since(t) >= Duration::from_secs(5))
        {
            self.cached_wifi_speeds = read_all_wifi_speeds();
            self.wifi_speeds_at = Some(now);
        }

        if self
            .fdinfo_at
            .is_none_or(|t| now.saturating_duration_since(t) >= super::gpu::SAMPLE_MIN_INTERVAL)
        {
            self.gpu_changed = self.gpu_topology != gpu_topology();
            let slots: HashSet<String> = self
                .gpu_cards
                .iter()
                .filter(|c| !is_pci_device_suspended(&c.dev_path))
                .filter_map(|c| c.pci_slot.clone())
                .collect();
            if let Some((mem, util)) =
                super::gpu::sample_devices(&slots, &mut self.prev_fdinfo_engines, &mut self.fdinfo_at)
            {
                self.cached_fdinfo = mem;
                self.cached_fdinfo_util = util;
            }
        }

        let cpu_idle = sample_cpu_idle(
            self.cpu_info.logical,
            &mut self.prev_cpu_idle,
            &mut self.cpu_idle_at,
            now,
        );

        let mut hw = Hardware {
            cpu: self.cpu_info.clone(),
            cpu_mhz,
            core_mhz,
            cpu_idle,
            power,
            cpu_sensors,
            memory: self.memory_info.clone(),
            memory_sensors,
            disks: sample_disks(
                &mut self.prev_disks,
                &mut self.disk_infos,
                &mut self.disk_hwmons,
                &self.cached_mounts,
                dt_io,
            ),
            nics: sample_nics(
                &mut self.prev_nics,
                &mut self.nic_infos,
                &self.cached_nic_addrs,
                &self.cached_wifi_speeds,
                &mut self.pci_net_names,
                dt_io,
            ),
            gpus: sample_gpus(
                &mut self.gpu_cards,
                now,
                &self.cached_fdinfo,
                &self.cached_fdinfo_util,
            ),
            npus: sample_npus(&mut self.npu_devices, now),
            batteries: sample_batteries(),
            ..Default::default()
        };
        hw.supplement_integrated_gpu();
        hw
    }

    fn gpu_node_engine(&self, luid: u64, node: u32) -> Option<usize> {
        let card = self.gpu_cards.iter().find(|c| c.luid == luid)?;
        let len = card.info.engines.len();
        ((node as usize) < len).then_some(node as usize)
    }

    fn gpu_needs_refresh(&self) -> bool {
        self.gpu_changed
    }

    fn refresh_gpus(&mut self, _unknown: &HashSet<u64>) {
        self.gpu_topology = gpu_topology();
        self.gpu_changed = false;
        self.cached_fdinfo.clear();
        self.prev_fdinfo_engines.clear();
        self.cached_fdinfo_util.clear();
        self.fdinfo_at = None;
        self.gpu_cards = discover_drm_gpus(self.mem_total);
    }

    fn gpu_adapters(&self) -> GpuAdapters {
        let mut adapters = GpuAdapters::default();
        for card in &self.gpu_cards {
            let layout = if card.info.dedicated_total == 0 {
                GpuMemoryLayout::Unified
            } else {
                GpuMemoryLayout::Discrete
            };
            adapters.listed.insert(card.luid, layout);
        }
        adapters
    }
}

/// Discovers Linux accelerator NPU devices under `/sys/class/accel/accel*`
/// (e.g. Intel NPU `intel_vpu`, AMD XDNA `amdxdna`).
fn discover_accel_npus() -> Vec<AccelNpu> {
    let mut names: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(entries) = fs::read_dir("/sys/class/accel") {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("accel") {
                names.push((name, entry.path()));
            }
        }
    }
    names.sort_by(|a, b| a.0.cmp(&b.0));

    let mut npus = Vec::new();
    for (id, accel_path) in names {
        let dev = accel_path.join("device");
        let uevent = parse_uevent(&dev.join("uevent"));
        let driver = uevent.get("DRIVER").cloned().unwrap_or_default();
        let vendor_hex = read_trimmed(&dev.join("vendor"))
            .map(|s| s.trim_start_matches("0x").to_ascii_lowercase())
            .unwrap_or_default();
        let device_hex = read_trimmed(&dev.join("device"))
            .map(|s| s.trim_start_matches("0x").to_ascii_lowercase())
            .unwrap_or_default();
        let subsys_vendor = read_trimmed(&dev.join("subsystem_vendor"))
            .map(|s| s.trim_start_matches("0x").to_ascii_lowercase());
        let subsys_device = read_trimmed(&dev.join("subsystem_device"))
            .map(|s| s.trim_start_matches("0x").to_ascii_lowercase());

        let pci_name = if !vendor_hex.is_empty() && !device_hex.is_empty() {
            super::pci_ids::lookup_pci_device_with_subsys(
                &vendor_hex,
                &device_hex,
                subsys_vendor.as_deref(),
                subsys_device.as_deref(),
            )
            .or_else(|| super::pci_ids::lookup_pci_device(&vendor_hex, &device_hex))
        } else {
            None
        };

        let display_name = match pci_name {
            Some((_vendor, name)) => {
                if vendor_hex == "8086" && !name.to_ascii_lowercase().contains("intel") {
                    format!("Intel {name}")
                } else if vendor_hex == "1022" && !name.to_ascii_lowercase().contains("amd") {
                    format!("AMD {name}")
                } else {
                    name
                }
            }
            None => match driver.as_str() {
                "intel_vpu" => "Intel AI Boost NPU".to_owned(),
                "amdxdna" => "AMD XDNA NPU".to_owned(),
                other if !other.is_empty() => format!("NPU ({other})"),
                _ => format!("NPU ({id})"),
            },
        };

        let busy_us_path = dev.join("npu_busy_time_us");
        let busy_us_path = busy_us_path.is_file().then_some(busy_us_path);
        let prev_busy_us = busy_us_path.as_deref().and_then(read_u64);
        let max_freq_mhz = read_u64(&dev.join("npu_max_frequency_mhz"))
            .or_else(|| read_u64(&dev.join("max_gclock")))
            .or_else(|| read_u64(&dev.join("max_hclock")))
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&v| v > 0);
        let pci_slot = uevent
            .get("PCI_SLOT_NAME")
            .map(|s| normalize_pci_bus_id(s))
            .filter(|s| !s.is_empty());
        let fw_ver = read_trimmed(&dev.join("fw_version")).filter(|s| !s.is_empty());
        let driver_opt = match (!driver.is_empty(), fw_ver) {
            (true, Some(fw)) => Some(format!("{driver} (FW {fw})")),
            (true, None) => Some(driver),
            (false, Some(fw)) => Some(format!("FW {fw}")),
            (false, None) => None,
        };
        npus.push(AccelNpu {
            id,
            name: display_name,
            dev_path: dev,
            driver: driver_opt,
            pci_slot,
            max_freq_mhz,
            busy_us_path,
            prev_busy_us,
            last_sample_at: Some(Instant::now()),
        });
    }
    npus
}

fn sample_npus(npus: &mut [AccelNpu], now: Instant) -> Vec<NpuStats> {
    let mut out = Vec::with_capacity(npus.len());
    for npu in npus {
        let util = if let Some(path) = &npu.busy_us_path {
            let cur = read_u64(path);
            let pct = match (cur, npu.prev_busy_us, npu.last_sample_at) {
                (Some(c), Some(p), Some(last)) => {
                    let dt_us = now.saturating_duration_since(last).as_micros() as f64;
                    if dt_us >= 1000.0 && c >= p {
                        let busy_us = (c - p) as f64;
                        Some(((busy_us / dt_us) * 100.0).clamp(0.0, 100.0) as f32)
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if cur.is_some() {
                npu.prev_busy_us = cur;
                npu.last_sample_at = Some(now);
            }
            pct
        } else {
            None
        };
        let freq_mhz = read_u64(&npu.dev_path.join("npu_current_frequency_mhz"))
            .or_else(|| read_u64(&npu.dev_path.join("gclock")))
            .or_else(|| read_u64(&npu.dev_path.join("hclock")))
            .and_then(|v| u32::try_from(v).ok());
        let memory_used = read_u64(&npu.dev_path.join("npu_memory_utilization"));
        let power_state = read_trimmed(&npu.dev_path.join("power_state"))
            .or_else(|| read_trimmed(&npu.dev_path.join("power_mode")))
            .filter(|s| !s.is_empty());
        let info = Some(Arc::new(crate::hardware::NpuInfo {
            driver_version: npu.driver.clone(),
            physical_location: npu.pci_slot.clone(),
            ..Default::default()
        }));
        out.push(NpuStats {
            id: npu.id.clone(),
            name: npu.name.clone(),
            util,
            freq_mhz,
            max_freq_mhz: npu.max_freq_mhz,
            memory_used,
            driver: npu.driver.clone(),
            pci_slot: npu.pci_slot.clone(),
            power_state,
            info,
            shared_used: None,
        });
    }
    out
}

/// Maps `PCI_SLOT_NAME` (e.g. `"0000:00:02.0"`) -> `(luid, is_unified)`.
pub(crate) fn drm_pci_slot_map() -> HashMap<String, (u64, bool)> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return map;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(num_str) = name.strip_prefix("card") else {
            continue;
        };
        if num_str.is_empty() || !num_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(luid) = num_str.parse::<u64>() else {
            continue;
        };
        let dev = entry.path().join("device");
        let uevent = parse_uevent(&dev.join("uevent"));
        if let Some(slot) = uevent.get("PCI_SLOT_NAME") {
            let vram = read_u64(&dev.join("mem_info_vram_total")).unwrap_or(0);
            map.insert(normalize_pci_bus_id(slot), (luid, vram == 0));
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hwmon_millicelsius() {
        assert_eq!(parse_hwmon_temp_millic("54250\n"), Some(54.25));
        assert_eq!(parse_hwmon_temp_millic("bad"), None);
        assert_eq!(parse_hwmon_temp_millic("250000"), None);
    }

    #[test]
    fn parses_cpu_list_and_cache_size() {
        assert_eq!(parse_cpu_list("0-3,8,12-14"), vec![0, 1, 2, 3, 8, 12, 13, 14]);
        assert_eq!(parse_cache_size("48K"), Some(48 * 1024));
        assert_eq!(parse_cache_size("18432K"), Some(18432 * 1024));
        assert_eq!(parse_cache_size("16M"), Some(16 * 1024 * 1024));
        assert_eq!(parse_cache_size("bad"), None);
    }

    #[test]
    fn computes_xe_busy_pct_from_idle_residency() {
        assert_eq!(idle_residency_busy_pct(1000, 1800, 1000.0), Some(20.0));
        assert_eq!(idle_residency_busy_pct(1000, 1000, 1000.0), Some(100.0));
        assert_eq!(idle_residency_busy_pct(1000, 2500, 1000.0), Some(0.0));
        assert_eq!(idle_residency_busy_pct(2000, 1000, 1000.0), None);
    }

    #[test]
    fn fdinfo_zero_resident_is_not_total_or_legacy_memory() {
        let sample = "drm-pdev: 0000:01:00.0\ndrm-client-id: 1\ndrm-memory-vram: 4 MiB\ndrm-resident-vram: 0 KiB\ndrm-total-vram: 8 MiB\ndrm-memory-gtt: 3 MiB\ndrm-resident-gtt: 2 MiB";
        let (_, _, dedicated, shared) = parse_drm_fdinfo(sample).unwrap();
        assert_eq!((dedicated, shared), (0, 2 * 1024 * 1024));
    }

    #[test]
    fn nvme_namespaces_resolve_to_their_controller() {
        assert_eq!(nvme_controller("nvme0n1"), Some("nvme0"));
        assert_eq!(nvme_controller("nvme12n34"), Some("nvme12"));
        for invalid in ["nvme0n1p1", "nvmen1", "nvme0n", "sda"] {
            assert_eq!(nvme_controller(invalid), None);
        }
    }

    #[test]
    fn concurrent_disk_requests_use_request_time_and_reject_resets() {
        let fields = "8 0 sda 2 0 8 20 1 0 4 10 0 10 30".split_whitespace().collect::<Vec<_>>();
        let sample = disk_counters(&fields).unwrap();
        let baseline = DiskPrev::default();
        assert_eq!(sample.io_ms, 10);
        assert_eq!(response_time(&sample, &baseline), Some(10.0));
        assert_eq!(response_time(&sample, &sample), None);
        assert_eq!(response_time(&baseline, &sample), None);
        assert!(disk_counters(&fields[..10]).is_none());
    }

    #[test]
    fn parses_drm_fdinfo_memory() {
        let sample = "\
pos:\t0
drm-driver:\txe
drm-client-id:\t42
drm-pdev:\t0000:00:02.0
drm-resident-system:\t512 MiB
drm-resident-vram:\t128 KiB
";
        assert_eq!(
            parse_drm_fdinfo(sample),
            Some((
                "0000:00:02.0".into(),
                "42".into(),
                128 * 1024,
                512 * 1024 * 1024
            ))
        );
    }

    #[test]
    fn gpu_topology_change_requests_refresh_and_resets_memory() {
        let mut src = LinuxHardwareSource::new();
        src.gpu_topology.insert(PathBuf::from("/mock/removed/card99"));
        let _ = src.sample(&[]);
        assert!(src.gpu_needs_refresh());
        src.refresh_gpus(&HashSet::new());
        assert!(!src.gpu_needs_refresh());
        assert!(src.cached_fdinfo.is_empty());
        assert!(src.fdinfo_at.is_none());
    }

    #[test]
    fn arm_cpu_without_model_name_keeps_distinct_parts() {
        let cpu = "processor: 0\nCPU implementer: 0x41\nCPU part: 0xd0c\n";
        let mixed = format!("{cpu}{cpu}processor: 2\nCPU implementer: 0x41\nCPU part: 0xd49");
        let name = cpu_fallback_name(&mixed, "aarch64");
        assert_eq!(name.matches("0xd0c").count(), 1);
        assert!(name.contains("0xd49"));
        assert!(!cpu_fallback_name("", "aarch64").is_empty());
    }

    #[test]
    fn linux_live_hardware_sample() {
        let mut src = LinuxHardwareSource::new();
        let _prime = src.sample(&[]);
        std::thread::sleep(Duration::from_millis(160));
        let hw = src.sample(&[]);
        println!(
            "CPU: {} ({}C/{}T, P={} E={} LP={}), L1={} L2={} L3={}, virt={}, instr={}",
            hw.cpu.name,
            hw.cpu.cores,
            hw.cpu.logical,
            hw.cpu.performance_cores,
            hw.cpu.efficiency_cores,
            hw.cpu.low_power_cores,
            hw.cpu.l1,
            hw.cpu.l2,
            hw.cpu.l3,
            hw.cpu.virtualization,
            hw.cpu.instructions.len()
        );
        println!(
            "Power: pkg={:?} cores={:?} gfx={:?} mem={:?}",
            hw.power.package, hw.power.cores, hw.power.graphics, hw.power.memory
        );
        if let Some(s) = &hw.cpu_sensors {
            println!(
                "Sensors: pkg={:?}C core_temps={} fans={}",
                s.package_celsius,
                s.core_temperatures.len(),
                s.board_fans.len()
            );
        }
        if let Some(m) = &hw.memory_sensors {
            println!("Memory temps: {:?}", m.temperatures);
        }
        for g in &hw.gpus {
            println!(
                "GPU: {} ({}) util={:.1}% engines={:?} clk={:?}/{:?}MHz shared={}/{} power={:?}W drv={:?}",
                g.info.id,
                g.info.name,
                g.util,
                g.engines,
                g.clock_mhz,
                g.clock_max_mhz,
                g.shared_used,
                g.info.shared_total,
                g.board_power,
                g.info.driver_version
            );
        }
        for d in &hw.disks {
            println!(
                "Disk {}: {} {}GB temp={:?}C mounts={:?}",
                d.info.index,
                d.info.model,
                d.info.size / 1_000_000_000,
                d.temperature,
                d.info.volumes
            );
        }
        let board = crate::hardware::board_identity();
        println!(
            "Memory: installed={}GB kind={:?} speed={:?} slots={}/{} form={:?}",
            hw.memory.installed / 1_000_000_000,
            hw.memory.kind,
            hw.memory.speed,
            hw.memory.slots_used,
            hw.memory.slots_total,
            hw.memory.form_factor
        );
        for n in &hw.nics {
            println!(
                "NIC: {} ({}) kind={} speed={}bps",
                n.info.name, n.info.description, n.info.kind, n.info.link_speed
            );
        }
        for npu in &hw.npus {
            println!(
                "NPU: {} ({}) util={:?} freq={:?}/{:?}MHz mem={:?} drv={:?} slot={:?} pwr={:?}",
                npu.id,
                npu.name,
                npu.util,
                npu.freq_mhz,
                npu.max_freq_mhz,
                npu.memory_used,
                npu.driver,
                npu.pci_slot,
                npu.power_state
            );
        }
        println!("Board: {:?}", board);
        assert!(!hw.cpu.name.is_empty());
        assert!(hw.cpu.l1 > 0 && hw.cpu.l2 > 0 && hw.cpu.l3 > 0);
        assert_eq!(hw.cpu.threads.len(), hw.cpu.logical as usize);
        if !hw.gpus.is_empty() {
            let gpu = &hw.gpus[0];
            if Path::new("/usr/share/hwdata/pci.ids").is_file()
                && gpu.info.driver_version.as_deref().is_some_and(|d| {
                    !d.starts_with("hyperv_drm")
                        && !d.starts_with("virtio")
                        && !d.starts_with("bochs")
                        && !d.starts_with("qxl")
                        && !d.starts_with("vkms")
                })
            {
                assert!(!gpu.info.name.contains("0x"), "got raw pci id: {}", gpu.info.name);
            }
            if gpu.info.intel_integrated {
                assert!(gpu.info.shared_total > 0);
            }
        }
    }

    #[test]
    fn invalid_dmi_form_does_not_hide_lpcamm2_or_imply_one() {
        let mut info = MemoryInfo::default();
        let dmi = "E:MEMORY_ARRAY_NUM_DEVICES=1\nE:MEMORY_DEVICE_0_SIZE=4294967296\nE:MEMORY_DEVICE_0_TYPE=LPDDR5\nE:MEMORY_DEVICE_0_FORM_FACTOR=<OUT OF SPEC>\n";
        parse_udev_dmi_memory(dmi, &mut info);
        assert_eq!(info.kind.as_deref(), Some("LPDDR5"));
        assert_eq!(info.form_factor, None);
        merge_memory_form(&mut info, None);
        assert_eq!(info.form_factor, None);
        let (_, form) = parse_spd5118_header(&[0x33, 0x10, 0x15, 0x08]);
        merge_memory_form(&mut info, form.map(str::to_owned));
        assert_eq!(info.form_factor.as_deref(), Some("LPCAMM2"));
        info.form_factor = Some("SODIMM".into());
        merge_memory_form(&mut info, form.map(str::to_owned));
        assert_eq!(info.form_factor.as_deref(), Some("SODIMM"));
    }

    #[test]
    fn parses_udev_dmi_memory_properties() {
        let sample = "\
E:MEMORY_ARRAY_NUM_DEVICES=2
E:MEMORY_DEVICE_0_SIZE=17179869184
E:MEMORY_DEVICE_0_TYPE=DDR5
E:MEMORY_DEVICE_0_FORM_FACTOR=SODIMM
E:MEMORY_DEVICE_0_SPEED_MTS=5600
E:MEMORY_DEVICE_0_CONFIGURED_MEMORY_SPEED_MTS=5200
E:MEMORY_DEVICE_0_LOCATOR=DIMM 0
E:MEMORY_DEVICE_0_DATA_WIDTH=64
E:MEMORY_DEVICE_0_TOTAL_WIDTH=64
E:MEMORY_DEVICE_0_CONFIGURED_VOLTAGE=1.1
E:MEMORY_DEVICE_0_RANK=1
E:MEMORY_DEVICE_1_SIZE=17179869184
E:MEMORY_DEVICE_1_TYPE=DDR5
E:MEMORY_DEVICE_1_FORM_FACTOR=SODIMM
E:MEMORY_DEVICE_1_SPEED_MTS=5600
E:MEMORY_DEVICE_1_CONFIGURED_MEMORY_SPEED_MTS=5200
E:MEMORY_DEVICE_1_LOCATOR=DIMM 1
";
        let mut info = MemoryInfo::default();
        parse_udev_dmi_memory(sample, &mut info);
        assert_eq!(info.installed, 34_359_738_368);
        assert_eq!(info.slots_used, 2);
        assert_eq!(info.slots_total, 2);
        assert_eq!(info.kind.as_deref(), Some("DDR5"));
        assert_eq!(info.form_factor.as_deref(), Some("SODIMM"));
        assert_eq!(info.speed, Some(5200));
        assert_eq!(info.slots[0].configured_mv, Some(1100));
        assert_eq!(info.slots[0].ranks, Some(1));
    }

    #[test]
    fn decodes_spd5118_lpcamm2_lpddr5x() {
        assert_eq!(
            parse_spd5118_header(&[0x33, 0x10, 0x15, 0x08]),
            (Some("LPDDR5X"), Some("LPCAMM2"))
        );
        assert_eq!(
            parse_spd5118_header(&[0x33, 0x10, 0x12, 0x03]),
            (Some("DDR5"), Some("SODIMM"))
        );
        assert_eq!(parse_spd5118_header(&[0x33]), (None, None));
    }

    #[test]
    fn parses_nvidia_smi_and_amdgpu_dpm_clocks() {
        assert_eq!(normalize_pci_bus_id("00000000:01:00.0"), "0000:01:00.0");
        assert_eq!(normalize_pci_bus_id("0000:03:00.0"), "0000:03:00.0");

        let csv = "00000000:01:00.0, NVIDIA GeForce RTX 4080, 565.77, 42, 18, 10, 5, 2048, 16376, 55, 34, 145.5, 320.0, 2505, 3105, 11201, 4, 16\n";
        let rows = parse_nvidia_smi_csv(csv);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].bus_id, "0000:01:00.0");
        assert_eq!(rows[0].name, "NVIDIA GeForce RTX 4080");
        assert_eq!(rows[0].driver_version, "565.77");
        assert_eq!(rows[0].util, Some(42.0));
        assert_eq!(rows[0].mem_util, Some(18.0));
        assert_eq!(rows[0].enc_util, 10.0);
        assert_eq!(rows[0].dec_util, 5.0);
        assert_eq!(rows[0].mem_used, 2048 * 1024 * 1024);
        assert_eq!(rows[0].mem_total, 16376 * 1024 * 1024);
        assert_eq!(rows[0].pcie_gen, Some(4));
        assert_eq!(rows[0].pcie_width, Some(16));

        let dpm = "\
0: 500Mhz
1: 1850Mhz *
2: 2650Mhz
";
        assert_eq!(parse_amdgpu_dpm_clocks(dpm), (Some(1850.0), Some(2650.0)));
    }

    #[test]
    fn parses_rtx_5060_ti_float_temp_and_device_index() {
        let csv = "00000000:2E:00.0, NVIDIA GeForce RTX 5060 Ti, 620.85.02, 0, 1, 0, 0, 2, 8151, 22.51, 0, 4.78, 180.00, 195, 3105, 405, 1, 4, 2\n";
        let rows = parse_nvidia_smi_csv(csv);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].bus_id, "0000:2e:00.0");
        assert_eq!(rows[0].temp, Some(22.51));
        assert_eq!(rows[0].mem_total, 8151 * 1024 * 1024);

        assert_eq!(rows[0].index, 2);
        assert_eq!(nvidia_engines(&rows[0]), [0.0; 3]);
        assert_eq!(rows[0].util, Some(0.0));
        let missing = csv.replace("620.85.02, 0,", "620.85.02, N/A,");
        assert_eq!(parse_nvidia_smi_csv(&missing)[0].util, None);
    }

    #[test]
    fn memory_activity_is_not_a_copy_engine() {
        let row = NvidiaSmiRow {
            util: Some(41.0), mem_util: Some(99.0), enc_util: 13.0, dec_util: 7.0,
            ..Default::default()
        };
        assert_eq!(nvidia_engines(&row), [41.0, 13.0, 7.0]);
    }

    #[test]
    fn detects_pci_runtime_suspended_state() {
        let base = std::env::temp_dir().join(format!("argus-rtpm-test-{}", std::process::id()));
        let power = base.join("power");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&power).unwrap();

        assert!(!is_pci_device_suspended(Path::new("")));
        assert!(!is_pci_device_suspended(&base));

        fs::write(power.join("runtime_status"), "suspended\n").unwrap();
        assert!(is_pci_device_suspended(&base));

        fs::write(power.join("runtime_status"), "active\n").unwrap();
        assert!(!is_pci_device_suspended(&base));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn amd_global_load_is_not_the_3d_engine() {
        let base = std::env::temp_dir().join(format!("argus-amd-test-{}", std::process::id()));
        write_sysfs(
            &base,
            &[("gpu_busy_percent", "37"), ("vcn_busy_percent", "80")],
        );
        let mut card = DrmGpu {
            luid: 1,
            dev_path: base.clone(),
            pci_slot: Some("0000:02:00.0".into()),
            driver: "amdgpu".into(),
            vendor_hex: "0x1002".into(),
            info: Arc::new(GpuInfo {
                engines: super::super::gpu::LABELS[..4]
                    .iter()
                    .map(|s| s.to_string())
                    .collect(),
                ..Default::default()
            }),
            hwmon_dir: None,
            xe_gts: vec![],
            last_sample_at: None,
            is_nvidia: false,
            pmu: Default::default(),
            reported_source: None,
        };
        let rates = HashMap::from([("0000:02:00.0".into(), [10., 20., 30., 40., 0.])]);
        let sample = |c: &mut DrmGpu| {
            sample_gpus(
                std::slice::from_mut(c),
                Instant::now(),
                &HashMap::new(),
                &rates,
            )
            .remove(0)
        };
        let g = sample(&mut card);
        assert_eq!(g.util, 37.);
        assert_eq!(g.engines, [10., 20., 30., 80.]);
        assert_eq!(g.util_source, GpuUtilSource::Sysfs);
        fs::remove_file(base.join("gpu_busy_percent")).unwrap();
        fs::remove_file(base.join("vcn_busy_percent")).unwrap();
        assert_eq!(sample(&mut card).util, 40.);
        fs::remove_dir(base).unwrap();
    }

    #[test]
    #[ignore = "manual live GPU sampling"]
    fn live_gpu_series() {
        use crate::collector::GpuSource;
        let mut src = LinuxHardwareSource::new();
        let mut processes = super::super::gpu::LinuxGpuSource::new(src.gpu_adapters());
        for _ in 0..13 {
            let start = Instant::now();
            let rows = processes.sample();
            let peak = rows.values().map(|r| r.util).fold(0f32, f32::max);
            let elapsed = start.elapsed();
            let hw = src.sample(&[]);
            for g in hw.gpus {
                println!(
                    "{} {:?} {:.2} {:?} peak={peak:.2} scan={elapsed:?}",
                    g.info.name, g.util_source, g.util, g.engines
                );
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    fn write_sysfs(dir: &Path, entries: &[(&str, &str)]) {
        fs::create_dir_all(dir).unwrap();
        for (name, value) in entries {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, value).unwrap();
        }
    }

    #[test]
    fn battery_text_decodes_firmware_strings() {
        let maker = "0x53 0x4D 0x50 0x00 0x32 0x30 0x32 0x30 0x33 0x38 0x33 0x00";
        assert_eq!(battery_text(maker.into()), "SMP");
        let model = "0x4C 0x32 0x30 0x4D 0x34 0x50 0x44 0x42";
        assert_eq!(battery_text(model.into()), "L20M4PDB");
        for raw in ["BAT-MOD-1", "0x41 0xZZ", "0xFF", "0x00"] {
            assert_eq!(battery_text(raw.into()), raw);
        }
    }

    #[test]
    fn samples_full_energy_battery_metadata_and_telemetry() {
        let base = std::env::temp_dir().join(format!("argus-bat-energy-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        write_sysfs(&base.join("ADP1"), &[("type", "Mains\n"), ("online", "0\n")]);
        write_sysfs(
            &base.join("BAT0"),
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("manufacturer", "Contoso\n"),
                ("model_name", "BAT-MOD-1\n"),
                ("serial_number", "SN0001\n"),
                ("technology", "Li-ion\n"),
                ("cycle_count", "42\n"),
                ("voltage_now", "16480000\n"),
                ("energy_full_design", "80000000\n"),
                ("energy_full", "76000000\n"),
                ("energy_now", "38000000\n"),
                ("power_now", "19000000\n"),
                ("capacity", "50\n"),
                ("status", "Discharging\n"),
                ("capacity_level", "Normal\n"),
                ("temp", "315\n"),
            ],
        );

        let bats = sample_batteries_in(&base);
        let _ = fs::remove_dir_all(&base);
        assert_eq!(bats.len(), 1);
        let bat = &bats[0];
        assert_eq!(bat.info.id, "BAT0");
        assert_eq!(bat.info.manufacturer, "Contoso");
        assert_eq!(bat.info.name, "BAT-MOD-1");
        assert_eq!(bat.info.serial, "SN0001");
        assert_eq!(bat.info.chemistry, "LION");
        assert_eq!(bat.info.cycle_count, Some(42));
        assert_eq!(bat.voltage, Some(16480));
        assert_eq!(bat.info.designed_capacity, Some(80000));
        assert_eq!(bat.info.full_capacity, Some(76000));
        assert_eq!(bat.capacity, Some(38000));
        assert_eq!(bat.rate, Some(-19000));
        assert_eq!(bat.state, "discharging");
        assert!(!bat.plugged_in);
        assert!(!bat.critical);
        assert_eq!(bat.remaining, Some(7200));
        assert_eq!(bat.temperature, Some(31.5));
    }

    #[test]
    fn converts_charge_and_signed_current_battery_when_energy_absent() {
        let base = std::env::temp_dir().join(format!("argus-bat-charge-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        write_sysfs(
            &base.join("BAT0"),
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("charge_full_design", "5000000\n"),
                ("charge_full", "4800000\n"),
                ("charge_now", "2400000\n"),
                ("current_now", "-1000000\n"),
                ("voltage_min_design", "15000000\n"),
                ("voltage_now", "16000000\n"),
                ("status", "Discharging\n"),
                ("technology", "Li-poly\n"),
                ("capacity_level", "Critical\n"),
                ("hwmon0/temp1_input", "29500\n"),
            ],
        );

        let bats = sample_batteries_in(&base);
        let _ = fs::remove_dir_all(&base);
        assert_eq!(bats.len(), 1);
        let bat = &bats[0];
        assert_eq!(bat.info.designed_capacity, Some(75000));
        assert_eq!(bat.info.full_capacity, Some(72000));
        assert_eq!(bat.capacity, Some(36000));
        assert_eq!(bat.percent, 50.0);
        assert_eq!(bat.rate, Some(-16000));
        assert_eq!(bat.voltage, Some(16000));
        assert_eq!(bat.info.chemistry, "LiP");
        assert!(bat.critical);
        assert_eq!(bat.temperature, Some(29.5));
        assert_eq!(bat.remaining, Some(8100));
    }

    #[test]
    fn filters_device_and_absent_batteries_sorts_and_guards_trickle_remaining() {
        let base = std::env::temp_dir().join(format!("argus-bat-filter-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        write_sysfs(&base.join("ADP1"), &[("type", "Mains\n"), ("online", "1\n")]);
        write_sysfs(
            &base.join("hidpp_battery_0"),
            &[
                ("type", "Battery\n"),
                ("scope", "Device\n"),
                ("capacity", "60\n"),
            ],
        );
        write_sysfs(
            &base.join("BAT2"),
            &[("type", "Battery\n"), ("present", "0\n")],
        );
        write_sysfs(
            &base.join("BAT1"),
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("status", "Not charging\n"),
                ("capacity", "100\n"),
                ("cycle_count", "0\n"),
                ("technology", "Unknown\n"),
            ],
        );
        write_sysfs(
            &base.join("BAT0"),
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("status", "Discharging\n"),
                ("energy_now", "78480000\n"),
                ("energy_full", "99900000\n"),
                ("power_now", "49000\n"),
                ("capacity", "79\n"),
            ],
        );

        let bats = sample_batteries_in(&base);
        let _ = fs::remove_dir_all(&base);
        assert_eq!(bats.len(), 2);
        assert_eq!(bats[0].info.id, "BAT0");
        assert!(bats[0].plugged_in);
        assert_eq!(bats[0].rate, Some(-49));
        assert_eq!(bats[0].remaining, None);

        assert_eq!(bats[1].info.id, "BAT1");
        assert!(bats[1].plugged_in);
        assert_eq!(bats[1].state, "full");
        assert_eq!(bats[1].info.cycle_count, None);
        assert_eq!(bats[1].info.chemistry, "");
    }

    #[test]
    fn parses_brand_base_mhz_and_unescapes_mounts() {
        assert_eq!(
            parse_brand_base_mhz("Intel(R) Core(TM) i7-12700K @ 3.60GHz"),
            Some(3600)
        );
        assert_eq!(
            parse_brand_base_mhz("Some CPU @ 2400 MHz"),
            Some(2400)
        );
        assert_eq!(parse_brand_base_mhz("AMD Ryzen 7 7840HS"), None);
        assert_eq!(
            unescape_mount_path("/mnt/my\\040drive\\011tab\\134dir\\012x"),
            "/mnt/my drive\ttab\\dir\nx"
        );
    }

    #[test]
    fn parses_scsi_vpd_pg80_and_cpuidle_buckets() {
        let mut vpd = vec![0x00, 0x80, 0x00, 0x0A];
        vpd.extend_from_slice(b"ABC12345  ");
        assert_eq!(parse_scsi_vpd_pg80(&vpd).as_deref(), Some("ABC12345"));
        assert_eq!(parse_scsi_vpd_pg80(&[0x00, 0x83, 0x00, 0x02, 1, 2]), None);

        assert_eq!(bucket_cpuidle_state(1, "C1"), 0);
        assert_eq!(bucket_cpuidle_state(2, "C1E"), 1);
        assert_eq!(bucket_cpuidle_state(2, "C2"), 1);
        assert_eq!(bucket_cpuidle_state(3, "C6"), 2);
        assert_eq!(bucket_cpuidle_state(4, "C10"), 2);
        assert_eq!(std::mem::size_of::<NvmeAdminCmd>(), 72);
    }
}
