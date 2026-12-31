//! The motherboard's model and firmware version, for reports about hardware
//! support. Read by name from what Windows copied out of SMBIOS: serial
//! numbers, asset tags and the UUID are not asked for.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BoardIdentity {
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    pub bios: Option<String>,
}

#[cfg(windows)]
pub fn board_identity() -> BoardIdentity {
    use super::registry::reg_string;
    use windows::core::w;
    let key = w!(r"HARDWARE\DESCRIPTION\System\BIOS");
    let read = |value| reg_string(key, value).filter(|text| !text.is_empty());
    BoardIdentity {
        manufacturer: read(w!("BaseBoardManufacturer")),
        product: read(w!("BaseBoardProduct")),
        bios: read(w!("BIOSVersion")),
    }
}

#[cfg(target_os = "linux")]
pub fn board_identity() -> BoardIdentity {
    fn read_dmi(file: &str) -> Option<String> {
        let raw = std::fs::read_to_string(format!("/sys/devices/virtual/dmi/id/{file}")).ok()?;
        let s = raw.trim();
        if s.is_empty()
            || matches!(
                s.to_ascii_lowercase().as_str(),
                "none"
                    | "unknown"
                    | "not specified"
                    | "default string"
                    | "no asset tag"
                    | "to be filled by o.e.m."
            )
        {
            None
        } else {
            Some(s.to_owned())
        }
    }
    BoardIdentity {
        manufacturer: read_dmi("board_vendor").or_else(|| read_dmi("sys_vendor")),
        product: read_dmi("board_name").or_else(|| read_dmi("product_name")),
        bios: read_dmi("bios_version"),
    }
}
