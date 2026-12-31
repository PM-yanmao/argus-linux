//! Linux per-process GPU attribution from `/proc/<pid>/fdinfo/*` DRM counters.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::collector::GpuSource;
use crate::gpu_process::{GpuAdapters, ProcessGpu, ProcessGpuEngine};

const SAMPLE_MIN_INTERVAL: Duration = Duration::from_millis(1500);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedProcessFdinfo {
    pub pdev: String,
    pub client_id: String,
    pub dedicated: u64,
    pub shared: u64,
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
            if names.iter().any(|&n| n == "pid") && names.iter().any(|&n| n == "fb") {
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
        let max_req = [col_gpu, col_pid, col_type, col_sm, col_mem, col_enc, col_dec, col_fb]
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
        let gpu_idx = cols[col_gpu].parse::<usize>().unwrap_or(0);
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

fn query_nvidia_pmon() -> Vec<NvidiaPmonRow> {
    if !Path::new("/proc/driver/nvidia/version").exists() {
        return Vec::new();
    }
    let Ok(out) = Command::new("nvidia-smi")
        .args(["pmon", "-c", "1", "-s", "um"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_nvidia_pmon(&String::from_utf8_lossy(&out.stdout))
}

pub(crate) fn cached_nvidia_pmon() -> Vec<NvidiaPmonRow> {
    if !Path::new("/proc/driver/nvidia/version").exists() {
        return Vec::new();
    }
    static PMON_CACHE: OnceLock<Mutex<(Instant, Vec<NvidiaPmonRow>)>> = OnceLock::new();
    let now = Instant::now();
    let cache = PMON_CACHE.get_or_init(|| {
        Mutex::new((
            now.checked_sub(SAMPLE_MIN_INTERVAL).unwrap_or(now),
            Vec::new(),
        ))
    });
    if let Ok(mut guard) = cache.lock() {
        if now.saturating_duration_since(guard.0) >= SAMPLE_MIN_INTERVAL {
            guard.1 = query_nvidia_pmon();
            guard.0 = now;
        }
        return guard.1.clone();
    }
    Vec::new()
}

fn map_engine(name: &str) -> Option<(u32, &'static str)> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("video")
        || lower.contains("vcs")
        || lower.contains("vecs")
        || lower.contains("media")
        || lower.contains("dec")
        || lower.contains("enc")
        || lower.contains("jpeg")
        || lower.contains("vcn")
    {
        Some((3, "Video"))
    } else if lower.contains("copy") || lower.contains("bcs") || lower.contains("dma") {
        Some((2, "Copy"))
    } else if lower.contains("compute") || lower.contains("ccs") {
        Some((1, "Compute"))
    } else if lower.contains("render") || lower.contains("3d") || lower.contains("rcs") || lower == "gfx" {
        Some((0, "3D"))
    } else {
        None
    }
}

pub fn parse_process_drm_fdinfo(text: &str) -> Option<ParsedProcessFdinfo> {
    let mut pdev = None;
    let mut client_id = None;
    let mut vram = 0u64;
    let mut total_vram = 0u64;
    let mut sys_mem = 0u64;
    let mut total_sys = 0u64;
    let mut engines = Vec::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        match k {
            "drm-pdev" => pdev = Some(v.to_owned()),
            "drm-client-id" => client_id = Some(v.to_owned()),
            "drm-resident-vram" | "drm-resident-vram0" | "drm-memory-vram" => {
                vram = vram.saturating_add(parse_bytes(v));
            }
            "drm-total-vram" | "drm-total-vram0" => {
                total_vram = total_vram.saturating_add(parse_bytes(v));
            }
            "drm-resident-system"
            | "drm-resident-system0"
            | "drm-resident-gtt"
            | "drm-memory-gtt" => {
                sys_mem = sys_mem.saturating_add(parse_bytes(v));
            }
            "drm-total-system" | "drm-total-system0" | "drm-total-gtt" => {
                total_sys = total_sys.saturating_add(parse_bytes(v));
            }
            _ => {
                if let Some(eng_name) = k.strip_prefix("drm-engine-")
                    && let Some((node, label)) = map_engine(eng_name)
                    && let Some(ns) = parse_time_ns(v)
                {
                    engines.push((node, label, ns));
                }
            }
        }
    }
    Some(ParsedProcessFdinfo {
        pdev: pdev?,
        client_id: client_id?,
        dedicated: if vram > 0 { vram } else { total_vram },
        shared: if sys_mem > 0 { sys_mem } else { total_sys },
        engines,
    })
}

pub struct LinuxGpuSource {
    adapters: GpuAdapters,
    unknown: HashSet<u64>,
    slot_map: HashMap<String, (u64, bool)>,
    prev_engines: HashMap<(u32, u64, u32), u64>,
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
        let dt_ns = self
            .last_sample_at
            .map(|last| now.saturating_duration_since(last).as_nanos() as f64)
            .filter(|&d| d > 1_000_000.0);
        self.last_sample_at = Some(now);

        if self.slot_map.is_empty() {
            self.slot_map = super::hardware::drm_pci_slot_map();
        }
        let has_nvidia_driver = Path::new("/proc/driver/nvidia/version").exists();
        if self.slot_map.is_empty() && !has_nvidia_driver {
            self.cached.clear();
            return HashMap::new();
        }

        let mut seen_clients: HashSet<(u32, String, String)> = HashSet::new();
        let mut proc_mem: HashMap<u32, (u64, u64)> = HashMap::new();
        let mut cur_engines: HashMap<(u32, u64, u32), (&'static str, u64)> = HashMap::new();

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
                    let Some(&(luid, _is_unified)) = self.slot_map.get(&parsed.pdev) else {
                        continue;
                    };
                    if !seen_clients.insert((pid, parsed.pdev, parsed.client_id)) {
                        continue;
                    }
                    let mem = proc_mem.entry(pid).or_insert((0, 0));
                    mem.0 = mem.0.saturating_add(parsed.dedicated);
                    mem.1 = mem.1.saturating_add(parsed.shared);
                    for (node, label, ns) in parsed.engines {
                        let entry = cur_engines.entry((pid, luid, node)).or_insert((label, 0));
                        entry.1 = entry.1.saturating_add(ns);
                    }
                }
            }
        }

        let mut next_prev = HashMap::with_capacity(cur_engines.len());
        let mut out: HashMap<u32, ProcessGpu> = HashMap::new();

        for (pid, (ded, shared)) in proc_mem {
            if ded > 0 || shared > 0 {
                let row = out.entry(pid).or_default();
                row.dedicated = (ded > 0).then_some(ded);
                row.shared = (shared > 0).then_some(shared);
            }
        }

        for ((pid, luid, node), (label, cur_ns)) in cur_engines {
            next_prev.insert((pid, luid, node), cur_ns);
            let Some(dt) = dt_ns else { continue };
            let Some(&prev_ns) = self.prev_engines.get(&(pid, luid, node)) else {
                continue;
            };
            let Some(delta_ns) = cur_ns.checked_sub(prev_ns) else {
                continue;
            };
            let util = ((delta_ns as f64 / dt) * 100.0).clamp(0.0, 100.0) as f32;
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

        let discrete_luids: Vec<u64> = self
            .adapters
            .listed
            .iter()
            .filter(|(_, layout)| matches!(layout, crate::gpu_process::GpuMemoryLayout::Discrete))
            .map(|(luid, _)| *luid)
            .collect();
        let nv_luid = discrete_luids
            .first()
            .copied()
            .or_else(|| self.slot_map.values().next().map(|(luid, _)| *luid))
            .unwrap_or(0);
        for nv in cached_nvidia_pmon() {
            let luid = discrete_luids.get(nv.gpu_idx).copied().unwrap_or(nv_luid);
            let row = out.entry(nv.pid).or_default();
            if nv.fb_bytes > 0 {
                row.dedicated = Some(row.dedicated.unwrap_or(0).saturating_add(nv.fb_bytes));
            }
            let mut engines_to_add: Vec<(u32, &'static str, f32)> = Vec::with_capacity(5);
            if nv.is_compute && !nv.is_graphics {
                engines_to_add.push((1, "CUDA", nv.sm_pct as f32));
            } else if nv.is_compute && nv.is_graphics {
                engines_to_add.push((0, "3D", nv.sm_pct as f32));
                engines_to_add.push((1, "CUDA", nv.sm_pct as f32));
            } else {
                engines_to_add.push((0, "3D", nv.sm_pct as f32));
            }
            engines_to_add.push((2, "Copy", nv.mem_pct as f32));
            engines_to_add.push((3, "Video Encode", nv.enc_pct as f32));
            engines_to_add.push((4, "Video Decode", nv.dec_pct as f32));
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

        self.prev_engines = next_prev;
        self.cached = out.clone();
        out
    }

    fn reading_started(&self) -> Option<Instant> {
        self.last_sample_at
    }

    fn memory_available(&self) -> [bool; 2] {
        if self.adapters.listed.is_empty() && self.slot_map.is_empty() {
            [false, false]
        } else {
            [true, true]
        }
    }

    fn unknown_adapters(&self) -> &HashSet<u64> {
        &self.unknown
    }

    fn set_adapters(&mut self, adapters: GpuAdapters) {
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
}
