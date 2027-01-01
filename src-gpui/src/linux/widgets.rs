//! Keep native shell monitors alive independently of the main GPUI window.
use crate::{native_runtime::Host, settings::Settings};
use argus_view_logic::monitor_projection::{self as projection, Recent};
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

static DESKTOP: AtomicBool = AtomicBool::new(false);
static PANEL: AtomicBool = AtomicBool::new(false);
static PAYLOAD: Mutex<String> = Mutex::new(String::new());
const NAME: &str = "dev.argus.Monitor";

pub(crate) fn desktop() -> bool {
    DESKTOP.load(Ordering::Acquire)
}
pub(crate) fn panel() -> bool {
    PANEL.load(Ordering::Acquire)
}
struct Monitor;
#[zbus::interface(name = "dev.argus.Monitor")]
impl Monitor {
    #[zbus(property)]
    fn payload(&self) -> String {
        PAYLOAD.lock().unwrap().clone()
    }
    fn shell_ready(&self, desktop: bool, panel: bool) {
        DESKTOP.store(desktop, Ordering::Release);
        PANEL.store(panel, Ordering::Release);
    }
}

fn items(host: &Host, cfg: &Settings, recent: &mut [Recent; 2]) -> String {
    let snapshot = host.latest().0.read().unwrap().clone();
    let snap = snapshot.as_deref();
    let desk = &cfg.desktop_monitor;
    let bar = &cfg.taskbar_monitor;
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
        projection::caption(&mut gauges, groups);
        projection::turn(&mut gauges, swapped);
        gauges
            .into_iter()
            .enumerate()
            .map(|(i, g)| {
                let name = if panel && !g.short.is_empty() {
                    g.short
                } else {
                    g.name
                };
                let value = g
                    .parts
                    .into_iter()
                    .map(|p| format!("{} {}", p.mark, p.text).trim().to_owned())
                    .collect::<Vec<_>>()
                    .join("  ");
                let color = g
                    .tone
                    .map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}"))
                    .unwrap_or_else(|| {
                        ["#66c7fb", "#86d7ac", "#bdabfa", "#edb871", "#71d8dd"][i % 5].into()
                    });
                json!({"name":name,"value":value,"fraction":g.fraction,"color":color})
            })
            .collect::<Vec<_>>()
    };
    let desktop=desk.shown().then(||json!({"items":rows(false),"font":desk.font,"style":format!("{:?}",desk.style),"layout":format!("{:?}",desk.layout),"locked":desk.locked,"columns":desk.columns,"topmost":desk.topmost,"clickThrough":desk.click_through,"zoom":desk.zoom,"opacity":desk.opacity,"background":desk.background,"corner":desk.corner}));
    let panel=bar.enabled.then(||json!({"items":rows(true),"font":bar.font,"style":format!("{:?}",bar.style),"size":bar.size,"fontWeight":bar.font_weight,"align":format!("{:?}",bar.align),"opacity":bar.opacity,"rows":bar.rows.clamp(1,2)}));
    json!({"desktop":desktop,"panel":panel}).to_string()
}

fn install(kde: bool) -> std::io::Result<()> {
    let home = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .ok_or(std::io::ErrorKind::NotFound)?;
    let (sub, meta, code, file) = if kde {
        (
            "plasma/plasmoids/dev.argus.monitor",
            include_str!("widget/metadata.json"),
            include_str!("widget/main.qml"),
            "contents/ui/main.qml",
        )
    } else {
        (
            "gnome-shell/extensions/monitor@argus-linux",
            include_str!("widget/gnome.json"),
            include_str!("widget/extension.js"),
            "extension.js",
        )
    };
    let dir = home.join(sub);
    let first = !dir.join("metadata.json").exists();
    if !home.is_absolute() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    for (path, data) in [(dir.join(file), code), (dir.join("metadata.json"), meta)] {
        if fs::read_to_string(&path).ok().as_deref() == Some(data) {
            continue;
        }
        fs::create_dir_all(path.parent().unwrap())?;
        let tmp = path.with_extension(format!("new-{}", std::process::id()));
        use std::io::Write;
        fs::File::create_new(&tmp)?.write_all(data.as_bytes())?;
        fs::rename(tmp, path)?;
    }
    if !kde && first {
        let ok = std::process::Command::new("/usr/bin/gnome-extensions")
            .args(["enable", "monitor@argus-linux"])
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            argus_core::diagnostics::warn(
                "GNOME",
                "After sign-in, enable Argus Monitor in Extensions",
            );
        }
    }
    Ok(())
}

// Only the two booleans vary. Never interpolate labels or process data.
async fn place(conn: &zbus::Connection, desktop: bool, panel: bool) -> zbus::Result<String> {
    let proxy = zbus::Proxy::new(
        conn,
        "org.kde.plasmashell",
        "/PlasmaShell",
        "org.kde.PlasmaShell",
    )
    .await?;
    let js = include_str!("widget/place.js")
        .replace("DESKTOP_ENABLED", &desktop.to_string())
        .replace("PANEL_ENABLED", &panel.to_string());
    proxy.call("evaluateScript", &(js,)).await
}

pub(crate) fn start(host: &Host) {
    if argus_core::privilege::is_elevated() {
        return;
    }
    let de = std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let kde = de.split(':').any(|v| v == "kde");
    if !kde && !de.split(':').any(|v| v == "gnome") {
        return;
    }
    let host = host.clone();
    let _ = std::thread::Builder::new()
        .name("argus-widgets".into())
        .spawn(move || {
            if smol::block_on(run(host, kde)).is_err() {
                argus_core::diagnostics::warn("native widgets", "session bus unavailable");
            }
            DESKTOP.store(false, Ordering::Release);
            PANEL.store(false, Ordering::Release);
        });
}
async fn run(host: Host, kde: bool) -> zbus::Result<()> {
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
    let mut installed = false;
    let mut retries = 0;
    while host.exit_code().is_none() {
        let cfg = host.settings().get();
        let wanted = (cfg.desktop_monitor.shown(), cfg.taskbar_monitor.enabled);
        if wanted != last {
            retries = 5;
        }
        if wanted != last || retries > 0 {
            retries -= 1;
            if !installed {
                installed = install(kde).is_ok();
                if !installed {
                    argus_core::diagnostics::warn("native widgets", "widget install failed");
                }
            }
            if installed && kde {
                let result = place(&conn, wanted.0, wanted.1).await.unwrap_or_else(|e| {
                    argus_core::diagnostics::warn("Plasma widgets", &e.to_string());
                    String::new()
                });
                DESKTOP.store(wanted.0 && result.contains("desktop-ok"), Ordering::Release);
                PANEL.store(wanted.1 && result.contains("panel-ok"), Ordering::Release);
                if (wanted.0 && !desktop()) || (wanted.1 && !panel()) {
                    argus_core::diagnostics::warn(
                        "Plasma widgets",
                        "automatic placement unavailable",
                    );
                }
            }
            if !kde || ((!wanted.0 || desktop()) && (!wanted.1 || panel())) {
                retries = 0;
            }
            last = wanted;
        }
        let payload = if wanted != (false, false) {
            items(&host, &cfg, &mut recent)
        } else {
            "{}".to_owned()
        };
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
        smol::Timer::after(Duration::from_millis(600)).await;
    }
    Ok(())
}
