//! Linux platform integration for Argus (Wayland / X11 via GPUI).

use crate::{Options, native_runtime::Host, sampler::Control};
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
    let hwnd = crate::shell::hwnd_of(_window).0;
    host.bind_window(hwnd);
    let close_host = host.clone();
    _window.on_window_should_close(_cx, move |_, _| {
        if close_host.exit_code().is_some() {
            return true;
        }
        crate::shell::hide_main(&close_host);
        false
    });
    if options.hidden {
        crate::shell::started_hidden(false);
    } else {
        crate::shell::presented(_window.is_visible());
    }
    let handle = host.clone();
    _window
        .observe_window_visibility(move |visibility, _, _| {
            crate::shell::presented(visibility.is_visible());
            handle.app().sampler.send(Control::Refresh);
        })
        .detach();
    if !options.test {
        if let Some(native) = host.get_window("main") {
            crate::shell::hotkey::init(host, &native);
        }
        crate::shell::tray::ensure_desktop_integration();
        let _ = crate::shell::build_tray(host);
        host.wake();
    }
    host.app()
        .sampler
        .send(Control::SetWindowProbe(Box::new(move || {
            crate::shell::sampling_state(hwnd)
        })));
}

pub(crate) fn keep_on_top(host: &Host, on: bool) {
    if host.hwnd() == Some(-1) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static REQUEST: AtomicU64 = AtomicU64::new(0);
        static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let id = REQUEST.fetch_add(1, Ordering::SeqCst) + 1;
        // A newly constructed surface may not be mapped until after the first frame.
        let _ = std::thread::Builder::new()
            .name("plasma-top".into())
            .spawn(move || {
                for attempt in 0..12 {
                    if attempt > 0 {
                        std::thread::sleep(std::time::Duration::from_millis(100));
                    }
                    let Ok(_guard) = SERIAL.lock() else { return };
                    if REQUEST.load(Ordering::SeqCst) != id {
                        return;
                    }
                    match crate::activation::keep_on_top(-1, on) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound && attempt < 11 => {
                            continue;
                        }
                        Err(e) => argus_core::diagnostics::warn("plasma keep above", e.kind()),
                        Ok(()) => (),
                    }
                    return;
                }
            });
        return;
    }
    if let Some(hwnd) = host.hwnd()
        && let Err(e) = crate::activation::keep_on_top(hwnd, on)
    {
        log::warn!("keep on top: {e}");
    }
}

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
    preferences::window_dark()
        .unwrap_or_else(|| PORTAL_DARK.load(std::sync::atomic::Ordering::Relaxed))
}

static PORTAL_DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn update_appearance(appearance: gpui_kit::WindowAppearance) {
    PORTAL_DARK.store(
        matches!(
            appearance,
            gpui_kit::WindowAppearance::Dark | gpui_kit::WindowAppearance::VibrantDark
        ),
        std::sync::atomic::Ordering::Relaxed,
    );
}

#[path = "preferences.rs"]
mod preferences;
pub(crate) use preferences::{double_click_distance, double_click_time, system_motion};

pub(crate) fn process_window(_pid: u32) -> Option<argus_core::app_windows::ProcessWindow> {
    argus_core::linux::windows::window(_pid)
}

pub(crate) fn window_state(_handle: isize) -> Option<argus_core::app_windows::WindowState> {
    argus_core::linux::windows::state(_handle)
}

pub(crate) fn start_window_picker(host: &Host) {
    crate::window_picker::start(host);
}

pub(crate) fn cancel_window_picker(host: &Host) {
    crate::window_picker::cancel(host);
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
        f.write_str(
            "cannot start Argus without a Wayland or X11 display (DISPLAY / WAYLAND_DISPLAY)",
        )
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
