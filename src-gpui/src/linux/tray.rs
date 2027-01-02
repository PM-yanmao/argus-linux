//! Native Linux taskbar desktop integration (`.desktop` + hicolor icons) and
//! `org.kde.StatusNotifierItem` + `com.canonical.dbusmenu` system tray via D-Bus.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use argus_core::Snapshot;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use crate::native_runtime::Host;

const ICON_ICO: &[u8] = include_bytes!("../../../resources/icons/icon.ico");
const ICON_PNG_32: &[u8] = include_bytes!("../../../resources/icons/32x32.png");
const APP_ID: &str = "dev.argus.taskmanager";

/// Extracts an embedded PNG of `target_size`×`target_size` from `icon.ico`.
fn extract_ico_png(target_size: u16) -> Option<&'static [u8]> {
    if ICON_ICO.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ICON_ICO[4], ICON_ICO[5]]) as usize;
    for i in 0..count {
        let base = 6 + i * 16;
        if base + 16 > ICON_ICO.len() {
            break;
        }
        let w = if ICON_ICO[base] == 0 {
            256u16
        } else {
            ICON_ICO[base] as u16
        };
        if w != target_size {
            continue;
        }
        let len = u32::from_le_bytes([
            ICON_ICO[base + 8],
            ICON_ICO[base + 9],
            ICON_ICO[base + 10],
            ICON_ICO[base + 11],
        ]) as usize;
        let off = u32::from_le_bytes([
            ICON_ICO[base + 12],
            ICON_ICO[base + 13],
            ICON_ICO[base + 14],
            ICON_ICO[base + 15],
        ]) as usize;
        if off
            .checked_add(len)
            .is_some_and(|end| end <= ICON_ICO.len())
        {
            let slice = &ICON_ICO[off..off + len];
            if slice.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Some(slice);
            }
        }
    }
    None
}

/// Installs Argus's hicolor PNG icons (extracted from `icon.ico`, unified with
/// the tray icon) and `.desktop` entry into the user's XDG data directory so
/// Wayland/X11 taskbars and docks (KDE Plasma, GNOME, etc.) display the crisp
/// Argus icon instead of a blank SVG tile.
pub(crate) fn ensure_desktop_integration() {
    // A user entry with the same desktop ID shadows the installed package.
    if cfg!(debug_assertions) || argus_core::privilege::is_elevated() {
        return;
    }
    if let Ok(exe) = std::env::current_exe()
        && (exe == std::path::Path::new("/usr/bin/argus-taskmanager")
            || exe == std::path::Path::new("/usr/bin/argus"))
        && std::path::Path::new("/usr/share/applications/dev.argus.taskmanager.desktop").is_file()
    {
        return;
    }
    let Some(data_home) = xdg_data_home() else {
        return;
    };
    let mut changed = false;

    // Remove the old SVG icon that QtSvg / KDE dock may render as a blank tile.
    let old_svg = data_home
        .join("icons/hicolor/scalable/apps")
        .join(format!("{APP_ID}.svg"));
    if old_svg.exists() {
        let _ = fs::remove_file(&old_svg);
        changed = true;
    }

    let mut icon_256_path = None;
    for size in [256u16, 64, 48, 32] {
        let bytes = extract_ico_png(size).unwrap_or(ICON_PNG_32);
        let path = data_home
            .join(format!("icons/hicolor/{size}x{size}/apps"))
            .join(format!("{APP_ID}.png"));
        if write_if_changed(&path, bytes) {
            changed = true;
        }
        if size == 256 {
            icon_256_path = Some(path);
        }
    }

    let desktop_path = data_home
        .join("applications")
        .join(format!("{APP_ID}.desktop"));
    let icon_field = icon_256_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| APP_ID.to_owned());

    if let Ok(exe) = std::env::current_exe() {
        let exec = exe.to_string_lossy();
        let exec_quoted = if exec.contains(' ') {
            format!("\"{exec}\"")
        } else {
            exec.into_owned()
        };
        let desktop = format!(
            concat!(
                "[Desktop Entry]\n",
                "Type=Application\n",
                "Version=1.0\n",
                "Name=Argus\n",
                "GenericName=Task Manager\n",
                "GenericName[zh_CN]=任务管理器\n", // i18n-ignore: XDG .desktop localized entry
                "Comment=Native system monitor and task manager\n",
                "Comment[zh_CN]=原生系统监控与任务管理器\n", // i18n-ignore: XDG .desktop localized entry
                "Exec={exec_quoted}\n",
                "Icon={icon_field}\n",
                "Terminal=false\n",
                "Categories=System;Monitor;\n",
                "StartupNotify=true\n",
                "StartupWMClass={APP_ID}\n",
            ),
            exec_quoted = exec_quoted,
            icon_field = icon_field,
            APP_ID = APP_ID,
        );
        if write_if_changed(&desktop_path, desktop.as_bytes()) {
            changed = true;
        }
    }

    if changed {
        let _ = std::process::Command::new("kbuildsycoca6")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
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

fn write_if_changed(path: &PathBuf, bytes: &[u8]) -> bool {
    if let Ok(existing) = fs::read(path)
        && existing == bytes
    {
        return false;
    }
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    fs::write(path, bytes).is_ok()
}

/// Decodes the embedded 32x32 PNG into SNI's ARGB32 network-byte-order pixmap.
fn decode_argb32_pixmap() -> Vec<(i32, i32, Vec<u8>)> {
    let Ok(img) = image::load_from_memory_with_format(ICON_PNG_32, image::ImageFormat::Png) else {
        return Vec::new();
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut argb = Vec::with_capacity((w * h * 4) as usize);
    for px in rgba.pixels() {
        let [r, g, b, a] = px.0;
        argb.push(a);
        argb.push(r);
        argb.push(g);
        argb.push(b);
    }
    vec![(w as i32, h as i32, argb)]
}

#[derive(Clone)]
struct TrayShared {
    host: Target,
    tooltip: Arc<Mutex<String>>,
    pixmap: Vec<(i32, i32, Vec<u8>)>,
    revision: Arc<Mutex<u32>>,
}

struct TrayHandle {
    tx: smol::channel::Sender<TrayMsg>,
    last_reading: Mutex<Option<Instant>>,
}

enum TrayMsg {
    Visibility(bool),
    Sample(reading::Sample),
    LanguageChanged,
    Shutdown,
}

static TRAY: OnceLock<Mutex<Option<TrayHandle>>> = OnceLock::new();
static RUNNING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
struct Residency {
    ready: bool,
    wake: Option<smol::channel::Sender<()>>,
}
impl Residency {
    fn park(&mut self) -> Option<smol::channel::Receiver<()>> {
        if !self.ready || self.wake.is_some() {
            return None;
        }
        let (tx, rx) = smol::channel::bounded(1);
        self.wake = Some(tx);
        Some(rx)
    }
    fn unpark(&mut self) -> bool {
        self.wake.take().is_some_and(|tx| tx.try_send(()).is_ok())
    }
    fn available(&mut self, ready: bool) {
        self.ready = ready;
        if !ready {
            self.unpark();
        }
    }
}
static RESIDENT: Mutex<Residency> = Mutex::new(Residency {
    ready: false,
    wake: None,
});
pub(crate) fn is_available() -> bool {
    RESIDENT.lock().unwrap().ready
}
pub(crate) fn is_parked() -> bool {
    RESIDENT.lock().unwrap().wake.is_some()
}
pub(crate) fn park() -> Option<smol::channel::Receiver<()>> {
    RESIDENT.lock().unwrap().park()
}
pub(crate) fn unpark() -> bool {
    RESIDENT.lock().unwrap().unpark()
}

#[test]
fn tray_lifecycle() {
    let mut tray = Residency::default();
    assert!(tray.park().is_none());
    tray.available(true);
    let first = tray.park().unwrap();
    assert!(tray.park().is_none());
    assert!(tray.unpark());
    assert!(first.try_recv().is_ok());
    assert!(!tray.unpark());
    let second = tray.park().unwrap();
    tray.available(false);
    assert!(second.try_recv().is_ok());
    assert!(tray.park().is_none());
}

fn tray_slot() -> &'static Mutex<Option<TrayHandle>> {
    TRAY.get_or_init(|| Mutex::new(None))
}

#[derive(Clone)]
pub(super) enum Target {
    Local(Host),
    Bridge(Arc<Mutex<crate::settings::Settings>>),
}

impl Target {
    fn settings(&self) -> crate::settings::Settings {
        match self {
            Self::Local(host) => host.settings().get(),
            Self::Bridge(cfg) => cfg.lock().unwrap().clone(),
        }
    }
    fn activate(&self, quit: bool) {
        match self {
            Self::Local(host) if quit => host.exit(0),
            Self::Local(host) => super::show_main(host),
            Self::Bridge(_) => super::bridge::request(quit),
        }
    }
}

pub(super) fn remote_ready(ready: bool) {
    RESIDENT.lock().unwrap().available(ready);
}

pub(super) fn sample(sample: reading::Sample) {
    if let Some(handle) = tray_slot().lock().unwrap().as_ref() {
        let _ = handle.tx.try_send(TrayMsg::Sample(sample));
    }
}

pub(crate) fn start(host: &Host) {
    if !argus_core::privilege::is_elevated() {
        start_target(Target::Local(host.clone()));
    }
}

pub(super) fn start_target(host: Target) {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let (tx, rx) = smol::channel::bounded::<TrayMsg>(16);
    {
        let mut slot = tray_slot().lock().unwrap();
        *slot = Some(TrayHandle {
            tx,
            last_reading: Mutex::new(None),
        });
    }
    let _ = std::thread::Builder::new()
        .name("argus-linux-tray".into())
        .spawn(move || {
            smol::block_on(run_tray(host, rx));
            RESIDENT.lock().unwrap().available(false);
            RUNNING.store(false, Ordering::SeqCst);
        });
}

#[path = "live_icon.rs"]
mod live_icon;
#[path = "../shell/tray/reading.rs"]
pub(super) mod reading;
static ICON: Mutex<Vec<u8>> = Mutex::new(Vec::new());
pub(crate) fn update_reading(snapshot: &Snapshot) {
    let slot = tray_slot().lock().unwrap();
    let Some(handle) = slot.as_ref() else { return };
    let mut last = handle.last_reading.lock().unwrap();
    let now = Instant::now();
    if last.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(400)) {
        return;
    }
    *last = Some(now);
    let _ = handle
        .tx
        .try_send(TrayMsg::Sample(reading::Sample::from(snapshot)));
}
pub(crate) fn refresh_language() {
    let slot = tray_slot().lock().unwrap();
    if let Some(handle) = slot.as_ref() {
        let _ = handle.tx.try_send(TrayMsg::LanguageChanged);
    }
}

pub(crate) fn visibility_changed(visible: bool) {
    if let Some(handle) = tray_slot().lock().unwrap().as_ref() {
        let _ = handle.tx.try_send(TrayMsg::Visibility(visible));
    }
    if !visible {
        unpark();
    }
}

pub(crate) fn stop() {
    let handle = tray_slot().lock().unwrap().take();
    if let Some(handle) = handle {
        let _ = handle.tx.try_send(TrayMsg::Shutdown);
    }
}

fn label_open() -> String {
    argus_core::tr!("shell.tray.open")
}

fn label_quit() -> String {
    argus_core::tr!("settings.about.quit")
}

struct StatusNotifierItem {
    shared: TrayShared,
}

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl StatusNotifierItem {
    #[zbus(property)]
    fn category(&self) -> &'static str {
        "SystemServices"
    }

    #[zbus(property)]
    fn id(&self) -> &'static str {
        APP_ID
    }

    #[zbus(property)]
    fn title(&self) -> &'static str {
        "Argus"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        if self.shared.host.settings().tray_visible {
            "Active"
        } else {
            "Passive"
        }
    }

    #[zbus(property)]
    fn window_id(&self) -> u32 {
        0
    }

    #[zbus(property)]
    fn icon_name(&self) -> &'static str {
        if ICON.lock().unwrap().is_empty() {
            APP_ID
        } else {
            ""
        }
    }
    #[zbus(property)]
    fn icon_pixmap(&self) -> Vec<(i32, i32, Vec<u8>)> {
        let pixels = ICON.lock().unwrap();
        if pixels.is_empty() {
            self.shared.pixmap.clone()
        } else {
            vec![(32, 32, pixels.clone())]
        }
    }
    #[zbus(property)]
    fn overlay_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn attention_icon_name(&self) -> &'static str {
        ""
    }

    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn menu(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from("/MenuBar").expect("valid object path")
    }

    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<(i32, i32, Vec<u8>)>, String, String) {
        let subtitle = self.shared.tooltip.lock().unwrap().clone();
        (APP_ID.to_owned(), Vec::new(), "Argus".to_owned(), subtitle)
    }

    fn activate(&self, _x: i32, _y: i32) {
        self.shared.host.activate(false);
    }

    fn secondary_activate(&self, _x: i32, _y: i32) {
        self.shared.host.activate(false);
    }

    fn context_menu(&self, _x: i32, _y: i32) {}

    fn scroll(&self, _delta: i32, _orientation: &str) {}

    #[zbus(signal)]
    async fn new_title(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_icon(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_tool_tip(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn new_status(emitter: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
}

type MenuItem = (i32, HashMap<String, OwnedValue>, Vec<OwnedValue>);

struct DbusMenu {
    shared: TrayShared,
}

impl DbusMenu {
    fn item_open() -> MenuItem {
        let mut props: HashMap<String, OwnedValue> = HashMap::new();
        props.insert(
            "label".into(),
            Value::from(label_open()).try_into().unwrap(),
        );
        props.insert("enabled".into(), Value::from(true).try_into().unwrap());
        props.insert("visible".into(), Value::from(true).try_into().unwrap());
        (1, props, Vec::new())
    }

    fn item_sep() -> MenuItem {
        let mut props: HashMap<String, OwnedValue> = HashMap::new();
        props.insert("type".into(), Value::from("separator").try_into().unwrap());
        props.insert("visible".into(), Value::from(true).try_into().unwrap());
        (2, props, Vec::new())
    }

    fn item_quit() -> MenuItem {
        let mut props: HashMap<String, OwnedValue> = HashMap::new();
        props.insert(
            "label".into(),
            Value::from(label_quit()).try_into().unwrap(),
        );
        props.insert("enabled".into(), Value::from(true).try_into().unwrap());
        props.insert("visible".into(), Value::from(true).try_into().unwrap());
        (3, props, Vec::new())
    }

    fn root_layout() -> MenuItem {
        let mut root_props: HashMap<String, OwnedValue> = HashMap::new();
        root_props.insert(
            "children-display".into(),
            Value::from("submenu").try_into().unwrap(),
        );
        let children: Vec<OwnedValue> = vec![
            Value::from(Self::item_open()).try_into().unwrap(),
            Value::from(Self::item_sep()).try_into().unwrap(),
            Value::from(Self::item_quit()).try_into().unwrap(),
        ];
        (0, root_props, children)
    }
}

#[zbus::interface(name = "com.canonical.dbusmenu")]
impl DbusMenu {
    #[zbus(property)]
    fn version(&self) -> u32 {
        3
    }

    #[zbus(property)]
    fn text_direction(&self) -> &'static str {
        "ltr"
    }

    #[zbus(property)]
    fn status(&self) -> &'static str {
        "normal"
    }

    #[zbus(property)]
    fn icon_theme_path(&self) -> Vec<String> {
        Vec::new()
    }

    fn get_layout(
        &self,
        parent_id: i32,
        _recursion_depth: i32,
        _property_names: Vec<String>,
    ) -> (u32, MenuItem) {
        let rev = *self.shared.revision.lock().unwrap();
        let item = match parent_id {
            0 => Self::root_layout(),
            1 => Self::item_open(),
            2 => Self::item_sep(),
            3 => Self::item_quit(),
            other => (other, HashMap::new(), Vec::new()),
        };
        (rev, item)
    }

    fn get_group_properties(
        &self,
        ids: Vec<i32>,
        _property_names: Vec<String>,
    ) -> Vec<(i32, HashMap<String, OwnedValue>)> {
        let mut out = Vec::new();
        for id in ids {
            let item = match id {
                1 => Self::item_open(),
                2 => Self::item_sep(),
                3 => Self::item_quit(),
                _ => continue,
            };
            out.push((item.0, item.1));
        }
        out
    }

    fn get_property(&self, id: i32, name: &str) -> OwnedValue {
        let item = match id {
            1 => Self::item_open(),
            2 => Self::item_sep(),
            3 => Self::item_quit(),
            _ => return Value::from("").try_into().unwrap(),
        };
        item.1
            .get(name)
            .cloned()
            .unwrap_or_else(|| Value::from("").try_into().unwrap())
    }

    fn event(&self, id: i32, event_id: &str, _data: OwnedValue, _timestamp: u32) {
        if event_id != "clicked" {
            return;
        }
        match id {
            1 => {
                self.shared.host.activate(false);
            }
            3 => {
                self.shared.host.activate(true);
            }
            _ => {}
        }
    }

    fn about_to_show(&self, _id: i32) -> bool {
        false
    }

    #[zbus(signal)]
    async fn layout_updated(
        emitter: &SignalEmitter<'_>,
        revision: u32,
        parent: i32,
    ) -> zbus::Result<()>;
}

const WATCHER_NAME: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_IFACE: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATHS: [&str; 2] = ["/StatusNotifierWatcher", "/org/kde/StatusNotifierWatcher"];

async fn register(conn: &zbus::Connection, unique_name: &str, registered: bool) -> bool {
    for path in WATCHER_PATHS {
        let Ok(reply) = conn
            .call_method(
                Some(WATCHER_NAME),
                path,
                Some("org.freedesktop.DBus.Properties"),
                "Get",
                &(WATCHER_IFACE, "IsStatusNotifierHostRegistered"),
            )
            .await
        else {
            continue;
        };

        let body = reply.body();
        let Ok(zbus::zvariant::Value::Bool(true)) = body.deserialize() else {
            continue;
        };
        if registered {
            return true;
        }

        if conn
            .call_method(
                Some(WATCHER_NAME),
                path,
                Some(WATCHER_IFACE),
                "RegisterStatusNotifierItem",
                &unique_name,
            )
            .await
            .is_ok()
        {
            return true;
        }
    }

    false
}

async fn watcher_owner(conn: &zbus::Connection) -> Option<String> {
    let reply = conn
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "GetNameOwner",
            &WATCHER_NAME,
        )
        .await
        .ok()?;

    reply.body().deserialize().ok()
}

async fn run_tray(host: Target, rx: smol::channel::Receiver<TrayMsg>) {
    let conn = match zbus::Connection::session().await {
        Ok(c) => c,
        Err(e) => {
            log::debug!("linux tray: session D-Bus unavailable: {e}");
            return;
        }
    };

    let shared = TrayShared {
        host,
        tooltip: Arc::new(Mutex::new("Argus".to_owned())),
        pixmap: decode_argb32_pixmap(),
        revision: Arc::new(Mutex::new(1)),
    };

    let sni = StatusNotifierItem {
        shared: shared.clone(),
    };
    let menu = DbusMenu {
        shared: shared.clone(),
    };

    if let Err(e) = conn.object_server().at("/StatusNotifierItem", sni).await {
        log::debug!("linux tray: failed to export StatusNotifierItem: {e}");
        return;
    }
    if let Err(e) = conn.object_server().at("/MenuBar", menu).await {
        log::debug!("linux tray: failed to export DbusMenu: {e}");
        return;
    }

    let unique_name = conn
        .unique_name()
        .map(|n| n.as_str().to_owned())
        .unwrap_or_default();
    if unique_name.is_empty() {
        return;
    }

    let mut owner = None;
    let mut poll = Instant::now();
    let mut live = live_icon::Live::default();
    let mut pending = None;
    ICON.lock().unwrap().clear();
    loop {
        if let Some(pixels) = live.update(&shared.host.settings(), pending.take()) {
            *ICON.lock().unwrap() = pixels;
            if let Ok(iface) = conn
                .object_server()
                .interface::<_, StatusNotifierItem>("/StatusNotifierItem")
                .await
            {
                let _ = StatusNotifierItem::new_icon(iface.signal_emitter()).await;
            }
        }
        if Instant::now() >= poll {
            let current = watcher_owner(&conn).await;
            let ready = current.is_some() && register(&conn, &unique_name, current == owner).await;
            RESIDENT.lock().unwrap().available(ready);
            owner = if ready { current } else { None };
            poll = Instant::now() + Duration::from_secs(3);
        }
        let Some(msg) = smol::future::race(async { Some(rx.recv().await) }, async {
            smol::Timer::at(live.deadline(poll)).await;
            None
        })
        .await
        else {
            continue;
        };
        let Ok(msg) = msg else { break };
        match msg {
            TrayMsg::Visibility(visible) => {
                if let Ok(iface) = conn
                    .object_server()
                    .interface::<_, StatusNotifierItem>("/StatusNotifierItem")
                    .await
                {
                    let _ = StatusNotifierItem::new_status(
                        iface.signal_emitter(),
                        if visible { "Active" } else { "Passive" },
                    )
                    .await;
                }
            }
            TrayMsg::Sample(sample) => {
                pending = Some(sample);
                let text = sample.title();
                *shared.tooltip.lock().unwrap() = text;
                if let Ok(iface) = conn
                    .object_server()
                    .interface::<_, StatusNotifierItem>("/StatusNotifierItem")
                    .await
                {
                    let _ = StatusNotifierItem::new_tool_tip(iface.signal_emitter()).await;
                }
            }
            TrayMsg::LanguageChanged => {
                let rev = {
                    let mut r = shared.revision.lock().unwrap();
                    *r = r.wrapping_add(1);
                    *r
                };
                if let Ok(iface) = conn
                    .object_server()
                    .interface::<_, DbusMenu>("/MenuBar")
                    .await
                {
                    let _ = DbusMenu::layout_updated(iface.signal_emitter(), rev, 0).await;
                }
                if let Ok(iface) = conn
                    .object_server()
                    .interface::<_, StatusNotifierItem>("/StatusNotifierItem")
                    .await
                {
                    let _ = StatusNotifierItem::new_title(iface.signal_emitter()).await;
                }
            }
            TrayMsg::Shutdown => break,
        }
    }
}
