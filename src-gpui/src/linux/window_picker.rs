//! Linux stub for the Win32 crosshair window picker.

use crate::native_runtime::Host;

pub(crate) fn install(_host: &Host, _hwnd: isize) {}
pub(crate) fn start(_host: &Host) {}
pub(crate) fn cancel(_host: &Host) {}
