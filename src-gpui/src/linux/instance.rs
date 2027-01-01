//! Linux single-instance enforcement using `flock(2)` and a Unix domain socket.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::native_runtime::Host;

const RESTORE: u8 = 1;

static ACTIVE_SOCKET: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

fn socket_slot() -> &'static Mutex<Option<PathBuf>> {
    ACTIVE_SOCKET.get_or_init(|| Mutex::new(None))
}

fn safe_id(identifier: &str) -> String {
    identifier
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn runtime_paths(identifier: &str) -> (PathBuf, PathBuf) {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    let stem = safe_id(identifier);
    (
        base.join(format!("{stem}.lock")),
        base.join(format!("{stem}.sock")),
    )
}

fn try_lock(file: &File) -> Result<bool, std::io::Error> {
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        Ok(true)
    } else {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.raw_os_error() == Some(libc::EAGAIN)
        {
            Ok(false)
        } else {
            Err(err)
        }
    }
}

pub(crate) struct Owner {
    _lock: File,
    sock_path: PathBuf,
}

pub(crate) fn acquire(identifier: &str, args: &[String]) -> Result<Option<Owner>, InstanceError> {
    let (lock_path, sock_path) = runtime_paths(identifier);
    if let Some(parent) = lock_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
        .map_err(|_| InstanceError)?;
    let wait_relaunch = std::env::var_os("ARGUS_RELAUNCH_WAIT").is_some();
    let mut locked = try_lock(&file);
    if wait_relaunch {
        let mut attempts = 0u32;
        while matches!(locked, Ok(false)) && attempts < 50 {
            attempts += 1;
            std::thread::sleep(std::time::Duration::from_millis(100));
            locked = try_lock(&file);
        }
    }
    match locked {
        Ok(true) => {
            if let Ok(mut guard) = socket_slot().lock() {
                *guard = Some(sock_path.clone());
            }
            Ok(Some(Owner {
                _lock: file,
                sock_path,
            }))
        }
        Ok(false) => {
            if !args.iter().any(|arg| arg == "--hidden") {
                for _ in 0..30 {
                    if let Ok(mut stream) = UnixStream::connect(&sock_path)
                        && stream.write_all(&[RESTORE]).is_ok()
                    {
                        return Ok(None);
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                return Err(InstanceError);
            }
            Ok(None)
        }
        Err(_) => Err(InstanceError),
    }
}

// A UID 0 listener would be inaccessible to the desktop's menu launcher.
// The helper only accepts the original one-byte restore request. Never
// replace another instance's socket or change permissions from root here.
pub(crate) struct BridgeListener(PathBuf, u64);
impl Drop for BridgeListener {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.0).is_ok_and(|m| m.ino() == self.1) {
            unlink_socket(&self.0);
        }
    }
}

pub(crate) fn bridge_listener() -> Option<BridgeListener> {
    if crate::shell::bridge::connected() || argus_core::privilege::is_elevated() {
        return None;
    }
    let (_, path) = runtime_paths(&crate::default_identifier());
    let listener = UnixListener::bind(&path).ok()?;
    let guard = BridgeListener(path.clone(), fs::symlink_metadata(&path).ok()?.ino());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).ok()?;
    listen(listener, || crate::shell::bridge::request(false)).ok()?;
    Some(guard)
}

pub(crate) fn install(host: &Host) -> Result<(), InstanceError> {
    if crate::shell::bridge::connected() {
        return Ok(());
    }
    let sock_path = socket_slot().lock().ok().and_then(|g| g.clone());
    let Some(sock_path) = sock_path else {
        return Ok(());
    };
    if let Ok(meta) = fs::symlink_metadata(&sock_path) {
        if !meta.file_type().is_socket() || meta.uid() != unsafe { libc::geteuid() } {
            return Err(InstanceError);
        }
        fs::remove_file(&sock_path).map_err(|_| InstanceError)?;
    }
    let listener = UnixListener::bind(&sock_path).map_err(|_| InstanceError)?;
    fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600))
        .map_err(|_| InstanceError)?;
    let host = host.clone();
    listen(listener, move || crate::shell::show_main(&host))
}

fn listen(
    listener: UnixListener,
    restore: impl Fn() + Send + 'static,
) -> Result<(), InstanceError> {
    std::thread::Builder::new()
        .name("argus-single-instance".into())
        .spawn(move || {
            for mut conn in listener.incoming().flatten() {
                let mut message = [0u8; 1];
                if conn
                    .set_read_timeout(Some(std::time::Duration::from_millis(500)))
                    .is_ok()
                    && conn.read_exact(&mut message).is_ok()
                    && message == [RESTORE]
                {
                    restore();
                }
            }
        })
        .map_err(|_| InstanceError)?;
    Ok(())
}

pub(crate) fn running(identifier: &str) -> bool {
    let (lock_path, _) = runtime_paths(identifier);
    let Ok(file) = OpenOptions::new().read(true).write(true).open(&lock_path) else {
        return false;
    };
    matches!(try_lock(&file), Ok(false))
}

fn unlink_socket(path: &std::path::Path) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_socket()
        && meta.uid() == unsafe { libc::geteuid() }
    {
        let _ = fs::remove_file(path);
    }
}

pub(crate) fn shutdown(_host: &Host) {
    if let Ok(mut guard) = socket_slot().lock()
        && let Some(path) = guard.take()
    {
        unlink_socket(&path);
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        unlink_socket(&self.sock_path);
    }
}

#[derive(Debug, Clone)]
pub(crate) struct InstanceError;

impl InstanceError {
    pub(crate) fn report(&self) {}
    pub(crate) fn code(&self) -> ErrorCode {
        ErrorCode(0)
    }
}

pub(crate) struct ErrorCode(pub(crate) u32);
