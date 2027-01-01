//! KWin owns the interactive crosshair. Escape or right click cancels it.
use crate::native_runtime::{Host, HostEvent, WindowPickOutcome};
use std::sync::atomic::{AtomicU64, Ordering};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::OwnedValue,
};

static GENERATION: AtomicU64 = AtomicU64::new(0);
pub(crate) fn available() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        && std::env::var("XDG_CURRENT_DESKTOP")
            .is_ok_and(|v| v.split(':').any(|d| d.eq_ignore_ascii_case("KDE")))
}

fn pick() -> Option<WindowPickOutcome> {
    let bus = Connection::session().ok()?;
    let proxy = Proxy::new(&bus, "org.kde.KWin", "/KWin", "org.kde.KWin").ok()?;
    let mut props: std::collections::HashMap<String, OwnedValue> =
        proxy.call("queryWindowInfo", &()).ok()?;
    let value = props.remove("pid")?;
    let pid = window_pid(&value)?;
    let birth = argus_core::linux::windows::picked_birth(pid)?;
    Some(WindowPickOutcome::Picked {
        pid: pid.into(),
        create_time: Some(birth.0),
    })
}
fn window_pid(value: &OwnedValue) -> Option<u32> {
    u32::try_from(value)
        .ok()
        .or_else(|| i32::try_from(value).ok()?.try_into().ok())
        .or_else(|| i64::try_from(value).ok()?.try_into().ok())
        .or_else(|| u64::try_from(value).ok()?.try_into().ok())
        .filter(|pid| *pid > 0)
}
#[test]
#[ignore = "requires a private test bus with a mock KWin picker"]
fn isolated_picker() {
    let expected = std::env::var("ARGUS_MOCK_PICKER_PID")
        .unwrap()
        .parse::<u32>()
        .unwrap();
    let Some(WindowPickOutcome::Picked {
        pid,
        create_time: Some(birth),
    }) = pick()
    else {
        panic!("no selected process")
    };
    assert_eq!(pid, u64::from(expected));
    assert_eq!(
        Some(argus_core::ProcessBirthMs(birth)),
        argus_core::linux::windows::picked_birth(expected)
    );
}

#[test]
fn pid_widths() {
    for v in [
        OwnedValue::from(8u32),
        OwnedValue::from(8i32),
        OwnedValue::from(8i64),
        OwnedValue::from(8u64),
    ] {
        assert_eq!(window_pid(&v), Some(8));
    }
    for v in [
        OwnedValue::from(0u32),
        OwnedValue::from(-1i64),
        OwnedValue::from(u64::MAX),
    ] {
        assert_eq!(window_pid(&v), None);
    }
}

pub(crate) fn start(host: &Host) {
    let id = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
    let target = host.clone();
    if std::thread::Builder::new()
        .name("kwin-picker".into())
        .spawn(move || {
            let outcome = pick().unwrap_or(WindowPickOutcome::Cancelled);
            if GENERATION.load(Ordering::SeqCst) == id {
                target.emit(HostEvent::WindowPicked(outcome));
            }
        })
        .is_err()
    {
        host.emit(HostEvent::WindowPicked(WindowPickOutcome::Cancelled));
    }
}
pub(crate) fn cancel(_host: &Host) {
    GENERATION.fetch_add(1, Ordering::SeqCst);
}
