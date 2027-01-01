//! System personalization colors.

use serde::Serialize;

/// The user's accent color and its system-generated shades, as `#rrggbb`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccentColors {
    pub accent: String,
    pub light1: String,
    pub light2: String,
    pub light3: String,
    pub dark1: String,
    pub dark2: String,
    pub dark3: String,
}

#[cfg(windows)]
pub fn accent_colors() -> Option<AccentColors> {
    use windows::UI::Color;
    use windows::UI::ViewManagement::{UIColorType, UISettings};
    let hex = |c: Color| format!("#{:02x}{:02x}{:02x}", c.R, c.G, c.B);
    let settings = UISettings::new().ok()?;
    let get = |t: UIColorType| settings.GetColorValue(t).ok().map(hex);
    Some(AccentColors {
        accent: get(UIColorType::Accent)?,
        light1: get(UIColorType::AccentLight1)?,
        light2: get(UIColorType::AccentLight2)?,
        light3: get(UIColorType::AccentLight3)?,
        dark1: get(UIColorType::AccentDark1)?,
        dark2: get(UIColorType::AccentDark2)?,
        dark3: get(UIColorType::AccentDark3)?,
    })
}

#[cfg(target_os = "linux")]
fn kde_accent(text: &str) -> Option<[u8; 3]> {
    let mut section = "";
    let mut selection = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            section = line;
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let mut parts = value.split(',').map(|v| v.trim().parse::<u8>());
        let (Some(Ok(r)), Some(Ok(g)), Some(Ok(b))) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        match (section, key.trim()) {
            ("[General]", "AccentColor") => return Some([r, g, b]),
            ("[Colors:Selection]", "BackgroundNormal") => selection = Some([r, g, b]),
            _ => {}
        }
    }
    selection
}

#[cfg(target_os = "linux")]
pub fn accent_colors() -> Option<AccentColors> {
    use std::path::PathBuf;
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))?;
    let rgb = kde_accent(&std::fs::read_to_string(dir.join("kdeglobals")).ok()?)?;
    let tint = |end: u16, step: u16| {
        let [r, g, b] = rgb.map(|v| (u16::from(v) * (5 - step) + end * step) / 5);
        format!("#{r:02x}{g:02x}{b:02x}")
    };
    Some(AccentColors {
        accent: tint(0, 0),
        light1: tint(255, 1),
        light2: tint(255, 2),
        light3: tint(255, 3),
        dark1: tint(0, 1),
        dark2: tint(0, 2),
        dark3: tint(0, 3),
    })
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn explicit_accent_takes_precedence() {
    assert_eq!(
        kde_accent("[Colors:Selection]\nBackgroundNormal=1,2,3\n[General]\nAccentColor=50,60,70"),
        Some([50, 60, 70])
    );
    assert_eq!(kde_accent("[General]\nAccentColor=500,1,2"), None);
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn accent_colors() -> Option<AccentColors> {
    None
}
