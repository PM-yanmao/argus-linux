//! Linux system-wide telemetry from `/proc/stat`, `/proc/meminfo`, and `/proc/uptime`.

use std::fs;
use std::time::Instant;

use crate::sessions::LogonSession;
use crate::system::{CompressionStore, PageFileUsage, SystemStats};
use crate::collector::SystemSource;

#[derive(Debug, Clone, Copy, Default)]
pub struct CpuTimes {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl CpuTimes {
    pub fn total(self) -> u64 {
        self.user
            .saturating_add(self.nice)
            .saturating_add(self.system)
            .saturating_add(self.idle)
            .saturating_add(self.iowait)
            .saturating_add(self.irq)
            .saturating_add(self.softirq)
            .saturating_add(self.steal)
    }

    pub fn idle_total(self) -> u64 {
        self.idle.saturating_add(self.iowait)
    }

    pub fn kernel_total(self) -> u64 {
        self.system
            .saturating_add(self.irq)
            .saturating_add(self.softirq)
    }

    /// Returns `(total_pct, kernel_pct)` over the interval from `prev` to `self`.
    pub fn pct_since(self, prev: Self) -> Option<(f32, f32)> {
        let dt = self.total().checked_sub(prev.total())?;
        if dt == 0 {
            return None;
        }
        let di = self.idle_total().saturating_sub(prev.idle_total()).min(dt);
        let dk = self.kernel_total().saturating_sub(prev.kernel_total()).min(dt);
        let busy = dt.saturating_sub(di);
        let total_pct = (busy as f64 / dt as f64 * 100.0).clamp(0.0, 100.0) as f32;
        let kernel_pct = (dk as f64 / dt as f64 * 100.0).clamp(0.0, total_pct as f64) as f32;
        Some((total_pct, kernel_pct))
    }
}

#[derive(Debug, Default)]
pub struct ParsedStat {
    pub total: CpuTimes,
    pub cores: Vec<CpuTimes>,
    pub btime_secs: u64,
    pub procs_running: u32,
}

pub fn parse_proc_stat(text: &str) -> ParsedStat {
    let mut parsed = ParsedStat::default();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("cpu ") {
            if let Some(times) = parse_cpu_fields(rest) {
                parsed.total = times;
            }
        } else if let Some(rest) = line.strip_prefix("cpu") {
            if let Some((idx_str, fields)) = rest.split_once(' ')
                && !idx_str.is_empty()
                && idx_str.bytes().all(|b| b.is_ascii_digit())
                && let Some(times) = parse_cpu_fields(fields)
            {
                parsed.cores.push(times);
            }
        } else if let Some(rest) = line.strip_prefix("btime ") {
            parsed.btime_secs = rest.trim().parse().unwrap_or(0);
        } else if let Some(rest) = line.strip_prefix("procs_running ") {
            parsed.procs_running = rest.trim().parse().unwrap_or(0);
        }
    }
    parsed
}

fn parse_cpu_fields(fields: &str) -> Option<CpuTimes> {
    let mut it = fields.split_whitespace().filter_map(|s| s.parse::<u64>().ok());
    Some(CpuTimes {
        user: it.next()?,
        nice: it.next()?,
        system: it.next()?,
        idle: it.next()?,
        iowait: it.next().unwrap_or(0),
        irq: it.next().unwrap_or(0),
        softirq: it.next().unwrap_or(0),
        steal: it.next().unwrap_or(0),
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ParsedMeminfo {
    pub mem_total: u64,
    pub mem_free: u64,
    pub mem_available: u64,
    pub buffers: u64,
    pub cached: u64,
    pub sreclaimable: u64,
    pub sunreclaim: u64,
    pub shmem: u64,
    pub slab: u64,
    pub dirty: u64,
    pub writeback: u64,
    pub swap_total: u64,
    pub swap_free: u64,
    pub committed_as: u64,
    pub commit_limit: u64,
}

pub fn parse_proc_meminfo(text: &str) -> ParsedMeminfo {
    let mut info = ParsedMeminfo::default();
    for line in text.lines() {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let kb = rest
            .split_whitespace()
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let bytes = kb.saturating_mul(1024);
        match key {
            "MemTotal" => info.mem_total = bytes,
            "MemFree" => info.mem_free = bytes,
            "MemAvailable" => info.mem_available = bytes,
            "Buffers" => info.buffers = bytes,
            "Cached" => info.cached = bytes,
            "SReclaimable" => info.sreclaimable = bytes,
            "SUnreclaim" => info.sunreclaim = bytes,
            "Shmem" => info.shmem = bytes,
            "Slab" => info.slab = bytes,
            "Dirty" => info.dirty = bytes,
            "Writeback" => info.writeback = bytes,
            "SwapTotal" => info.swap_total = bytes,
            "SwapFree" => info.swap_free = bytes,
            "Committed_AS" => info.committed_as = bytes,
            "CommitLimit" => info.commit_limit = bytes,
            _ => {}
        }
    }
    info
}

pub fn read_boot_time_secs() -> u64 {
    fs::read_to_string("/proc/stat")
        .ok()
        .map(|s| parse_proc_stat(&s).btime_secs)
        .unwrap_or(0)
}

pub fn read_uptime_ms() -> u64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map(|secs| (secs * 1000.0).max(0.0) as u64)
        .unwrap_or(0)
}

pub struct LinuxSystemSource {
    prev_stat: Option<ParsedStat>,
    prev_at: Option<Instant>,
    logical_cpus: u32,
    btime_secs: u64,
    commit_peak: u64,
    swap_peak: u64,
    last_idle_fraction: Option<f64>,
    cached_sessions: Vec<LogonSession>,
}

impl LinuxSystemSource {
    pub fn new() -> Self {
        let initial = fs::read_to_string("/proc/stat")
            .ok()
            .map(|s| parse_proc_stat(&s));
        let logical_cpus = initial
            .as_ref()
            .map(|s| s.cores.len() as u32)
            .filter(|&n| n > 0)
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get() as u32)
                    .unwrap_or(1)
            });
        let btime_secs = initial.as_ref().map(|s| s.btime_secs).unwrap_or(0);
        let session = current_session();
        Self {
            prev_stat: initial,
            prev_at: Some(Instant::now()),
            logical_cpus,
            btime_secs,
            commit_peak: 0,
            swap_peak: 0,
            last_idle_fraction: None,
            cached_sessions: session.into_iter().collect(),
        }
    }

    pub fn btime_secs(&self) -> u64 {
        self.btime_secs
    }
}

impl Default for LinuxSystemSource {
    fn default() -> Self {
        Self::new()
    }
}

fn current_session() -> Option<LogonSession> {
    let user = std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .unwrap_or_else(|_| "user".into());
    Some(LogonSession {
        id: 1,
        user: user.into(),
        ..Default::default()
    })
}

impl SystemSource for LinuxSystemSource {
    fn sample(&mut self) -> SystemStats {
        let now = Instant::now();
        let mut stats = SystemStats {
            logical_cpus: self.logical_cpus,
            uptime_ms: read_uptime_ms(),
            ..Default::default()
        };

        if let Ok(text) = fs::read_to_string("/proc/stat") {
            let cur = parse_proc_stat(&text);
            if cur.btime_secs > 0 {
                self.btime_secs = cur.btime_secs;
            }
            if !cur.cores.is_empty() {
                stats.logical_cpus = cur.cores.len() as u32;
                self.logical_cpus = stats.logical_cpus;
            }
            if let Some(prev) = &self.prev_stat {
                if let Some((total, kernel)) = cur.total.pct_since(prev.total) {
                    stats.cpu = total;
                    stats.cpu_kernel = kernel;
                    self.last_idle_fraction = Some((1.0 - total as f64 / 100.0).clamp(0.0, 1.0));
                }
                stats.cores = cur
                    .cores
                    .iter()
                    .enumerate()
                    .map(|(i, c)| prev.cores.get(i).and_then(|p| c.pct_since(*p).map(|v| v.0)))
                    .collect();
                stats.core_kernel = cur
                    .cores
                    .iter()
                    .enumerate()
                    .map(|(i, c)| prev.cores.get(i).and_then(|p| c.pct_since(*p).map(|v| v.1)))
                    .collect();
            } else {
                stats.cores = vec![None; cur.cores.len()];
                stats.core_kernel = vec![None; cur.cores.len()];
            }
            self.prev_stat = Some(cur);
            self.prev_at = Some(now);
        }

        if let Ok(text) = fs::read_to_string("/proc/meminfo") {
            let mem = parse_proc_meminfo(&text);
            let available = if mem.mem_available > 0 {
                mem.mem_available
            } else {
                mem.mem_free
                    .saturating_add(mem.buffers)
                    .saturating_add(mem.cached)
            };
            stats.mem_total = mem.mem_total;
            stats.mem_available = available.min(mem.mem_total);
            stats.mem_used = mem.mem_total.saturating_sub(stats.mem_available);
            stats.cached = mem
                .cached
                .saturating_add(mem.buffers)
                .saturating_add(mem.sreclaimable);
            stats.memory_lists = Some(crate::system::MemoryLists {
                modified: mem.dirty.saturating_add(mem.writeback),
                standby: stats.cached.saturating_sub(mem.shmem),
                free: mem.mem_free,
            });
            stats.kernel_paged = if mem.sreclaimable > 0 || mem.sunreclaim > 0 {
                mem.sreclaimable
            } else {
                mem.slab
            };
            stats.kernel_nonpaged = mem.sunreclaim;

            if let Ok(file_nr) = fs::read_to_string("/proc/sys/fs/file-nr")
                && let Some(used) = file_nr
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<u64>().ok())
            {
                stats.handle_count = used.min(u32::MAX as u64) as u32;
            }

            if let Ok(zram) = fs::read_to_string("/sys/block/zram0/mm_stat") {
                let mut it = zram.split_whitespace().filter_map(|s| s.parse::<u64>().ok());
                if let (Some(orig), Some(compr)) = (it.next(), it.next())
                    && orig > 0
                {
                    stats.memory_compression = Some(crate::system::MemoryCompression {
                        resident: compr,
                        stored: orig,
                    });
                }
            }

            let commit_limit = if mem.commit_limit > 0 {
                mem.commit_limit
            } else {
                mem.mem_total.saturating_add(mem.swap_total)
            };
            let commit_used = mem.committed_as;
            self.commit_peak = self.commit_peak.max(commit_used);
            stats.commit_limit = commit_limit;
            stats.commit_used = commit_used;
            stats.commit_peak = self.commit_peak;

            if mem.swap_total > 0 {
                let in_use = mem.swap_total.saturating_sub(mem.swap_free);
                self.swap_peak = self.swap_peak.max(in_use);
                stats.page_file = Some(PageFileUsage {
                    size: mem.swap_total,
                    in_use,
                    peak: self.swap_peak,
                });
            }
        }

        stats
    }

    fn logical_cpus(&self) -> u32 {
        self.logical_cpus
    }

    fn precise_idle_fraction(&self) -> Option<f64> {
        self.last_idle_fraction
    }

    fn compression_store(&self) -> Option<CompressionStore> {
        None
    }

    fn sessions(&mut self) -> Vec<LogonSession> {
        self.cached_sessions.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_stat_totals_and_cores() {
        let sample = "\
cpu  1000 100 500 8000 200 50 50 100 0 0
cpu0 500 50 250 4000 100 25 25 50 0 0
cpu1 500 50 250 4000 100 25 25 50 0 0
intr 12345
btime 1700000000
procs_running 3
";
        let parsed = parse_proc_stat(sample);
        assert_eq!(parsed.total.total(), 10000);
        assert_eq!(parsed.cores.len(), 2);
        assert_eq!(parsed.btime_secs, 1700000000);
        assert_eq!(parsed.procs_running, 3);

        let after = parse_proc_stat(
            "\
cpu  1500 100 700 8200 200 50 50 100 0 0
cpu0 750 50 350 4100 100 25 25 50 0 0
cpu1 750 50 350 4100 100 25 25 50 0 0
",
        );
        let (total_pct, kernel_pct) = after.total.pct_since(parsed.total).unwrap();
        assert!((total_pct - 77.77).abs() < 0.2);
        assert!((kernel_pct - 22.22).abs() < 0.2);
    }

    #[test]
    fn parses_proc_meminfo_values() {
        let sample = "\
MemTotal:       16384000 kB
MemFree:         2048000 kB
MemAvailable:   10240000 kB
Buffers:          512000 kB
Cached:          4096000 kB
SReclaimable:     256000 kB
Slab:             512000 kB
SwapTotal:       8192000 kB
SwapFree:        7192000 kB
Committed_AS:    6000000 kB
CommitLimit:    24000000 kB
";
        let mem = parse_proc_meminfo(sample);
        assert_eq!(mem.mem_total, 16_384_000 * 1024);
        assert_eq!(mem.mem_available, 10_240_000 * 1024);
        assert_eq!(mem.swap_total, 8_192_000 * 1024);
        assert_eq!(mem.swap_free, 7_192_000 * 1024);
    }
}
