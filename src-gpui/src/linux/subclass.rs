//! Linux stub for Win32 window subclassing.

pub(crate) fn data(_hwnd: isize) -> Option<isize> {
    None
}
