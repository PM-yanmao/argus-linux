use super::read_trimmed;
use std::{fs, path::Path};

fn rate(router: &Path, direction: &str) -> Option<f32> {
    let speed = read_trimmed(&router.join(format!("{direction}_speed")))?;
    let speed = speed.strip_suffix(" Gb/s")?.parse::<f32>().ok()?;
    let lanes = read_trimmed(&router.join(format!("{direction}_lanes")))?
        .parse::<u8>()
        .ok()?;
    let total = speed * f32::from(lanes);
    (total.is_finite() && total > 0.).then_some(total)
}

pub(super) fn link(device: &Path) -> Option<(String, f32, f32)> {
    if read_trimmed(&device.join("removable"))? != "removable" {
        return None;
    }
    // Only follow the GPU's own PCI ancestry to its USB4 controller.
    let pci = device.canonicalize().ok()?;
    let mut routers = Vec::new();
    for bridge in pci
        .ancestors()
        .skip(1)
        .take_while(|p| p.join("vendor").exists())
    {
        for entry in fs::read_dir(bridge).ok()?.flatten() {
            if !entry
                .file_name()
                .to_string_lossy()
                .starts_with("supplier:pci:")
            {
                continue;
            }
            let controller = entry.path().join("supplier");
            for domain in fs::read_dir(controller).ok()?.flatten() {
                let name = domain.file_name();
                let Some(id) = name.to_str().and_then(|s| s.strip_prefix("domain")) else {
                    continue;
                };
                let root = domain.path().join(format!("{id}-0"));
                for child in fs::read_dir(root).ok()?.flatten() {
                    if child
                        .file_name()
                        .to_string_lossy()
                        .starts_with(&format!("{id}-"))
                        && read_trimmed(&child.path().join("authorized")).as_deref() == Some("1")
                    {
                        routers.push(child.path());
                    }
                }
            }
        }
    }
    // Multiple connected ports cannot be assigned by enumeration order.
    let [router] = routers.as_slice() else {
        return None;
    };
    let tx = rate(router, "tx")?;
    let rx = rate(router, "rx")?;
    let generation = read_trimmed(&router.join("generation"))?;
    Some((transport(&generation, tx, rx)?.into(), tx, rx))
}

// USB4 v2 and Thunderbolt 5 share the 80/120 Gb/s link modes.
// Sysfs reports the signaling mode, not Thunderbolt certification.
fn transport(generation: &str, tx: f32, rx: f32) -> Option<&'static str> {
    match generation {
        "4" if tx.max(rx) >= 80. => Some("USB4 v2 / TB5"),
        "5" => Some("USB4 v2 / TB5"),
        "4" => Some("USB4"),
        "3" => Some("Thunderbolt 3"),
        _ => None,
    }
}

#[test]
fn negotiated_modes() {
    assert_eq!(transport("4", 40., 40.), Some("USB4"));
    for (tx, rx) in [(80., 80.), (120., 40.), (40., 120.)] {
        assert_eq!(transport("4", tx, rx), Some("USB4 v2 / TB5"));
    }
}
