//! Linux stub for leftover Windows instance cleanup.

pub(crate) fn is_close_arg(_arg: &str) -> bool {
    false
}
pub(crate) fn close_copies(_identifier: &str) {}
pub(crate) fn close_account_copies(_identifier: &str) {}
