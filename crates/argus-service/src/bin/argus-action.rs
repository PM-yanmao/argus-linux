//! One-shot privileged write-action binary (`argus-action`) invoked via `pkexec`.

#[cfg(target_os = "linux")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(argus_service::linux_action::run(&args));
}

#[cfg(not(target_os = "linux"))]
fn main() {}
