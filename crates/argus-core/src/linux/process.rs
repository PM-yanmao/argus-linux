//! Linux process enumeration from `/proc/<pid>`.

use std::collections::HashMap;
use std::fs;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::ExtraCounters;
use crate::app_windows::{TaskbarWindow, WindowScan};
use crate::collector::ProcessSource;
use crate::identity::{NtBirthTicks, ProcessBirthMs};
use crate::meta::MetaStore;
use crate::process::{CoreLimits, Facts, ProcessCounters, ProcessExtra, ProcessRow, Processors};
use crate::signatures::SignatureStore;
use crate::system::CycleUsage;

/// Parsed fields from `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcStat {
    pub pid: u32,
    pub comm: String,
    pub state: char,
    pub ppid: u32,
    pub utime: u64,
    pub stime: u64,
    pub priority: i32,
    pub nice: i32,
    pub num_threads: u32,
    pub starttime_ticks: u64,
    pub vsize_bytes: u64,
    pub rss_pages: u64,
    pub majflt: u64,
    pub minflt: u64,
}

/// Parses `/proc/<pid>/stat`, safely handling process names containing spaces
/// or nested parentheses by splitting on the **last** `')'`.
pub fn parse_proc_pid_stat(text: &str) -> Option<ProcStat> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if close <= open {
        return None;
    }
    let pid: u32 = text[..open].trim().parse().ok()?;
    let comm = text[open + 1..close].to_owned();
    let fields: Vec<&str> = text[close + 1..].split_whitespace().collect();
    // fields[0] is field 3 (state) in proc(5)
    if fields.len() < 22 {
        return None;
    }
    let state = fields[0].chars().next().unwrap_or('?');
    let ppid = fields[1].parse().ok()?;
    let minflt = fields[7].parse().unwrap_or(0);
    let majflt = fields[9].parse().unwrap_or(0);
    let utime = fields[11].parse().unwrap_or(0);
    let stime = fields[12].parse().unwrap_or(0);
    let priority = fields[15].parse().unwrap_or(20);
    let nice = fields[16].parse().unwrap_or(0);
    let num_threads = fields[17].parse().unwrap_or(1);
    let starttime_ticks = fields[19].parse().unwrap_or(0);
    let vsize_bytes = fields[20].parse().unwrap_or(0);
    let rss_pages = fields[21].parse::<i64>().unwrap_or(0).max(0) as u64;

    Some(ProcStat {
        pid,
        comm,
        state,
        ppid,
        utime,
        stime,
        priority,
        nice,
        num_threads,
        starttime_ticks,
        vsize_bytes,
        rss_pages,
        majflt,
        minflt,
    })
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ProcStatus {
    uid: Option<u32>,
    euid: Option<u32>,
    vm_rss: u64,
    rss_anon: u64,
    vm_swap: u64,
    vm_hwm: u64,
    vm_peak_vsize: u64,
    voluntary_ctxt_switches: u64,
    nonvoluntary_ctxt_switches: u64,
}

fn parse_proc_status(text: &str) -> ProcStatus {
    let mut s = ProcStatus::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let v = v.trim();
        match k {
            "Uid" => {
                let mut it = v.split_whitespace().filter_map(|x| x.parse::<u32>().ok());
                s.uid = it.next();
                s.euid = it.next().or(s.uid);
            }
            "VmRSS" => s.vm_rss = parse_kb(v),
            "RssAnon" => s.rss_anon = parse_kb(v),
            "VmSwap" => s.vm_swap = parse_kb(v),
            "VmHWM" => s.vm_hwm = parse_kb(v),
            "VmPeak" => s.vm_peak_vsize = parse_kb(v),
            "voluntary_ctxt_switches" => {
                s.voluntary_ctxt_switches = v.parse::<u64>().unwrap_or(0);
            }
            "nonvoluntary_ctxt_switches" => {
                s.nonvoluntary_ctxt_switches = v.parse::<u64>().unwrap_or(0);
            }
            _ => {}
        }
    }
    s
}

fn parse_kb(val: &str) -> u64 {
    val.split_whitespace()
        .next()
        .and_then(|x| x.parse::<u64>().ok())
        .unwrap_or(0)
        .saturating_mul(1024)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct ProcIo {
    rchar: u64,
    wchar: u64,
    read_bytes: u64,
    write_bytes: u64,
    cancelled_write_bytes: u64,
    syscr: u64,
    syscw: u64,
}

fn parse_proc_io(text: &str) -> ProcIo {
    let mut io = ProcIo::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let n = v.trim().parse::<u64>().unwrap_or(0);
        match k {
            "rchar" => io.rchar = n,
            "wchar" => io.wchar = n,
            "read_bytes" => io.read_bytes = n,
            "write_bytes" => io.write_bytes = n,
            "cancelled_write_bytes" => io.cancelled_write_bytes = n,
            "syscr" => io.syscr = n,
            "syscw" => io.syscw = n,
            _ => {}
        }
    }
    io
}

#[derive(Clone, Copy)]
struct PrevSample {
    cpu_ticks: u64,
    utime: u64,
    stime: u64,
    page_faults: u64,
    hard_faults: u64,
    ctxt_switches: u64,
    syscr: u64,
    syscw: u64,
    peak_threads: u32,
    peak_commit: u64,
    starttime_ticks: u64,
    io_readable: bool,
    io_rchar: u64,
    io_wchar: u64,
    disk_read_bytes: u64,
    disk_write_bytes: u64,
    first_seen: Instant,
}

pub(super) fn clk_tck() -> u64 {
    let v = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if v > 0 { v as u64 } else { 100 }
}

fn page_size() -> u64 {
    let v = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if v > 0 { v as u64 } else { 4096 }
}

pub(super) fn load_passwd_users() -> HashMap<u32, Arc<str>> {
    let mut map = HashMap::new();
    if let Ok(text) = fs::read_to_string("/etc/passwd") {
        for line in text.lines() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut parts = line.split(':');
            let Some(name) = parts.next() else { continue };
            let _pw = parts.next();
            let Some(uid_str) = parts.next() else { continue };
            if let Ok(uid) = uid_str.parse::<u32>() {
                map.insert(uid, Arc::from(name));
            }
        }
    }
    map
}

fn read_affinity(pid: u32, logical_cpus: u32) -> Option<CoreLimits> {
    let mut set: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::sched_getaffinity(pid as libc::pid_t, std::mem::size_of_val(&set), &mut set)
    };
    if rc != 0 {
        return None;
    }
    let count = logical_cpus.min(libc::CPU_SETSIZE as u32).min(256) as usize;
    if count == 0 {
        return None;
    }
    let mut allowed = Vec::new();
    for cpu in 0..count {
        if unsafe { libc::CPU_ISSET(cpu, &set) } {
            allowed.push((0u16, cpu as u8));
        }
    }
    if allowed.len() == count {
        Some(CoreLimits::default())
    } else {
        let processors: Processors = allowed.into_iter().collect();
        Some(CoreLimits {
            affinity: processors,
            ..Default::default()
        })
    }
}

pub fn birth_ms_from_ticks(btime_secs: u64, starttime_ticks: u64, tck: u64) -> ProcessBirthMs {
    if btime_secs == 0 || tck == 0 {
        return ProcessBirthMs::PENDING;
    }
    let ms = btime_secs
        .saturating_mul(1000)
        .saturating_add(starttime_ticks.saturating_mul(1000) / tck);
    match crate::identity::UnixBirthMs::new(ms as i64) {
        Some(unix) => ProcessBirthMs::from(unix),
        None => ProcessBirthMs::PENDING,
    }
}

pub struct LinuxProcessSource {
    meta: Arc<MetaStore>,
    signatures: Option<Arc<SignatureStore>>,
    user_names_enabled: bool,
    users: HashMap<u32, Arc<str>>,
    btime_secs: u64,
    clk_tck: u64,
    page_size: u64,
    prev: HashMap<u32, PrevSample>,
    app_cache: HashMap<(u32, u64), bool>,
    cmdline_cache: HashMap<(u32, u64), Option<Arc<str>>>,
    arch_cache: HashMap<Arc<str>, Option<&'static str>>,
    prev_total_ticks: Option<u64>,
    last_started: Option<Instant>,
    last_sample_at: Option<Instant>,
    extra: ExtraCounters,
    background: bool,
    tcp: super::tcp::Sampler,
}

impl LinuxProcessSource {
    pub fn new(meta: Arc<MetaStore>, btime_secs: u64) -> Self {
        Self {
            meta,
            signatures: None,
            user_names_enabled: true,
            users: load_passwd_users(),
            btime_secs,
            clk_tck: clk_tck(),
            page_size: page_size(),
            prev: HashMap::new(),
            app_cache: HashMap::new(),
            cmdline_cache: HashMap::new(),
            arch_cache: HashMap::new(),
            prev_total_ticks: None,
            last_started: None,
            last_sample_at: None,
            extra: ExtraCounters::default(),
            background: false,
            tcp: Default::default(),
        }
    }

    pub fn set_signatures(&mut self, store: Arc<SignatureStore>) {
        self.signatures = Some(store);
    }

    pub fn set_user_names(&mut self, enabled: bool) {
        self.user_names_enabled = enabled;
    }

    fn current_total_cpu_ticks() -> Option<u64> {
        let text = fs::read_to_string("/proc/stat").ok()?;
        let parsed = super::system::parse_proc_stat(&text);
        Some(parsed.total.total())
    }
}

impl ProcessSource for LinuxProcessSource {
    fn sample_started(&self) -> Option<Instant> {
        self.last_started
    }

    fn set_extra_counters(&mut self, rows: ExtraCounters) {
        self.extra = rows;
    }

    fn set_background(&mut self, background: bool) {
        self.background = background;
    }

    fn sample(&mut self, logical_cpus: u32, _precise_idle_fraction: Option<f64>) -> Vec<ProcessRow> {
        let started = Instant::now();
        let now_unix_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.last_started = Some(started);
        let dt_secs = self
            .last_sample_at
            .map(|at| started.saturating_duration_since(at).as_secs_f64())
            .filter(|&d| d > 0.01);
        let total_now = Self::current_total_cpu_ticks();
        let total_delta = match (total_now, self.prev_total_ticks) {
            (Some(now), Some(prev)) if now > prev => Some((now - prev) as f64),
            _ => None,
        };
        let cpus = logical_cpus.max(1) as f64;

        let mut next_prev = HashMap::with_capacity(self.prev.len());
        let mut next_app_cache = HashMap::with_capacity(self.app_cache.len());
        let mut next_cmdline_cache = HashMap::with_capacity(self.cmdline_cache.len());
        let mut rows = Vec::with_capacity(self.prev.len().max(128));

        let Ok(entries) = fs::read_dir("/proc") else {
            return rows;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let Some(name_str) = file_name.to_str() else {
                continue;
            };
            if !name_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(pid) = name_str.parse::<u32>() else {
                continue;
            };
            let proc_dir = entry.path();
            let Ok(stat_text) = fs::read_to_string(proc_dir.join("stat")) else {
                continue;
            };
            let Some(stat) = parse_proc_pid_stat(&stat_text) else {
                continue;
            };
            let status = fs::read_to_string(proc_dir.join("status"))
                .ok()
                .map(|t| parse_proc_status(&t))
                .unwrap_or_default();
            let io_opt = fs::read_to_string(proc_dir.join("io"))
                .ok()
                .map(|t| parse_proc_io(&t));
            let io = io_opt.unwrap_or_default();

            let cpu_ticks = stat.utime.saturating_add(stat.stime);
            let prev = self
                .prev
                .get(&pid)
                .filter(|p| p.starttime_ticks == stat.starttime_ticks);

            let cpu = match (prev, total_delta, dt_secs) {
                (Some(p), Some(td), _) if td > 0.0 => {
                    let d = cpu_ticks.saturating_sub(p.cpu_ticks) as f64;
                    ((d / td) * 100.0).clamp(0.0, 100.0) as f32
                }
                (Some(p), None, Some(dt)) => {
                    let d_secs = cpu_ticks.saturating_sub(p.cpu_ticks) as f64 / self.clk_tck as f64;
                    ((d_secs / (dt * cpus)) * 100.0).clamp(0.0, 100.0) as f32
                }
                _ => 0.0,
            };

            let disk_write_bytes = io.write_bytes.saturating_sub(io.cancelled_write_bytes);
            let (io_read_rate, io_write_rate, disk_read, disk_write) = match io_opt {
                Some(io) => match (prev.filter(|p| p.io_readable), dt_secs) {
                    (Some(p), Some(dt)) => {
                        let ir = (io.rchar.saturating_sub(p.io_rchar) as f64 / dt).round() as u64;
                        let iw = (io.wchar.saturating_sub(p.io_wchar) as f64 / dt).round() as u64;
                        let dr = (io.read_bytes.saturating_sub(p.disk_read_bytes) as f64 / dt)
                            .round() as u64;
                        let dw = (disk_write_bytes.saturating_sub(p.disk_write_bytes) as f64 / dt)
                            .round() as u64;
                        (ir, iw, Some(dr), Some(dw))
                    }
                    _ => (0, 0, Some(0), Some(0)),
                },
                None => (0, 0, None, None),
            };

            let working_set = if status.vm_rss > 0 {
                status.vm_rss
            } else {
                stat.rss_pages.saturating_mul(self.page_size)
            };
            let private_ws = if status.rss_anon > 0 {
                status.rss_anon
            } else {
                working_set
            };
            let commit = private_ws.saturating_add(status.vm_swap);
            let page_faults_u64 = stat.minflt.saturating_add(stat.majflt);
            let ctxt_switches = status
                .voluntary_ctxt_switches
                .saturating_add(status.nonvoluntary_ctxt_switches);
            let peak_threads = prev
                .map_or(stat.num_threads, |p| p.peak_threads.max(stat.num_threads));
            let peak_commit = prev.map_or(commit, |p| p.peak_commit.max(commit));

            let first_seen = prev.map_or(started, |p| p.first_seen);
            next_prev.insert(
                pid,
                PrevSample {
                    cpu_ticks,
                    utime: stat.utime,
                    stime: stat.stime,
                    page_faults: page_faults_u64,
                    hard_faults: stat.majflt,
                    ctxt_switches,
                    syscr: io.syscr,
                    syscw: io.syscw,
                    peak_threads,
                    peak_commit,
                    starttime_ticks: stat.starttime_ticks,
                    io_readable: io_opt.is_some(),
                    io_rchar: io.rchar,
                    io_wchar: io.wchar,
                    disk_read_bytes: io.read_bytes,
                    disk_write_bytes,
                    first_seen,
                },
            );

            let exe_path = fs::read_link(proc_dir.join("exe"))
                .ok()
                .map(|p| Arc::<str>::from(p.to_string_lossy().into_owned()));

            let user_name = if self.user_names_enabled {
                status
                    .uid
                    .and_then(|uid| self.users.get(&uid).cloned())
                    .or_else(|| status.uid.map(|uid| Arc::from(uid.to_string())))
            } else {
                None
            };

            let handles = if self.background {
                0
            } else {
                fs::read_dir(proc_dir.join("fd"))
                    .map(|it| it.count() as u32)
                    .unwrap_or(0)
            };

            let create_time = birth_ms_from_ticks(self.btime_secs, stat.starttime_ticks, self.clk_tck);
            let cpu_time_ms = cpu_ticks.saturating_mul(1000) / self.clk_tck.max(1);
            let kernel_proc = stat.ppid == 2 || pid == 2;
            let base_priority = 20 - stat.nice;
            let app_window = if let Some(&cached) = self.app_cache.get(&(pid, stat.starttime_ticks)) {
                cached
            } else {
                classify_app_window(pid, &stat.comm, status.uid, kernel_proc)
            };
            next_app_cache.insert((pid, stat.starttime_ticks), app_window);
            let core_limits = if self.background {
                None
            } else {
                read_affinity(pid, logical_cpus)
            };

            let key_inst = (pid, stat.starttime_ticks);
            let command_line = if let Some(cached) = self.cmdline_cache.get(&key_inst) {
                cached.clone()
            } else {
                fs::read(proc_dir.join("cmdline"))
                    .ok()
                    .and_then(|bytes| super::details::format_cmdline(&bytes))
                    .map(Arc::<str>::from)
            };
            next_cmdline_cache.insert(key_inst, command_line.clone());

            let architecture = exe_path.as_ref().and_then(|p| {
                if let Some(&cached) = self.arch_cache.get(p) {
                    return cached;
                }
                let clean = p.strip_suffix(" (deleted)").unwrap_or(p.as_ref());
                let arch = super::details::read_elf_arch(std::path::Path::new(clean))
                    .map(|a| a.as_str());
                self.arch_cache.insert(p.clone(), arch);
                arch
            });

            let file_meta = exe_path
                .as_deref()
                .and_then(|p| self.meta.get_or_request(p));
            let extra = self.extra.covers(pid).then(|| {
                let kernel_share = match prev {
                    Some(p) => {
                        let du = stat.utime.saturating_sub(p.utime);
                        let ds = stat.stime.saturating_sub(p.stime);
                        let dt_cpu = du.saturating_add(ds);
                        if dt_cpu > 0 {
                            ds as f32 / dt_cpu as f32
                        } else if cpu_ticks > 0 {
                            stat.stime as f32 / cpu_ticks as f32
                        } else {
                            0.0
                        }
                    }
                    None if cpu_ticks > 0 => stat.stime as f32 / cpu_ticks as f32,
                    None => 0.0,
                };
                let cpu_kernel = (cpu * kernel_share).clamp(0.0, cpu);
                let cpu_user = (cpu - cpu_kernel).max(0.0);
                let rate = |cur: u64, old: u64| match dt_secs {
                    Some(dt) => (cur.saturating_sub(old) as f64 / dt).round() as u64,
                    None => 0,
                };
                let (page_fault_rate, hard_fault_rate, context_switch_rate, io_read_ops, io_write_ops) =
                    match prev {
                        Some(p) => (
                            rate(page_faults_u64, p.page_faults),
                            rate(stat.majflt, p.hard_faults),
                            rate(ctxt_switches, p.ctxt_switches),
                            if io_opt.is_some() && p.io_readable {
                                rate(io.syscr, p.syscr)
                            } else {
                                0
                            },
                            if io_opt.is_some() && p.io_readable {
                                rate(io.syscw, p.syscw)
                            } else {
                                0
                            },
                        ),
                        None => (0, 0, 0, 0, 0),
                    };
                Box::new(ProcessExtra {
                    cpu_kernel,
                    cpu_user,
                    shared_ws: working_set.saturating_sub(private_ws),
                    peak_commit,
                    peak_virtual_size: status.vm_peak_vsize.max(stat.vsize_bytes),
                    hard_faults: stat.majflt.min(u32::MAX as u64) as u32,
                    page_fault_rate,
                    hard_fault_rate,
                    context_switch_rate,
                    context_switches: ctxt_switches,
                    io_read_ops,
                    io_write_ops,
                    io_read_ops_total: io.syscr,
                    io_write_ops_total: io.syscw,
                    disk_read_total: io_opt.map(|i| i.read_bytes),
                    disk_write_total: io_opt.map(|_| disk_write_bytes),
                    peak_threads,
                    runtime: create_time
                        .is_known()
                        .then(|| now_unix_ms.saturating_sub(create_time.0.max(0) as u64)),
                    ..Default::default()
                })
            });
            rows.push(ProcessRow {
                pid,
                ppid: stat.ppid,
                create_time,
                instance_key: Some(Arc::from(format!("{pid}:{}", stat.starttime_ticks))),
                name: Arc::from(stat.comm.as_str()),
                user_name,
                path: exe_path,
                description: file_meta.as_ref().and_then(|m| m.description.clone()),
                icon: file_meta.as_ref().and_then(|m| m.icon),
                facts: Facts {
                    command_line,
                    architecture,
                    elevated: status.euid.map(|u| u == 0),
                },
                cpu,
                cpu_time: cpu_time_ms,
                counters: ProcessCounters {
                    cpu_user_time: stat.utime.saturating_mul(1000) / self.clk_tck.max(1),
                    cpu_kernel_time: stat.stime.saturating_mul(1000) / self.clk_tck.max(1),
                    peak_working_set: status.vm_hwm.max(working_set),
                    virtual_size: stat.vsize_bytes,
                    page_faults: page_faults_u64.min(u32::MAX as u64) as u32,
                    io_read_total: io.rchar,
                    io_write_total: io.wchar,
                    ..Default::default()
                },
                private_ws,
                working_set,
                commit,
                io_read: io_read_rate,
                io_write: io_write_rate,
                disk_read,
                disk_write,
                threads: stat.num_threads,
                handles,
                session_id: super::system::session_for(pid, status.uid),
                base_priority,
                io_priority: if self.background {
                    None
                } else {
                    super::actions::get_io_priority(pid)
                },
                suspended: stat.state == 'T' || stat.state == 't',
                core_limits,
                app_window,
                windows_process: kernel_proc || status.uid == Some(0),
                windows_core: kernel_proc,
                extra,
                ..Default::default()
            });
        }

        if rows.iter().any(|r| r.extra.is_some()) {
            let mut child_counts: HashMap<u32, u32> = HashMap::new();
            for row in &rows {
                if row.ppid != row.pid {
                    *child_counts.entry(row.ppid).or_default() += 1;
                }
            }
            for row in &mut rows {
                if let Some(extra) = &mut row.extra {
                    extra.children = child_counts.get(&row.pid).copied().unwrap_or(0);
                }
            }
        }

        self.prev = next_prev;
        self.app_cache = next_app_cache;
        self.cmdline_cache = next_cmdline_cache;
        if self.arch_cache.len() > 2048 {
            self.arch_cache.clear();
        }
        self.prev_total_ticks = total_now;
        self.last_sample_at = Some(started);
        self.tcp.update(&mut rows);
        rows
    }

    fn cycle_usage(&self) -> Option<&CycleUsage> {
        None
    }

    fn process_network_available(&self) -> bool {
        self.tcp.available()
    }

    fn taskbar_windows(&self) -> Vec<TaskbarWindow> {
        super::windows::scan().taskbar
    }

    fn window_scan(&self) -> WindowScan {
        super::windows::scan()
    }

    fn instance(&self, pid: u32) -> Option<(NtBirthTicks, bool, Instant)> {
        let p = self.prev.get(&pid)?;
        Some((NtBirthTicks(p.starttime_ticks as i64), false, p.first_seen))
    }
}

pub fn classify_app_window(pid: u32, comm: &str, uid: Option<u32>, kernel_proc: bool) -> bool {
    if pid == std::process::id() {
        return true;
    }
    if kernel_proc || uid == Some(0) {
        return false;
    }
    let lower = comm.to_ascii_lowercase();
    const BACKGROUND_PREFIXES: &[&str] = &[
        "kwin_wayland",
        "kwin_x11",
        "plasmashell",
        "kded6",
        "kded5",
        "ksmserver",
        "xdg-desktop-por",
        "xwaylandvideobr",
        "gmenudbusmenupr",
        "kaccess",
        "kactivitymanage",
        "kglobalacceld",
        "org_kde_powerde",
        "polkit-",
        "ibus-",
        "fcitx",
        "gnome-shell",
        "mutter",
        "gsd-",
        "xwayland",
        "swaybg",
        "waybar",
        "bash",
        "zsh",
        "fish",
        "dash",
        "tmux",
        "screen",
        "sshd",
        "dbus-",
        "pipewire",
        "wireplumber",
        "gvfs",
        "at-spi",
        "kwallet",
        "systemd",
        "gpg-agent",
        "ssh-agent",
        "tracker-",
        "baloo_file",
        "akonadi",
    ];
    if lower == "sh" || BACKGROUND_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return false;
    }
    let in_app_slice = if let Ok(cg) = fs::read_to_string(format!("/proc/{pid}/cgroup")) {
        if cg.contains("/background.slice/") || cg.contains("/session.slice/") {
            return false;
        }
        cg.contains("/app.slice/")
    } else {
        false
    };
    if in_app_slice {
        return true;
    }
    if let Ok(maps) = fs::read_to_string(format!("/proc/{pid}/maps")) {
        const GUI_LIBS: &[&str] = &[
            "libwayland-client",
            "libX11.so",
            "libxcb.so",
            "libQt6Gui",
            "libQt5Gui",
            "libgtk-",
            "libgdk-",
            "libSDL",
            "libvulkan.so",
            "libEGL.so",
        ];
        return GUI_LIBS.iter().any(|lib| maps.contains(lib));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proc_pid_stat_with_spaces_and_parens_in_comm() {
        let line = "4210 (Web Content (GPU)) S 1200 1200 1200 0 -1 4194304 100 0 5 0 250 75 0 0 20 0 12 0 98765 524288000 12345 18446744073709551615 0 0 0 0 0 0 0 0 0 0 0 0 17 3 0 0 0 0 0\n";
        let stat = parse_proc_pid_stat(line).unwrap();
        assert_eq!(stat.pid, 4210);
        assert_eq!(stat.comm, "Web Content (GPU)");
        assert_eq!(stat.state, 'S');
        assert_eq!(stat.ppid, 1200);
        assert_eq!(stat.utime, 250);
        assert_eq!(stat.stime, 75);
        assert_eq!(stat.nice, 0);
        assert_eq!(stat.num_threads, 12);
        assert_eq!(stat.starttime_ticks, 98765);
        assert_eq!(stat.vsize_bytes, 524_288_000);
        assert_eq!(stat.rss_pages, 12345);
        assert_eq!(stat.minflt, 100);
        assert_eq!(stat.majflt, 5);
    }

    #[test]
    fn handles_stopped_state_and_negative_nice() {
        let line = "99 (my tool) T 1 1 1 0 -1 0 0 0 0 0 10 20 0 0 10 -10 4 0 500 1024 8 0";
        let stat = parse_proc_pid_stat(line).unwrap();
        assert_eq!(stat.pid, 99);
        assert_eq!(stat.comm, "my tool");
        assert_eq!(stat.state, 'T');
        assert_eq!(stat.nice, -10);
        assert_eq!(stat.num_threads, 4);
    }

    #[test]
    fn classifies_app_vs_background_processes() {
        assert!(classify_app_window(std::process::id(), "argus", Some(1000), false));
        assert!(!classify_app_window(1, "systemd", Some(0), false));
        assert!(!classify_app_window(2, "kthreadd", Some(0), true));
        assert!(!classify_app_window(99999, "bash", Some(1000), false));
        assert!(!classify_app_window(99999, "plasmashell", Some(1000), false));
        assert!(!classify_app_window(99999, "kwin_wayland", Some(1000), false));
        assert!(!classify_app_window(99999, "firefox", Some(0), false));
        // 15-byte truncated /proc/<pid>/stat comm names
        assert!(!classify_app_window(99999, "xdg-desktop-por", Some(1000), false));
        assert!(!classify_app_window(99999, "xwaylandvideobr", Some(1000), false));
        assert!(!classify_app_window(99999, "gmenudbusmenupr", Some(1000), false));
        assert!(!classify_app_window(99999, "kactivitymanage", Some(1000), false));
        assert!(!classify_app_window(99999, "org_kde_powerde", Some(1000), false));
    }

    #[test]
    fn parses_proc_io_separating_rchar_wchar_and_disk_bytes() {
        let sample = "\
rchar: 12345
wchar: 67890
syscr: 11
syscw: 22
read_bytes: 4096
write_bytes: 8192
cancelled_write_bytes: 1024
";
        let io = parse_proc_io(sample);
        assert_eq!(io.rchar, 12345);
        assert_eq!(io.wchar, 67890);
        assert_eq!(io.syscr, 11);
        assert_eq!(io.syscw, 22);
        assert_eq!(io.read_bytes, 4096);
        assert_eq!(io.write_bytes, 8192);
        assert_eq!(io.cancelled_write_bytes, 1024);
        assert_eq!(io.write_bytes.saturating_sub(io.cancelled_write_bytes), 7168);
    }

    #[test]
    fn parses_proc_status_extra_fields() {
        let status = "\
Uid:\t1000\t0\t0\t0
VmPeak:\t   20480 kB
VmHWM:\t   10240 kB
VmRSS:\t    8192 kB
RssAnon:\t    4096 kB
VmSwap:\t    1024 kB
voluntary_ctxt_switches:\t150
nonvoluntary_ctxt_switches:\t25
";
        let s = parse_proc_status(status);
        assert_eq!(s.uid, Some(1000));
        assert_eq!(s.euid, Some(0));
        assert_eq!(s.vm_peak_vsize, 20_480 * 1024);
        assert_eq!(s.vm_hwm, 10_240 * 1024);
        assert_eq!(s.vm_rss, 8_192 * 1024);
        assert_eq!(s.rss_anon, 4_096 * 1024);
        assert_eq!(s.vm_swap, 1_024 * 1024);
        assert_eq!(s.voluntary_ctxt_switches, 150);
        assert_eq!(s.nonvoluntary_ctxt_switches, 25);
    }

    #[test]
    fn read_affinity_returns_free_for_all_cores() {
        let online = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.max(1) as u32;
        assert_eq!(read_affinity(std::process::id(), 0), None);
        let limits = read_affinity(std::process::id(), online).expect("current process affinity");
        assert!(limits.is_free(), "expected unrestricted cores, got {limits:?}");
    }
}
