//! Lightweight PCI vendor/device name resolver backed by `/usr/share/hwdata/pci.ids`.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

const PCI_IDS_PATHS: [&str; 3] = [
    "/usr/share/hwdata/pci.ids",
    "/usr/share/misc/pci.ids",
    "/usr/share/pci.ids",
];

fn normalize_hex(raw: &str) -> String {
    raw.trim()
        .strip_prefix("0x")
        .or_else(|| raw.trim().strip_prefix("0X"))
        .unwrap_or(raw.trim())
        .to_ascii_lowercase()
}

/// Parses `pci.ids` text for a batch of `(vendor_hex, device_hex)` pairs in a single pass.
pub fn parse_pci_ids_for_targets(
    reader: impl BufRead,
    targets: &[(String, String)],
) -> HashMap<(String, String), (String, String)> {
    let mut found = HashMap::new();
    if targets.is_empty() {
        return found;
    }

    let mut needed_vendors: HashMap<String, Vec<String>> = HashMap::new();
    for (v, d) in targets {
        let nv = normalize_hex(v);
        let nd = normalize_hex(d);
        if nv.len() == 4 && nd.len() == 4 {
            needed_vendors.entry(nv).or_default().push(nd);
        }
    }
    if needed_vendors.is_empty() {
        return found;
    }

    let mut current_vendor: Option<(String, String)> = None;
    for line in reader.lines().map_while(Result::ok) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Class section begins with `C ` — stop after PCI vendor/device tables.
        if line.starts_with("C ") {
            break;
        }
        if line.starts_with("\t\t") {
            continue;
        }
        if let Some(rest) = line.strip_prefix('\t') {
            if let Some((vendor_id, vendor_name)) = current_vendor.as_ref()
                && rest.len() >= 6
                && rest.as_bytes()[4] == b' '
            {
                let dev_id = rest[..4].to_ascii_lowercase();
                if needed_vendors
                    .get(vendor_id)
                    .is_some_and(|list| list.iter().any(|d| d == &dev_id))
                {
                    let dev_name = rest[4..].trim().to_owned();
                    found.insert(
                        (vendor_id.clone(), dev_id),
                        (vendor_name.clone(), dev_name),
                    );
                    if found.len() == targets.len() {
                        break;
                    }
                }
            }
        } else if line.len() >= 6 && line.as_bytes()[4] == b' ' {
            let vendor_id = line[..4].to_ascii_lowercase();
            if needed_vendors.contains_key(&vendor_id) {
                let vendor_name = line[4..].trim().to_owned();
                current_vendor = Some((vendor_id, vendor_name));
            } else {
                current_vendor = None;
            }
        }
    }
    found
}

/// Resolves a batch of PCI `(vendor_id, device_id)` hex pairs using system `pci.ids`.
pub fn lookup_pci_devices(
    targets: &[(String, String)],
) -> HashMap<(String, String), (String, String)> {
    let normalized: Vec<(String, String)> = targets
        .iter()
        .map(|(v, d)| (normalize_hex(v), normalize_hex(d)))
        .collect();
    for path in PCI_IDS_PATHS {
        if Path::new(path).is_file()
            && let Ok(file) = File::open(path)
        {
            return parse_pci_ids_for_targets(BufReader::new(file), &normalized);
        }
    }
    HashMap::new()
}

pub fn lookup_pci_device(vendor_hex: &str, device_hex: &str) -> Option<(String, String)> {
    lookup_pci_device_with_subsys(vendor_hex, device_hex, None, None)
}

/// Known Intel CNVi Wi-Fi 7 modules whose subsystem IDs are newer than distro `pci.ids`.
pub fn known_intel_cnvi_wifi(
    vendor_hex: &str,
    device_hex: &str,
    subsys_vendor_hex: Option<&str>,
    subsys_device_hex: Option<&str>,
) -> Option<&'static str> {
    let v = normalize_hex(vendor_hex);
    let d = normalize_hex(device_hex);
    let sv = normalize_hex(subsys_vendor_hex?);
    let sd = normalize_hex(subsys_device_hex?);
    if v != "8086" || sv != "8086" {
        return None;
    }
    match (d.as_str(), sd.as_str()) {
        ("e440", "0314" | "0310") => Some("Intel Wi-Fi 7 BE213 320MHz"),
        ("e440", "0114" | "0110") => Some("Intel Wi-Fi 7 BE211 320MHz"),
        ("a840" | "7740" | "e440", "00e4" | "00e0") => Some("Intel Wi-Fi 7 BE201 320MHz"),
        _ => None,
    }
}

pub fn parse_pci_ids_with_subsys(
    reader: impl BufRead,
    vendor_hex: &str,
    device_hex: &str,
    subsys_vendor_hex: Option<&str>,
    subsys_device_hex: Option<&str>,
) -> Option<(String, String)> {
    let nv = normalize_hex(vendor_hex);
    let nd = normalize_hex(device_hex);
    if nv.len() != 4 || nd.len() != 4 {
        return None;
    }
    let nsv = subsys_vendor_hex.map(normalize_hex).filter(|s| s.len() == 4);
    let nsd = subsys_device_hex.map(normalize_hex).filter(|s| s.len() == 4);

    let mut in_vendor: Option<String> = None;
    let mut in_device: Option<String> = None;
    for line in reader.lines().map_while(Result::ok) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with("C ") {
            break;
        }
        if let Some(rest) = line.strip_prefix("\t\t") {
            if let (Some(vn), Some(_dn), Some(sv), Some(sd)) =
                (in_vendor.as_ref(), in_device.as_ref(), nsv.as_ref(), nsd.as_ref())
                && rest.len() >= 11
                && rest.as_bytes()[4] == b' '
                && rest.as_bytes()[9] == b' '
                && rest[..4].eq_ignore_ascii_case(sv)
                && rest[5..9].eq_ignore_ascii_case(sd)
            {
                return Some((vn.clone(), rest[9..].trim().to_owned()));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix('\t') {
            if let (Some(vn), Some(dn)) = (in_vendor.as_ref(), in_device.take()) {
                return Some((vn.clone(), dn));
            }
            if in_vendor.is_some()
                && rest.len() >= 6
                && rest.as_bytes()[4] == b' '
                && rest[..4].eq_ignore_ascii_case(&nd)
            {
                in_device = Some(rest[4..].trim().to_owned());
            }
        } else if line.len() >= 6 && line.as_bytes()[4] == b' ' {
            if let (Some(vn), Some(dn)) = (in_vendor.take(), in_device.take()) {
                return Some((vn, dn));
            }
            if line[..4].eq_ignore_ascii_case(&nv) {
                in_vendor = Some(line[4..].trim().to_owned());
            }
        }
    }
    if let (Some(vn), Some(dn)) = (in_vendor, in_device) {
        return Some((vn, dn));
    }
    None
}

/// Resolves a PCI `(vendor, device)` pair, preferring the subsystem name when present.
pub fn lookup_pci_device_with_subsys(
    vendor_hex: &str,
    device_hex: &str,
    subsys_vendor_hex: Option<&str>,
    subsys_device_hex: Option<&str>,
) -> Option<(String, String)> {
    for path in PCI_IDS_PATHS {
        if Path::new(path).is_file()
            && let Ok(file) = File::open(path)
        {
            return parse_pci_ids_with_subsys(
                BufReader::new(file),
                vendor_hex,
                device_hex,
                subsys_vendor_hex,
                subsys_device_hex,
            );
        }
    }
    None
}

pub fn short_vendor(vendor: &str) -> &str {
    match vendor {
        v if v.starts_with("Intel Corporation") => "Intel",
        v if v.contains("AMD/ATI") || v.starts_with("Advanced Micro Devices") => "AMD",
        v if v.starts_with("NVIDIA Corporation") => "NVIDIA",
        v if v.starts_with("Realtek Semiconductor") => "Realtek",
        v if v.starts_with("Qualcomm") => "Qualcomm",
        v if v.starts_with("Broadcom") => "Broadcom",
        v if v.starts_with("MediaTek") => "MediaTek",
        v => v,
    }
}

pub fn format_pci_label(vendor: &str, device: &str) -> String {
    let short = short_vendor(vendor);
    let dev = device.trim();
    if dev.is_empty() {
        short.to_owned()
    } else if dev.to_ascii_lowercase().starts_with(&short.to_ascii_lowercase()) {
        dev.to_owned()
    } else {
        format!("{short} {dev}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    const SAMPLE_PCI_IDS: &str = "\
# comment
1002  Advanced Micro Devices, Inc. [AMD/ATI]
\t744c  Navi 31 [Radeon RX 7900 XT/7900 XTX/7900M]
\t\t1002 0e3a  Radeon RX 7900 XTX
10de  NVIDIA Corporation
\t2684  AD102 [GeForce RTX 4090]
14e4  Broadcom Inc. and subsidiaries
\tb080  BCM56080 Firelight2 Switch ASIC
8086  Intel Corporation
\t57b4  Ethernet Connection (23) I219-V
\tb080  Panther Lake [Arc B390]
C 00  Unclassified device
";

    #[test]
    fn resolves_vendor_and_device_without_cross_vendor_collision() {
        let targets = vec![
            ("0x8086".into(), "0xB080".into()),
            ("1002".into(), "744c".into()),
            ("10de".into(), "2684".into()),
            ("9999".into(), "0001".into()),
        ];
        let map = parse_pci_ids_for_targets(Cursor::new(SAMPLE_PCI_IDS), &targets);
        assert_eq!(
            map.get(&("8086".into(), "b080".into())).map(|(v, d)| format_pci_label(v, d)),
            Some("Intel Panther Lake [Arc B390]".into())
        );
        assert_eq!(
            map.get(&("1002".into(), "744c".into())).map(|(v, d)| format_pci_label(v, d)),
            Some("AMD Navi 31 [Radeon RX 7900 XT/7900 XTX/7900M]".into())
        );
        assert_eq!(
            map.get(&("10de".into(), "2684".into())).map(|(v, d)| format_pci_label(v, d)),
            Some("NVIDIA AD102 [GeForce RTX 4090]".into())
        );
        assert!(!map.contains_key(&("9999".into(), "0001".into())));
    }

    #[test]
    fn resolves_subsystems_and_known_intel_wifi7() {
        let sample = "\
8086  Intel Corporation
\t57b4  Ethernet Connection (25) I219-V
\te440  Core Ultra Processors (Series 3) CNVi Wi-Fi
\t\t8086 0114  Wi-Fi 7 BE211 320MHz
";
        let be211 = parse_pci_ids_with_subsys(
            Cursor::new(sample),
            "0x8086",
            "0xe440",
            Some("0x8086"),
            Some("0x0114"),
        )
        .map(|(v, d)| format_pci_label(&v, &d));
        assert_eq!(be211.as_deref(), Some("Intel Wi-Fi 7 BE211 320MHz"));

        let i219 = parse_pci_ids_with_subsys(
            Cursor::new(sample),
            "0x8086",
            "0x57b4",
            Some("0x17aa"),
            Some("0x3850"),
        )
        .map(|(v, d)| format_pci_label(&v, &d));
        assert_eq!(i219.as_deref(), Some("Intel Ethernet Connection (25) I219-V"));

        assert_eq!(
            known_intel_cnvi_wifi("0x8086", "0xe440", Some("0x8086"), Some("0x0314")),
            Some("Intel Wi-Fi 7 BE213 320MHz")
        );
        assert_eq!(
            known_intel_cnvi_wifi("0x8086", "0xe440", Some("0x8086"), Some("0x0114")),
            Some("Intel Wi-Fi 7 BE211 320MHz")
        );
    }
}
