//! GPUI restore bounds. Wayland compositors choose the final position.

use gpui_kit::{App, Bounds, WindowBounds, point, px, size};
use std::path::PathBuf;
use std::sync::Mutex;

type Placement = ([f32; 4], bool);
static SAVED: Mutex<Option<(PathBuf, Option<Placement>)>> = Mutex::new(None);

pub(crate) fn restore(path: PathBuf, cx: &App) -> Option<WindowBounds> {
    *SAVED.lock().unwrap() = Some((path.clone(), None));
    let ([x, y, w, h], max): Placement = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    if w < 100. || h < 100. || w > 32768. || h > 32768. {
        return None;
    }
    let bounds = Bounds::new(point(px(x), px(y)), size(px(w), px(h)));
    let visible = cx.displays().iter().any(|display| {
        let area = display.visible_bounds();
        area.intersects(&bounds)
            && area.intersect(&bounds).size.width >= px(100.)
            && px(y) >= area.origin.y
            && px(y + 40.) <= area.origin.y + area.size.height
    });
    let bounds = if visible {
        bounds
    } else {
        WindowBounds::centered(None, bounds.size, cx).get_bounds()
    };
    Some(if max {
        WindowBounds::Maximized(bounds)
    } else {
        WindowBounds::Windowed(bounds)
    })
}

pub(crate) fn record(state: WindowBounds) {
    if let Some((_, saved)) = SAVED.lock().unwrap().as_mut() {
        let b = state.get_bounds();
        if b.size.width >= px(100.) && b.size.height >= px(100.) {
            *saved = Some((
                [
                    b.origin.x.into(),
                    b.origin.y.into(),
                    b.size.width.into(),
                    b.size.height.into(),
                ],
                matches!(state, WindowBounds::Maximized(_)),
            ));
        }
    }
}

pub(crate) fn install(_hwnd: isize, _path: PathBuf) {}
pub(crate) fn flush() {
    let Some((path, Some(value))) = SAVED.lock().unwrap().clone() else {
        return;
    };
    let Ok(data) = serde_json::to_vec(&value) else {
        return;
    };
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, data).and_then(|_| std::fs::rename(&tmp, path)) {
        log::warn!("saving window placement: {}", e.kind());
    }
}
pub(crate) fn prepare_show(_hwnd: isize) {}
pub(crate) fn suppress(_on: bool) {}
