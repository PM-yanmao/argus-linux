//! GPU-local hwmon channels. Cache labels, not readings, and only probe awake cards.
use super::{
    GpuDetails, GpuStats, Path, PathBuf, fs, parse_hwmon_temp_millic, read_trimmed, read_u64,
};
use crate::hardware::{IntegratedGpuLimit, IntegratedGpuLimitReason as Reason};

#[derive(Clone, Copy, PartialEq)]
enum Channel {
    Die,
    Hotspot,
    Memory,
    CoreVr,
    MemoryVr,
    SocVr,
    CoreMv,
    MemoryMv,
}
fn channel(prefix: &str, label: &str) -> Option<Channel> {
    let memory = label.contains("mem")
        || label.contains("vram")
        || label.contains("mvdd")
        || label.contains("vddci");
    let core = matches!(
        label,
        "gpu"
            | "core"
            | "gpu core"
            | "gfx"
            | "vddgfx"
            | "vddc"
            | "vcore"
            | "gt"
            | "vddgt"
            | "vdd_gpu"
            | "vdd_gfx"
            | "gpu voltage"
    );
    if prefix.starts_with("in") {
        return if memory {
            Some(Channel::MemoryMv)
        } else if core || (prefix == "in0" && label.is_empty()) {
            Some(Channel::CoreMv)
        } else {
            None
        };
    }
    if !prefix.starts_with("temp") {
        return None;
    }
    if label.contains("vrm") || label.starts_with("vr ") || label.ends_with(" vr") {
        return if memory {
            Some(Channel::MemoryVr)
        } else if label.contains("soc") {
            Some(Channel::SocVr)
        } else if label.contains("gfx") || label.contains("core") || label.contains("gpu") {
            Some(Channel::CoreVr)
        } else {
            None
        };
    }
    if memory {
        Some(Channel::Memory)
    } else if label.contains("junction") || label.contains("hotspot") || label.contains("hot spot")
    {
        Some(Channel::Hotspot)
    } else if core
        || matches!(label, "edge" | "die" | "gpu die" | "gpu temp")
        || (label.is_empty() && prefix == "temp1")
    {
        Some(Channel::Die)
    } else {
        None
    }
}

#[derive(Default)]
pub(super) struct Inputs(Vec<(Channel, PathBuf)>);
impl Inputs {
    pub(super) fn discover(dev: &Path) -> Self {
        let mut inputs = Vec::new();
        for dir in fs::read_dir(dev.join("hwmon"))
            .into_iter()
            .flatten()
            .flatten()
        {
            for file in fs::read_dir(dir.path()).into_iter().flatten().flatten() {
                let name = file.file_name();
                let Some(prefix) = name.to_str().and_then(|n| n.strip_suffix("_input")) else {
                    continue;
                };
                if !prefix.starts_with("temp") && !prefix.starts_with("in") {
                    continue;
                }
                let label = read_trimmed(&dir.path().join(format!("{prefix}_label")))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if let Some(kind) = channel(prefix, label.trim()) {
                    inputs.push((label.is_empty(), file.path(), kind));
                }
            }
        }
        inputs.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        Self(
            inputs
                .into_iter()
                .map(|(_, path, kind)| (kind, path))
                .collect(),
        )
    }
    pub(super) fn critical(&self) -> Option<f32> {
        self.0
            .iter()
            .filter(|(kind, _)| *kind == Channel::Die)
            .find_map(|(_, path)| {
                let prefix = path.file_name()?.to_str()?.strip_suffix("_input")?;
                parse_hwmon_temp_millic(&read_trimmed(
                    &path.with_file_name(format!("{prefix}_crit")),
                )?)
            })
    }
    pub(super) fn sample(&self, stats: &mut GpuStats, d: &mut GpuDetails) -> bool {
        let mut detail = false;
        for (kind, path) in &self.0 {
            let slot = match kind {
                Channel::CoreMv | Channel::MemoryMv => {
                    if let Some(mv) = read_u64(path).filter(|v| (1..=3000).contains(v)) {
                        if *kind == Channel::CoreMv {
                            stats.voltage_mv.get_or_insert(mv as u32);
                        } else {
                            d.memory_mv.get_or_insert(mv as f32);
                            detail = true;
                        }
                    }
                    continue;
                }
                Channel::Die => &mut stats.temperature,
                Channel::Hotspot => &mut d.hotspot_c,
                Channel::Memory => &mut d.memory_c,
                Channel::CoreVr => &mut d.core_vr_c,
                Channel::MemoryVr => &mut d.memory_vr_c,
                Channel::SocVr => &mut d.soc_vr_c,
            };
            if slot.is_none()
                && let Some(c) = read_trimmed(path).and_then(|v| parse_hwmon_temp_millic(&v))
            {
                *slot = Some(c);
                detail |= *kind != Channel::Die;
            }
        }
        if let (Some(limit), Some(temp)) = (stats.info.temperature_max, stats.temperature) {
            d.thermal_margin_c = Some((limit - temp).max(0.));
            detail = true;
        }
        detail
    }
}

pub(super) fn xe_limits(freq: &Path) -> Vec<IntegratedGpuLimit> {
    let base = freq.join("throttle");
    let mut limits = Vec::new();
    for (reason, keys) in [
        (Reason::Power, &["pl1", "pl2", "pl4"][..]),
        (Reason::Thermal, &["thermal", "vr_thermalert", "ratl"]),
        (Reason::Prochot, &["prochot"]),
        (Reason::Current, &["vr_tdc"]),
    ] {
        let active = keys
            .iter()
            .filter_map(|key| read_u64(&base.join(format!("reason_{key}"))))
            .reduce(|a, b| a | b);
        if let Some(active) = active {
            limits.push(IntegratedGpuLimit {
                reason,
                active: active != 0,
                occurred: false,
            });
        }
    }
    limits
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn labelled_channels_across_hwmon_devices_and_xe_limits() {
        let root = std::env::temp_dir().join(format!("argus-gpu-hwmon-{}", std::process::id()));
        for (dir, files) in [
            (
                "hwmon/hwmon1",
                &[
                    ("temp1_label", "memory"),
                    ("temp1_input", "65000"),
                    ("in0_label", "vddnb"),
                    ("in0_input", "925"),
                ][..],
            ),
            (
                "hwmon/hwmon2",
                &[
                    ("temp7_label", "edge"),
                    ("temp7_input", "49000"),
                    ("temp7_crit", "97000"),
                    ("temp2_label", "junction"),
                    ("temp2_input", "71000"),
                    ("in3_label", "vddgfx"),
                    ("in3_input", "836"),
                    ("in2_label", "mvdd"),
                    ("in2_input", "1350"),
                ],
            ),
            (
                "throttle",
                &[
                    ("reason_pl2", "1"),
                    ("reason_pl1", "0"),
                    ("reason_thermal", "0"),
                ],
            ),
        ] {
            fs::create_dir_all(root.join(dir)).unwrap();
            for (key, value) in files {
                fs::write(root.join(dir).join(key), value).unwrap();
            }
        }
        let inputs = Inputs::discover(&root);
        let mut g = GpuStats::default();
        let mut d = GpuDetails::default();
        assert_eq!(inputs.critical(), Some(97.));
        assert!(inputs.sample(&mut g, &mut d));
        assert_eq!(
            (g.temperature, d.memory_c, d.hotspot_c),
            (Some(49.), Some(65.), Some(71.))
        );
        assert_eq!((g.voltage_mv, d.memory_mv), (Some(836), Some(1350.)));
        let limits = xe_limits(&root);
        assert_eq!(limits.len(), 2);
        assert!(limits[0].active && !limits[1].active);
        fs::remove_file(root.join("hwmon/hwmon2/in3_input")).unwrap();
        let mut next = GpuStats::default();
        inputs.sample(&mut next, &mut d);
        assert_eq!(next.voltage_mv, None);
        fs::remove_dir_all(root).unwrap();
    }
}
