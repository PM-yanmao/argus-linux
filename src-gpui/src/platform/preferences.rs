use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
struct Settings {
    dark: Option<bool>,
    motion: bool,
    double_click_time: Duration,
    double_click_distance: (i32, i32),
}

#[derive(Default)]
struct Parsed {
    motion: Option<bool>,
    time: Option<Duration>,
    dist: Option<(i32, i32)>,
}

fn config_dir() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })
}

fn parse_ini(path: &Path, section: &str, mut f: impl FnMut(&str, &str)) {
    let Ok(text) = fs::read_to_string(path) else {
        return;
    };
    let mut active = false;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            active = sec.trim() == section;
        } else if active {
            if let Some((k, v)) = line.split_once('=') {
                f(k.trim(), v.trim());
            }
        }
    }
}

fn read_kde(dir: &Path, out: &mut Parsed) {
    parse_ini(&dir.join("kdeglobals"), "KDE", |k, v| match k {
        "AnimationDurationFactor" if out.motion.is_none() => {
            out.motion = v
                .parse::<f32>()
                .ok()
                .filter(|x| x.is_finite())
                .map(|x| x > 0.0)
        }
        "DoubleClickInterval" if out.time.is_none() => {
            out.time = v
                .parse::<u64>()
                .ok()
                .filter(|&n| n > 0)
                .map(Duration::from_millis)
        }
        _ => {}
    });
}

fn read_gtk(path: &Path, out: &mut Parsed) {
    parse_ini(path, "Settings", |k, v| match k {
        "gtk-enable-animations" if out.motion.is_none() => {
            out.motion = match v.to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" => Some(true),
                "false" | "0" | "no" => Some(false),
                _ => None,
            };
        }
        "gtk-double-click-time" if out.time.is_none() => {
            out.time = v
                .parse::<u64>()
                .ok()
                .filter(|&n| n > 0)
                .map(Duration::from_millis)
        }
        "gtk-double-click-distance" if out.dist.is_none() => {
            out.dist = v.parse::<i32>().ok().filter(|&d| d >= 0).map(|d| (d, d))
        }
        _ => {}
    });
}

fn background_dark(rgb: &str) -> Option<bool> {
    let mut channels = rgb
        .split(',')
        .map(|s| s.trim().parse::<u8>().ok().map(u32::from));
    let (r, g, b) = (channels.next()??, channels.next()??, channels.next()??);
    Some(299 * r + 587 * g + 114 * b < 128000)
}

pub(crate) fn window_dark() -> Option<bool> {
    cached().dark
}

fn load() -> Settings {
    let mut dark = None;
    let mut p = Parsed::default();
    if let Some(dir) = config_dir() {
        let is_kde = env::var("XDG_CURRENT_DESKTOP")
            .map(|v| v.to_ascii_lowercase().contains("kde"))
            .unwrap_or(false);
        let (g4, g3) = (
            dir.join("gtk-4.0/settings.ini"),
            dir.join("gtk-3.0/settings.ini"),
        );
        if is_kde {
            parse_ini(&dir.join("kdeglobals"), "Colors:Window", |key, value| {
                if key == "BackgroundNormal" {
                    dark = background_dark(value);
                }
            });
            read_kde(&dir, &mut p);
            read_gtk(&g4, &mut p);
            read_gtk(&g3, &mut p);
        } else {
            read_gtk(&g4, &mut p);
            read_gtk(&g3, &mut p);
            read_kde(&dir, &mut p);
        }
    }
    Settings {
        dark,
        motion: p.motion.unwrap_or(true),
        double_click_time: p.time.unwrap_or(Duration::from_millis(400)),
        double_click_distance: p.dist.unwrap_or((4, 4)),
    }
}

fn cached() -> Settings {
    static CACHE: OnceLock<Mutex<(Instant, Settings)>> = OnceLock::new();
    let mut guard = CACHE
        .get_or_init(|| Mutex::new((Instant::now(), load())))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if guard.0.elapsed() >= Duration::from_secs(2) {
        *guard = (Instant::now(), load());
    }
    guard.1
}

pub(crate) fn system_motion() -> bool {
    cached().motion
}
pub(crate) fn double_click_time() -> std::time::Duration {
    cached().double_click_time
}
pub(crate) fn double_click_distance() -> (i32, i32) {
    cached().double_click_distance
}

#[test]
fn kde_window_background() {
    assert_eq!(background_dark("255,255,255"), Some(false));
    assert_eq!(background_dark("36, 36, 36"), Some(true));
    assert_eq!(background_dark("255,invalid"), None);
}
