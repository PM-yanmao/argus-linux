//! Linux system font listing stub (fontconfig enumeration can be added later).
use argus_view_logic::fonts::Family;

pub(crate) fn installed_families(_language: &str, _sample: &str) -> Vec<Family> {
    Vec::new()
}

pub(crate) fn shown_family(name: &str, _language: &str) -> Option<String> {
    (!name.is_empty()).then(|| name.to_owned())
}

pub(crate) fn family_usable(_name: &str) -> Option<bool> {
    Some(true)
}
