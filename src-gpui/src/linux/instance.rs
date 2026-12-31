//! Linux single-instance enforcement using `flock(2)` and a Unix domain socket.

use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use crate::native_runtime::Host;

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
        if err.raw_os_error() == Some(libc::EWOULDBLOCK)
            || err.raw_os_error() == Some(libc::EAGAIN)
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
            if let Ok(mut stream) = UnixStream::connect(&sock_path)
                && let Ok(payload) = serde_json::to_string(args)
            {
                let _ = stream.write_all(payload.as_bytes());
                let _ = stream.write_all(b"\n");
                let _ = stream.flush();
            }
            Ok(None)
        }
        Err(_) => Err(InstanceError),
    }
}

pub(crate) fn install(
    host: &Host,
    on_launch: impl Fn(&Host, Vec<String>) + Send + Sync + 'static,
) -> Result<(), InstanceError> {
    let sock_path = socket_slot()
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let Some(sock_path) = sock_path else {
        return Ok(());
    };
    let _ = fs::remove_file(&sock_path);
    let listener = UnixListener::bind(&sock_path).map_err(|_| InstanceError)?;
    let host = host.clone();
    std::thread::Builder::new()
        .name("argus-single-instance".into())
        .spawn(move || {
            for conn in listener.incoming().flatten() {
                let mut reader = BufReader::new(conn);
                let mut line = String::new();
                if reader.read_line(&mut line).is_ok() {
                    let args: Vec<String> = serde_json::from_str(line.trim()).unwrap_or_default();
                    on_launch(&host, args);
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

pub(crate) fn shutdown(_host: &Host) {
    if let Ok(mut guard) = socket_slot().lock()
        && let Some(path) = guard.take()
    {
        let _ = fs::remove_file(path);
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.sock_path);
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
