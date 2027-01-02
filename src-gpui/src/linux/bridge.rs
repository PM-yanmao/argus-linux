//! The login user owns the session bus. The elevated UI publishes display
//! values and explicit standard-user launch requests on an inherited socketpair.
use super::{tray, widgets};
use crate::tasks::{ErrorKind, TaskError};
use crate::{
    native_runtime::Host,
    settings::{Language, Settings, Thresholds, TrayIcon, TrayMetric},
};
use serde::{Deserialize, Serialize};
use std::sync::{OnceLock, mpsc};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};

pub(crate) const LINK_MODE: &str = "--argus-session-link";
const MODE: &str = "--argus-desktop-bridge";
const MAX: usize = 512 * 1024;
static LINK: Mutex<Option<UnixStream>> = Mutex::new(None);
static CONNECTED: AtomicBool = AtomicBool::new(false);
pub(crate) fn connected() -> bool {
    CONNECTED.load(Ordering::Acquire)
}
static WIDGETS: AtomicBool = AtomicBool::new(false);
static ACTION: AtomicU8 = AtomicU8::new(0);
static NOTICE: Mutex<Option<(String, String)>> = Mutex::new(None);

pub(super) fn widgets_available() -> bool {
    WIDGETS.load(Ordering::Acquire)
}
pub(crate) fn request(quit: bool) {
    ACTION.store(if quit { 2 } else { 1 }, Ordering::Release);
}

pub(crate) fn prepare(exe: &Path) -> io::Result<UnixStream> {
    if argus_core::privilege::is_elevated() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let (mut main, user) = UnixStream::pair()?;
    let mut child = Command::new(exe)
        .arg(MODE)
        .stdin(OwnedFd::from(user))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reap the helper if the authentication prompt is cancelled.
    std::thread::Builder::new()
        .name("bridge-reap".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    main.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut hello = [0; 4];
    main.read_exact(&mut hello)?;
    if hello != *b"ADB1" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(main)
}

fn endpoint(expected: u32, allow_root_peer: bool) -> io::Result<UnixStream> {
    let stdin = io::stdin();
    let sock = UnixStream::from(stdin.as_fd().try_clone_to_owned()?);
    let null = File::open("/dev/null")?;
    // SAFETY: bootstrap runs before workers start. The duplicated socket is
    // close-on-exec, and commands launched by Argus must not inherit it.
    if unsafe { libc::dup2(null.as_raw_fd(), 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of_val(&cred) as libc::socklen_t;
    // SAFETY: both output buffers are live and sized for SO_PEERCRED.
    let rc = unsafe {
        libc::getsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    let peer_ok = (cred.uid != 0 && cred.uid == expected) || (allow_root_peer && cred.uid == 0);
    if rc != 0 || !peer_ok || !sock.peer_addr()?.is_unnamed() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    sock.set_write_timeout(Some(Duration::from_secs(2)))?;
    Ok(sock)
}

struct PasswdInfo {
    user: String,
    home: String,
    gid: u32,
}

fn lookup_passwd(uid: u32) -> Option<PasswdInfo> {
    let mut pwd = std::mem::MaybeUninit::<libc::passwd>::zeroed();
    let mut buf = vec![0u8; 4096];
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: pointers and buffer length match getpwuid_r requirements.
    let rc = unsafe {
        libc::getpwuid_r(
            uid,
            pwd.as_mut_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() {
        return None;
    }
    // SAFETY: getpwuid_r succeeded and initialized `pwd` with NUL-terminated strings in `buf`.
    let pwd = unsafe { pwd.assume_init() };
    let user = unsafe { std::ffi::CStr::from_ptr(pwd.pw_name) }
        .to_string_lossy()
        .into_owned();
    let home = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) }
        .to_string_lossy()
        .into_owned();
    if user.is_empty() || home.is_empty() {
        return None;
    }
    Some(PasswdInfo {
        user,
        home,
        gid: pwd.pw_gid,
    })
}

const BRIDGE_ENV_ALLOWLIST: &[&str] = &[
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XAUTHORITY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "KDE_SESSION_VERSION",
    "QT_QPA_PLATFORM",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "PATH",
];

fn read_proc_uid_and_ppid(pid: u32) -> Option<(u32, u32)> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let mut uid = None;
    let mut ppid = None;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            uid = rest.split_whitespace().next().and_then(|v| v.parse().ok());
        } else if let Some(rest) = line.strip_prefix("PPid:") {
            ppid = rest.trim().parse().ok();
        }
    }
    Some((uid?, ppid?))
}

fn ancestor_session_env(target_uid: u32) -> std::collections::HashMap<String, String> {
    let mut env = std::collections::HashMap::new();
    let mut pid = unsafe { libc::getppid() as u32 };
    for _ in 0..8 {
        if pid <= 1 {
            break;
        }
        let Some((uid, ppid)) = read_proc_uid_and_ppid(pid) else {
            break;
        };
        if uid == target_uid {
            if let Ok(bytes) = std::fs::read(format!("/proc/{pid}/environ")) {
                for entry in bytes.split(|&b| b == 0) {
                    if let Ok(text) = std::str::from_utf8(entry)
                        && let Some((k, v)) = text.split_once('=')
                        && !v.is_empty()
                        && BRIDGE_ENV_ALLOWLIST.contains(&k)
                    {
                        env.insert(k.to_owned(), v.to_owned());
                    }
                }
            }
            break;
        }
        pid = ppid;
    }
    env
}

fn build_sudo_bridge_env(uid: u32, passwd: &PasswdInfo) -> Vec<(String, String)> {
    use std::os::unix::fs::MetadataExt;
    let mut map = ancestor_session_env(uid);
    for &key in BRIDGE_ENV_ALLOWLIST {
        if !map.contains_key(key)
            && let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            map.insert(key.to_owned(), val);
        }
    }
    map.insert("HOME".to_owned(), passwd.home.clone());
    map.insert("USER".to_owned(), passwd.user.clone());
    map.insert("LOGNAME".to_owned(), passwd.user.clone());

    let runtime_dir = format!("/run/user/{uid}");
    if !map.contains_key("XDG_RUNTIME_DIR")
        && let Ok(meta) = std::fs::metadata(&runtime_dir)
        && meta.is_dir()
        && meta.uid() == uid
    {
        map.insert("XDG_RUNTIME_DIR".to_owned(), runtime_dir.clone());
    }
    if !map.contains_key("DBUS_SESSION_BUS_ADDRESS") {
        let bus = format!("{runtime_dir}/bus");
        if Path::new(&bus).exists() {
            map.insert(
                "DBUS_SESSION_BUS_ADDRESS".to_owned(),
                format!("unix:path={bus}"),
            );
        }
    }
    map.into_iter().collect()
}

/// Spawns the unprivileged user-session desktop bridge when Argus is launched
/// directly with `sudo argus`, so the tray, Plasma panel widget, desktop
/// monitor, notifications, and standard-user task launch stay connected.
fn spawn_for_sudo() -> io::Result<UnixStream> {
    use std::os::unix::process::CommandExt;

    if std::env::var_os("GPUI_HEADLESS").is_some()
        || std::env::args_os().any(|a| a == "--test")
    {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let uid: u32 = std::env::var("SUDO_UID")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&u| u > 0)
        .ok_or(io::ErrorKind::NotFound)?;
    let passwd = lookup_passwd(uid).ok_or(io::ErrorKind::NotFound)?;
    let gid: u32 = std::env::var("SUDO_GID")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|&g| g > 0)
        .unwrap_or(passwd.gid);
    let exe = std::env::current_exe()?;
    let env_vars = build_sudo_bridge_env(uid, &passwd);

    let (mut main, user) = UnixStream::pair()?;
    let mut cmd = Command::new(exe);
    cmd.arg(MODE)
        .stdin(OwnedFd::from(user))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear()
        .envs(env_vars);
    if Path::new(&passwd.home).is_dir() {
        cmd.current_dir(&passwd.home);
    } else {
        cmd.current_dir("/");
    }
    // SAFETY: pre_exec runs in the forked child before exec and only calls
    // async-signal-safe libc credential-dropping functions in strict order:
    // clear supplementary groups while still root, then drop gid, then uid.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setgroups(0, std::ptr::null()) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::setgid(gid) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::setuid(uid) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn()?;
    std::thread::Builder::new()
        .name("bridge-reap".into())
        .spawn(move || {
            let _ = child.wait();
        })?;
    main.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut hello = [0; 4];
    main.read_exact(&mut hello)?;
    if hello != *b"ADB1" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    main.set_write_timeout(Some(Duration::from_secs(2)))?;
    Ok(main)
}

pub(crate) fn bootstrap() -> io::Result<bool> {
    let elevated = argus_core::privilege::is_elevated();
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(MODE)) {
        // SAFETY: these calls only query IDs and lock down this process.
        if elevated
            || unsafe {
                libc::getuid() != libc::geteuid()
                    || libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0
            }
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut link = endpoint(unsafe { libc::geteuid() }, true)?;
        link.write_all(b"ADB1")?;
        serve(link)?;
        return Ok(true);
    }
    if elevated && std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(LINK_MODE)) {
        let uid = std::env::var("PKEXEC_UID")
            .or_else(|_| std::env::var("SUDO_UID"))
            .ok()
            .and_then(|v| v.parse().ok());
        if let Some(uid) = uid
            && let Ok(sock) = endpoint(uid, false)
        {
            sock.set_read_timeout(Some(Duration::from_secs(3)))?;
            *LINK.lock().unwrap() = Some(sock);
            CONNECTED.store(true, Ordering::Release);
        }
    } else if elevated && let Ok(sock) = spawn_for_sudo() {
        sock.set_read_timeout(Some(Duration::from_secs(3)))?;
        *LINK.lock().unwrap() = Some(sock);
        CONNECTED.store(true, Ordering::Release);
    }
    Ok(false)
}

// Only the elevated UI can enqueue a launch. There is no launch method on
// the session bus, the single-instance listener or the tray interface.
type Outcome = Result<(), TaskError>;
static LAUNCH: OnceLock<mpsc::SyncSender<(String, mpsc::Sender<Outcome>)>> = OnceLock::new();

fn task_error(kind: ErrorKind, code: u32) -> TaskError {
    let mut err = TaskError::default();
    err.kind = kind;
    err.code = code;
    err
}

pub(crate) fn launch_standard(command: String) -> Outcome {
    let unavailable = || task_error(ErrorKind::StandardUnavailable, 1);
    let queue = LAUNCH
        .get()
        .filter(|_| connected())
        .ok_or_else(unavailable)?;
    let (tx, rx) = mpsc::channel();
    queue.try_send((command, tx)).map_err(|e| match e {
        mpsc::TrySendError::Full(_) => task_error(ErrorKind::Busy, 16),
        mpsc::TrySendError::Disconnected(_) => unavailable(),
    })?;
    // The publisher owns the sender and drops it on any transport failure.
    // Never retry an ambiguous launch, especially not with the root identity.
    rx.recv().unwrap_or_else(|_| Err(unavailable()))
}

fn start_as_login_user(command: String) -> [u8; 5] {
    // launch(false) checks the effective UID again and parses literal argv.
    let Err(err) = crate::tasks::launch(0, command, false) else {
        return [0; 5];
    };
    let kind = match err.kind {
        ErrorKind::Invalid => 1,
        ErrorKind::NotFound => 2,
        ErrorKind::AccessDenied => 3,
        ErrorKind::StandardUnavailable => 4,
        _ => 5,
    };
    let mut response = [kind; 5];
    response[1..].copy_from_slice(&err.code.to_le_bytes());
    response
}

fn launch_result(response: [u8; 5]) -> io::Result<Outcome> {
    let kind = match response[0] {
        0 if response == [0; 5] => return Ok(Ok(())),
        1 => ErrorKind::Invalid,
        2 => ErrorKind::NotFound,
        3 => ErrorKind::AccessDenied,
        4 => ErrorKind::StandardUnavailable,
        5 => ErrorKind::Os,
        _ => return Err(io::ErrorKind::InvalidData.into()),
    };
    Ok(Err(task_error(
        kind,
        u32::from_le_bytes(response[1..].try_into().unwrap()),
    )))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    panel: bool,
    desktop: bool,
    payload: String,
    visible: bool,
    icon: TrayIcon,
    metric: TrayMetric,
    thresholds: Thresholds,
    language: Language,
    sample: Option<tray::reading::Sample>,
    notice: Option<(String, String)>,
    standard_task: Option<String>,
}

fn send(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    if data.len() > MAX {
        return Err(io::ErrorKind::InvalidData.into());
    }
    out.write_all(&(data.len() as u32).to_le_bytes())?;
    out.write_all(data)
}
fn receive(input: &mut impl Read) -> io::Result<Frame> {
    let mut len = [0; 4];
    input.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if n == 0 || n > MAX {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buf = vec![0; n];
    input.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map_err(io::Error::other)
}

// User -> privileged: a single fixed-size receipt per update. No paths,
// strings, object IDs, settings, process IDs or arbitrary operations.
fn receipt([action, flags, vertical, size]: [u8; 4]) -> io::Result<u8> {
    if action > 2 || flags > 7 || vertical > 1 || !(16..=128).contains(&size) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    WIDGETS.store(flags & 4 != 0, Ordering::Release);
    tray::remote_ready(flags & 1 != 0);
    widgets::remote_status(flags & 2 != 0, vertical != 0, size.into());
    Ok(action)
}

pub(super) fn publish(host: &Host) {
    let Some(mut sock) = LINK.lock().unwrap().take() else {
        return;
    };
    let (tx, rx) = mpsc::sync_channel(1);
    if LAUNCH.set(tx).is_err() {
        return;
    }
    let host = host.clone();
    let _ = std::thread::Builder::new()
        .name("desktop-publish".into())
        .spawn(move || {
            let mut recent = Default::default();
            let mut history = Default::default();
            let mut pending: Option<(String, mpsc::Sender<Outcome>)> = None;
            while host.exit_code().is_none() {
                let cfg = host.settings().get();
                let panel = widgets_available() && cfg.taskbar_monitor.enabled;
                let desktop = widgets_available() && cfg.desktop_monitor.shown();
                let payload = if panel || desktop {
                    widgets::items(&host, &cfg, &mut recent, &mut history)
                } else {
                    history.clear();
                    String::new()
                };
                let sample = if cfg.tray_visible {
                    host.latest()
                        .0
                        .read()
                        .unwrap()
                        .as_deref()
                        .map(tray::reading::Sample::from)
                } else {
                    None
                };
                let (standard_task, ack) = pending.take().unzip();
                let frame = Frame {
                    standard_task,
                    panel,
                    desktop,
                    payload,
                    visible: cfg.tray_visible,
                    icon: cfg.tray_icon,
                    metric: cfg.tray_metric,
                    thresholds: cfg.thresholds,
                    language: cfg.language,
                    sample,
                    notice: NOTICE.lock().unwrap().take(),
                };
                let Ok(bytes) = serde_json::to_vec(&frame) else {
                    break;
                };
                let mut reply = [0; 4];
                if send(&mut sock, &bytes).is_err() || sock.read_exact(&mut reply).is_err() {
                    break;
                }
                if let Some(ack) = ack {
                    let mut response = [0; 5];
                    if sock.read_exact(&mut response).is_err() {
                        break;
                    }
                    let Ok(result) = launch_result(response) else {
                        break;
                    };
                    let _ = ack.send(result);
                }
                match receipt(reply) {
                    Ok(0) => {}
                    Ok(1) => super::show_main(&host),
                    Ok(2) => {
                        host.exit(0);
                        break;
                    }
                    _ => break,
                }
                pending = rx
                    .recv_timeout(Duration::from_millis(
                        if panel || desktop || cfg.tray_visible {
                            600
                        } else {
                            1500
                        },
                    ))
                    .ok();
            }
            CONNECTED.store(false, Ordering::Release);
            WIDGETS.store(false, Ordering::Release);
            widgets::remote_status(false, false, 44);
            tray::remote_ready(false);
            if host.exit_code().is_none() {
                argus_core::diagnostics::warn("desktop bridge", "session disconnected");
                super::show_main(&host);
            }
        });
}

fn serve(mut link: UnixStream) -> io::Result<()> {
    // Remain inert while the user is still deciding whether to authorize.
    let mut frame = match receive(&mut link) {
        Ok(frame) => frame,
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
        Err(e) => return Err(e),
    };
    crate::catalog::register();
    let _restore = crate::instance::bridge_listener();
    let cfg = Arc::new(Mutex::new(Settings::default()));
    let mut first = true;
    let mut display = None;
    loop {
        let (language, visibility) = {
            let mut c = cfg.lock().unwrap();
            let changed = (
                c.language != frame.language,
                c.tray_visible != frame.visible,
            );
            c.language = frame.language;
            c.tray_visible = frame.visible;
            c.tray_icon = frame.icon;
            c.tray_metric = frame.metric;
            c.thresholds = frame.thresholds;
            changed
        };
        if first || language {
            argus_core::i18n::set_locale(frame.language.resolve());
        }
        if first {
            first = false;
            tray::start_target(tray::Target::Bridge(cfg.clone()));
            display = widgets::remote();
        } else {
            if language {
                tray::refresh_language();
            }
            if visibility {
                tray::visibility_changed(frame.visible);
            }
        }
        if let Some(sample) = frame.sample {
            tray::sample(sample);
        }
        if let Some((title, body)) = frame.notice {
            notify(&title, &body);
        }
        if let Some(tx) = &display {
            // Keep only the latest frame while Plasma is installing/placing
            // the widget. Dropping the newest would lose enable/disable edges.
            let _ = tx.force_send(widgets::Display {
                panel: frame.panel,
                desktop: frame.desktop,
                payload: if frame.payload.is_empty() {
                    "{}".into()
                } else {
                    frame.payload
                },
            });
        }
        let (panel, vertical, size) = widgets::status();
        let flags = u8::from(tray::is_available())
            | (u8::from(panel) << 1)
            | (u8::from(display.as_ref().is_some_and(|tx| !tx.is_closed())) << 2);
        link.write_all(&[
            ACTION.swap(0, Ordering::AcqRel),
            flags,
            u8::from(vertical),
            size as u8,
        ])?;
        if let Some(command) = frame.standard_task.take() {
            link.write_all(&start_as_login_user(command))?;
        }
        frame = match receive(&mut link) {
            Ok(next) => next,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
    }
    tray::stop();
    Ok(())
}

pub(super) fn notify(title: &str, body: &str) {
    if title.len() > 1024 || body.len() > 4096 {
        return;
    }
    if argus_core::privilege::is_elevated() {
        *NOTICE.lock().unwrap() = Some((title.into(), body.into()));
    } else {
        // A slow notification daemon must not stall receipts and disconnect
        // the desktop. Keep at most one notification in flight.
        static BUSY: AtomicBool = AtomicBool::new(false);
        if BUSY.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut cmd = Command::new("/usr/bin/notify-send");
        cmd.args(["--app-name=Argus", "--", title, body])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if std::thread::Builder::new()
            .name("desktop-notice".into())
            .spawn(move || {
                let _ = cmd.status();
                BUSY.store(false, Ordering::Release);
            })
            .is_err()
        {
            BUSY.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn login_launch_has_no_elevated_fallback() {
        assert_eq!(
            launch_standard("/bin/true".into()).unwrap_err().kind,
            ErrorKind::StandardUnavailable
        );
        assert!(launch_result([7; 5]).is_err());
        assert!(launch_result([0, 1, 0, 0, 0]).is_err());
        let run = |command: &str| launch_result(start_as_login_user(command.into())).unwrap();
        if argus_core::privilege::is_elevated() {
            assert_eq!(
                run("/bin/true").unwrap_err().kind,
                ErrorKind::StandardUnavailable
            );
        } else {
            run("/bin/true").unwrap();
            assert_eq!(
                run("/no/such/argus-binary").unwrap_err().kind,
                ErrorKind::NotFound
            );
            assert_eq!(run("unterminated '").unwrap_err().kind, ErrorKind::Invalid);
        }
    }
    #[test]
    fn rejects_unknown_actions_sizes_and_flags() {
        for bad in [
            [3, 0, 0, 44],
            [0, 8, 0, 44],
            [0, 0, 2, 44],
            [0, 0, 0, 15],
            [0, 0, 0, 129],
        ] {
            assert!(receipt(bad).is_err());
        }
    }
    #[test]
    fn bounded_truncated_and_unrecognized_frames_fail() {
        let mut buf = Vec::new();
        assert!(send(&mut buf, &vec![1; MAX + 1]).is_err());
        assert!(buf.is_empty());
        assert!(receive(&mut ((MAX + 1) as u32).to_le_bytes().as_slice()).is_err());
        assert!(receive(&mut &[5, 0, 0, 0, 0][..]).is_err());
        send(&mut buf, br#"{"command":"ignored"}"#).unwrap();
        assert!(receive(&mut buf.as_slice()).is_err());
    }
    #[test]
    fn display_frame_round_trip_excludes_host_settings() {
        let frame = Frame {
            panel: true,
            desktop: false,
            payload: "{}".into(),
            visible: true,
            icon: TrayIcon::Logo,
            metric: TrayMetric::Cpu,
            thresholds: Default::default(),
            language: Default::default(),
            sample: Some(Default::default()),
            notice: None,
            standard_task: None,
        };
        let mut buf = vec![];
        let mut data = serde_json::to_value(frame).unwrap();
        send(&mut buf, &serde_json::to_vec(&data).unwrap()).unwrap();
        let parsed = receive(&mut buf.as_slice()).unwrap();
        assert!(parsed.panel && !parsed.desktop && parsed.sample.is_some());
        data["settings"] = serde_json::json!({});
        buf.clear();
        send(&mut buf, &serde_json::to_vec(&data).unwrap()).unwrap();
        assert!(receive(&mut buf.as_slice()).is_err());
    }
    #[test]
    fn sudo_bridge_env_populates_user_identity() {
        let uid = unsafe { libc::geteuid() };
        let passwd = lookup_passwd(uid).expect("current uid must exist in passwd");
        let env: std::collections::HashMap<_, _> =
            build_sudo_bridge_env(uid, &passwd).into_iter().collect();
        assert_eq!(env.get("HOME"), Some(&passwd.home));
        assert_eq!(env.get("USER"), Some(&passwd.user));
        assert_eq!(env.get("LOGNAME"), Some(&passwd.user));
    }
}
