//! Linux shell / tray / desktop integration.

#[path = "tray.rs"]
pub(crate) mod tray;

use std::time::Duration;

use crate::native_runtime::{Host, HostEvent};
use crate::sampler::WindowState;
use crate::settings::{Settings, TaskbarMonitor, TaskbarPlace, Theme, Thresholds, ValueFormat};
use argus_core::Snapshot;

pub(crate) use argus_view_logic::taskbar_layout::{
    Group as TaskbarGroup, Look as TaskbarLook, Target as TaskbarTarget,
};
pub(crate) use crate::tray_anchor::Anchor;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct WindowHandle(pub(crate) isize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TaskbarAdjust {
    Start,
    To(u16),
    By(i32),
    TestDrag(i32),
    End { keep: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TaskbarAdjusted {
    pub reach: TaskbarReach,
    pub cut: usize,
    pub moved: bool,
    pub held: bool,
    pub taskbar: isize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct TaskbarReach {
    pub side: TaskbarPlace,
    pub vertical: bool,
    pub offset: u16,
    pub whole: Option<u16>,
    pub most: u16,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct TaskbarPreview {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
    pub values: Vec<(String, [i32; 4])>,
    pub seams: Vec<[i32; 4]>,
}

pub(crate) mod desk {
    use super::*;

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Spot {
        pub rect: [i32; 4],
        pub reading: String,
    }

    pub(crate) fn apply(_host: &Host, _enabled: bool) {}
    pub(crate) fn set_shown(_shown: bool) {}
    pub(crate) fn hovered() -> Option<(String, Anchor)> {
        None
    }
    pub(crate) fn spot() -> Option<[i32; 4]> {
        None
    }
    pub(crate) fn monitor_rect() -> Option<[i32; 4]> {
        None
    }
    pub(crate) fn set_look(_look: &crate::settings::DesktopMonitor) {}
    pub(crate) fn update_readings(_snapshot: &Snapshot) {}
    pub(crate) fn hide() {}
    pub(crate) fn show(
        _hwnd: WindowHandle,
        _settings: &crate::settings::DesktopMonitor,
        _x: i32,
        _y: i32,
        _w: i32,
        _h: i32,
    ) {
    }
    pub(crate) fn lost_size(
        _client: Option<[i32; 4]>,
        _size: (i32, i32),
        _refitted: Option<Duration>,
    ) -> bool {
        false
    }
    pub(crate) fn client(_hwnd: WindowHandle) -> Option<[i32; 4]> {
        None
    }
    pub(crate) fn client_size(_width: f32, _height: f32, _scale: f32) -> (i32, i32) {
        (0, 0)
    }
    pub(crate) fn install(_window: &gpui_kit::Window) -> (WindowHandle, smol::channel::Receiver<()>) {
        let (_tx, rx) = smol::channel::bounded(1);
        (WindowHandle(0), rx)
    }
    pub(crate) fn set_framed(_hwnd: WindowHandle, _solid: bool) {}
    pub(crate) fn reposition(_hwnd: WindowHandle, _pos: Option<[i32; 2]>) -> bool {
        false
    }
    pub(crate) fn position(_hwnd: WindowHandle) -> (i32, i32) {
        (0, 0)
    }
    pub(crate) fn stretched(_left: i32, _y: i32, _w: i32, _h: i32) -> (i32, i32) {
        (0, 0)
    }
    pub(crate) fn resized(_x: i32, _y: i32, _before: i32, _after: i32, _h: i32) -> (i32, i32) {
        (0, 0)
    }
    pub(crate) fn origin(
        _pos: Option<[i32; 2]>,
        _w: i32,
        _h: i32,
        _margin: i32,
    ) -> (i32, i32) {
        (0, 0)
    }
    pub(crate) fn work_width(_at: Option<(i32, i32)>) -> i32 {
        1920
    }
    pub(crate) fn set_spots(_spots: Vec<Spot>) {}
    pub(crate) fn visible(_hwnd: WindowHandle) -> bool {
        false
    }
    pub(crate) fn on_screen(_hwnd: WindowHandle) -> bool {
        false
    }
    pub(crate) fn spot_count() -> usize {
        0
    }
}

pub(crate) mod displays {
    use serde::Deserialize;

    #[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
    #[serde(default)]
    pub(crate) struct Display {
        pub key: String,
        pub name: String,
        pub primary: bool,
        pub rect: [i32; 4],
    }

    impl Display {
        pub(crate) fn width(&self) -> i32 {
            self.rect[2] - self.rect[0]
        }
        pub(crate) fn height(&self) -> i32 {
            self.rect[3] - self.rect[1]
        }
    }

    pub(crate) fn displays() -> Vec<Display> {
        Vec::new()
    }

    pub(crate) fn set_test(_displays: Option<Vec<Display>>) {}
}

pub(crate) mod flyout {
    use super::WindowHandle;

    pub(crate) fn install(_window: &gpui_kit::Window) -> WindowHandle {
        WindowHandle(0)
    }
    pub(crate) fn set_open(_open: bool) {}
    pub(crate) fn is_open() -> bool {
        false
    }
    pub(crate) fn hide(_hwnd: WindowHandle) {}
    pub(crate) fn dismiss_on_foreground(_pair: Option<(WindowHandle, isize)>) {}
    pub(crate) fn activate(_hwnd: WindowHandle) {}
    pub(crate) fn rect(_hwnd: WindowHandle) -> [i32; 4] {
        [0, 0, 0, 0]
    }
    pub(crate) fn set_alpha(_hwnd: WindowHandle, _alpha: Option<u8>) {}
    pub(crate) fn set_passive(_passive: bool) {}
    pub(crate) fn place(_hwnd: WindowHandle, _x: i32, _y: i32, _w: i32, _h: i32) {}
    pub(crate) fn move_to(_hwnd: WindowHandle, _x: i32, _y: i32) {}
    pub(crate) fn visible(_hwnd: WindowHandle) -> bool {
        false
    }
}

pub(crate) mod hotkey {
    use crate::hotkey::HotkeyError;
    use crate::native_runtime::Host;

    #[derive(Debug)]
    pub(crate) struct HotkeyChange {
        pub unsaved: argus_app::settings::Unsaved,
        pub finish: HotkeyFinish,
    }

    #[derive(Clone, Debug, Default)]
    pub(crate) struct HotkeyFinish;

    impl HotkeyFinish {
        pub(crate) fn run(
            self,
            _app: &Host,
            _saved: std::io::Result<()>,
        ) -> (Result<(), HotkeyError>, Option<argus_app::settings::Unsaved>) {
            (Ok(()), None)
        }
    }

    pub(crate) fn init(_host: &Host, _native: &crate::native_runtime::NativeWindow) {}
    pub(crate) fn apply(_host: &Host) {}
    pub(crate) fn shutdown() {}
    pub(crate) fn error(_host: &Host) -> Option<HotkeyError> {
        None
    }
    pub(crate) fn set(_host: &Host, shortcut: &str) -> Result<HotkeyChange, HotkeyError> {
        Err(HotkeyError::Invalid {
            shortcut: shortcut.to_owned(),
            issue: crate::hotkey::Issue::Empty,
        })
    }
    pub(crate) fn set_enabled(_host: &Host, _enabled: bool) -> Result<HotkeyChange, HotkeyError> {
        Err(HotkeyError::Invalid {
            shortcut: String::new(),
            issue: crate::hotkey::Issue::Empty,
        })
    }
    pub(crate) fn suspend(_host: &Host) {}
    pub(crate) fn resume(_host: &Host) {}
    pub(crate) fn resume_if_suspended(_host: &Host) {}
    pub(crate) fn retry_failed(_host: &Host) {}
}

pub(crate) mod taskbar {
    pub(crate) fn supported() -> bool {
        false
    }
    pub(crate) fn on() -> bool {
        false
    }
    pub(crate) fn reach() -> Option<[i32; 4]> {
        None
    }
}

pub(crate) fn open_url(url: &str) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(crate) fn supports_mica() -> bool {
    false
}

pub(crate) fn dark(theme: Theme) -> bool {
    crate::platform::is_dark(theme)
}

pub(crate) fn dark_frame(_hwnd: isize, _dark: bool) {}

pub(crate) fn animations_enabled() -> bool {
    true
}

pub(crate) fn apply_theme(_host: &Host, _theme: Theme) {}

pub(crate) fn apply_language(host: &Host) {
    tray::refresh_language();
    host.emit(HostEvent::LanguageChanged);
}

pub(crate) fn apply_thresholds(_thresholds: &Thresholds) {}

pub(crate) fn apply_tray(_settings: &Settings) {}

pub(crate) fn apply_taskbar_monitor(_host: &Host, _cfg: &TaskbarMonitor) {}

pub(crate) fn build_tray(host: &Host) -> anyhow::Result<()> {
    if std::env::var_os("GPUI_HEADLESS").is_none() {
        tray::start(host);
    }
    Ok(())
}

pub(crate) fn set_tray_reading(snapshot: &Snapshot) {
    tray::update_reading(snapshot);
}

pub(crate) fn set_tray_update(_host: &Host, _version: Option<&str>) {}

pub(crate) fn notify_update(_title: &str, _body: &str) {}

pub(crate) fn set_taskbar_readings(_groups: Vec<TaskbarGroup>, _format: ValueFormat) {}

pub(crate) fn show_main(_host: &Host) {}

pub(crate) fn show_main_at_page(_host: &Host) {}

pub(crate) fn show_task_manager(_host: &Host, _fade: bool) {}

pub(crate) fn hide_main(_host: &Host) {}

pub(crate) fn started_hidden(_task_manager_start: bool) {}

pub(crate) fn follow_visibility(_native: &crate::native_runtime::NativeWindow) {}

pub(crate) fn resync_visibility() {}

pub(crate) fn sampling_state(_hwnd: isize) -> WindowState {
    WindowState::Shown
}

pub(crate) fn shutdown(_host: &Host) {
    tray::stop();
}

pub(crate) fn hwnd_of(_window: &gpui_kit::Window) -> WindowHandle {
    WindowHandle(1)
}

pub(crate) fn ignores_pointer() -> bool {
    false
}

pub(crate) fn cursor() -> [i32; 2] {
    [0, 0]
}

pub(crate) fn right_press() -> Option<std::time::Instant> {
    None
}

pub(crate) fn mark_right_press() {}

pub(crate) fn tray_hover(_host: &Host, _on: bool) {}

pub(crate) fn sample_anchor() -> Option<Anchor> {
    None
}

pub(crate) fn set_card_open(_open: bool) {}

pub(crate) fn set_flyout_open(_open: bool) {}

pub(crate) fn flyout_open() -> bool {
    false
}

pub(crate) fn set_desktop_monitor_shown(_shown: bool) {}

pub(crate) fn desk_hovered() -> Option<(String, Anchor)> {
    None
}

pub(crate) fn desk_spot(_reading: &str) -> Option<Anchor> {
    None
}

pub(crate) fn desk_monitor_rect() -> Option<[i32; 4]> {
    None
}

pub(crate) fn taskbar_window_count() -> usize {
    0
}

pub(crate) fn test_tray_delay() -> Option<Duration> {
    None
}

pub(crate) fn taskbar_monitor_on() -> Option<(String, bool)> {
    None
}

pub(crate) fn taskbar_monitor_anchor() -> Option<Anchor> {
    None
}

pub(crate) fn taskbar_monitor_rect() -> Option<[i32; 4]> {
    None
}

pub(crate) fn taskbar_hovered() -> Option<(TaskbarTarget, Anchor)> {
    None
}

pub(crate) fn taskbar_cut() -> Vec<String> {
    Vec::new()
}

pub(crate) fn taskbar_reach() -> Option<TaskbarReach> {
    None
}

pub(crate) fn taskbar_adjust(_action: TaskbarAdjust) {}

pub(crate) fn taskbar_adjusted() -> Option<TaskbarAdjusted> {
    None
}

pub(crate) fn taskbar_color(_light: bool) -> u32 {
    0
}

pub(crate) fn taskbar_light() -> bool {
    false
}

pub(crate) fn taskbar_lit() -> Option<(TaskbarTarget, [i32; 4], Vec<[i32; 4]>)> {
    None
}

pub(crate) fn taskbar_gaps(
    _groups: &[TaskbarGroup],
    _look: TaskbarLook,
    _family: &str,
    _scale: f32,
    _gap: crate::settings::Gap,
) -> Vec<[i32; 4]> {
    Vec::new()
}

pub(crate) fn taskbar_default_family() -> String {
    "sans-serif".into()
}

pub(crate) fn taskbar_place(_monitor: &TaskbarMonitor) -> TaskbarPlace {
    TaskbarPlace::Tray
}

pub(crate) fn taskbar_preview(
    _groups: &[TaskbarGroup],
    _look: TaskbarLook,
    _family: &str,
    _light: bool,
    _scale: f32,
) -> Option<TaskbarPreview> {
    None
}

pub(crate) fn clear_preview_painter() {}

pub(crate) fn rest_on_test_taskbar(_target: TaskbarTarget) -> Option<(TaskbarTarget, Anchor)> {
    None
}

pub(crate) fn set_test_taskbar_edge(_edge: &str) -> bool {
    true
}

pub(crate) fn set_test_taskbar_length(_len: Option<i32>) {}

pub(crate) fn set_test_taskbar_work(_work: Option<i32>) {}

pub(crate) fn set_test_taskbar_hover(_hover: Option<TaskbarTarget>) {}

pub(crate) fn test_taskbar_panel_anchor() -> Option<Anchor> {
    None
}

pub(crate) fn text_image(_text: &str) -> Option<()> {
    None
}

pub(crate) fn window_title(_window: &gpui_kit::Window) -> String {
    argus_app::config::product_name().to_owned()
}
