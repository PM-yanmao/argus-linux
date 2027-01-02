//! Read-only Linux hardware telemetry daemon (`argus-telemetry.service`) over
//! System D-Bus, plus its non-activating client and systemd toggle helpers.
//!
//! Security boundary:
//! - The service exposes ONLY read-only hardware queries (`Ping`,
//!   `GetDiskDetails(u32)`, `GetHardwareExtras()`). It has zero write, process,
//!   service-control, network-close, or arbitrary path/command methods.
//! - The unit file is disabled by default. Clients check `NameHasOwner` and
//!   never activate the service automatically.

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::wire::{ServiceIssue, ServiceState, ServiceStatus};

pub const BUS_NAME: &str = "dev.argus.taskmanager.Telemetry1";
pub const OBJECT_PATH: &str = "/dev/argus/taskmanager/Telemetry1";
pub const TELEMETRY_PROTOCOL: u32 = 1;
const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const UNIT_NAME: &str = "argus-telemetry.service";
pub const UNIT_FILE: &str = "/usr/lib/systemd/system/argus-telemetry.service";
pub const ACTION_BIN: &str = "/usr/lib/argus/argus-action";
pub const POLKIT_CACHE_RULE: &str = "/etc/polkit-1/rules.d/50-argus-taskmanager.rules";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RaplDomainReading {
    pub name: String,
    pub energy_uj: u64,
    pub max_energy_range_uj: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DmiEntry {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SpdReading {
    pub device: String,
    pub kind: Option<String>,
    pub form_factor: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HardwareExtras {
    pub rapl: Vec<RaplDomainReading>,
    pub dmi: Vec<DmiEntry>,
    pub spd: Vec<SpdReading>,
}

fn read_trimmed(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn collect_rapl() -> Vec<RaplDomainReading> {
    let base = Path::new("/sys/class/powercap");
    let Ok(entries) = fs::read_dir(base) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort_by_key(|p| {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        (name.starts_with("intel-rapl-mmio"), name.to_owned())
    });
    let mut out = Vec::new();
    for dir in paths {
        let Some(energy_text) = read_trimmed(&dir.join("energy_uj")) else {
            continue;
        };
        let Ok(energy_uj) = energy_text.parse::<u64>() else {
            continue;
        };
        let max_energy_range_uj = read_trimmed(&dir.join("max_energy_range_uj"))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        let name = read_trimmed(&dir.join("name")).unwrap_or_else(|| {
            dir.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("unknown")
                .to_owned()
        });
        out.push(RaplDomainReading {
            name,
            energy_uj,
            max_energy_range_uj,
        });
    }
    out
}

fn collect_dmi() -> Vec<DmiEntry> {
    const KEYS: &[&str] = &[
        "bios_vendor",
        "bios_version",
        "bios_date",
        "board_vendor",
        "board_name",
        "board_version",
        "board_serial",
        "chassis_vendor",
        "product_name",
        "product_version",
        "product_serial",
        "product_uuid",
        "sys_vendor",
    ];
    let base = Path::new("/sys/class/dmi/id");
    let mut out = Vec::new();
    for &key in KEYS {
        if let Some(value) = read_trimmed(&base.join(key)) {
            out.push(DmiEntry {
                key: key.to_owned(),
                value,
            });
        }
    }
    out
}

fn collect_spd() -> Vec<SpdReading> {
    use std::io::Read;
    let Ok(entries) = fs::read_dir("/sys/bus/i2c/devices") else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.contains("-005")
                && read_trimmed(&e.path().join("name")).as_deref() == Some("spd5118")
            {
                let p = e.path().join("eeprom");
                p.exists().then_some((name, p))
            } else {
                None
            }
        })
        .collect();
    paths.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = Vec::new();
    for (device, path) in paths {
        let Ok(mut file) = fs::File::open(&path) else {
            continue;
        };
        let mut buf = [0u8; 128];
        let mut n = 0usize;
        while n < buf.len() {
            match file.read(&mut buf[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        if n < 4 {
            continue;
        }
        let (kind, form) = argus_core::linux::hardware::parse_spd5118_header(&buf[..n]);
        out.push(SpdReading {
            device,
            kind: kind.map(str::to_owned),
            form_factor: form.map(str::to_owned),
        });
    }
    out
}

pub fn collect_hardware_extras() -> HardwareExtras {
    HardwareExtras {
        rapl: collect_rapl(),
        dmi: collect_dmi(),
        spd: collect_spd(),
    }
}

const MAX_CONCURRENT_PROBES: usize = 4;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
static ACTIVE_PROBES: AtomicUsize = AtomicUsize::new(0);

struct ProbeSlot;

impl ProbeSlot {
    fn try_acquire() -> Option<Self> {
        let mut current = ACTIVE_PROBES.load(Ordering::Relaxed);
        loop {
            if current >= MAX_CONCURRENT_PROBES {
                return None;
            }
            match ACTIVE_PROBES.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Some(Self),
                Err(next) => current = next,
            }
        }
    }
}

impl Drop for ProbeSlot {
    fn drop(&mut self) {
        ACTIVE_PROBES.fetch_sub(1, Ordering::Release);
    }
}

fn run_bounded_probe(name: &'static str, f: impl FnOnce() -> String + Send + 'static) -> String {
    let Some(slot) = ProbeSlot::try_acquire() else {
        return String::new();
    };
    let (tx, rx) = mpsc::sync_channel(1);
    let spawned = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let _slot = slot;
            let json = f();
            let _ = tx.send(json);
        });
    if spawned.is_err() {
        return String::new();
    }
    rx.recv_timeout(PROBE_TIMEOUT).unwrap_or_default()
}

async fn session_is_local_active(
    conn: &zbus::Connection,
    session_path: &zbus::zvariant::OwnedObjectPath,
) -> bool {
    let Ok(session) = zbus::Proxy::new(
        conn,
        "org.freedesktop.login1",
        session_path.as_str(),
        "org.freedesktop.login1.Session",
    )
    .await
    else {
        return false;
    };
    let active = session
        .get_property::<bool>("Active")
        .await
        .unwrap_or(false);
    let remote = session.get_property::<bool>("Remote").await.unwrap_or(true);
    active && !remote
}

async fn is_caller_local_active(
    conn: &zbus::Connection,
    header: &zbus::message::Header<'_>,
) -> bool {
    let Some(sender) = header.sender() else {
        return false;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(conn).await else {
        return false;
    };
    let Ok(uid) = dbus
        .get_connection_unix_user(sender.to_owned().into())
        .await
    else {
        return false;
    };
    if uid == 0 {
        return true;
    }
    let Ok(pid) = dbus
        .get_connection_unix_process_id(sender.to_owned().into())
        .await
    else {
        return false;
    };
    let Ok(login) = zbus::Proxy::new(
        conn,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    else {
        return false;
    };

    // Exact session of the calling process. SSH/remote sessions resolve here
    // with Remote=true and are denied immediately even if the user also has a
    // local graphical session.
    if let Ok(session_path) = login
        .call::<_, _, zbus::zvariant::OwnedObjectPath>("GetSessionByPID", &(pid,))
        .await
    {
        return session_is_local_active(conn, &session_path).await;
    }

    // Apps launched by `systemd --user` may live outside a session scope; fall
    // back to the user's primary display session when it is active and local.
    let Ok(user_path) = login
        .call::<_, _, zbus::zvariant::OwnedObjectPath>("GetUser", &(uid,))
        .await
    else {
        return false;
    };
    let Ok(user) = zbus::Proxy::new(
        conn,
        "org.freedesktop.login1",
        user_path.as_str(),
        "org.freedesktop.login1.User",
    )
    .await
    else {
        return false;
    };
    let state = user
        .get_property::<String>("State")
        .await
        .unwrap_or_default();
    if state != "active" {
        return false;
    }
    let Ok((_, display_path)) = user
        .get_property::<(String, zbus::zvariant::OwnedObjectPath)>("Display")
        .await
    else {
        return false;
    };
    if display_path.as_str() == "/" {
        return false;
    }
    session_is_local_active(conn, &display_path).await
}

struct TelemetryService;

#[zbus::interface(name = "dev.argus.taskmanager.Telemetry1")]
impl TelemetryService {
    async fn ping(&self) -> (u32, String) {
        (TELEMETRY_PROTOCOL, VERSION.to_owned())
    }

    async fn get_disk_details(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
        index: u32,
    ) -> zbus::fdo::Result<String> {
        if !is_caller_local_active(conn, &header).await {
            return Err(zbus::fdo::Error::AccessDenied(
                "local active session required".into(),
            ));
        }
        if index >= 4096 {
            return Ok(String::new());
        }
        // Run blocking ioctl probes on a bounded worker thread with timeout so
        // the D-Bus loop stays responsive.
        Ok(run_bounded_probe("argus-telemetry-disk", move || {
            let details = argus_core::linux::hardware::disk_details(index);
            serde_json::to_string(&details).unwrap_or_default()
        }))
    }

    async fn get_hardware_extras(
        &self,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> zbus::fdo::Result<String> {
        if !is_caller_local_active(conn, &header).await {
            return Err(zbus::fdo::Error::AccessDenied(
                "local active session required".into(),
            ));
        }
        Ok(run_bounded_probe("argus-telemetry-extras", || {
            serde_json::to_string(&collect_hardware_extras()).unwrap_or_default()
        }))
    }
}

/// Entrypoint for the read-only `argus-telemetry` systemd service binary.
pub fn run() -> i32 {
    if !argus_core::privilege::is_elevated() {
        eprintln!("argus-telemetry must run as root");
        return 1;
    }
    match zbus::block_on(serve()) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("argus-telemetry failed: {err}");
            1
        }
    }
}

async fn serve() -> zbus::Result<()> {
    let _conn = zbus::connection::Builder::system()?
        .name(BUS_NAME)?
        .serve_at(OBJECT_PATH, TelemetryService)?
        .build()
        .await?;
    // Lifecycle is strictly controlled by systemd (disabled by default).
    std::future::pending::<()>().await;
    Ok(())
}

// ---------------------------------------------------------------------------
// Non-activating client helpers (safe to call from unprivileged GUI)
// ---------------------------------------------------------------------------

pub fn is_installed() -> bool {
    Path::new(UNIT_FILE).is_file()
}

pub fn polkit_cache_enabled() -> bool {
    Path::new(POLKIT_CACHE_RULE).is_file()
}

fn system_connection() -> Option<zbus::blocking::Connection> {
    reset_cached_connection(false)
}

fn clear_system_connection() {
    // Reusing the same Mutex via a helper keeps cache reset local to this module.
    let _ = reset_cached_connection(true);
}

fn reset_cached_connection(clear: bool) -> Option<zbus::blocking::Connection> {
    static CONN: Mutex<Option<zbus::blocking::Connection>> = Mutex::new(None);
    let mut guard = CONN.lock().ok()?;
    if clear {
        *guard = None;
        return None;
    }
    if let Some(conn) = guard.as_ref() {
        return Some(conn.clone());
    }
    let conn = zbus::blocking::Connection::system().ok()?;
    *guard = Some(conn.clone());
    Some(conn)
}

fn is_running_on_bus(conn: &zbus::blocking::Connection) -> bool {
    let Ok(dbus) = zbus::blocking::fdo::DBusProxy::new(conn) else {
        return false;
    };
    let Ok(name) = BUS_NAME.try_into() else {
        return false;
    };
    match dbus.name_has_owner(name) {
        Ok(owned) => owned,
        Err(_) => {
            clear_system_connection();
            false
        }
    }
}

/// Queries the read-only telemetry service status without activating it.
pub fn status() -> ServiceStatus {
    if !is_installed() {
        return ServiceStatus {
            state: ServiceState::NotInstalled,
            ..Default::default()
        };
    }
    let Some(conn) = system_connection() else {
        return ServiceStatus {
            state: ServiceState::Unavailable,
            ..Default::default()
        };
    };
    if !is_running_on_bus(&conn) {
        return ServiceStatus {
            state: ServiceState::Stopped,
            authorized: true,
            ..Default::default()
        };
    }
    let Ok(proxy) = zbus::blocking::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, BUS_NAME) else {
        return ServiceStatus {
            state: ServiceState::Unavailable,
            ..Default::default()
        };
    };
    match proxy.call::<_, _, (u32, String)>("Ping", &()) {
        Ok((protocol, version)) => ServiceStatus {
            state: ServiceState::Running,
            authorized: protocol == TELEMETRY_PROTOCOL,
            version: Some(version),
            incompatible: protocol != TELEMETRY_PROTOCOL,
            ..Default::default()
        },
        Err(_) => ServiceStatus {
            state: ServiceState::Stopped,
            authorized: true,
            ..Default::default()
        },
    }
}

/// Reads disk details from `argus-telemetry` ONLY if the service is already running.
pub fn disk_details(index: u32) -> Option<argus_core::hardware::disk_details::DiskDetails> {
    if index >= 4096 || !is_installed() {
        return None;
    }
    let conn = system_connection()?;
    if !is_running_on_bus(&conn) {
        return None;
    }
    let proxy = zbus::blocking::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, BUS_NAME).ok()?;
    let json: String = proxy.call("GetDiskDetails", &(index,)).ok()?;
    if json.is_empty() {
        return None;
    }
    serde_json::from_str(&json).ok()
}

/// Reads RAPL/DMI extras from `argus-telemetry` ONLY if the service is already running.
pub fn hardware_extras() -> Option<HardwareExtras> {
    if !is_installed() {
        return None;
    }
    let conn = system_connection()?;
    if !is_running_on_bus(&conn) {
        return None;
    }
    let proxy = zbus::blocking::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, BUS_NAME).ok()?;
    let json: String = proxy.call("GetHardwareExtras", &()).ok()?;
    if json.is_empty() {
        return None;
    }
    serde_json::from_str(&json).ok()
}

/// Enables or disables `argus-telemetry.service` via `pkexec argus-action`.
pub fn set_enabled(enabled: bool) -> Result<ServiceStatus, ServiceIssue> {
    let verb = if enabled { "enable" } else { "disable" };
    crate::linux_action::run_pkexec(&["telemetry", verb])?;
    Ok(status())
}

/// Toggles optional Polkit `auth_admin_keep` caching rule via `pkexec argus-action`.
pub fn set_polkit_cache(enabled: bool) -> Result<bool, ServiceIssue> {
    let verb = if enabled { "on" } else { "off" };
    crate::linux_action::run_pkexec(&["polkit-cache", verb])?;
    Ok(polkit_cache_enabled())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_hardware_extras_succeeds_without_root() {
        let extras = collect_hardware_extras();
        let encoded = serde_json::to_string(&extras).unwrap();
        let decoded: HardwareExtras = serde_json::from_str(&encoded).unwrap();
        assert_eq!(extras, decoded);
    }
}
