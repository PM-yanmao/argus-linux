use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};

const APPLET_UUID: &str = "argus-monitor@dev.argus";
const DESKLET_UUID: &str = "argus-desktop@dev.argus";
const CINNAMON_SCHEMA: &str = "org.cinnamon";

pub(super) struct Cinnamon {
    applet_updated: AtomicBool,
    desklet_updated: AtomicBool,
}

impl Cinnamon {
    pub(super) fn new() -> Self {
        Self {
            applet_updated: AtomicBool::new(false),
            desklet_updated: AtomicBool::new(false),
        }
    }
}

fn data_dir() -> io::Result<PathBuf> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or(io::ErrorKind::NotFound)?;
    if !home.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(home)
}

fn write_if_changed(path: &Path, data: &str) -> io::Result<bool> {
    let existed = path.exists();
    if existed && fs::read_to_string(path).ok().as_deref() == Some(data) {
        return Ok(false);
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
    fs::create_dir_all(parent)?;
    let tmp = path.with_extension(format!("new-{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    fs::File::create_new(&tmp)?.write_all(data.as_bytes())?;
    fs::rename(&tmp, path)?;
    Ok(existed)
}

fn gsettings_bin() -> &'static str {
    if Path::new("/usr/bin/gsettings").exists() {
        "/usr/bin/gsettings"
    } else {
        "gsettings"
    }
}

fn gsettings_get(key: &str) -> io::Result<String> {
    let out = Command::new(gsettings_bin())
        .args(["get", CINNAMON_SCHEMA, key])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "gsettings get {key} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn gsettings_set(key: &str, value: &str) -> io::Result<()> {
    let out = Command::new(gsettings_bin())
        .args(["set", CINNAMON_SCHEMA, key, value])
        .output()?;
    if !out.status.success() {
        return Err(io::Error::other(format!(
            "gsettings set {key} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

fn parse_gvariant_strv(raw: &str) -> Result<Vec<String>, io::Error> {
    let s = raw.trim();
    if s == "@as []" || s == "[]" {
        return Ok(Vec::new());
    }
    let inner = s
        .strip_prefix('[')
        .and_then(|v| v.strip_suffix(']'))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid gvariant strv"))?;
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(c) if c.is_whitespace()) {
            chars.next();
        }
        let Some(&quote) = chars.peek() else {
            break;
        };
        if quote != '\'' && quote != '"' {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "expected quoted string in gvariant strv",
            ));
        }
        chars.next();
        let mut item = String::new();
        let mut closed = false;
        while let Some(c) = chars.next() {
            if c == '\\' {
                let escaped = chars.next().ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "unterminated escape")
                })?;
                match escaped {
                    '\\' | '\'' | '"' => item.push(escaped),
                    'n' => item.push('\n'),
                    't' => item.push('\t'),
                    'r' => item.push('\r'),
                    other => item.push(other),
                }
            } else if c == quote {
                closed = true;
                break;
            } else {
                item.push(c);
            }
        }
        if !closed {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unterminated string in gvariant strv",
            ));
        }
        out.push(item);
        while matches!(chars.peek(), Some(c) if c.is_whitespace()) {
            chars.next();
        }
        match chars.peek() {
            Some(',') => {
                chars.next();
            }
            None => break,
            Some(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "expected comma in gvariant strv",
                ));
            }
        }
    }
    Ok(out)
}

fn format_gvariant_strv(items: &[String]) -> String {
    if items.is_empty() {
        return "@as []".to_owned();
    }
    let body = items
        .iter()
        .map(|s| {
            let escaped = s.replace('\\', "\\\\").replace('\'', "\\'");
            format!("'{escaped}'")
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("[{body}]")
}

/// Prefer the panel assigned to monitor 0, otherwise the first enabled panel.
fn pick_primary_panel(panels_enabled: &[String]) -> String {
    let mut first = None;
    for entry in panels_enabled {
        let mut parts = entry.split(':');
        let Some(id) = parts.next().filter(|s| !s.is_empty()) else {
            continue;
        };
        let monitor = parts.next().unwrap_or("");
        if first.is_none() {
            first = Some(id.to_owned());
        }
        if monitor == "0" {
            return id.to_owned();
        }
    }
    first.unwrap_or_else(|| "1".to_owned())
}

fn clean_uuid(uuid: &str) -> &str {
    uuid.trim_start_matches('!')
}

fn upsert_applet_entries(
    entries: &[String],
    target_panel: &str,
    next_id: i32,
) -> (Vec<String>, Option<i32>, bool) {
    let mut updated = entries.to_vec();
    let mut found = false;
    let mut changed = false;
    let mut max_existing = -1_i32;

    for entry in &mut updated {
        let mut parts: Vec<String> = entry.split(':').map(str::to_owned).collect();
        if parts.len() > 4 {
            if let Ok(id) = parts[4].parse::<i32>() {
                max_existing = max_existing.max(id);
            }
            if clean_uuid(&parts[3]) == APPLET_UUID {
                found = true;
                if parts[3].starts_with('!') {
                    parts[3] = APPLET_UUID.to_owned();
                    *entry = parts.join(":");
                    changed = true;
                }
            }
        }
    }

    if found {
        return (updated, None, changed);
    }

    let panel_key = format!("panel{target_panel}");
    let alloc_id = next_id.max(max_existing.saturating_add(1)).max(0);
    for entry in &mut updated {
        let mut parts: Vec<String> = entry.split(':').map(str::to_owned).collect();
        if parts.len() > 4
            && parts[0] == panel_key
            && parts[1] == "right"
            && let Ok(order) = parts[2].parse::<i32>()
            && order >= 0
        {
            parts[2] = order.saturating_add(1).to_string();
            *entry = parts.join(":");
        }
    }
    updated.push(format!("{panel_key}:right:0:{APPLET_UUID}:{alloc_id}"));
    (updated, Some(alloc_id.saturating_add(1)), true)
}

fn remove_applet_entries(entries: &[String]) -> (Vec<String>, bool) {
    let filtered: Vec<String> = entries
        .iter()
        .filter(|entry| {
            let mut parts = entry.split(':');
            parts
                .nth(3)
                .is_none_or(|uuid| clean_uuid(uuid) != APPLET_UUID)
        })
        .cloned()
        .collect();
    let changed = filtered.len() != entries.len();
    (filtered, changed)
}

fn upsert_desklet_entries(
    entries: &[String],
    next_id: i32,
    pos: (i32, i32),
) -> (Vec<String>, Option<i32>, bool) {
    let mut updated = entries.to_vec();
    let mut found = false;
    let mut changed = false;
    let mut max_existing = -1_i32;

    for entry in &mut updated {
        let mut parts: Vec<String> = entry.split(':').map(str::to_owned).collect();
        if parts.len() >= 2 {
            if let Ok(id) = parts[1].parse::<i32>() {
                max_existing = max_existing.max(id);
            }
            if clean_uuid(&parts[0]) == DESKLET_UUID {
                found = true;
                if parts[0].starts_with('!') {
                    parts[0] = DESKLET_UUID.to_owned();
                    *entry = parts.join(":");
                    changed = true;
                }
            }
        }
    }

    if found {
        return (updated, None, changed);
    }

    let alloc_id = next_id.max(max_existing.saturating_add(1)).max(0);
    updated.push(format!("{DESKLET_UUID}:{alloc_id}:{}:{}", pos.0, pos.1));
    (updated, Some(alloc_id.saturating_add(1)), true)
}

fn remove_desklet_entries(entries: &[String]) -> (Vec<String>, bool) {
    let filtered: Vec<String> = entries
        .iter()
        .filter(|entry| {
            entry
                .split(':')
                .next()
                .is_none_or(|uuid| clean_uuid(uuid) != DESKLET_UUID)
        })
        .cloned()
        .collect();
    let changed = filtered.len() != entries.len();
    (filtered, changed)
}

fn zbus_io(err: io::Error) -> zbus::Error {
    zbus::Error::InputOutput(std::sync::Arc::new(err))
}

impl super::PanelBackend for Cinnamon {
    fn install(&self) -> io::Result<()> {
        let home = data_dir()?;
        let applet_dir = home.join("cinnamon/applets").join(APPLET_UUID);
        let applet_js_changed = write_if_changed(
            &applet_dir.join("applet.js"),
            include_str!("cinnamon_applet.js"),
        )?;
        let applet_meta_changed = write_if_changed(
            &applet_dir.join("metadata.json"),
            include_str!("cinnamon_metadata.json"),
        )?;
        if applet_js_changed || applet_meta_changed {
            self.applet_updated.store(true, Ordering::Release);
        }

        let desklet_dir = home.join("cinnamon/desklets").join(DESKLET_UUID);
        let desklet_js_changed = write_if_changed(
            &desklet_dir.join("desklet.js"),
            include_str!("cinnamon_desklet.js"),
        )?;
        let desklet_meta_changed = write_if_changed(
            &desklet_dir.join("metadata.json"),
            include_str!("cinnamon_desklet_metadata.json"),
        )?;
        if desklet_js_changed || desklet_meta_changed {
            self.desklet_updated.store(true, Ordering::Release);
        }
        Ok(())
    }

    async fn place(
        &self,
        conn: &zbus::Connection,
        panel: bool,
        desktop: bool,
    ) -> zbus::Result<(bool, bool)> {
        let proxy = zbus::Proxy::new(conn, "org.Cinnamon", "/org/Cinnamon", "org.Cinnamon").await?;
        let running_applets: Vec<String> = proxy.call("GetRunningXletUUIDs", &("applet",)).await?;
        let applet_running = running_applets
            .iter()
            .any(|uuid| clean_uuid(uuid) == APPLET_UUID);

        let applets_raw = gsettings_get("enabled-applets").map_err(zbus_io)?;
        let applets = parse_gvariant_strv(&applets_raw).map_err(zbus_io)?;
        let active = if panel {
            let panels_raw = gsettings_get("panels-enabled").unwrap_or_default();
            let panels = parse_gvariant_strv(&panels_raw).unwrap_or_default();
            let target_panel = pick_primary_panel(&panels);
            let next_id = gsettings_get("next-applet-id")
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            let (updated, new_next, changed) = upsert_applet_entries(&applets, &target_panel, next_id);
            if changed {
                if let Some(id) = new_next {
                    gsettings_set("next-applet-id", &id.to_string()).map_err(zbus_io)?;
                }
                gsettings_set("enabled-applets", &format_gvariant_strv(&updated))
                    .map_err(zbus_io)?;
            } else if applet_running && self.applet_updated.swap(false, Ordering::AcqRel) {
                let _ = proxy
                    .call::<_, _, ()>("ReloadXlet", &(APPLET_UUID, "APPLET"))
                    .await;
            }
            applet_running
        } else {
            let (updated, changed) = remove_applet_entries(&applets);
            if changed {
                gsettings_set("enabled-applets", &format_gvariant_strv(&updated))
                    .map_err(zbus_io)?;
            }
            false
        };

        let desklets_raw = gsettings_get("enabled-desklets").map_err(zbus_io)?;
        let desklets = parse_gvariant_strv(&desklets_raw).map_err(zbus_io)?;
        let placed = if desktop {
            let running_desklets: Vec<String> =
                proxy.call("GetRunningXletUUIDs", &("desklet",)).await?;
            let desklet_running = running_desklets
                .iter()
                .any(|uuid| clean_uuid(uuid) == DESKLET_UUID);
            let work = proxy
                .call::<_, _, Vec<i32>>("GetMonitorWorkRect", &(0_i32,))
                .await
                .ok()
                .filter(|r| r.len() == 4)
                .map_or([0, 0, 1920, 1080], |r| [r[0], r[1], r[2], r[3]]);
            let pos = ((work[0] + work[2] - 280).max(work[0]), work[1] + 24);
            let next_id = gsettings_get("next-desklet-id")
                .ok()
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            let (updated, new_next, changed) = upsert_desklet_entries(&desklets, next_id, pos);
            if changed {
                if let Some(id) = new_next {
                    gsettings_set("next-desklet-id", &id.to_string()).map_err(zbus_io)?;
                }
                gsettings_set("enabled-desklets", &format_gvariant_strv(&updated))
                    .map_err(zbus_io)?;
            } else if desklet_running && self.desklet_updated.swap(false, Ordering::AcqRel) {
                let _ = proxy
                    .call::<_, _, ()>("ReloadXlet", &(DESKLET_UUID, "DESKLET"))
                    .await;
            }
            desklet_running
        } else {
            let (updated, changed) = remove_desklet_entries(&desklets);
            if changed {
                gsettings_set("enabled-desklets", &format_gvariant_strv(&updated))
                    .map_err(zbus_io)?;
            }
            false
        };

        Ok((active, placed))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        APPLET_UUID, DESKLET_UUID, format_gvariant_strv, parse_gvariant_strv, pick_primary_panel,
        remove_applet_entries, remove_desklet_entries, upsert_applet_entries,
        upsert_desklet_entries,
    };

    #[test]
    fn gvariant_strv_round_trip() {
        assert_eq!(parse_gvariant_strv("@as []").unwrap(), Vec::<String>::new());
        assert_eq!(format_gvariant_strv(&[]), "@as []");

        let sample = vec![
            "panel1:left:0:menu@cinnamon.org:0".to_owned(),
            "panel1:right:0:a'b\\c:1".to_owned(),
        ];
        let encoded = format_gvariant_strv(&sample);
        assert_eq!(parse_gvariant_strv(&encoded).unwrap(), sample);
    }

    #[test]
    fn gvariant_strv_rejects_malformed_input() {
        assert!(parse_gvariant_strv("not-an-array").is_err());
        assert!(parse_gvariant_strv("['unterminated]").is_err());
        assert!(parse_gvariant_strv("[bare]").is_err());
    }

    #[test]
    fn primary_panel_prefers_monitor_zero() {
        assert_eq!(pick_primary_panel(&[]), "1");
        let panels = vec!["2:1:top".to_owned(), "3:0:bottom".to_owned()];
        assert_eq!(pick_primary_panel(&panels), "3");
        let fallback = vec!["4:2:top".to_owned()];
        assert_eq!(pick_primary_panel(&fallback), "4");
    }

    #[test]
    fn applet_upsert_shifts_right_zone_and_preserves_user_placement() {
        let initial = vec![
            "panel1:left:0:menu@cinnamon.org:0".to_owned(),
            "panel1:right:0:systray@cinnamon.org:3".to_owned(),
            "panel1:right:1:calendar@cinnamon.org:4".to_owned(),
            "panel2:right:0:power@cinnamon.org:5".to_owned(),
        ];
        let (added, next_id, changed) = upsert_applet_entries(&initial, "1", 2);
        assert!(changed);
        assert_eq!(next_id, Some(7));
        assert!(added.contains(&"panel1:right:1:systray@cinnamon.org:3".to_owned()));
        assert!(added.contains(&"panel1:right:2:calendar@cinnamon.org:4".to_owned()));
        assert!(added.contains(&"panel2:right:0:power@cinnamon.org:5".to_owned()));
        assert!(added.contains(&format!("panel1:right:0:{APPLET_UUID}:6")));

        let moved = vec![format!("panel2:left:2:{APPLET_UUID}:6")];
        let (kept, next_id, changed) = upsert_applet_entries(&moved, "1", 9);
        assert!(!changed);
        assert_eq!(next_id, None);
        assert_eq!(kept, moved);

        let disabled = vec![format!("panel1:right:0:!{APPLET_UUID}:6")];
        let (enabled, next_id, changed) = upsert_applet_entries(&disabled, "1", 9);
        assert!(changed);
        assert_eq!(next_id, None);
        assert_eq!(enabled, vec![format!("panel1:right:0:{APPLET_UUID}:6")]);

        let (removed, changed) = remove_applet_entries(&added);
        assert!(changed);
        assert_eq!(removed.len(), initial.len());
    }

    #[test]
    fn desklet_upsert_and_remove() {
        let (added, next_id, changed) = upsert_desklet_entries(&[], 0, (1640, 24));
        assert!(changed);
        assert_eq!(next_id, Some(1));
        assert_eq!(added, vec![format!("{DESKLET_UUID}:0:1640:24")]);

        let (kept, next_id, changed) = upsert_desklet_entries(&added, 5, (100, 100));
        assert!(!changed);
        assert_eq!(next_id, None);
        assert_eq!(kept, added);

        let disabled = vec![format!("!{DESKLET_UUID}:0:1640:24")];
        let (reenabled, _, changed) = upsert_desklet_entries(&disabled, 5, (100, 100));
        assert!(changed);
        assert_eq!(reenabled, added);

        let (removed, changed) = remove_desklet_entries(&added);
        assert!(changed);
        assert!(removed.is_empty());
    }
}
