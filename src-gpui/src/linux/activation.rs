//! Linux stub for Win32 activation / topmost / cloak checks.

pub(crate) fn install(_hwnd: isize) {}
pub(crate) fn focus(_hwnd: isize) {}
pub(crate) fn keep_on_top(_hwnd: isize, _on: bool) -> Result<(), std::io::Error> {
    Ok(())
}
pub(crate) fn cloaked(_hwnd: isize) -> bool {
    false
}
pub(crate) fn covered(_hwnd: isize) -> bool {
    false
}
pub(crate) fn refresh_obstruction(_hwnd: isize) {}
pub(crate) fn clear_temporary() {}
pub(crate) fn temporarily_raised() -> bool {
    false
}
