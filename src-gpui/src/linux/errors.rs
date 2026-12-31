//! Linux error formatting matching the `errors.rs` host interface.

use crate::help::{Guided, Help};
use argus_app::plugins::PluginFailure;
use argus_app::settings::transfer::{TransferError, TransferOp};
use argus_core::actions::ActionError;
use argus_core::filelock::RestartManagerError;
use argus_core::handles::{HandleFailure, HandleScanIssue};
use argus_core::{os_message, tr};
use argus_service::taskmgr::{self, TaskmgrDetail};
use argus_service::{AdminError, DriverError, ServiceIssue};

pub(crate) fn win32_message(code: u32) -> String {
    os_message::win32_text(code)
}

pub(crate) fn hresult_message(code: u32) -> String {
    std::io::Error::from_raw_os_error(code as i32).to_string()
}

pub(crate) fn format_handle_scan_issue(_issue: &HandleScanIssue) -> String {
    tr!("core.handles.unknownTable")
}

pub(crate) fn plugin_failure(failure: &PluginFailure) -> String {
    format!("{failure:?}")
}

pub(crate) fn format_action_error(error: &ActionError) -> Option<String> {
    match error {
        ActionError::Ipv4Only => Some(tr!("core.connections.ipv4Only")),
        ActionError::DebuggerUnregistered => Some(tr!("core.debugger.unregistered")),
        ActionError::ServiceStopTimeout => Some(tr!("core.services.stopTimeout")),
        ActionError::StartupManaged => Some(tr!("startup.managed")),
        ActionError::StartupUnavailable => Some(tr!("startup.unavailable")),
        ActionError::StartupChanged => Some(tr!("startup.changed")),
        ActionError::HandleScan(issue) => Some(format_handle_scan_issue(issue)),
        ActionError::Os { code } => Some(hresult_message(*code)),
        ActionError::Shell { code } => Some(std::io::Error::from_raw_os_error(*code as i32).to_string()),
        ActionError::DesktopShell => Some(tr!("host.desktopShellTerminate")),
        ActionError::UnexpectedReply => Some(tr!("host.serviceReply")),
        ActionError::AccessDenied
        | ActionError::NotFound
        | ActionError::Critical
        | ActionError::CriticalityUnknown
        | ActionError::Refused
        | ActionError::StillSuspended
        | ActionError::UnsupportedPlatform
        | ActionError::WindowRejected
        | ActionError::Failed => None,
    }
}

pub(crate) fn format_handle_failure(_failure: &HandleFailure) -> String {
    tr!("service.handles.unavailable")
}

pub(crate) fn format_restart_manager_error(_error: &RestartManagerError) -> String {
    tr!("fileLock.error.failed", error = "")
}

pub(crate) fn format_transfer_error(_op: TransferOp, error: &TransferError) -> String {
    format!("{error:?}")
}

pub(crate) fn format_service_issue(issue: &ServiceIssue) -> String {
    issue.diagnostic().into_owned()
}

pub(crate) fn format_driver_error(error: &DriverError) -> String {
    format!("{error:?}")
}

pub(crate) fn format_admin_error(error: &AdminError) -> String {
    error.diagnostic().into_owned()
}

pub(crate) fn format_taskmgr_error(error: &taskmgr::Error) -> String {
    error.log().into_owned()
}

pub(crate) fn format_taskmgr_detail(detail: &TaskmgrDetail) -> String {
    format!("{detail:?}")
}

pub(crate) fn service_failure(issue: &ServiceIssue) -> Guided {
    Guided::new(format_service_issue(issue), service_issue_help(issue))
}

pub(crate) fn admin_failure(error: &AdminError) -> Guided {
    Guided::new(format_admin_error(error), admin_error_help(error))
}

pub(crate) fn taskmgr_failure(error: &taskmgr::Error) -> Guided {
    Guided::new(format_taskmgr_error(error), taskmgr_error_help(error))
}

pub(crate) fn service_issue_help(_issue: &ServiceIssue) -> Option<Help> {
    None
}

pub(crate) fn admin_error_help(_error: &AdminError) -> Option<Help> {
    None
}

pub(crate) fn driver_error_help(_error: &DriverError) -> Option<Help> {
    None
}

pub(crate) fn taskmgr_error_help(_error: &taskmgr::Error) -> Option<Help> {
    None
}
