//! Linux XDG autostart management via `~/.config/autostart/argus.desktop`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::native_runtime::Host;

fn desktop_file() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("autostart/argus.desktop"));
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".config/autostart/argus.desktop"))
}

pub fn enabled(_product: &str) -> bool {
    let Some(path) = desktop_file() else {
        return false;
    };
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    !text.lines().any(|line| {
        let trimmed = line.trim();
        trimmed.eq_ignore_ascii_case("Hidden=true")
            || trimmed.eq_ignore_ascii_case("X-GNOME-Autostart-enabled=false")
    })
}

pub fn installed() -> bool {
    false
}

pub fn running_as_copy() -> bool {
    false
}

pub fn enable_current(product: &str) -> Result<(), String> {
    let path = desktop_file().ok_or_else(|| "HOME is not set".to_owned())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let exec = exe.to_string_lossy();
    let escaped = if exec.contains(' ') {
        format!("\"{exec}\"")
    } else {
        exec.into_owned()
    };
    let content = format!(
        "[Desktop Entry]\nType=Application\nName={product}\nExec={escaped}\nTerminal=false\nX-GNOME-Autostart-enabled=true\nHidden=false\n"
    );
    fs::write(path, content).map_err(|e| e.to_string())
}

pub fn enable_installed(product: &str) -> Result<(), String> {
    enable_current(product)
}

pub fn enable_admin(_host: &Host, _launcher: &Path) -> Result<(), String> {
    Err("root autostart is not supported on Linux".into())
}

pub fn follow_admin(_host: &Host) {}

pub fn disable(_product: &str) -> Result<(), String> {
    let Some(path) = desktop_file() else {
        return Ok(());
    };
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}
