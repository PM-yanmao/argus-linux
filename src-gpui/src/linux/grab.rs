use super::{Accelerator, HostEvent, RegisterError, Registrar, System};
use futures_util::StreamExt;
use std::{
    collections::HashMap,
    sync::{
        LazyLock, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xproto::{ConnectionExt, GrabMode, ModMask},
    },
};
use zbus::{
    Proxy,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const SHORTCUTS_IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";
const SHORTCUT_ID: &str = "toggle-argus";

enum Stop {
    X11(mpsc::Sender<()>),
    Portal(tokio::sync::oneshot::Sender<()>),
}

struct Grab(i32, Stop, thread::JoinHandle<()>);
static GRABS: LazyLock<Mutex<Vec<Grab>>> = LazyLock::new(Default::default);
static TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

fn keysym(vk: u16) -> Option<u32> {
    Some(match vk {
        0x41..=0x5a => u32::from(vk) + 32,
        0x30..=0x39 | 32 => u32::from(vk),
        0x70..=0x87 => u32::from(vk) - 0x70 + 0xffbe,
        8 => 0xff08,
        9 => 0xff09,
        13 => 0xff0d,
        27 => 0xff1b,
        33 => 0xff55,
        34 => 0xff56,
        35 => 0xff57,
        36 => 0xff50,
        37..=40 => 0xff51 + u32::from(vk) - 37,
        45 => 0xff63,
        46 => 0xffff,
        _ => return None,
    })
}

fn portal_key(vk: u16) -> Option<String> {
    Some(match vk {
        0x41..=0x5a => ((vk as u8 + 32) as char).to_string(),
        0x30..=0x39 => (vk as u8 as char).to_string(),
        32 => "space".to_owned(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        8 => "BackSpace".to_owned(),
        9 => "Tab".to_owned(),
        13 => "Return".to_owned(),
        27 => "Escape".to_owned(),
        33 => "Page_Up".to_owned(),
        34 => "Page_Down".to_owned(),
        35 => "End".to_owned(),
        36 => "Home".to_owned(),
        37 => "Left".to_owned(),
        38 => "Up".to_owned(),
        39 => "Right".to_owned(),
        40 => "Down".to_owned(),
        45 => "Insert".to_owned(),
        46 => "Delete".to_owned(),
        _ => return None,
    })
}

fn portal_trigger(a: &Accelerator) -> Option<String> {
    let key = portal_key(a.virtual_key())?;
    let mut parts: Vec<&str> = Vec::with_capacity(5);
    let mods = a.modifiers();
    if mods & 2 != 0 {
        parts.push("CTRL");
    }
    if mods & 1 != 0 {
        parts.push("ALT");
    }
    if mods & 4 != 0 {
        parts.push("SHIFT");
    }
    if mods & 8 != 0 {
        parts.push("LOGO");
    }
    if parts.is_empty() {
        return Some(key);
    }
    let mut out = parts.join("+");
    out.push('+');
    out.push_str(&key);
    Some(out)
}

fn next_token(prefix: &str) -> String {
    let seq = TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{}_{seq}", std::process::id())
}

fn request_path(conn: &zbus::Connection, token: &str) -> Option<OwnedObjectPath> {
    let unique = conn.unique_name()?.as_str();
    let sender = unique.trim_start_matches(':').replace('.', "_");
    OwnedObjectPath::try_from(format!("/org/freedesktop/portal/desktop/request/{sender}/{token}"))
        .ok()
}

fn extract_object_path(value: &OwnedValue) -> Option<OwnedObjectPath> {
    OwnedObjectPath::try_from(value.clone()).ok().or_else(|| {
        let s = String::try_from(value.clone()).ok()?;
        OwnedObjectPath::try_from(s).ok()
    })
}

fn register_x11(system: &mut System<'_>, a: &Accelerator) -> Result<Grab, RegisterError> {
    let sym = keysym(a.virtual_key()).ok_or(RegisterError::Os(95))?;
    let (conn, screen) = x11rb::connect(None).map_err(|_| RegisterError::Os(5))?;
    let setup = conn.setup();
    let root = setup.roots[screen].root;
    let first = setup.min_keycode;
    let mapping = conn
        .get_keyboard_mapping(first, setup.max_keycode - first + 1)
        .map_err(|_| RegisterError::Os(5))?
        .reply()
        .map_err(|_| RegisterError::Os(5))?;
    let key = first
        + mapping
            .keysyms
            .chunks(usize::from(mapping.keysyms_per_keycode).max(1))
            .position(|row| row.first() == Some(&sym))
            .ok_or(RegisterError::Os(95))? as u8;
    let mut mask = ModMask::default();
    for (bit, flag) in [
        (1, ModMask::M1),
        (2, ModMask::CONTROL),
        (4, ModMask::SHIFT),
        (8, ModMask::M4),
    ] {
        if a.modifiers() & bit != 0 {
            mask |= flag;
        }
    }
    for extra in [
        ModMask::default(),
        ModMask::LOCK,
        ModMask::M2,
        ModMask::LOCK | ModMask::M2,
    ] {
        conn.grab_key(
            false,
            root,
            mask | extra,
            key,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
        )
        .map_err(|_| RegisterError::Os(5))?
        .check()
        .map_err(|_| RegisterError::Taken)?;
    }
    let host = system.0.clone();
    let (tx, rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("argus-hotkey".into())
        .spawn(move || {
            let mut last = 0u32;
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                rx.recv_timeout(Duration::from_millis(60))
            {
                loop {
                    match conn.poll_for_event() {
                        Ok(Some(Event::KeyPress(e))) if e.detail == key => {
                            if last == 0 || e.time.wrapping_sub(last) > 350 {
                                host.emit(HostEvent::Restored(
                                    crate::native_runtime::RestoredInfo {
                                        from: "hotkey".into(),
                                        ..Default::default()
                                    },
                                ));
                            }
                            last = e.time;
                        }
                        Ok(Some(_)) => {}
                        Ok(None) => break,
                        Err(_) => return,
                    }
                }
            }
        })
        .map_err(|_| RegisterError::Os(11))?;
    Ok(Grab(a.id(), Stop::X11(tx), worker))
}

async fn run_portal(
    host: crate::native_runtime::Host,
    trigger: String,
    ready_tx: mpsc::Sender<Result<(), RegisterError>>,
    mut stop_rx: tokio::sync::oneshot::Receiver<()>,
) {
    let conn = match zbus::Connection::session().await {
        Ok(c) => c,
        Err(err) => {
            log::warn!("GlobalShortcuts session bus connect failed: {err}");
            let code = if unsafe { libc::geteuid() } == 0 {
                libc::EACCES as u32
            } else {
                5
            };
            let _ = ready_tx.send(Err(RegisterError::Os(code)));
            return;
        }
    };
    let proxy = match Proxy::new(&conn, PORTAL_BUS, PORTAL_PATH, SHORTCUTS_IFACE).await {
        Ok(p) => p,
        Err(_) => {
            let _ = ready_tx.send(Err(RegisterError::Os(95)));
            return;
        }
    };
    if proxy.get_property::<u32>("version").await.is_err() {
        let _ = ready_tx.send(Err(RegisterError::Os(95)));
        return;
    }

    let handle_token = next_token("argus_gs_req");
    let session_token = next_token("argus_gs_sess");
    let Some(req_path) = request_path(&conn, &handle_token) else {
        let _ = ready_tx.send(Err(RegisterError::Os(5)));
        return;
    };
    let req_proxy = match Proxy::new(&conn, PORTAL_BUS, req_path.clone(), REQUEST_IFACE).await {
        Ok(p) => p,
        Err(_) => {
            let _ = ready_tx.send(Err(RegisterError::Os(5)));
            return;
        }
    };
    let mut responses = match req_proxy.receive_signal("Response").await {
        Ok(s) => s,
        Err(_) => {
            let _ = ready_tx.send(Err(RegisterError::Os(5)));
            return;
        }
    };

    let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
    create_opts.insert("handle_token", Value::from(handle_token.as_str()));
    create_opts.insert("session_handle_token", Value::from(session_token.as_str()));
    if proxy
        .call::<_, _, OwnedObjectPath>("CreateSession", &(create_opts,))
        .await
        .is_err()
    {
        let _ = ready_tx.send(Err(RegisterError::Os(95)));
        return;
    }

    let resp = tokio::time::timeout(Duration::from_secs(3), responses.next()).await;
    let session_handle = match resp {
        Ok(Some(msg)) => match msg
            .body()
            .deserialize::<(u32, HashMap<String, OwnedValue>)>()
        {
            Ok((0, results)) => results
                .get("session_handle")
                .and_then(extract_object_path),
            _ => None,
        },
        _ => None,
    };
    drop(responses);

    let Some(session_handle) = session_handle else {
        let _ = ready_tx.send(Err(RegisterError::Os(95)));
        return;
    };

    let mut activated = match proxy.receive_signal("Activated").await {
        Ok(s) => s,
        Err(_) => {
            close_portal_session(&conn, &session_handle).await;
            let _ = ready_tx.send(Err(RegisterError::Os(5)));
            return;
        }
    };

    // Acknowledge before BindShortcuts so the UI thread never blocks on a portal consent dialog.
    let _ = ready_tx.send(Ok(()));

    let bind_token = next_token("argus_gs_bind");
    let mut props: HashMap<&str, Value<'_>> = HashMap::new();
    props.insert("description", Value::from("Show or hide Argus"));
    props.insert("preferred_trigger", Value::from(trigger.as_str()));
    let shortcuts: Vec<(&str, HashMap<&str, Value<'_>>)> = vec![(SHORTCUT_ID, props)];
    let mut bind_opts: HashMap<&str, Value<'_>> = HashMap::new();
    bind_opts.insert("handle_token", Value::from(bind_token.as_str()));
    if let Err(err) = proxy
        .call::<_, _, OwnedObjectPath>(
            "BindShortcuts",
            &(ObjectPath::from(session_handle.as_ref()), shortcuts, "", bind_opts),
        )
        .await
    {
        log::warn!("GlobalShortcuts BindShortcuts failed: {err}");
        close_portal_session(&conn, &session_handle).await;
        return;
    }

    let mut last_fired: Option<Instant> = None;
    loop {
        if !matches!(
            stop_rx.try_recv(),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty)
        ) {
            break;
        }
        match tokio::time::timeout(Duration::from_millis(60), activated.next()).await {
            Ok(Some(msg)) => {
                if let Ok((sig_session, sig_id, _ts, _opts)) = msg
                    .body()
                    .deserialize::<(OwnedObjectPath, String, u64, HashMap<String, OwnedValue>)>()
                    && sig_session == session_handle
                    && sig_id == SHORTCUT_ID
                {
                    let now = Instant::now();
                    if last_fired.is_none_or(|prev| {
                        now.saturating_duration_since(prev) > Duration::from_millis(350)
                    }) {
                        last_fired = Some(now);
                        host.emit(HostEvent::Restored(
                            crate::native_runtime::RestoredInfo {
                                from: "hotkey".into(),
                                ..Default::default()
                            },
                        ));
                    }
                }
            }
            Ok(None) => break,
            Err(_) => {}
        }
    }

    close_portal_session(&conn, &session_handle).await;
}

async fn close_portal_session(conn: &zbus::Connection, session_handle: &OwnedObjectPath) {
    if let Ok(sess) = Proxy::new(conn, PORTAL_BUS, session_handle.clone(), SESSION_IFACE).await {
        let _ = sess.call::<_, _, ()>("Close", &()).await;
    }
}

fn register_portal(system: &mut System<'_>, a: &Accelerator) -> Result<Grab, RegisterError> {
    let trigger = portal_trigger(a).ok_or(RegisterError::Os(95))?;
    let host = system.0.clone();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
    let worker = thread::Builder::new()
        .name("argus-hotkey-portal".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
            else {
                let _ = ready_tx.send(Err(RegisterError::Os(11)));
                return;
            };
            rt.block_on(run_portal(host, trigger, ready_tx, stop_rx));
        })
        .map_err(|_| RegisterError::Os(11))?;

    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(Grab(a.id(), Stop::Portal(stop_tx), worker)),
        Ok(Err(e)) => {
            drop(stop_tx);
            let _ = worker.join();
            Err(e)
        }
        Err(_) => {
            drop(stop_tx);
            let _ = worker.join();
            Err(RegisterError::Os(110))
        }
    }
}

impl Registrar for System<'_> {
    fn register(&mut self, a: &Accelerator) -> Result<(), RegisterError> {
        let grab = if self.0.hwnd().unwrap_or(-1) > 0 {
            register_x11(self, a)?
        } else {
            register_portal(self, a)?
        };
        GRABS.lock().unwrap().push(grab);
        Ok(())
    }

    fn unregister(&mut self, a: &Accelerator) {
        let mut grabs = GRABS.lock().unwrap();
        if let Some(i) = grabs.iter().position(|g| g.0 == a.id()) {
            let Grab(_, stop, worker) = grabs.swap_remove(i);
            match stop {
                Stop::X11(tx) => drop(tx),
                Stop::Portal(tx) => {
                    let _ = tx.send(());
                }
            }
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hotkey::parse;

    #[test]
    fn formats_portal_triggers() {
        assert_eq!(
            portal_trigger(&parse("Ctrl+Alt+Esc").unwrap()).as_deref(),
            Some("CTRL+ALT+Escape")
        );
        assert_eq!(
            portal_trigger(&parse("Ctrl+Shift+F12").unwrap()).as_deref(),
            Some("CTRL+SHIFT+F12")
        );
        assert_eq!(
            portal_trigger(&parse("Win+Space").unwrap()).as_deref(),
            Some("LOGO+space")
        );
    }
}
