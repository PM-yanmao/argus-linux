//! Linux privilege helpers for the Argus process itself.

/// Whether this process runs as root (`euid == 0`).
pub fn is_elevated() -> bool {
    unsafe { libc::geteuid() == 0 }
}

/// No-op on Linux; root already has full access.
pub fn enable_debug_privilege() -> bool {
    is_elevated()
}

/// Best-effort priority boost; silently ignored when unprivileged.
pub fn raise_self_priority() {
    unsafe {
        let _ = libc::setpriority(libc::PRIO_PROCESS, 0, -5);
    }
}

/// Lowers a background worker thread's nice level slightly on Linux.
pub fn lower_current_thread_priority() {
    unsafe {
        let _ = libc::setpriority(libc::PRIO_PROCESS, 0, 5);
    }
}
