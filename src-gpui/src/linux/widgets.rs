//! Keep native shell monitors alive independently of the main GPUI window.
use crate::{native_runtime::Host, settings::Settings};
use argus_core::monitors::{ColorMode, Metric, TaskbarStyle};
use argus_view_logic::monitor_projection::{self as projection, Recent};
use serde_json::json;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

static PANEL: AtomicBool = AtomicBool::new(false);
static PAYLOAD: Mutex<String> = Mutex::new(String::new());
const NAME: &str = "dev.argus.Monitor";

#[path = "widget/cinnamon.rs"]
mod cinnamon;
#[path = "widget/kde.rs"]
mod kde;
#[path = "widget/layout.rs"]
mod layout;
// The managed panel reports its cross-axis size in logical pixels.
static PANEL_SIZE: Mutex<(bool, i32)> = Mutex::new((false, 44));

pub(crate) fn vertical() -> bool {
    PANEL_SIZE.lock().unwrap().0
}

trait PanelBackend: Send + 'static {
    fn install(&self) -> std::io::Result<()>;
    async fn place(
        &self,
        conn: &zbus::Connection,
        panel: bool,
        desktop: bool,
    ) -> zbus::Result<(bool, bool)>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Backend {
    Plasma,
    Cinnamon,
}

fn detect(desktop: &str, version: Option<&str>) -> Option<Backend> {
    if desktop
        .split(':')
        .any(|name| name.trim().eq_ignore_ascii_case("KDE"))
        && version.is_none_or(|v| v == "6")
    {
        return Some(Backend::Plasma);
    }
    if desktop.split(':').any(|name| {
        let name = name.trim();
        name.eq_ignore_ascii_case("X-Cinnamon") || name.eq_ignore_ascii_case("Cinnamon")
    }) {
        return Some(Backend::Cinnamon);
    }
    None
}

fn backend() -> Option<Backend> {
    static CURRENT: std::sync::OnceLock<Option<Backend>> = std::sync::OnceLock::new();
    *CURRENT.get_or_init(|| {
        detect(
            &std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default(),
            std::env::var("KDE_SESSION_VERSION").ok().as_deref(),
        )
    })
}

pub(crate) fn supported() -> bool {
    if argus_core::privilege::is_elevated() {
        return super::bridge::widgets_available();
    }
    backend().is_some()
}

/// Desktop windows use GPUI. Only opt in to layer-shell on known compositors.
pub(crate) fn use_layer_shell() -> bool {
    match backend() {
        Some(Backend::Plasma) => std::env::var_os("WAYLAND_DISPLAY").is_some(),
        Some(Backend::Cinnamon) | None => false,
    }
}

pub(crate) fn panel_supported() -> bool {
    supported()
        && (super::bridge::widgets_available()
            || std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some_and(|v| !v.is_empty()))
}

pub(crate) fn panel() -> bool {
    PANEL.load(Ordering::Acquire)
}
struct Monitor;
#[zbus::interface(name = "dev.argus.Monitor")]
impl Monitor {
    fn panel_size(&self, vertical: bool, thickness: i32) {
        *PANEL_SIZE.lock().unwrap() = (
            vertical,
            thickness.clamp(if vertical { 32 } else { 16 }, 128),
        );
    }
    #[zbus(property)]
    fn payload(&self) -> String {
        PAYLOAD.lock().unwrap().clone()
    }
}

pub(super) fn items(
    host: &Host,
    cfg: &Settings,
    recent: &mut [Recent; 2],
    panel_history: &mut HashMap<String, VecDeque<f32>>,
) -> String {
    let snapshot = host.latest().0.read().unwrap().clone();
    let snap = snapshot.as_deref();
    let desk = &cfg.desktop_monitor;
    let bar = &cfg.taskbar_monitor;
    let bar_graph = bar.graph();
    let bar_plate = bar.plate();
    let eff_rows = match bar.style {
        TaskbarStyle::Capsules | TaskbarStyle::Figures | TaskbarStyle::Curves => 1,
        TaskbarStyle::Graphs => 2,
        TaskbarStyle::Labels => bar.rows.clamp(1, 2),
    };
    let mut active_keys = Vec::new();
    let mut live = Vec::new();
    let mut rows = |panel: bool| {
        let readings = if panel {
            bar.readings()
        } else {
            desk.readings()
        };
        let mut gauges = projection::gauges(snap, &readings, false, &cfg.thresholds);
        let (format, tones, unitless, swapped, groups) = if panel {
            (
                &bar.format,
                &bar.tones,
                &bar.unitless,
                &bar.swapped,
                &bar.groups,
            )
        } else {
            (
                &desk.format,
                &desk.tones,
                &desk.unitless,
                &desk.swapped,
                &desk.groups,
            )
        };
        projection::write_values(
            &mut gauges,
            format,
            &mut recent[panel as usize],
            snap.map(|s| s.seq),
        );
        projection::without_units(&mut gauges, unitless);
        projection::with_tones(&mut gauges, tones);
        if panel {
            live = argus_view_logic::monitor_groups::bar_shown(&gauges, None, bar);
        }
        projection::caption(&mut gauges, groups);
        projection::turn(&mut gauges, swapped);
        let usual = if panel {
            projection::usual_names(&gauges, bar)
        } else {
            Vec::new()
        };
        let mut out = Vec::new();
        let record_curve = |buf_map: &mut HashMap<String, VecDeque<f32>>,
                            keys: &mut Vec<String>,
                            key: String,
                            is_frac: bool,
                            sample: f32| {
            keys.push(key.clone());
            let buf = buf_map.entry(key).or_default();
            if buf.len() >= 24 {
                buf.pop_front();
            }
            buf.push_back(sample);
            if is_frac {
                buf.iter().copied().collect::<Vec<f32>>()
            } else {
                let peak = buf.iter().copied().fold(0.0_f32, f32::max);
                if peak > 0.0 {
                    buf.iter().map(|v| (v / peak).clamp(0.0, 1.0)).collect()
                } else {
                    vec![0.0; buf.len()]
                }
            }
        };
        for (gi, g) in gauges.into_iter().enumerate() {
            let color = g
                .tone
                .map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
                .unwrap_or_else(|| {
                    match g.reading.metric {
                        Metric::Cpu
                        | Metric::CpuTemperature
                        | Metric::CpuClock
                        | Metric::CpuPower => "#60a5fa",
                        Metric::Memory | Metric::MemoryUsed | Metric::MemoryTemperature => {
                            "#4ade80"
                        }
                        Metric::Gpu
                        | Metric::GpuTemperature
                        | Metric::GpuHotspot
                        | Metric::GpuMemoryTemperature
                        | Metric::GpuMemory
                        | Metric::GpuClock
                        | Metric::GpuPower
                        | Metric::GpuFan => "#c084fc",
                        Metric::Npu => "#38bdf8",
                        Metric::Disk | Metric::DiskActive | Metric::DiskTemperature => "#fbbf24",
                        Metric::Network => "#2dd4bf",
                        _ => "#94a3b8",
                    }
                    .to_owned()
                });
            let label_color = if panel {
                match bar.label_color_mode {
                    ColorMode::Monochrome => None,
                    ColorMode::Colored => Some(color.clone()),
                    ColorMode::Custom => {
                        let c = bar.label_color.trim();
                        (!c.is_empty()).then(|| c.to_owned())
                    }
                }
            } else {
                Some(color.clone())
            };
            let value_color = match g.level {
                argus_view_logic::heat::Level::High => Some("#eab308".to_owned()),
                argus_view_logic::heat::Level::Critical => Some("#ef4444".to_owned()),
                argus_view_logic::heat::Level::Normal if panel => match bar.value_color_mode {
                    ColorMode::Monochrome => None,
                    ColorMode::Colored => Some(color.clone()),
                    ColorMode::Custom => {
                        let c = bar.value_color.trim();
                        (!c.is_empty()).then(|| c.to_owned())
                    }
                },
                argus_view_logic::heat::Level::Normal => None,
            };
            if panel {
                let group = &mut live[gi];
                let sample = g.fraction.or(g.value).unwrap_or(0.).max(0.) as f32;
                group.history = record_curve(
                    panel_history,
                    &mut active_keys,
                    format!("{:?}", g.reading),
                    g.fraction.is_some(),
                    sample,
                );
                if g.parts.len() == 2 {
                    group.pair = g
                        .parts
                        .iter()
                        .enumerate()
                        .map(|(pi, part)| {
                            record_curve(
                                panel_history,
                                &mut active_keys,
                                format!("{:?}#{pi}", g.reading),
                                false,
                                part.value.unwrap_or(0.).max(0.) as f32,
                            )
                        })
                        .collect();
                }
            }
            if panel && eff_rows == 2 && g.parts.len() == 2 {
                // Keep paired rates stacked vertically in one column.
                if out.len() % 2 == 1 {
                    out.push(json!({
                        "name": "",
                        "value": "",
                        "fraction": null,
                        "color": color,
                        "labelColor": null,
                        "level": "Normal",
                        "valueColor": null,
                        "history": null,
                    }));
                }
                for (pi, p) in g.parts.into_iter().enumerate() {
                    let history = &live[gi].pair[pi];
                    let text = format!("{} {}", p.mark, p.text).trim().to_owned();
                    out.push(json!({
                        "name": "",
                        "value": text,
                        "fraction": null,
                        "color": color,
                        "labelColor": label_color,
                        "level": format!("{:?}", g.level),
                        "valueColor": value_color,
                        "history": history,
                    }));
                }
                continue;
            }
            let stacked_pair = panel
                && eff_rows == 1
                && g.parts.len() == 2
                && matches!(bar.style, TaskbarStyle::Curves | TaskbarStyle::Figures);
            let name = if panel {
                if g.parts.len() == 2 {
                    String::new()
                } else if let Some(custom) = bar.names.get(&g.reading.whole().text()) {
                    custom.clone()
                } else if let Some(u) = usual.get(gi).filter(|s| !s.is_empty()) {
                    u.clone()
                } else if !g.short.is_empty() {
                    g.short
                } else {
                    g.name
                }
            } else {
                g.name
            };
            let pair = stacked_pair.then(|| {
                g.parts
                    .iter()
                    .map(|p| json!({ "mark": p.mark, "text": p.text }))
                    .collect::<Vec<_>>()
            });
            let value = g
                .parts
                .into_iter()
                .map(|p| format!("{} {}", p.mark, p.text).trim().to_owned())
                .collect::<Vec<_>>()
                .join("  ");
            let history = live.get(gi).map(|group| &group.history);
            out.push(json!({
                "name": name,
                "value": value,
                "pair": pair,
                "fraction": g.fraction,
                "color": color,
                "labelColor": label_color,
                "level": format!("{:?}", g.level),
                "valueColor": value_color,
                "history": history,
            }));
        }
        out
    };
    let dark = crate::platform::is_dark(cfg.theme);
    let desktop = desk.shown().then(|| {
        json!({
            "items": rows(false),
            "font": desk.font,
            "style": format!("{:?}", desk.style),
            "layout": format!("{:?}", desk.layout),
            "locked": desk.locked,
            "columns": desk.columns,
            "topmost": desk.topmost,
            "clickThrough": desk.click_through,
            "zoom": desk.zoom,
            "opacity": desk.opacity,
            "background": desk.background,
            "corner": desk.corner,
            "dark": dark,
        })
    });
    let panel = if bar.enabled {
        let items = rows(true);
        drop(rows);
        panel_history.retain(|k, _| active_keys.contains(k));
        let size = *PANEL_SIZE.lock().unwrap();
        let layout = super::preview::panel_layout(&live, bar.into(), &bar.font, size);
        Some(json!({
            "scene": layout::scene(layout),
            "items": items,
            "font": bar.font,
            "style": format!("{:?}", bar.style),
            "graph": format!("{:?}", bar_graph),
            "plate": format!("{:?}", bar_plate),
            "size": format!("{:?}", bar.size),
            "compact": bar.compact_layout,
            "loose": bar.loose_layout,
            "fontWeight": bar.font_weight,
            "align": format!("{:?}", bar.align),
            "separator": format!("{:?}", bar.separator),
            "opacity": bar.opacity,
            "rows": eff_rows,
            "dark": dark,
        }))
    } else {
        None
    };
    json!({"desktop":desktop,"panel":panel}).to_string()
}

pub(super) fn status() -> (bool, bool, i32) {
    let (vertical, size) = *PANEL_SIZE.lock().unwrap();
    (panel(), vertical, size)
}

pub(super) fn remote_status(active: bool, vertical: bool, thickness: i32) {
    PANEL.store(active, Ordering::Release);
    *PANEL_SIZE.lock().unwrap() = (
        vertical,
        thickness.clamp(if vertical { 32 } else { 16 }, 128),
    );
}

pub(super) struct Display {
    pub panel: bool,
    pub desktop: bool,
    pub payload: String,
}

enum Feed {
    Local(Host),
    Remote(smol::channel::Receiver<Display>),
}

pub(crate) fn start(host: &Host) {
    if argus_core::privilege::is_elevated() {
        super::bridge::publish(host);
    } else if panel_supported() {
        start_panel(Feed::Local(host.clone()));
    }
}

pub(super) fn remote() -> Option<smol::channel::Sender<Display>> {
    if argus_core::privilege::is_elevated() || !panel_supported() {
        return None;
    }
    let (tx, rx) = smol::channel::bounded(1);
    start_panel(Feed::Remote(rx));
    Some(tx)
}

fn start_panel(feed: Feed) {
    let Some(kind) = backend() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("argus-widgets".into())
        .spawn(move || {
            let res = match kind {
                Backend::Plasma => smol::block_on(run(feed, kde::Plasma)),
                Backend::Cinnamon => smol::block_on(run(feed, cinnamon::Cinnamon::new())),
            };
            if res.is_err() {
                argus_core::diagnostics::warn("native widgets", "session bus unavailable");
            }
            PANEL.store(false, Ordering::Release);
        });
}
async fn run(feed: Feed, backend: impl PanelBackend) -> zbus::Result<()> {
    let conn = zbus::connection::Builder::session()?
        .name(NAME)?
        .serve_at("/Monitor", Monitor)?
        .build()
        .await?;
    let iface = conn
        .object_server()
        .interface::<_, Monitor>("/Monitor")
        .await?;
    let mut last = (false, false);
    let mut recent = Default::default();
    let mut panel_history: HashMap<String, VecDeque<f32>> = HashMap::new();
    let mut installed = false;
    let mut retries = 0;
    loop {
        let Display {
            panel: wanted,
            desktop,
            payload,
        } = match &feed {
            Feed::Local(host) => {
                if host.exit_code().is_some() {
                    break;
                }
                let cfg = host.settings().get();
                let panel = cfg.taskbar_monitor.enabled;
                let payload = if panel {
                    items(host, &cfg, &mut recent, &mut panel_history)
                } else {
                    panel_history.clear();
                    "{}".to_owned()
                };
                Display {
                    panel,
                    desktop: false,
                    payload,
                }
            }
            Feed::Remote(rx) => match rx.recv().await {
                Ok(frame) => frame,
                Err(_) => break,
            },
        };
        if (wanted, desktop) != last {
            retries = 5;
            last = (wanted, desktop);
        }
        if retries > 0 {
            retries -= 1;
            if (wanted || desktop) && !installed {
                match backend.install() {
                    Ok(()) => installed = true,
                    Err(e) => argus_core::diagnostics::warn("widget install", &e.to_string()),
                }
            }
            if !wanted {
                PANEL.store(false, Ordering::Release);
            }
            if installed {
                match backend.place(&conn, wanted, desktop).await {
                    Ok((active, placed)) => {
                        PANEL.store(wanted && active, Ordering::Release);
                        if (!wanted || active) && (!desktop || placed) {
                            retries = 0;
                        }
                    }
                    Err(e) => argus_core::diagnostics::warn("widget placement", &e.to_string()),
                }
            }
        }
        let changed = {
            let mut current = PAYLOAD.lock().unwrap();
            let changed = *current != payload;
            *current = payload;
            changed
        };
        if changed {
            iface
                .get()
                .await
                .payload_changed(iface.signal_emitter())
                .await?;
        }
        if matches!(&feed, Feed::Local(_)) {
            smol::Timer::after(Duration::from_millis(600)).await;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Backend, detect};
    #[test]
    fn desktop_selection() {
        for de in ["KDE", "plasma:kDe", "KDE:Plasma"] {
            assert_eq!(detect(de, Some("6")), Some(Backend::Plasma));
            assert_eq!(detect(de, None), Some(Backend::Plasma));
        }
        for de in ["X-Cinnamon", "Cinnamon", "x-cinnamon", "cinnamon", "mint:X-Cinnamon"] {
            assert_eq!(detect(de, None), Some(Backend::Cinnamon));
            assert_eq!(detect(de, Some("5")), Some(Backend::Cinnamon));
            assert_eq!(detect(de, Some("6")), Some(Backend::Cinnamon));
        }
        for de in ["", "GNOME", "ubuntu:GNOME", "XFCE", "notKDE", "sway"] {
            assert_eq!(detect(de, Some("6")), None);
        }
        assert_eq!(detect("KDE", Some("5")), None);
    }
}
