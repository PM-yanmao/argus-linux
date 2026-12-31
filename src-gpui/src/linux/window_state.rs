//! Linux stub for window placement persistence.

use std::path::PathBuf;

pub(crate) fn install(_hwnd: isize, _path: PathBuf) {}
pub(crate) fn flush() {}
pub(crate) fn prepare_show(_hwnd: isize) {}
pub(crate) fn suppress(_on: bool) {}
