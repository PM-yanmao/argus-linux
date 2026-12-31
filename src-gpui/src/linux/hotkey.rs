//! Linux stub for Win32 global hotkey registration.

use serde::{Deserialize, Serialize};
use crate::native_runtime::Host;

pub(crate) const ALT: u32 = 1;
pub(crate) const CTRL: u32 = 2;
pub(crate) const SHIFT: u32 = 4;
pub(crate) const WIN: u32 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Key {
    pub code: String,
    pub label: Option<String>,
    pub group: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Issue {
    Empty,
    Invalid,
}

impl Issue {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Invalid => "invalid",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Accelerator {
    key: Key,
    mods: u32,
    canonical: String,
}

impl Accelerator {
    pub(crate) fn key(&self) -> &Key {
        &self.key
    }
    pub(crate) fn modifiers(&self) -> u32 {
        self.mods
    }
    pub(crate) fn canonical(&self) -> String {
        self.canonical.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct HotkeyState;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum HotkeyError {
    Invalid { shortcut: String, issue: Issue },
    Taken { shortcut: String },
    Failed { shortcut: String, code: u32 },
    SaveFailed,
}

pub(crate) fn key_by_code(_code: &str) -> Option<&'static Key> {
    None
}
pub(crate) fn stored_form(_mods: u32, _code: &str) -> String {
    String::new()
}
pub(crate) fn recording_key(_down: bool) -> Option<(&'static str, [bool; 4])> {
    None
}
pub(crate) fn init(_host: &Host, _native: &crate::native_runtime::NativeWindow) {}
pub(crate) fn install_key_context(_hwnd: isize) {}
pub(crate) fn set(_host: &Host, _shortcut: Option<String>) -> Result<(), HotkeyError> {
    Ok(())
}
pub(crate) fn set_enabled(_host: &Host, _enabled: bool) -> Result<(), HotkeyError> {
    Ok(())
}
pub(crate) fn error(_host: &Host) -> Option<HotkeyError> {
    None
}
pub(crate) fn check(_a: &Accelerator) -> Result<(), Issue> {
    Err(Issue::Invalid)
}
pub(crate) fn parse(_shortcut: &str) -> Result<Accelerator, Issue> {
    Err(Issue::Empty)
}
pub(crate) fn character_key(_code: &str) -> Option<(String, bool)> {
    None
}
pub(crate) fn character_label(_key: &str) -> Option<String> {
    None
}
pub(crate) fn suspend() {}
pub(crate) fn resume() {}
pub(crate) fn resume_if_suspended() {}
pub(crate) fn retry_failed(_host: &Host) {}
