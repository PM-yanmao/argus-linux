//! Linux stub for Win32 UI stall detector.

pub(crate) fn install() {}
pub(crate) fn checking<T>(f: impl FnOnce() -> T) -> T {
    f()
}
