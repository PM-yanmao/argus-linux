#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[global_allocator]
static ALLOCATOR: argus_native::CountingAllocator = argus_native::CountingAllocator::new();

fn main() -> anyhow::Result<()> {
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--argus-service-action"))
    {
        let args = std::env::args().skip(2).collect::<Vec<_>>();
        std::process::exit(
            match argus_core::linux::services::run_service_action(&args) {
                Ok(()) => 0,
                Err(argus_core::actions::ActionError::Refused) => 3,
                Err(_) => 1,
            },
        );
    }
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--argus-process-action"))
    {
        let args = std::env::args().skip(2).collect::<Vec<_>>();
        std::process::exit(
            match argus_core::linux::actions::run_process_action(&args) {
                Ok(()) => 0,
                Err(argus_core::actions::ActionError::NotFound) => 3,
                Err(_) => 1,
            },
        );
    }
    ALLOCATOR.register();
    argus_native::run()
}
