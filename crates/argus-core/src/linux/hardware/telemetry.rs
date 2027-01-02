//! Read only kernel-exported channels. Re-discovery happens on elevated restart.
use super::{
    CpuCoreSensors, CpuMetric, CpuMetricKind as Kind, CpuSensorSource, HashMap, Instant, Path,
    PathBuf, fs, read_trimmed, read_u64,
};
use crate::linux::xe_pmu::{open_event, read_ticks};
use std::collections::BTreeMap;

type Values = BTreeMap<String, f64>;
type Topology = HashMap<(u32, u32), (u32, u8)>;
type TelemetrySample = (Vec<(String, Values)>, Vec<Option<[u64; 3]>>);

#[derive(Default)]
struct Delta(Option<u64>);
impl Delta {
    fn next(&mut self, value: Option<u64>) -> Option<u64> {
        let prev = std::mem::replace(&mut self.0, value)?;
        value?.checked_sub(prev)
    }
}

struct Counter {
    file: fs::File,
    delta: Delta,
}
impl Counter {
    fn open(cpu: u32, pmu: &str, name: &str) -> Option<Self> {
        let dir = Path::new("/sys/bus/event_source/devices").join(pmu);
        let event = read_trimmed(&dir.join("events").join(name))?;
        let config = u64::from_str_radix(event.strip_prefix("event=0x")?, 16).ok()?;
        let kind = read_u64(&dir.join("type"))?.try_into().ok()?;
        let file = open_event(kind, cpu.try_into().ok()?, config).ok()?;
        Some(Self {
            file,
            delta: Delta::default(),
        })
    }
    fn sample(&mut self) -> Option<u64> {
        self.delta.next(read_ticks(&mut self.file).ok())
    }
}

struct Row {
    label: String,
    core: Option<usize>,
    idle: Vec<(String, PathBuf, Delta, Option<usize>)>,
    gauges: Vec<(String, PathBuf, f64)>,
    perf: Vec<(String, Counter)>,
}
fn entries(path: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}
fn percent(value: f64, total: f64) -> Option<f64> {
    let pct = value / total * 100.;
    (total > 0. && (0.0..=101.).contains(&pct)).then(|| pct.min(100.))
}
impl Row {
    fn new(cpu: u32, package: Option<u32>, core: Option<usize>) -> Self {
        let base = PathBuf::from(format!("/sys/devices/system/cpu/cpu{cpu}"));
        let mut row = Self {
            label: package.map_or_else(|| format!("CPU {cpu}"), |n| format!("PKG {n}")),
            core,
            idle: vec![],
            gauges: vec![],
            perf: vec![],
        };
        if package.is_none() {
            for (file, key) in [
                ("base_frequency", "Base MHz"),
                ("cpuinfo_avg_freq", "Avg MHz"),
                ("scaling_min_freq", "Min MHz"),
                ("scaling_max_freq", "Max MHz"),
            ] {
                let path = base.join("cpufreq").join(file);
                if path.exists() {
                    row.gauges.push((key.into(), path, 1000.));
                }
            }
            for dir in entries(&base.join("cpuidle")) {
                if let Some(name) = read_trimmed(&dir.join("name")) {
                    let Some(bucket) = dir
                        .file_name()
                        .and_then(|v| v.to_str())
                        .and_then(|v| v.strip_prefix("state"))
                        .and_then(|v| v.parse::<u32>().ok())
                    else {
                        continue;
                    };
                    row.idle.push((
                        format!("OS {name} %"),
                        dir.join("time"),
                        Delta::default(),
                        (bucket != 0).then(|| super::bucket_cpuidle_state(bucket, &name)),
                    ));
                }
            }
        }
        if core.is_some() || package.is_some() {
            let prefix = if package.is_some() { "package" } else { "core" };
            for (key, label) in [
                ("count", "#"),
                ("total_time_ms", "Σ ms"),
                ("max_time_ms", "max ms"),
            ] {
                let path = base.join(format!("thermal_throttle/{prefix}_throttle_{key}"));
                if path.exists() {
                    row.gauges.push((format!("Thermal {label}"), path, 1.));
                }
            }
            // No raw MSR access. The kernel checks perf permissions on open.
            if let Some(tsc) = Counter::open(cpu, "msr", "tsc") {
                row.perf.push(("tsc".into(), tsc));
                if core.is_some() {
                    for name in ["aperf", "mperf"] {
                        if let Some(counter) = Counter::open(cpu, "msr", name) {
                            row.perf.push((name.into(), counter));
                        }
                    }
                }
                let pmu = format!("cstate_{prefix}");
                for path in entries(
                    &Path::new("/sys/bus/event_source/devices")
                        .join(&pmu)
                        .join("events"),
                ) {
                    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if let Some(state) = name.strip_suffix("-residency")
                        && let Some(counter) = Counter::open(cpu, &pmu, name)
                    {
                        row.perf
                            .push((format!("HW {} %", state.to_ascii_uppercase()), counter));
                    }
                }
            }
        }
        row
    }

    fn sample(
        &mut self,
        dt: Option<f64>,
        cores: &mut [CpuCoreSensors],
        idle: &mut Option<[u64; 3]>,
    ) -> Values {
        let mut out = Values::new();
        for (label, path, scale) in &self.gauges {
            if let Some(v) = read_u64(path) {
                out.insert(label.clone(), v as f64 / scale);
            }
        }
        let mut complete = true;
        for (label, path, prev, bucket) in &mut self.idle {
            let value = read_u64(path);
            if let Some(i) = *bucket {
                if let Some(v) = value {
                    let b = idle.get_or_insert([0; 3]);
                    b[i] = b[i].saturating_add(v);
                } else {
                    complete = false;
                }
            }
            if let Some(delta) = prev.next(value)
                && let Some(dt) = dt
                && let Some(p) = percent(delta as f64, dt * 1e6)
            {
                out.insert(label.clone(), p);
            }
        }
        if !complete {
            *idle = None;
        }
        let mut tsc = None;
        for (name, counter) in &mut self.perf {
            let Some(delta) = counter.sample() else {
                continue;
            };
            let Some(dt) = dt else { continue };
            if name == "tsc" {
                tsc = Some(delta);
                continue;
            }
            let Some(total) = tsc.filter(|v| *v > 0) else {
                continue;
            };
            let pct = percent(delta as f64, total as f64);
            let core = self.core.and_then(|i| cores.get_mut(i));
            match (name.as_str(), core) {
                ("aperf", Some(c)) => {
                    let mhz = delta as f64 / dt / 1e6;
                    if mhz <= 15000. {
                        c.effective_mhz = Some(mhz as f32);
                    }
                }
                ("mperf", Some(c)) => c.c0_percent = pct.map(|x| x as f32),
                _ => {
                    if let Some(p) = pct {
                        out.insert(name.clone(), p);
                    }
                }
            }
        }
        out
    }
}

pub(super) struct Tracker {
    logical: usize,
    first: Vec<u8>,
    channels: Vec<CoreInput>,
    rows: Vec<Row>,
    metrics: Vec<(Kind, PathBuf, f32)>,
    last: Option<Instant>,
}

struct CoreInput {
    index: usize,
    path: PathBuf,
    field: &'static str,
}

fn hwmon(
    dir: &Path,
    map: &Topology,
    channels: &mut Vec<CoreInput>,
    metrics: &mut Vec<(Kind, PathBuf, f32)>,
) {
    let Some(name) = read_trimmed(&dir.join("name")) else {
        return;
    };
    if !name.starts_with("zenpower")
        && !matches!(
            name.as_str(),
            "k10temp" | "amd_energy" | "zenergy" | "coretemp" | "fam15h_power"
        )
    {
        return;
    }
    for label_path in entries(dir) {
        let Some(prefix) = label_path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix("_label"))
        else {
            continue;
        };
        let Some(label) = read_trimmed(&label_path).map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        let mut path = dir.join(format!("{prefix}_input"));
        if prefix.starts_with("power") && !path.exists() {
            path = dir.join(format!("{prefix}_average"));
        }
        if !path.exists() {
            continue;
        }
        let kind = match label.as_str() {
            "svi2_core" | "vcore" | "vddcr_cpu" if prefix.starts_with("in") => {
                Some((Kind::CoreVoltage, 1000.))
            }
            "svi2_soc" | "vsoc" | "vddcr_soc" if prefix.starts_with("in") => {
                Some((Kind::SocVoltage, 1000.))
            }
            "svi2_c_core" if prefix.starts_with("curr") => Some((Kind::CoreCurrent, 1000.)),
            "svi2_c_soc" if prefix.starts_with("curr") => Some((Kind::SocCurrent, 1000.)),
            "svi2_p_core" if prefix.starts_with("power") => Some((Kind::CoreRailWatts, 1e6)),
            _ => None,
        };
        if let Some((kind, scale)) = kind {
            metrics.push((kind, path, scale));
            continue;
        }
        let Some(id) = label
            .strip_prefix("core ")
            .and_then(|s| s.parse::<u32>().ok())
        else {
            continue;
        };
        let mut matches = map.iter().filter(|((_, hw), _)| *hw == id);
        let Some((_, &(index, _))) = matches.next() else {
            continue;
        };
        if matches.next().is_some() {
            continue;
        }
        let field = if prefix.starts_with("power") {
            "watts"
        } else if prefix.starts_with("in") {
            "voltage"
        } else {
            continue;
        };
        channels.push(CoreInput {
            index: index as usize,
            path,
            field,
        });
    }
}

fn limits(dir: &Path, metrics: &mut Vec<(Kind, PathBuf, f32)>) {
    for path in entries(dir) {
        let Some(prefix) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix("_name"))
            .filter(|s| s.starts_with("constraint_"))
        else {
            continue;
        };
        let (watts, seconds) = match read_trimmed(&path).as_deref() {
            Some("long_term") => (Kind::Pl1Watts, Kind::Pl1Seconds),
            Some("short_term") => (Kind::Pl2Watts, Kind::Pl2Seconds),
            _ => continue,
        };
        metrics.push((watts, dir.join(format!("{prefix}_power_limit_uw")), 1e6));
        metrics.push((seconds, dir.join(format!("{prefix}_time_window_us")), 1e6));
    }
}

impl Tracker {
    pub(super) fn new(logical: u32, map: &Topology) -> Self {
        let mut first = vec![0; map.len()];
        let mut packages = BTreeMap::new();
        for (&(pkg, _), &(index, cpu)) in map {
            first[index as usize] = cpu;
            packages
                .entry(pkg)
                .and_modify(|n: &mut u8| *n = (*n).min(cpu))
                .or_insert(cpu);
        }
        let mut rows = Vec::new();
        for cpu in 0..logical {
            let core = first.iter().position(|n| u32::from(*n) == cpu);
            rows.push(Row::new(cpu, None, core));
        }
        for (pkg, cpu) in packages {
            rows.push(Row::new(cpu.into(), Some(pkg), None));
        }
        let mut metrics = Vec::new();
        for dir in entries(Path::new("/sys/class/powercap")) {
            let Some(package) = read_trimmed(&dir.join("name"))
                .and_then(|n| n.strip_prefix("package-")?.parse::<u32>().ok())
            else {
                continue;
            };
            if metrics.is_empty() {
                limits(&dir, &mut metrics);
            }
            if let Some(row) = rows
                .iter_mut()
                .find(|r| r.label == format!("PKG {package}"))
            {
                for file in entries(&dir) {
                    let Some(prefix) = file
                        .file_name()
                        .and_then(|n| n.to_str())
                        .and_then(|n| n.strip_suffix("_name"))
                        .filter(|n| n.starts_with("constraint_"))
                    else {
                        continue;
                    };
                    if read_trimmed(&file).as_deref() == Some("peak_power")
                        && !row.gauges.iter().any(|g| g.0 == "Peak W")
                    {
                        row.gauges.push((
                            "Peak W".into(),
                            dir.join(format!("{prefix}_power_limit_uw")),
                            1e6,
                        ));
                    }
                }
            }
        }
        for dir in entries(Path::new("/sys/devices/system/cpu/intel_uncore_frequency")) {
            for (key, kind) in [
                ("current", Kind::RingMhz),
                ("min", Kind::RingMinMhz),
                ("max", Kind::RingMaxMhz),
            ] {
                let path = dir.join(format!("{key}_freq_khz"));
                if path.exists() {
                    metrics.push((kind, path, 1000.));
                }
            }
            if metrics
                .iter()
                .any(|(kind, _, _)| matches!(kind, Kind::RingMhz))
            {
                break;
            }
        }
        let mut channels = Vec::new();
        for dir in entries(Path::new("/sys/class/hwmon")) {
            hwmon(&dir, map, &mut channels, &mut metrics);
        }
        Self {
            logical: logical as usize,
            channels,
            first,
            rows,
            metrics,
            last: None,
        }
    }
    pub(super) fn cores(&self, mhz: &[u32]) -> Vec<CpuCoreSensors> {
        self.first
            .iter()
            .enumerate()
            .map(|(i, &processor)| CpuCoreSensors {
                core: i as u32,
                processor,
                clock_mhz: mhz
                    .get(processor as usize)
                    .filter(|v| **v > 0)
                    .map(|v| *v as f32),
                ..Default::default()
            })
            .collect()
    }
    pub(super) fn sample(
        &mut self,
        now: Instant,
        cores: &mut [CpuCoreSensors],
        metrics: &mut Vec<CpuMetric>,
    ) -> TelemetrySample {
        let dt = self
            .last
            .replace(now)
            .map(|t| now.saturating_duration_since(t).as_secs_f64())
            .filter(|t| (0.05..=60.).contains(t));
        for (kind, path, scale) in &self.metrics {
            if let Some(v) = read_u64(path) {
                metrics.push(CpuMetric {
                    kind: *kind,
                    value: v as f32 / scale,
                    source: CpuSensorSource::Sysfs,
                });
            }
        }
        for channel in &self.channels {
            if let Some(core) = cores.get_mut(channel.index)
                && let Some(value) = read_u64(&channel.path)
            {
                match channel.field {
                    "watts" => core.watts = Some(value as f32 / 1e6),
                    "voltage" if (1..=3000).contains(&value) => {
                        core.voltage = Some(value as f32 / 1000.)
                    }
                    _ => {}
                }
            }
        }
        let mut idle = vec![None; self.logical];
        let readings = self
            .rows
            .iter_mut()
            .enumerate()
            .filter_map(|(i, row)| {
                let values = row.sample(dt, cores, idle.get_mut(i).unwrap_or(&mut None));
                (!values.is_empty()).then(|| (row.label.clone(), values))
            })
            .collect();
        (readings, idle)
    }
}

pub(super) fn has_reading(c: &CpuCoreSensors) -> bool {
    c.clock_mhz.is_some()
        || c.celsius.is_some()
        || c.effective_mhz.is_some()
        || c.c0_percent.is_some()
        || c.watts.is_some()
        || c.voltage.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clocks_survive_missing_temperature_and_missing_samples_break_deltas() {
        let tracker = Tracker {
            logical: 3,
            first: vec![0, 2],
            channels: vec![],
            rows: vec![],
            metrics: vec![],
            last: None,
        };
        let cores = tracker.cores(&[0, 0, 3450]);
        assert!(!has_reading(&cores[0]));
        assert!(has_reading(&cores[1]));
        assert_eq!(cores[1].clock_mhz, Some(3450.));
        let mut d = Delta::default();
        for (v, want) in [
            (Some(10), None),
            (Some(20), Some(10)),
            (None, None),
            (Some(90), None),
            (Some(1), None),
        ] {
            assert_eq!(d.next(v), want);
        }
        assert_eq!(percent(10., 0.), None);
        assert_eq!(percent(500., 1000.), Some(50.));
    }
    #[test]
    fn named_constraints_and_cpu_rails() {
        let dir = std::env::temp_dir().join(format!("argus-cpu-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        for (key, value) in [
            ("constraint_3_name", "long_term"),
            ("constraint_3_power_limit_uw", "45000000"),
            ("constraint_3_time_window_us", "1250000"),
            ("name", "zenpower"),
            ("in1_label", "SVI2_Core"),
            ("in1_input", "1125"),
            ("power2_label", "Core 8"),
            ("power2_input", "2500000"),
        ] {
            fs::write(dir.join(key), value).unwrap();
        }
        let mut metrics = vec![];
        limits(&dir, &mut metrics);
        let mut channels = vec![];
        hwmon(
            &dir,
            &HashMap::from([((0, 8), (0, 0))]),
            &mut channels,
            &mut metrics,
        );
        let mut t = Tracker {
            logical: 1,
            first: vec![0],
            channels,
            rows: vec![],
            metrics,
            last: None,
        };
        let mut cores = t.cores(&[]);
        let mut results = vec![];
        t.sample(Instant::now(), &mut cores, &mut results);
        assert_eq!(cores[0].watts, Some(2.5));
        assert_eq!(
            results
                .iter()
                .map(|m| (m.kind, m.value))
                .collect::<Vec<_>>(),
            [
                (Kind::Pl1Watts, 45.),
                (Kind::Pl1Seconds, 1.25),
                (Kind::CoreVoltage, 1.125)
            ]
        );
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn replay_perf_counters() {
        let path = std::env::temp_dir().join(format!("argus-counter-{}", std::process::id()));
        let mut perf = vec![];
        for (key, ticks) in [
            ("tsc", 2_000_000_000u64),
            ("aperf", 1_500_000_000),
            ("mperf", 1_000_000_000),
            ("HW C6 %", 400_000_000),
        ] {
            fs::write(&path, ticks.to_ne_bytes()).unwrap();
            let file = fs::File::open(&path).unwrap();
            fs::remove_file(&path).unwrap();
            perf.push((
                key.into(),
                Counter {
                    file,
                    delta: Delta(Some(0)),
                },
            ));
        }
        let mut row = Row {
            label: "CPU 0".into(),
            core: Some(0),
            idle: vec![],
            gauges: vec![],
            perf,
        };
        let mut cores = [CpuCoreSensors::default()];
        let values = row.sample(Some(1.), &mut cores, &mut None);
        assert_eq!(cores[0].effective_mhz, Some(1500.));
        assert_eq!(cores[0].c0_percent, Some(50.));
        assert_eq!(values["HW C6 %"], 20.);
    }
}
