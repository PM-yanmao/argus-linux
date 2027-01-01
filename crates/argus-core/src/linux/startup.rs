//! XDG autostart entries from `~/.config/autostart/*.desktop` and `/etc/xdg/autostart/*.desktop`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::ActionError;
use crate::i18n::Locale;
use crate::startup::StartupItem;

fn user_autostart_dir() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("autostart"));
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config/autostart"))
}

fn system_autostart_dir() -> PathBuf {
    PathBuf::from("/etc/xdg/autostart")
}

fn strip_exec_field_codes(exec: &str) -> Option<String> {
    let trimmed = exec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = trimmed.split_whitespace().peekable();
    while let Some(&tok) = parts.peek() {
        if tok == "env" || (tok.contains('=') && !tok.starts_with('/') && !tok.starts_with('"')) {
            parts.next();
        } else {
            break;
        }
    }
    let first = parts.next()?;
    let cleaned = first.trim_matches('"').trim_matches('\'');
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned.to_owned())
    }
}

fn resolve_executable(bin: &str) -> Option<String> {
    let p = Path::new(bin);
    if p.is_absolute() || bin.contains('/') {
        return p.exists().then(|| bin.to_owned());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

pub fn infer_publisher(filename: &str, fields: &HashMap<String, String>) -> Option<String> {
    for key in ["X-Vendor", "X-GNOME-Autostart-Vendor", "Vendor"] {
        if let Some(val) = fields.get(key).map(|s| s.trim()).filter(|s| !s.is_empty()) {
            return Some(val.to_owned());
        }
    }
    let lower = filename.to_ascii_lowercase();
    for (prefix, vendor) in [
        ("org.kde.", "KDE"),
        ("org.gnome.", "GNOME"),
        ("org.freedesktop.", "freedesktop.org"),
        ("com.google.", "Google"),
        ("org.mozilla.", "Mozilla"),
        ("com.valvesoftware.", "Valve"),
        ("dev.argus.", "Argus"),
        ("com.microsoft.", "Microsoft"),
        ("com.spotify.", "Spotify"),
        ("org.telegram.", "Telegram"),
        ("com.discordapp.", "Discord"),
    ] {
        if lower.starts_with(prefix) {
            return Some(vendor.to_owned());
        }
    }
    None
}

fn parse_desktop_entry(
    filename: &str,
    content: &str,
    location: &'static str,
    machine: bool,
    prefer_zh: bool,
) -> Option<StartupItem> {
    let mut in_entry = false;
    let mut fields: HashMap<String, String> = HashMap::new();
    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            fields.entry(k.trim().to_owned()).or_insert_with(|| v.trim().to_owned());
        }
    }
    let exec = fields.get("Exec").cloned().unwrap_or_default();
    let hidden = fields
        .get("Hidden")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let gnome_enabled = fields
        .get("X-GNOME-Autostart-enabled")
        .map(|v| !v.eq_ignore_ascii_case("false"));
    let enabled = !hidden && gnome_enabled != Some(false);

    let name = if prefer_zh {
        fields
            .get("Name[zh_CN]")
            .or_else(|| fields.get("Name[zh]"))
            .or_else(|| fields.get("Name"))
    } else {
        fields.get("Name")
    }
    .cloned()
    .filter(|s| !s.is_empty())
    .unwrap_or_else(|| filename.trim_end_matches(".desktop").to_owned());

    let description = if prefer_zh {
        fields
            .get("Comment[zh_CN]")
            .or_else(|| fields.get("Comment[zh]"))
            .or_else(|| fields.get("Comment"))
    } else {
        fields.get("Comment")
    }
    .cloned()
    .filter(|s| !s.is_empty());

    let target_bin = fields
        .get("TryExec")
        .filter(|s| !s.is_empty())
        .cloned()
        .or_else(|| strip_exec_field_codes(&exec));
    let resolved = target_bin.as_deref().and_then(resolve_executable);
    let exists = target_bin.is_none() || resolved.is_some();

    Some(StartupItem {
        id: format!("{location}|{filename}"),
        name,
        entry: filename.to_owned(),
        command: exec,
        path: resolved.or(target_bin),
        location,
        triggers: vec!["logon"],
        machine,
        enabled,
        blocked: None,
        exists,
        publisher: infer_publisher(filename, &fields),
        description,
        icon: None,
    })
}

pub fn list() -> Vec<StartupItem> {
    let prefer_zh = matches!(crate::i18n::locale(), Locale::ZhCn | Locale::ZhTw);
    let mut entries: BTreeMap<String, StartupItem> = BTreeMap::new();

    let sys_dir = system_autostart_dir();
    if let Ok(dir) = fs::read_dir(&sys_dir) {
        for entry in dir.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if !fname.ends_with(".desktop") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(entry.path())
                && let Some(item) =
                    parse_desktop_entry(&fname, &text, "commonFolder", true, prefer_zh)
            {
                entries.insert(fname, item);
            }
        }
    }

    if let Some(user_dir) = user_autostart_dir()
        && let Ok(dir) = fs::read_dir(&user_dir)
    {
        for entry in dir.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if !fname.ends_with(".desktop") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(entry.path())
                && let Some(item) =
                    parse_desktop_entry(&fname, &text, "userFolder", false, prefer_zh)
            {
                entries.insert(fname, item);
            }
        }
    }

    entries.into_values().collect()
}

fn parse_id(id: &str) -> Result<(&str, &str), ActionError> {
    let (location, filename) = id.split_once('|').ok_or(ActionError::NotFound)?;
    if filename.is_empty()
        || !filename.ends_with(".desktop")
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains("..")
    {
        return Err(ActionError::Refused);
    }
    Ok((location, filename))
}

fn update_desktop_enabled(content: &str, enabled: bool) -> String {
    let mut out = Vec::new();
    let mut in_entry = false;
    let mut saw_entry = false;
    let mut wrote_hidden = false;
    let mut wrote_gnome = false;
    let hidden_line = format!("Hidden={}", if enabled { "false" } else { "true" });
    let gnome_line = format!(
        "X-GNOME-Autostart-enabled={}",
        if enabled { "true" } else { "false" }
    );

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_entry {
                if !wrote_hidden {
                    out.push(hidden_line.clone());
                    wrote_hidden = true;
                }
                if !wrote_gnome {
                    out.push(gnome_line.clone());
                    wrote_gnome = true;
                }
            }
            in_entry = trimmed == "[Desktop Entry]";
            saw_entry |= in_entry;
            out.push(line.to_owned());
            continue;
        }
        if in_entry && trimmed.starts_with("Hidden=") {
            if !wrote_hidden {
                out.push(hidden_line.clone());
                wrote_hidden = true;
            }
            continue;
        }
        if in_entry && trimmed.starts_with("X-GNOME-Autostart-enabled=") {
            if !wrote_gnome {
                out.push(gnome_line.clone());
                wrote_gnome = true;
            }
            continue;
        }
        out.push(line.to_owned());
    }
    if !saw_entry {
        out.push("[Desktop Entry]".into());
        out.push("Type=Application".into());
    }
    if !wrote_hidden {
        out.push(hidden_line);
    }
    if !wrote_gnome {
        out.push(gnome_line);
    }
    out.join("\n") + "\n"
}

pub fn set_enabled(id: &str, enabled: bool) -> Result<(), ActionError> {
    let (location, filename) = parse_id(id)?;
    let user_dir = user_autostart_dir().ok_or(ActionError::StartupUnavailable)?;
    let user_file = user_dir.join(filename);
    let source = if user_file.is_file() {
        user_file.clone()
    } else if location == "commonFolder" {
        let sys_file = system_autostart_dir().join(filename);
        if sys_file.is_file() {
            sys_file
        } else {
            return Err(ActionError::NotFound);
        }
    } else {
        return Err(ActionError::NotFound);
    };
    let content = fs::read_to_string(&source).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            ActionError::AccessDenied
        } else {
            ActionError::NotFound
        }
    })?;
    fs::create_dir_all(&user_dir).map_err(|e| ActionError::Os {
        code: e.raw_os_error().unwrap_or(libc::EIO) as u32,
    })?;
    let updated = update_desktop_enabled(&content, enabled);
    fs::write(&user_file, updated).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            ActionError::AccessDenied
        } else {
            ActionError::Os {
                code: e.raw_os_error().unwrap_or(libc::EIO) as u32,
            }
        }
    })
}

pub fn delete(id: &str) -> Result<(), ActionError> {
    let (location, filename) = parse_id(id)?;
    if location == "commonFolder" {
        let sys_file = system_autostart_dir().join(filename);
        return fs::remove_file(&sys_file).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                ActionError::AccessDenied
            } else if e.kind() == std::io::ErrorKind::NotFound {
                ActionError::NotFound
            } else {
                ActionError::Os {
                    code: e.raw_os_error().unwrap_or(libc::EIO) as u32,
                }
            }
        });
    }
    let user_dir = user_autostart_dir().ok_or(ActionError::StartupUnavailable)?;
    let user_file = user_dir.join(filename);
    fs::remove_file(&user_file).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            ActionError::AccessDenied
        } else if e.kind() == std::io::ErrorKind::NotFound {
            ActionError::NotFound
        } else {
            ActionError::Os {
                code: e.raw_os_error().unwrap_or(libc::EIO) as u32,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_entries_and_toggles_enabled() {
        let sample = "\
[Desktop Entry]
Type=Application
Name=Demo App
Name[zh_CN]=示例应用
Comment=Runs on login
Exec=/bin/sh -c true %u
Hidden=false
X-GNOME-Autostart-enabled=false
";
        let item = parse_desktop_entry("demo.desktop", sample, "userFolder", false, true).unwrap();
        assert_eq!(item.name, "示例应用");
        assert!(!item.enabled);
        assert_eq!(item.id, "userFolder|demo.desktop");
        assert_eq!(item.path.as_deref(), Some("/bin/sh"));

        let enabled_text = update_desktop_enabled(sample, true);
        let toggled =
            parse_desktop_entry("demo.desktop", &enabled_text, "userFolder", false, false).unwrap();
        assert_eq!(toggled.name, "Demo App");
        assert!(toggled.enabled);
    }

    #[test]
    fn infers_startup_publisher() {
        let mut fields = HashMap::new();
        assert_eq!(
            infer_publisher("org.kde.dolphin.desktop", &fields).as_deref(),
            Some("KDE")
        );
        assert_eq!(
            infer_publisher("dev.argus.taskmanager.desktop", &fields).as_deref(),
            Some("Argus")
        );
        assert_eq!(infer_publisher("custom.desktop", &fields), None);
        fields.insert("X-Vendor".to_owned(), "Acme Corp".to_owned());
        assert_eq!(
            infer_publisher("custom.desktop", &fields).as_deref(),
            Some("Acme Corp")
        );
    }
}
