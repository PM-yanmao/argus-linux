//! Linux platform integration for Argus (Wayland / X11 via GPUI).

use crate::{
    Options,
    native_runtime::Host,
    sampler::{Control, WindowState},
};
use gpui_kit::{App, Bounds, Pixels, Window};

pub(crate) mod file_picker {
    use gpui_kit::Window;
    use std::path::PathBuf;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Pick {
        Save,
        File,
        Folder,
    }

    pub(crate) fn show(
        dialog: rfd::FileDialog,
        _main: isize,
        _elevated: bool,
        pick: Pick,
    ) -> Option<PathBuf> {
        match pick {
            Pick::Save => dialog.save_file(),
            Pick::File => dialog.pick_file(),
            Pick::Folder => dialog.pick_folder(),
        }
    }

    pub(crate) fn start(
        _window: &Window,
        elevated: bool,
        dialog: rfd::FileDialog,
        pick: Pick,
    ) -> std::io::Result<smol::channel::Receiver<Option<PathBuf>>> {
        let (tx, rx) = smol::channel::bounded(1);
        std::thread::Builder::new()
            .name("argus-file-picker".into())
            .spawn(move || {
                let _ = tx.send_blocking(show(dialog, 0, elevated, pick));
            })?;
        Ok(rx)
    }
}

pub(crate) const KERNEL_SENSORS_SUPPORTED: bool = false;
pub(crate) const INSTALLER_ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x64"
};

pub(crate) fn promote_probe(_host: &Host, _test: bool) {}

pub(crate) fn attach_window(host: &Host, options: &Options, _window: &mut Window, _cx: &mut App) {
    host.bind_window(1);
    if !options.test {
        crate::shell::tray::ensure_desktop_integration();
        let _ = crate::shell::build_tray(host);
    }
    host.app()
        .sampler
        .send(Control::SetWindowProbe(Box::new(|| WindowState::Shown)));
}

pub(crate) fn keep_on_top(_host: &Host, _on: bool) {}

pub(crate) fn dark_frame(_window: &Window, _dark: bool) {}

pub(crate) fn show_beneath(_window: &Window, _bounds: Bounds<Pixels>) {}

pub(crate) fn supports_backdrop() -> bool {
    false
}

pub(crate) fn is_dark(theme: crate::settings::Theme) -> bool {
    match theme {
        crate::settings::Theme::Dark => true,
        crate::settings::Theme::Light => false,
        crate::settings::Theme::System => detect_system_dark(),
    }
}

fn detect_system_dark() -> bool {
    if let Ok(theme) = std::env::var("GTK_THEME") {
        return theme.to_ascii_lowercase().contains("dark");
    }
    if let Ok(colorfgbg) = std::env::var("COLORFGBG")
        && let Some((_, bg)) = colorfgbg.rsplit_once(';')
        && let Ok(n) = bg.parse::<u32>()
    {
        return n < 8;
    }
    true
}

pub(crate) fn system_motion() -> bool {
    true
}

pub(crate) fn process_window(_pid: u32) -> Option<argus_core::app_windows::ProcessWindow> {
    None
}

pub(crate) fn window_state(_handle: isize) -> Option<argus_core::app_windows::WindowState> {
    None
}

pub(crate) fn start_window_picker(_host: &Host) {}

pub(crate) fn cancel_window_picker(_host: &Host) {}

pub(crate) fn double_click_time() -> std::time::Duration {
    std::time::Duration::from_millis(400)
}

pub(crate) fn double_click_distance() -> (i32, i32) {
    (4, 4)
}

pub(crate) fn update_targets() -> [String; 2] {
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    [platform.clone(), format!("{platform}-appimage")]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NonInteractiveSession {
    pub session_id: Option<u32>,
    pub station_flags: Option<u32>,
}

impl NonInteractiveSession {
    pub(crate) fn session_label(&self) -> String {
        self.session_id
            .map_or_else(|| "unknown".into(), |id| id.to_string())
    }

    pub(crate) fn station_flags_label(&self) -> String {
        self.station_flags
            .map_or_else(|| "unavailable".into(), |flags| format!("{flags:#010x}"))
    }
}

impl std::fmt::Display for NonInteractiveSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("cannot start Argus without a Wayland or X11 display (DISPLAY / WAYLAND_DISPLAY)")
    }
}

pub(crate) fn logon_session() -> Option<u32> {
    Some(unsafe { libc::getuid() })
}

pub(crate) fn require_interactive_desktop() -> Result<(), NonInteractiveSession> {
    let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    if has_display {
        Ok(())
    } else {
        Err(NonInteractiveSession {
            session_id: logon_session(),
            station_flags: None,
        })
    }
}
