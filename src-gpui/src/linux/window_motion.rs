//! Linux stub for Win32 window visibility animations.

pub(crate) fn install(_hwnd: isize, _on_resync: fn()) {}
pub(crate) fn set_enabled(_hwnd: Option<isize>, _enabled: bool) {}
pub(crate) fn enabled() -> bool {
    true
}
pub(crate) fn changing_visibility() -> bool {
    false
}
pub(crate) fn is_leaving() -> bool {
    false
}
pub(crate) fn show(_hwnd: isize) {}
pub(crate) fn show_guarded(_hwnd: isize) {}
pub(crate) fn show_immediately(_hwnd: isize) {}
pub(crate) fn hide(_hwnd: isize) {}
