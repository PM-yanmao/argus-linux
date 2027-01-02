//! Linux shell / tray / desktop integration.

#[path = "../shell/pixels.rs"]
mod pixels;
#[path = "../shell/tray_icon.rs"]
mod tray_icon;
pub fn app_title() -> String {
    argus_app::config::app_title()
}

#[path = "bridge.rs"]
pub(crate) mod bridge;
#[path = "tray.rs"]
pub(crate) mod tray;
#[path = "widgets.rs"]
pub(crate) mod widgets;

use std::time::Duration;

use crate::native_runtime::{Host, HostEvent};
use crate::sampler::WindowState;
use crate::settings::{Settings, TaskbarMonitor, TaskbarPlace, Theme, Thresholds, ValueFormat};
use argus_core::Snapshot;

pub(crate) use crate::tray_anchor::Anchor;
pub(crate) use argus_view_logic::taskbar_layout::{
    Group as TaskbarGroup, Look as TaskbarLook, Target as TaskbarTarget,
};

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
    static RECT: std::sync::Mutex<Option<[i32; 4]>> = std::sync::Mutex::new(None);

    #[derive(Clone, Debug, Default)]
    pub(crate) struct Spot {
        pub rect: [i32; 4],
        pub reading: String,
    }

    pub(crate) fn apply(_host: &Host, _enabled: bool) {}
    pub(crate) fn set_shown(shown: bool) {
        if !shown {
            *RECT.lock().unwrap() = None;
        }
    }
    pub(crate) fn hovered() -> Option<(String, Anchor)> {
        None
    }
    pub(crate) fn spot() -> Option<[i32; 4]> {
        None
    }
    pub(crate) fn monitor_rect() -> Option<[i32; 4]> {
        *RECT.lock().unwrap()
    }
    static LAST_HWND: std::sync::Mutex<Option<isize>> = std::sync::Mutex::new(None);
    fn x11_work_area() -> Option<[i32; 4]> {
        use x11rb::{
            connection::Connection,
            protocol::xproto::{AtomEnum, ConnectionExt},
        };
        let (conn, screen_num) = x11rb::connect(None).ok()?;
        let screen = conn.setup().roots.get(screen_num)?;
        let root = screen.root;
        let fallback = [
            0,
            0,
            i32::from(screen.width_in_pixels),
            i32::from(screen.height_in_pixels),
        ];
        let atom = |name: &[u8]| -> Option<u32> {
            Some(conn.intern_atom(false, name).ok()?.reply().ok()?.atom)
        };
        let desktop = atom(b"_NET_CURRENT_DESKTOP")
            .and_then(|a| conn.get_property(false, root, a, AtomEnum::CARDINAL, 0, 1).ok()?.reply().ok())
            .and_then(|r| r.value32()?.next())
            .unwrap_or(0) as usize;
        let workarea = atom(b"_NET_WORKAREA")
            .and_then(|a| conn.get_property(false, root, a, AtomEnum::CARDINAL, 0, 256).ok()?.reply().ok())
            .and_then(|r| {
                let vals: Vec<i32> = r.value32()?.map(|v| v as i32).collect();
                let base = desktop.checked_mul(4)?;
                let slice = vals.get(base..base + 4).or_else(|| vals.get(0..4))?;
                let [x, y, w, h] = [slice[0], slice[1], slice[2], slice[3]];
                (w > 0 && h > 0).then_some([x, y, x.saturating_add(w), y.saturating_add(h)])
            });
        workarea.or(Some(fallback))
    }
    fn inside(x: i32, y: i32, w: i32, h: i32, work: [i32; 4]) -> (i32, i32) {
        (
            x.min(work[2].saturating_sub(w)).max(work[0]),
            y.min(work[3].saturating_sub(h)).max(work[1]),
        )
    }
    fn kept(x: i32, old_width: i32, width: i32, work: [i32; 4]) -> i32 {
        if x + old_width / 2 > work[0] + (work[2] - work[0]) / 2 {
            x + old_width - width
        } else {
            x
        }
    }
    pub(crate) fn set_look(look: &crate::settings::DesktopMonitor) {
        if let Some(hwnd) = *LAST_HWND.lock().unwrap() {
            let _ = crate::activation::keep_on_top(hwnd, look.topmost);
            let _ = crate::activation::set_window_opacity(hwnd, look.opacity);
        }
    }
    pub(crate) fn update_readings(_snapshot: &Snapshot) {}
    pub(crate) fn hide() {
        *LAST_HWND.lock().unwrap() = None;
    }
    pub(crate) fn show(
        _hwnd: WindowHandle,
        _settings: &crate::settings::DesktopMonitor,
        _x: i32,
        _y: i32,
        _w: i32,
        _h: i32,
    ) {
        *RECT.lock().unwrap() = Some([_x, _y, _x.saturating_add(_w), _y.saturating_add(_h)]);
        if let Ok(w) = u32::try_from(_hwnd.0)
            && w > 0
            && let Ok((c, _)) = x11rb::connect(None)
        {
            *LAST_HWND.lock().unwrap() = Some(_hwnd.0);
            let _ = crate::activation::hide_widget_from_taskbar(_hwnd.0);
            let _ = crate::activation::set_window_opacity(_hwnd.0, _settings.opacity);
            use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt};
            if let Ok(cookie) = c.configure_window(w, &ConfigureWindowAux::new().x(_x).y(_y)) {
                let _ = cookie.check();
            }
            let _ = crate::activation::keep_on_top(_hwnd.0, _settings.topmost);
        }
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
        (
            (_width * _scale).round() as i32,
            (_height * _scale).round() as i32,
        )
    }
    pub(crate) fn install(
        _window: &gpui_kit::Window,
    ) -> (WindowHandle, smol::channel::Receiver<()>) {
        let (_tx, rx) = smol::channel::bounded(1);
        (super::hwnd_of(_window), rx)
    }
    pub(crate) fn set_framed(_hwnd: WindowHandle, _solid: bool) {}
    pub(crate) fn reposition(_hwnd: WindowHandle, _pos: Option<[i32; 2]>) -> bool {
        false
    }
    pub(crate) fn position(_hwnd: WindowHandle) -> (i32, i32) {
        if let Ok(w) = u32::try_from(_hwnd.0)
            && let Ok((c, n)) = x11rb::connect(None)
        {
            use x11rb::{connection::Connection, protocol::xproto::ConnectionExt};
            if let Ok(cookie) = c.translate_coordinates(w, c.setup().roots[n].root, 0, 0)
                && let Ok(r) = cookie.reply()
            {
                return (r.dst_x.into(), r.dst_y.into());
            }
        }
        monitor_rect().map_or((0, 0), |r| (r[0], r[1]))
    }
    pub(crate) fn stretched(_left: i32, _y: i32, _w: i32, _h: i32) -> (i32, i32) {
        (_left, _y)
    }
    pub(crate) fn resized(_x: i32, _y: i32, _before: i32, _after: i32, _h: i32) -> (i32, i32) {
        match x11_work_area() {
            Some(work) => inside(kept(_x, _before, _after, work), _y, _after, _h, work),
            None => (_x, _y),
        }
    }
    pub(crate) fn origin(_pos: Option<[i32; 2]>, _w: i32, _h: i32, _margin: i32) -> (i32, i32) {
        if let Some(work) = x11_work_area() {
            return match _pos {
                Some([x, y]) => inside(x, y, _w, _h, work),
                None => inside(work[2] - _w - _margin, work[1] + _margin, _w, _h, work),
            };
        }
        _pos.map_or((_margin, _margin), |[x, y]| (x, y))
    }
    pub(crate) fn work_width(_at: Option<(i32, i32)>) -> i32 {
        x11_work_area().map_or(1920, |[l, _, r, _]| (r - l).max(1))
    }
    pub(crate) fn set_spots(_spots: Vec<Spot>) {}
    pub(crate) fn visible(_hwnd: WindowHandle) -> bool {
        if let Ok(w) = u32::try_from(_hwnd.0)
            && w > 0
            && let Ok((c, _)) = x11rb::connect(None)
        {
            use x11rb::protocol::xproto::{ConnectionExt, MapState};
            if let Ok(cookie) = c.get_window_attributes(w)
                && let Ok(attr) = cookie.reply()
            {
                return attr.map_state == MapState::VIEWABLE;
            }
        }
        false
    }
    pub(crate) fn on_screen(_hwnd: WindowHandle) -> bool {
        if let Ok(w) = u32::try_from(_hwnd.0)
            && w > 0
            && let Some(work) = x11_work_area()
            && let Ok((c, n)) = x11rb::connect(None)
        {
            use x11rb::{connection::Connection, protocol::xproto::ConnectionExt};
            if let Ok(geom) = c.get_geometry(w).ok().and_then(|ck| ck.reply().ok()).ok_or(())
                && let Ok(pos) = c
                    .translate_coordinates(w, c.setup().roots[n].root, 0, 0)
                    .ok()
                    .and_then(|ck| ck.reply().ok())
                    .ok_or(())
            {
                let x = i32::from(pos.dst_x);
                let y = i32::from(pos.dst_y);
                let gw = i32::from(geom.width);
                let gh = i32::from(geom.height);
                return x >= work[0] && y >= work[1] && x + gw <= work[2] && y + gh <= work[3];
            }
        }
        false
    }
    pub(crate) fn spot_count() -> usize {
        0
    }

    #[cfg(test)]
    mod tests {
        use super::{inside, kept};

        #[test]
        fn x11_geometry_clamping_and_right_edge_anchor() {
            let work = [0, 28, 1920, 1040];
            assert_eq!(inside(2000, -10, 300, 200, work), (1620, 28));
            assert_eq!(inside(-50, 999, 300, 200, work), (0, 840));
            assert_eq!(kept(1500, 300, 400, work), 1400);
            assert_eq!(kept(100, 300, 400, work), 100);
        }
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
        let mut out = Vec::new();
        let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
            return out;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("card") || !name.contains('-') {
                continue;
            }
            let path = entry.path();
            let status = std::fs::read_to_string(path.join("status")).unwrap_or_default();
            if status.trim() != "connected" {
                continue;
            }
            let connector = name
                .split_once('-')
                .map(|(_, c)| c.to_owned())
                .unwrap_or_else(|| name.clone());
            let (w, h) = std::fs::read_to_string(path.join("modes"))
                .ok()
                .and_then(|text| {
                    let first = text.lines().next()?.trim();
                    let (ws, hs) = first.split_once('x')?;
                    let w = ws.parse::<i32>().ok()?;
                    let h = hs.parse::<i32>().ok()?;
                    (w > 0 && h > 0).then_some((w, h))
                })
                .unwrap_or((1920, 1080));
            let is_builtin = connector.starts_with("eDP") || connector.starts_with("LVDS");
            out.push(Display {
                key: connector.clone(),
                name: connector,
                primary: is_builtin,
                rect: [0, 0, w, h],
            });
        }
        out.sort_by(|a, b| (!a.primary, &a.key).cmp(&(!b.primary, &b.key)));
        if !out.is_empty() && !out.iter().any(|d| d.primary) {
            out[0].primary = true;
        }
        out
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

#[path = "../shell/hotkey.rs"]
pub(crate) mod hotkey;

pub(crate) mod taskbar {
    static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    pub(super) fn enable(on: bool) {
        ENABLED.store(on && supported(), std::sync::atomic::Ordering::Release);
    }
    pub(crate) fn supported() -> bool {
        super::widgets::panel_supported()
    }
    pub(crate) fn on() -> bool {
        ENABLED.load(std::sync::atomic::Ordering::Acquire)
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
    crate::platform::system_motion()
}

pub(crate) fn apply_theme(host: &Host, theme: Theme) {
    host.emit(HostEvent::ThemeChanged { dark: dark(theme) });
}

pub(crate) fn apply_language(host: &Host) {
    tray::refresh_language();
    host.emit(HostEvent::LanguageChanged);
}

pub(crate) fn apply_thresholds(_thresholds: &Thresholds) {}

pub(crate) fn apply_tray(settings: &Settings) {
    tray::visibility_changed(settings.tray_visible);
}

pub(crate) fn apply_taskbar_monitor(_host: &Host, cfg: &TaskbarMonitor) {
    taskbar::enable(cfg.enabled);
}

pub(crate) fn build_tray(host: &Host) -> anyhow::Result<()> {
    if std::env::var_os("GPUI_HEADLESS").is_none() {
        tray::start(host);
        taskbar::enable(host.settings().get().taskbar_monitor.enabled);
    }
    Ok(())
}

pub(crate) fn set_tray_reading(snapshot: &Snapshot) {
    tray::update_reading(snapshot);
}

pub(crate) fn set_tray_update(_host: &Host, _version: Option<&str>) {}

pub(crate) fn notify_update(title: &str, body: &str) {
    bridge::notify(title, body);
}

pub(crate) fn set_taskbar_readings(groups: Vec<TaskbarGroup>, _format: ValueFormat) {
    let _ = groups;
}

pub(crate) fn show_main(host: &Host) {
    host.emit(HostEvent::Restored(crate::native_runtime::RestoredInfo {
        from: "tray".into(),
        ..Default::default()
    }));
}

pub(crate) fn show_main_at_page(host: &Host) {
    show_main(host);
}

pub(crate) fn show_task_manager(_host: &Host, _fade: bool) {}

pub(crate) fn hide_main(host: &Host) {
    host.emit(HostEvent::MinimizeMain);
}

pub(crate) fn started_hidden(_task_manager_start: bool) {
    TRAY_HIDDEN.store(true, std::sync::atomic::Ordering::Release);
}

pub(crate) fn follow_visibility(_native: &crate::native_runtime::NativeWindow) {}

pub(crate) fn resync_visibility() {}

static PRESENTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
static TRAY_HIDDEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn presented(value: bool) {
    if value {
        TRAY_HIDDEN.store(false, std::sync::atomic::Ordering::Release);
    }
    PRESENTED.store(value, std::sync::atomic::Ordering::Release);
}

pub(crate) fn sampling_state(_hwnd: isize) -> WindowState {
    if TRAY_HIDDEN.load(std::sync::atomic::Ordering::Acquire) {
        WindowState::Hidden
    } else if PRESENTED.load(std::sync::atomic::Ordering::Acquire) {
        WindowState::Shown
    } else {
        WindowState::Minimized
    }
}

pub(crate) fn shutdown(_host: &Host) {
    tray::stop();
}

pub(crate) fn hwnd_of(window: &gpui_kit::Window) -> WindowHandle {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    WindowHandle(
        match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Xcb(h)) => h.window.get() as isize,
            Ok(RawWindowHandle::Xlib(h)) => h.window as isize,
            _ => -1,
        },
    )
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

pub(crate) fn set_desktop_monitor_shown(shown: bool) {
    desk::set_shown(shown);
}

pub(crate) fn desk_hovered() -> Option<(String, Anchor)> {
    None
}

pub(crate) fn desk_spot(_reading: &str) -> Option<Anchor> {
    None
}

pub(crate) fn desk_monitor_rect() -> Option<[i32; 4]> {
    desk::monitor_rect()
}

pub(crate) fn taskbar_window_count() -> usize {
    usize::from(widgets::panel())
}

pub(crate) fn test_tray_delay() -> Option<Duration> {
    None
}

pub(crate) fn taskbar_monitor_on() -> Option<(String, bool)> {
    widgets::panel().then(|| (String::new(), true))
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

#[path = "preview.rs"]
mod preview;
pub(crate) fn taskbar_preview(
    _groups: &[TaskbarGroup],
    _look: TaskbarLook,
    _family: &str,
    _light: bool,
    _scale: f32,
) -> Option<TaskbarPreview> {
    preview::draw(_groups, _look, _family, _light, _scale)
}

pub(crate) fn clear_preview_painter() {
    preview::clear();
}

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
