//! Linux per-process GPU attribution from `/proc/<pid>/fdinfo/*` DRM counters.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::collector::GpuSource;
use crate::gpu_process::{GpuAdapters, GpuMemoryLayout, ProcessGpu, ProcessGpuEngine};

pub(super) const SAMPLE_MIN_INTERVAL: Duration = Duration::from_millis(1500);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedProcessFdinfo {
    pub pdev: String,
    pub client_id: String,
    pub dedicated: u64,
    pub shared: u64,
    counters: HashMap<String, Counter>,
    /// `(node, engine_label, time_ns)`
    pub engines: Vec<(u32, &'static str, u64)>,
}

fn parse_bytes(val: &str) -> u64 {
    let mut it = val.split_whitespace();
    let Some(num) = it.next().and_then(|s| s.parse::<u64>().ok()) else {
        return 0;
    };
    match it.next() {
        Some("KiB") => num.saturating_mul(1024),
        Some("MiB") => num.saturating_mul(1024 * 1024),
        Some("GiB") => num.saturating_mul(1024 * 1024 * 1024),
        _ => num,
    }
}

fn parse_time_ns(val: &str) -> Option<u64> {
    let mut it = val.split_whitespace();
    let num = it.next()?.parse::<u64>().ok()?;
    match it.next() {
        Some("ns") => Some(num),
        Some("us") => Some(num.saturating_mul(1_000)),
        Some("ms") => Some(num.saturating_mul(1_000_000)),
        _ => Some(num),
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct NvidiaPmonRow {
    pub gpu_idx: usize,
    pub pid: u32,
    pub is_compute: bool,
    pub is_graphics: bool,
    pub sm_pct: u32,
    pub mem_pct: u32,
    pub enc_pct: u32,
    pub dec_pct: u32,
    pub fb_bytes: u64,
}

fn parse_pmon_u32(val: &str) -> u32 {
    if val == "-" {
        0
    } else {
        val.parse::<u32>().unwrap_or(0)
    }
}

/// Parses `nvidia-smi pmon -c 1 -s um` stdout rows, detecting column positions
/// from the header line (handles newer drivers with `jpg`/`ofa` columns).
pub fn parse_nvidia_pmon(text: &str) -> Vec<NvidiaPmonRow> {
    let mut col_gpu = 0usize;
    let mut col_pid = 1usize;
    let mut col_type = 2usize;
    let mut col_sm = 3usize;
    let mut col_mem = 4usize;
    let mut col_enc = 5usize;
    let mut col_dec = 6usize;
    let mut col_fb = 7usize;

    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(header) = trimmed.strip_prefix('#') {
            let names: Vec<&str> = header.split_whitespace().collect();
            if names.contains(&"pid") && names.contains(&"fb") {
                for (i, &name) in names.iter().enumerate() {
                    match name {
                        "gpu" => col_gpu = i,
                        "pid" => col_pid = i,
                        "type" => col_type = i,
                        "sm" => col_sm = i,
                        "mem" => col_mem = i,
                        "enc" => col_enc = i,
                        "dec" => col_dec = i,
                        "fb" => col_fb = i,
                        _ => {}
                    }
                }
            }
            continue;
        }
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        let max_req = [
            col_gpu, col_pid, col_type, col_sm, col_mem, col_enc, col_dec, col_fb,
        ]
        .into_iter()
        .max()
        .unwrap_or(7);
        if cols.len() <= max_req {
            continue;
        }
        let Ok(pid) = cols[col_pid].parse::<u32>() else {
            continue;
        };
        if pid == 0 {
            continue;
        }
        let Ok(gpu_idx) = cols[col_gpu].parse::<usize>() else {
            continue;
        };
        let ty = cols[col_type];
        let is_compute = ty.contains('C');
        let is_graphics = ty.contains('G');
        let fb_mb = if cols[col_fb] == "-" {
            0
        } else {
            cols[col_fb].parse::<u64>().unwrap_or(0)
        };
        rows.push(NvidiaPmonRow {
            gpu_idx,
            pid,
            is_compute,
            is_graphics,
            sm_pct: parse_pmon_u32(cols[col_sm]).min(100),
            mem_pct: parse_pmon_u32(cols[col_mem]).min(100),
            enc_pct: parse_pmon_u32(cols[col_enc]).min(100),
            dec_pct: parse_pmon_u32(cols[col_dec]).min(100),
            fb_bytes: fb_mb.saturating_mul(1024 * 1024),
        });
    }
    rows
}

// A slow or wedged driver must not hold the sampling lock. At most one
// refresh per source can be in flight, and old readings expire independently.
pub(super) struct Snapshot<T> {
    rows: Vec<T>,
    updated: Option<Instant>,
    next: Instant,
    busy: bool,
    wake: Option<std::sync::mpsc::SyncSender<()>>,
}

pub(super) fn snapshot<T: Clone + Send + 'static>(
    cell: &'static OnceLock<Mutex<Snapshot<T>>>,
    interval: Duration,
    query: fn() -> Vec<T>,
) -> Vec<T> {
    let now = Instant::now();
    let cache = cell.get_or_init(|| {
        Mutex::new(Snapshot {
            rows: Vec::new(),
            updated: None,
            next: now,
            busy: false,
            wake: None,
        })
    });
    let Ok(mut state) = cache.lock() else {
        return Vec::new();
    };
    if !state.busy && now >= state.next {
        state.busy = true;
        state.next = now + interval;
        // Keep one sleeping worker per source. No periodic wakeups while
        // sampling is paused and no backlog when a query takes too long.
        if state.wake.is_none() {
            let (tx, rx) = std::sync::mpsc::sync_channel(1);
            if std::thread::Builder::new()
                .name("argus-nvidia".into())
                .spawn(move || {
                    while rx.recv().is_ok() {
                        let rows = query();
                        let Ok(mut state) = cache.lock() else { break };
                        let done = Instant::now();
                        if rows.is_empty() {
                            state.next = done + Duration::from_secs(5);
                        }
                        state.updated = Some(done);
                        state.rows = rows;
                        state.busy = false;
                    }
                })
                .is_ok()
            {
                state.wake = Some(tx);
            }
        }
        if !state
            .wake
            .as_ref()
            .is_some_and(|tx| tx.try_send(()).is_ok())
        {
            state.busy = false;
            state.wake = None;
        }
    }
    if state
        .updated
        .is_some_and(|at| now.saturating_duration_since(at) < Duration::from_secs(5))
    {
        state.rows.clone()
    } else {
        Vec::new()
    }
}

pub(super) fn smi(args: &[&str]) -> Option<String> {
    let out = Command::new("/usr/bin/timeout")
        .args(["-k", "1s", "3s", "nvidia-smi"])
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn cached_nvidia_pmon() -> Vec<NvidiaPmonRow> {
    static CACHE: OnceLock<Mutex<Snapshot<NvidiaPmonRow>>> = OnceLock::new();
    if !super::nvml::has_devices() || !super::hardware::any_nvidia_gpu_awake() {
        return Vec::new();
    }
    snapshot(&CACHE, SAMPLE_MIN_INTERVAL, || {
        if !super::hardware::any_nvidia_gpu_awake() {
            return Vec::new();
        }
        smi(&["pmon", "-c", "1", "-s", "um"])
            .map(|text| parse_nvidia_pmon(&text))
            .unwrap_or_default()
    })
}

fn map_engine(name: &str) -> Option<(u32, &'static str)> {
    let lower = name.to_ascii_lowercase();
    if lower == "vecs" || lower == "video-enhance" {
        Some((4, "Video Processing"))
    } else if lower.contains("video")
        || lower.contains("vcs")
        || lower.contains("media")
        || lower.contains("dec")
        || lower.contains("enc")
        || lower.contains("jpeg")
        || lower.contains("vcn")
        || lower.contains("uvd")
    {
        Some((3, "Video"))
    } else if lower.contains("vce") {
        Some((1, "Video Encode"))
    } else if lower.contains("copy") || lower.contains("bcs") || lower.contains("dma") {
        Some((2, "Copy"))
    } else if lower.contains("compute") || lower.contains("ccs") {
        Some((1, "Compute"))
    } else if lower.contains("render")
        || lower.contains("3d")
        || lower.contains("rcs")
        || lower == "gfx"
    {
        Some((0, "3D"))
    } else {
        None
    }
}

// Some drivers expose both legacy allocation and resident counters for the
// same memory region. A reported zero means zero resident bytes.
#[derive(Default)]
struct Region {
    resident: Option<u64>,
    allocated: Option<u64>,
    total: u64,
}

impl Region {
    fn bytes(&self) -> u64 {
        self.resident.or(self.allocated).unwrap_or(self.total)
    }
}

pub fn parse_process_drm_fdinfo(text: &str) -> Option<ParsedProcessFdinfo> {
    let mut pdev = None;
    let mut client_id = None;
    let mut vram = Region::default();
    let mut system = Region::default();
    let mut gtt = Region::default();
    let mut engines = Vec::new();
    let mut counters: HashMap<String, Counter> = HashMap::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        match k {
            "drm-pdev" => pdev = Some(v.to_owned()),
            "drm-client-id" => client_id = Some(v.to_owned()),
            "drm-resident-vram" | "drm-resident-vram0" | "drm-resident-local0" => {
                vram.resident = Some(parse_bytes(v))
            }
            "drm-memory-vram" | "drm-memory-local0" => vram.allocated = Some(parse_bytes(v)),
            "drm-total-vram" | "drm-total-vram0" | "drm-total-local0" => {
                vram.total = parse_bytes(v)
            }
            "drm-resident-system" | "drm-resident-system0" => {
                system.resident = Some(parse_bytes(v))
            }
            "drm-memory-system" | "drm-memory-system0" => {
                system.allocated = Some(parse_bytes(v))
            }
            "drm-total-system" | "drm-total-system0" => system.total = parse_bytes(v),
            "drm-resident-gtt" => gtt.resident = Some(parse_bytes(v)),
            "drm-memory-gtt" => gtt.allocated = Some(parse_bytes(v)),
            "drm-total-gtt" => gtt.total = parse_bytes(v),
            _ => {
                for prefix in [
                    "drm-engine-capacity-",
                    "drm-total-cycles-",
                    "drm-cycles-",
                    "drm-engine-",
                ] {
                    let Some(name) = k.strip_prefix(prefix) else {
                        continue;
                    };
                    let Some((node, label)) = map_engine(name) else {
                        break;
                    };
                    let counter = counters.entry(name.to_owned()).or_default();
                    match prefix {
                        "drm-engine-capacity-" => counter.capacity = v.parse().ok(),
                        "drm-total-cycles-" => counter.total = v.parse().ok(),
                        "drm-cycles-" => counter.busy = v.parse().ok(),
                        _ => {
                            if let Some(ns) = parse_time_ns(v) {
                                counter.ns = Some(ns);
                                engines.push((node, label, ns));
                            }
                        }
                    }
                    break;
                }
            }
        }
    }
    Some(ParsedProcessFdinfo {
        pdev: pdev?,
        client_id: client_id?,
        dedicated: vram.bytes(),
        shared: system.bytes().saturating_add(gtt.bytes()),
        counters,
        engines,
    })
}

pub(super) fn global_monitor() -> bool {
    std::env::var("ARGUS_GPU_MONITOR").as_deref() == Ok("global")
}

pub(super) const LABELS: [&str; 5] = ["3D", "Compute", "Copy", "Video", "Video Processing"];
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct Counter {
    busy: Option<u64>,
    total: Option<u64>,
    ns: Option<u64>,
    capacity: Option<u64>,
}
pub(super) type Counters = HashMap<String, Counter>;
type Rates = HashMap<String, f64>;

// Keep distinct hardware classes separate until after client aggregation.
fn accumulate(rates: &mut Rates, prev: &Counters, cur: &mut Counters, dt: f64) {
    for (name, c) in cur {
        let Some(p) = prev.get(name) else { continue };
        if p.capacity != c.capacity {
            continue;
        }
        let capacity = c.capacity.unwrap_or(1);
        if capacity == 0 {
            continue;
        }
        let (active, total) = match (p.busy, c.busy, p.total, c.total) {
            (Some(a), Some(b), Some(x), Some(y)) => {
                if b < a || y <= x {
                    // Transient out-of-order dip: keep baseline. Genuine reset/wrap (dropped below half): adopt new baseline.
                    if y >= x / 2 {
                        *c = p.clone();
                    }
                    continue;
                }
                ((b - a) as f64, (y - x) as f64)
            }
            _ => match (p.ns, c.ns) {
                (Some(a), Some(b)) if b >= a && dt > 0.0 => ((b - a) as f64, dt),
                (Some(a), Some(b)) => {
                    if b >= a / 2 {
                        *c = p.clone();
                    }
                    continue;
                }
                _ => continue,
            },
        };
        *rates.entry(name.clone()).or_default() += 100.0 * active / total / capacity as f64;
    }
}
fn percentages(rates: &Rates) -> [f32; 5] {
    let mut out = [0f32; 5];
    for (name, v) in rates {
        if let Some((idx, _)) = map_engine(name) {
            let slot = &mut out[idx as usize];
            *slot = slot.max(v.min(100.0) as f32);
        }
    }
    out
}
struct Client {
    pid: u32,
    data: ParsedProcessFdinfo,
}
struct SnapshotDrm {
    at: Instant,
    clients: Vec<Client>,
}
fn drm_snapshot() -> Arc<SnapshotDrm> {
    static CACHE: Mutex<Option<Arc<SnapshotDrm>>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(last) = cache.as_ref()
        && last.at.elapsed() < Duration::from_millis(500)
    {
        return last.clone();
    }
    let mut snapshot = SnapshotDrm {
        at: Instant::now(),
        clients: Vec::new(),
    };
    let mut seen = HashSet::new();
    if let Ok(procs) = fs::read_dir("/proc") {
        for proc_entry in procs.flatten() {
            let name = proc_entry.file_name();
            let Some(pid_str) = name.to_str() else {
                continue;
            };
            if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(pid) = pid_str.parse::<u32>() else {
                continue;
            };
            let Ok(fds) = fs::read_dir(proc_entry.path().join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                let Ok(target) = fs::read_link(fd.path()) else {
                    continue;
                };
                let s = target.to_string_lossy();
                if !(s.starts_with("/dev/dri/renderD") || s.starts_with("/dev/dri/card")) {
                    continue;
                }
                let fdinfo_path = proc_entry.path().join("fdinfo").join(fd.file_name());
                let Ok(text) = fs::read_to_string(fdinfo_path) else {
                    continue;
                };
                let Some(parsed) = parse_process_drm_fdinfo(&text) else {
                    continue;
                };

                if seen.insert((pid, parsed.pdev.clone(), parsed.client_id.clone())) {
                    snapshot.clients.push(Client { pid, data: parsed });
                }
            }
        }
    }
    let result = Arc::new(snapshot);
    *cache = Some(result.clone());
    result
}

pub(super) type Devices = HashMap<(String, String), Counters>;
pub(super) type DeviceSample = (HashMap<String, (u64, u64)>, HashMap<String, [f32; 5]>);
pub(super) fn sample_devices(
    slots: &HashSet<String>,
    prev: &mut Devices,
    prev_at: &mut Option<Instant>,
) -> Option<DeviceSample> {
    let mut mem = HashMap::new();
    let mut rates = HashMap::new();
    let mut next = Devices::new();
    if slots.is_empty() {
        *prev = next;
        *prev_at = None;
        return Some((mem, HashMap::new()));
    }
    let snap = drm_snapshot();
    if *prev_at == Some(snap.at) {
        return None;
    }
    let dt = prev_at
        .map(|old| snap.at.saturating_duration_since(old).as_nanos() as f64)
        .filter(|&d| d > 1_000_000.0);
    *prev_at = Some(snap.at);
    for client in &snap.clients {
        let d = &client.data;
        if !slots.contains(&d.pdev) {
            continue;
        }
        let key = (d.pdev.clone(), d.client_id.clone());
        if next.contains_key(&key) {
            continue;
        }
        let entry = mem.entry(d.pdev.clone()).or_insert((0u64, 0u64));
        entry.0 = entry.0.saturating_add(d.dedicated);
        entry.1 = entry.1.saturating_add(d.shared);
        let mut cur = d.counters.clone();
        if let (Some(old), Some(dt)) = (prev.get(&key), dt) {
            accumulate(rates.entry(d.pdev.clone()).or_default(), old, &mut cur, dt);
        }
        next.insert(key, cur);
    }
    *prev = next;
    Some((
        mem,
        rates
            .into_iter()
            .filter(|(_, r): &(_, Rates)| !r.is_empty())
            .map(|(s, r)| (s, percentages(&r)))
            .collect(),
    ))
}

pub struct LinuxGpuSource {
    adapters: GpuAdapters,
    unknown: HashSet<u64>,
    slot_map: HashMap<String, (u64, bool)>,
    prev_engines: HashMap<(u32, u64, String), Counters>,
    prev_snapshot_at: Option<Instant>,
    last_sample_at: Option<Instant>,
    cached: HashMap<u32, ProcessGpu>,
}

impl LinuxGpuSource {
    pub fn new(adapters: GpuAdapters) -> Self {
        Self {
            adapters,
            unknown: HashSet::new(),
            slot_map: super::hardware::drm_pci_slot_map(),
            prev_engines: HashMap::new(),
            prev_snapshot_at: None,
            last_sample_at: None,
            cached: HashMap::new(),
        }
    }
}

impl GpuSource for LinuxGpuSource {
    fn sample(&mut self) -> HashMap<u32, ProcessGpu> {
        let now = Instant::now();
        if let Some(last) = self.last_sample_at
            && now.saturating_duration_since(last) < SAMPLE_MIN_INTERVAL
        {
            return self.cached.clone();
        }
        self.last_sample_at = Some(now);

        if self.slot_map.is_empty() {
            self.slot_map = super::hardware::drm_pci_slot_map();
        }
        let has_nvidia_driver = super::nvml::has_devices();
        if self.slot_map.is_empty() && !has_nvidia_driver {
            self.cached.clear();
            return HashMap::new();
        }

        let snap = drm_snapshot();
        if self.prev_snapshot_at == Some(snap.at) {
            return self.cached.clone();
        }
        let dt_ns = self
            .prev_snapshot_at
            .map(|last| snap.at.saturating_duration_since(last).as_nanos() as f64)
            .filter(|&d| d > 1_000_000.0);
        self.prev_snapshot_at = Some(snap.at);

        let mapping = super::hardware::nvidia_luids();
        let mut nv_resident = HashSet::new();
        let mut proc_mem: HashMap<u32, (u64, u64)> = HashMap::new();
        let mut cur_engines = HashMap::new();
        for client in &snap.clients {
            let pid = client.pid;
            let parsed = &client.data;
            let Some(&(luid, _)) = self.slot_map.get(&parsed.pdev) else {
                continue;
            };
            let nv = mapping.values().any(|&id| id == luid);
            if nv && parsed.dedicated > 0 {
                nv_resident.insert((pid, luid));
            }
            let mem = proc_mem.entry(pid).or_default();
            mem.0 = mem.0.saturating_add(parsed.dedicated);
            mem.1 = mem.1.saturating_add(parsed.shared);
            if !nv {
                cur_engines.insert(
                    (pid, luid, parsed.client_id.clone()),
                    parsed.counters.clone(),
                );
            }
        }
        let mut out: HashMap<u32, ProcessGpu> = HashMap::new();

        for (pid, (ded, shared)) in proc_mem {
            if ded > 0 || shared > 0 {
                let row = out.entry(pid).or_default();
                row.dedicated = (ded > 0).then_some(ded);
                row.shared = (shared > 0).then_some(shared);
            }
        }

        let mut rates = HashMap::new();
        if let Some(dt) = dt_ns {
            for (key, cur) in &mut cur_engines {
                if let Some(prev) = self.prev_engines.get(key) {
                    accumulate(rates.entry((key.0, key.1)).or_default(), prev, cur, dt);
                }
            }
        }
        self.prev_engines = cur_engines;
        for ((pid, luid), usage) in rates {
            for (idx, util) in percentages(&usage).into_iter().enumerate() {
                let node = idx as u32;
                let label = LABELS[idx];
                if util <= 0.0 {
                    continue;
                }
                let row = out.entry(pid).or_default();
                let engine_name: Arc<str> = Arc::from(label);
                if util > row.util {
                    row.util = util;
                    row.engine = Some((luid, engine_name.clone()));
                }
                row.engines.push(ProcessGpuEngine {
                    luid,
                    physical: 0,
                    node,
                    name: engine_name,
                    util,
                });
            }
        }

        for nv in cached_nvidia_pmon() {
            let Some(&luid) = mapping.get(&nv.gpu_idx) else {
                continue;
            };
            let row = out.entry(nv.pid).or_default();
            if nv.fb_bytes > 0 && !nv_resident.contains(&(nv.pid, luid)) {
                row.dedicated = Some(row.dedicated.unwrap_or(0).saturating_add(nv.fb_bytes));
            }
            // pmon reports SM activity once, even for mixed graphics/compute clients.
            let engines_to_add = [
                (0, "SM", nv.sm_pct as f32),
                (1, "Video Encode", nv.enc_pct as f32),
                (2, "Video Decode", nv.dec_pct as f32),
            ];
            for (node, label, pct) in engines_to_add {
                if pct <= 0.0 {
                    continue;
                }
                let engine_name: Arc<str> = Arc::from(label);
                if pct > row.util {
                    row.util = pct;
                    row.engine = Some((luid, engine_name.clone()));
                }
                row.engines.push(ProcessGpuEngine {
                    luid,
                    physical: 0,
                    node,
                    name: engine_name,
                    util: pct,
                });
            }
        }
        self.cached = out.clone();
        out
    }

    fn reading_started(&self) -> Option<Instant> {
        self.last_sample_at
    }

    fn memory_available(&self) -> [bool; 2] {
        if self.adapters.listed.is_empty() && self.slot_map.is_empty() {
            return [false, false];
        }
        let has_dedicated = self
            .adapters
            .listed
            .values()
            .any(|l| *l == GpuMemoryLayout::Discrete);
        let nvidia = super::hardware::nvidia_luids();
        let has_shared = self
            .adapters
            .listed
            .iter()
            .any(|(luid, l)| *l == GpuMemoryLayout::Unified || !nvidia.values().any(|v| v == luid));
        [has_dedicated, has_shared]
    }

    fn unknown_adapters(&self) -> &HashSet<u64> {
        &self.unknown
    }

    fn set_adapters(&mut self, adapters: GpuAdapters) {
        self.prev_engines.clear();
        self.cached.clear();
        self.last_sample_at = None;
        self.adapters = adapters;
        self.slot_map = super::hardware::drm_pci_slot_map();
    }

    fn from_adapters(adapters: GpuAdapters) -> Option<Self> {
        Some(Self::new(adapters))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counters(text: &str) -> Counters {
        parse_process_drm_fdinfo(&format!("drm-client-id: 1\ndrm-pdev: 0000:00:02.0\n{text}"))
            .unwrap()
            .counters
    }

    #[test]
    fn xe_cycles_prefer_gpu_time_and_ignore_capacity_as_activity() {
        let mut a = counters(
            "drm-cycles-rcs: 31689681\ndrm-total-cycles-rcs: 24409164574\ndrm-engine-rcs: 0 ns",
        );
        let mut b = counters(
            "drm-total-cycles-rcs: 24658769832\ndrm-cycles-rcs: 172368568\ndrm-engine-rcs: 1 ns",
        );
        let mut rates = Rates::new();
        accumulate(&mut rates, &a, &mut b, 1e9);
        assert!((percentages(&rates)[0] - 56.36).abs() < 0.01);
        let mut none = Rates::new();
        accumulate(&mut none, &b, &mut a, 1e9);
        assert!(none.is_empty());
        assert_eq!(a, b);
        let mut c =
            counters("drm-engine-capacity-vcs: 2\ndrm-cycles-vcs: 100\ndrm-total-cycles-vcs: 200");
        let old =
            counters("drm-engine-capacity-vcs: 2\ndrm-cycles-vcs: 0\ndrm-total-cycles-vcs: 0");
        accumulate(&mut rates, &old, &mut c, 1e9);
        assert_eq!(percentages(&rates)[3], 25.);
    }

    #[test]
    fn i915_aggregate_and_amd_parallel_media() {
        let mut rates = Rates::new();
        for ns in [350000000, 400000000] {
            let mut c = counters(&format!("drm-engine-render: {ns} ns"));
            accumulate(
                &mut rates,
                &counters("drm-engine-render: 0 ns"),
                &mut c,
                1e9,
            );
        }
        assert_eq!(percentages(&rates)[0], 75.);
        let old = counters("drm-engine-enc: 0 ns\ndrm-engine-dec: 0 ns\ndrm-engine-dma: 0 ns");
        let mut cur =
            counters("drm-engine-enc: 700 ms\ndrm-engine-dec: 500 ms\ndrm-engine-dma: 1100 ms");
        let mut rates = Rates::new();
        accumulate(&mut rates, &old, &mut cur, 1e9);
        assert_eq!(percentages(&rates), [0., 0., 100., 70., 0.]);
    }

    #[test]
    fn parses_xe_and_amdgpu_fdinfo() {
        let xe = "\
pos:\t0
drm-driver:\txe
drm-client-id:\t42
drm-pdev:\t0000:00:02.0
drm-total-system:\t128 MiB
drm-resident-system:\t64 MiB
drm-engine-render:\t1234567 ns
drm-engine-video:\t500 us
";
        let parsed = parse_process_drm_fdinfo(xe).unwrap();
        assert_eq!(parsed.pdev, "0000:00:02.0");
        assert_eq!(parsed.client_id, "42");
        assert_eq!(parsed.dedicated, 0);
        assert_eq!(parsed.shared, 64 * 1024 * 1024);
        assert_eq!(
            parsed.engines,
            vec![(0, "3D", 1_234_567), (3, "Video", 500_000)]
        );

        let amd = "\
drm-driver:\tamdgpu
drm-client-id:\t7
drm-pdev:\t0000:03:00.0
drm-memory-vram:\t256 MiB
drm-memory-gtt:\t32 MiB
drm-engine-gfx:\t9000000 ns
drm-engine-compute:\t4000000 ns
drm-engine-dma:\t2000000 ns
drm-engine-dec:\t1000000 ns
";
        let parsed_amd = parse_process_drm_fdinfo(amd).unwrap();
        assert_eq!(parsed_amd.dedicated, 256 * 1024 * 1024);
        assert_eq!(parsed_amd.shared, 32 * 1024 * 1024);
        assert_eq!(
            parsed_amd.engines,
            vec![
                (0, "3D", 9_000_000),
                (1, "Compute", 4_000_000),
                (2, "Copy", 2_000_000),
                (3, "Video", 1_000_000),
            ]
        );
    }

    #[test]
    fn snapshot_expires_and_does_not_wait_for_refresh() {
        static CACHE: OnceLock<Mutex<Snapshot<u32>>> = OnceLock::new();
        static GATE: std::sync::Barrier = std::sync::Barrier::new(2);
        let interval = Duration::from_secs(60);
        assert!(
            snapshot(&CACHE, interval, || {
                GATE.wait();
                vec![1]
            })
            .is_empty()
        );
        assert!(snapshot(&CACHE, interval, || panic!()).is_empty());
        GATE.wait();
        for _ in 0..100 {
            if !CACHE.get().unwrap().lock().unwrap().busy {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(snapshot(&CACHE, interval, Vec::new), vec![1]);
        CACHE.get().unwrap().lock().unwrap().updated =
            Some(Instant::now() - Duration::from_secs(6));
        assert!(snapshot(&CACHE, interval, Vec::new).is_empty());
    }

    #[test]
    fn parses_nvidia_pmon_output() {
        let sample = "\
# gpu        pid  type    sm   mem   enc   dec    fb  ccpm    command
# Idx          #   C/G     %     %     %     %    MB    MB    name
    0       1234     G    28    12     0     5   512     0    kwin_wayland
    0       5678     C     -     -     -     -   256     0    python3
";
        let rows = parse_nvidia_pmon(sample);
        assert_eq!(
            rows,
            vec![
                NvidiaPmonRow {
                    gpu_idx: 0,
                    pid: 1234,
                    is_compute: false,
                    is_graphics: true,
                    sm_pct: 28,
                    mem_pct: 12,
                    enc_pct: 0,
                    dec_pct: 5,
                    fb_bytes: 512 * 1024 * 1024,
                },
                NvidiaPmonRow {
                    gpu_idx: 0,
                    pid: 5678,
                    is_compute: true,
                    is_graphics: false,
                    sm_pct: 0,
                    mem_pct: 0,
                    enc_pct: 0,
                    dec_pct: 0,
                    fb_bytes: 256 * 1024 * 1024,
                },
            ]
        );
    }

    #[test]
    fn parses_blackwell_driver_620_nvidia_pmon_with_jpg_ofa_columns() {
        let sample = "\
# gpu         pid   type     sm    mem    enc    dec    jpg    ofa     fb   ccpm    command
# Idx           #    C/G      %      %      %      %      %      %     MB     MB    name
    0        4321      C     64     22      0      0      0      0   4096      0    python3
    1        8765    C+G     30     10      5     12      0      0   1024      0    blender
";
        let rows = parse_nvidia_pmon(sample);
        assert_eq!(
            rows,
            vec![
                NvidiaPmonRow {
                    gpu_idx: 0,
                    pid: 4321,
                    is_compute: true,
                    is_graphics: false,
                    sm_pct: 64,
                    mem_pct: 22,
                    enc_pct: 0,
                    dec_pct: 0,
                    fb_bytes: 4096 * 1024 * 1024,
                },
                NvidiaPmonRow {
                    gpu_idx: 1,
                    pid: 8765,
                    is_compute: true,
                    is_graphics: true,
                    sm_pct: 30,
                    mem_pct: 10,
                    enc_pct: 5,
                    dec_pct: 12,
                    fb_bytes: 1024 * 1024 * 1024,
                },
            ]
        );
    }

    #[test]
    fn accumulate_recovers_after_counter_reset_or_wrap() {
        let mut prev = Counters::new();
        prev.insert(
            "render".to_owned(),
            Counter {
                busy: Some(1_000),
                total: Some(2_000),
                ns: None,
                capacity: Some(1),
            },
        );
        let mut cur_reset = Counters::new();
        cur_reset.insert(
            "render".to_owned(),
            Counter {
                busy: Some(100),
                total: Some(500),
                ns: None,
                capacity: Some(1),
            },
        );
        let mut rates = Rates::new();
        accumulate(&mut rates, &prev, &mut cur_reset, 1_000_000_000.0);
        assert!(rates.is_empty());
        // Must keep the new reset baseline rather than restoring the old high counter.
        assert_eq!(cur_reset["render"].busy, Some(100));
        assert_eq!(cur_reset["render"].total, Some(500));

        let mut cur_next = Counters::new();
        cur_next.insert(
            "render".to_owned(),
            Counter {
                busy: Some(350),
                total: Some(1_000),
                ns: None,
                capacity: Some(1),
            },
        );
        accumulate(&mut rates, &cur_reset, &mut cur_next, 1_000_000_000.0);
        assert!((rates["render"] - 50.0).abs() < 0.01);

        // Also test ns-based counter reset recovery.
        let mut prev_ns = Counters::new();
        prev_ns.insert(
            "gfx".to_owned(),
            Counter {
                busy: None,
                total: None,
                ns: Some(5_000_000),
                capacity: Some(1),
            },
        );
        let mut cur_ns_reset = Counters::new();
        cur_ns_reset.insert(
            "gfx".to_owned(),
            Counter {
                busy: None,
                total: None,
                ns: Some(1_000_000),
                capacity: Some(1),
            },
        );
        let mut rates_ns = Rates::new();
        accumulate(&mut rates_ns, &prev_ns, &mut cur_ns_reset, 1_000_000_000.0);
        assert!(rates_ns.is_empty());
        assert_eq!(cur_ns_reset["gfx"].ns, Some(1_000_000));
    }

    #[test]
    fn parses_i915_local0_and_legacy_amd_engines() {
        let i915 = "\
drm-driver:\ti915
drm-client-id:\t9
drm-pdev:\t0000:03:00.0
drm-resident-local0:\t512 MiB
drm-memory-system0:\t64 MiB
";
        let parsed = parse_process_drm_fdinfo(i915).unwrap();
        assert_eq!(parsed.dedicated, 512 * 1024 * 1024);
        assert_eq!(parsed.shared, 64 * 1024 * 1024);

        assert_eq!(map_engine("uvd"), Some((3, "Video")));
        assert_eq!(map_engine("vce"), Some((1, "Video Encode")));
    }
}
