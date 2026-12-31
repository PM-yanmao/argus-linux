//! Linux application display-name and PNG icon resolution via XDG `.desktop`
//! entries and freedesktop icon themes.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const MAX_ICON_BYTES: u64 = 256 * 1024;

const ICON_SIZES: &[&str] = &[
    "32x32", "48x48", "64x64", "24x24", "22x22", "128x128", "16x16", "256x256",
];
const ICON_CATEGORIES: &[&str] = &["apps", "categories", "status", "mimetypes", "devices"];

#[derive(Clone, Debug)]
struct DesktopEntry {
    name: Option<String>,
    icon: Option<String>,
}

/// Index mapping normalized executable basenames and `StartupWMClass` values to
/// desktop entry metadata and cached PNG icon bytes.
pub struct DesktopIndex {
    entries: HashMap<String, DesktopEntry>,
    icon_roots: Vec<PathBuf>,
    pixmaps_dir: PathBuf,
    icon_cache: HashMap<String, Option<Vec<u8>>>,
}

impl DesktopIndex {
    pub fn build() -> Self {
        let is_zh = crate::i18n::shown_tag().starts_with("zh");
        let mut app_dirs = vec![
            PathBuf::from("/usr/share/applications"),
            PathBuf::from("/usr/local/share/applications"),
            PathBuf::from("/var/lib/flatpak/exports/share/applications"),
            PathBuf::from("/var/lib/snapd/desktop/applications"),
        ];
        if let Some(data_home) = xdg_data_home() {
            app_dirs.push(data_home.join("applications"));
            app_dirs.push(data_home.join("flatpak/exports/share/applications"));
        }

        let mut entries = HashMap::new();
        for dir in app_dirs {
            scan_desktop_dir(&dir, is_zh, &mut entries);
        }

        let mut icon_roots = Vec::new();
        if let Some(data_home) = xdg_data_home() {
            icon_roots.push(data_home.join("icons/hicolor"));
            icon_roots.push(data_home.join("flatpak/exports/share/icons/hicolor"));
        }
        for root in [
            "/usr/share/icons/hicolor",
            "/usr/share/icons/breeze",
            "/usr/share/icons/breeze-dark",
            "/usr/share/icons/Adwaita",
            "/usr/share/icons/Papirus",
            "/var/lib/flatpak/exports/share/icons/hicolor",
        ] {
            let p = PathBuf::from(root);
            if p.is_dir() {
                icon_roots.push(p);
            }
        }

        Self {
            entries,
            icon_roots,
            pixmaps_dir: PathBuf::from("/usr/share/pixmaps"),
            icon_cache: HashMap::new(),
        }
    }

    /// Resolves `(display_name, png_bytes)` for an executable path.
    pub fn resolve(&mut self, exe_path: &str) -> (Option<String>, Option<Vec<u8>>) {
        let raw_base = Path::new(exe_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(exe_path);
        let base_lower = raw_base.to_ascii_lowercase();
        let stripped = strip_bin_suffix(&base_lower);

        let entry = self
            .entries
            .get(&base_lower)
            .or_else(|| stripped.and_then(|s| self.entries.get(s)))
            .cloned();

        let description = entry.as_ref().and_then(|e| e.name.clone());
        let mut icon_png = entry
            .as_ref()
            .and_then(|e| e.icon.as_deref())
            .and_then(|name| self.load_icon_cached(name));

        if icon_png.is_none() {
            icon_png = self.load_icon_cached(&base_lower);
        }
        if icon_png.is_none()
            && let Some(s) = stripped
        {
            icon_png = self.load_icon_cached(s);
        }
        (description, icon_png)
    }

    fn load_icon_cached(&mut self, icon_name: &str) -> Option<Vec<u8>> {
        if icon_name.is_empty() {
            return None;
        }
        if let Some(cached) = self.icon_cache.get(icon_name) {
            return cached.clone();
        }
        let loaded = load_icon_from_roots(icon_name, &self.icon_roots, &self.pixmaps_dir);
        if self.icon_cache.len() < 1024 {
            self.icon_cache.insert(icon_name.to_owned(), loaded.clone());
        }
        loaded
    }
}

fn xdg_data_home() -> Option<PathBuf> {
    if let Ok(dir) = std::env::var("XDG_DATA_HOME")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".local/share"))
}

fn strip_bin_suffix(name: &str) -> Option<&str> {
    name.strip_suffix("-bin")
        .or_else(|| name.strip_suffix(".bin"))
        .filter(|s| !s.is_empty())
}

fn scan_desktop_dir(dir: &Path, is_zh: bool, out: &mut HashMap<String, DesktopEntry>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            continue;
        }
        if path.extension().and_then(|e| e.to_str()) != Some("desktop") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let (keys, info) = parse_desktop_entry(&text, is_zh);
        if info.icon.is_none() && info.name.is_none() {
            continue;
        }
        for key in keys {
            // Keep earlier entries that already have an icon; upgrade iconless ones.
            match out.get(&key) {
                Some(existing) if existing.icon.is_some() => {}
                _ => {
                    out.insert(key, info.clone());
                }
            }
        }
    }
}

fn parse_desktop_entry(text: &str, is_zh: bool) -> (Vec<String>, DesktopEntry) {
    let mut in_entry = false;
    let mut name: Option<String> = None;
    let mut name_zh: Option<String> = None;
    let mut icon: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut wm_class: Option<String> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_entry = trimmed == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let k = k.trim();
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        match k {
            "Name" => name = Some(v.to_owned()),
            "Name[zh_CN]" | "Name[zh]" if name_zh.is_none() || k == "Name[zh_CN]" => {
                name_zh = Some(v.to_owned());
            }
            "Icon" => icon = Some(v.to_owned()),
            "Exec" => exec = Some(v.to_owned()),
            "StartupWMClass" => wm_class = Some(v.to_ascii_lowercase()),
            _ => {}
        }
    }

    let mut keys = Vec::new();
    if let Some(exec_str) = exec
        && let Some(base) = normalize_exec_basename(&exec_str)
    {
        keys.push(base);
    }
    if let Some(wm) = wm_class
        && !wm.is_empty()
        && !keys.contains(&wm)
    {
        keys.push(wm);
    }

    let display_name = if is_zh {
        name_zh.or(name)
    } else {
        name.or(name_zh)
    };
    (
        keys,
        DesktopEntry {
            name: display_name,
            icon,
        },
    )
}

/// Extracts a normalized lowercase executable basename from a `.desktop` `Exec=` line.
fn normalize_exec_basename(exec: &str) -> Option<String> {
    let mut tokens = split_exec_tokens(exec).into_iter().peekable();
    while let Some(tok) = tokens.next() {
        let base = Path::new(&tok)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&tok);
        if base == "env" {
            // Skip `KEY=VAL` assignments following `env`.
            while let Some(next) = tokens.peek() {
                if next.contains('=') || next.starts_with('-') {
                    tokens.next();
                } else {
                    break;
                }
            }
            continue;
        }
        if base == "flatpak" {
            // e.g. `flatpak run --branch=... com.app.Id`
            while let Some(next) = tokens.next() {
                if next == "run" || next.starts_with('-') {
                    continue;
                }
                return Some(next.to_ascii_lowercase());
            }
            return None;
        }
        if tok.contains('=') && !tok.starts_with('/') {
            continue;
        }
        if !base.is_empty() {
            return Some(base.to_ascii_lowercase());
        }
    }
    None
}

fn split_exec_tokens(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in exec.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {
                if ch == '\\' {
                    escaped = true;
                } else {
                    cur.push(ch);
                }
            }
            None => match ch {
                '"' | '\'' => quote = Some(ch),
                '\\' => escaped = true,
                c if c.is_whitespace() => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                c => cur.push(c),
            },
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn load_icon_from_roots(
    icon_name: &str,
    icon_roots: &[PathBuf],
    pixmaps_dir: &Path,
) -> Option<Vec<u8>> {
    if icon_name.starts_with('/') {
        let p = Path::new(icon_name);
        if p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("png"))
        {
            return read_png_checked(p);
        }
        return None;
    }

    let file_png = if icon_name.ends_with(".png") {
        icon_name.to_owned()
    } else {
        format!("{icon_name}.png")
    };

    for root in icon_roots {
        for size in ICON_SIZES {
            for cat in ICON_CATEGORIES {
                let candidate = root.join(size).join(cat).join(&file_png);
                if let Some(bytes) = read_png_checked(&candidate) {
                    return Some(bytes);
                }
            }
        }
    }

    let pixmap = pixmaps_dir.join(&file_png);
    read_png_checked(&pixmap)
}

fn read_png_checked(path: &Path) -> Option<Vec<u8>> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_ICON_BYTES {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    bytes.starts_with(PNG_MAGIC).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_entry_and_normalizes_exec() {
        let sample = "\
[Desktop Entry]
Type=Application
Name=Files
Name[zh_CN]=文件
Exec=env FOO=1 \"/usr/bin/dolphin\" %u
Icon=system-file-manager
StartupWMClass=Dolphin
";
        let (keys, entry) = parse_desktop_entry(sample, true);
        assert_eq!(entry.name.as_deref(), Some("文件"));
        assert_eq!(entry.icon.as_deref(), Some("system-file-manager"));
        assert_eq!(keys, vec!["dolphin"]);

        let (keys_en, entry_en) = parse_desktop_entry(sample, false);
        assert_eq!(entry_en.name.as_deref(), Some("Files"));
        assert_eq!(keys_en, vec!["dolphin"]);

        assert_eq!(
            normalize_exec_basename("flatpak run --branch=stable org.mozilla.firefox"),
            Some("org.mozilla.firefox".to_owned())
        );
    }

    #[test]
    fn resolves_png_from_host_icon_themes_if_present() {
        let mut idx = DesktopIndex::build();
        let probe = "/usr/share/icons/hicolor/128x128/apps/ark.png";
        if Path::new(probe).is_file() {
            let png = idx.load_icon_cached("ark");
            assert!(png.is_some(), "expected ark.png to resolve");
            assert!(png.unwrap().starts_with(PNG_MAGIC));
        }
    }
}
