//! Linux root elevation via `pkexec` (polkit GUI dialog) with `sudo -n` fallback.

use std::process::{Command, Stdio};

use crate::help::Guided;
use crate::native_runtime::Host;

const PRESERVED_ENV_VARS: &[&str] = &[
    "WAYLAND_DISPLAY",
    "DISPLAY",
    "XDG_RUNTIME_DIR",
    "XAUTHORITY",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "XDG_SESSION_TYPE",
    "XDG_CURRENT_DESKTOP",
    "KDE_SESSION_VERSION",
    "QT_QPA_PLATFORM",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
];

pub fn route(_id: &str, _args: &[String]) -> bool {
    false
}

pub fn painted() {}

pub fn status(_app: &Host) -> argus_service::admin::Status {
    argus_service::admin::Status {
        elevated: argus_core::privilege::is_elevated(),
        ..Default::default()
    }
}

fn collect_elevated_env() -> Vec<String> {
    let mut vars = Vec::new();
    let mut has_config = false;
    let mut has_data = false;
    for key in PRESERVED_ENV_VARS {
        if let Ok(val) = std::env::var(key)
            && !val.is_empty()
        {
            if *key == "XDG_CONFIG_HOME" {
                has_config = true;
            } else if *key == "XDG_DATA_HOME" {
                has_data = true;
            }
            vars.push(format!("{key}={val}"));
        }
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        if !has_config {
            vars.push(format!("XDG_CONFIG_HOME={home}/.config"));
        }
        if !has_data {
            vars.push(format!("XDG_DATA_HOME={home}/.local/share"));
        }
    }
    vars.push("ARGUS_RELAUNCH_WAIT=1".to_owned());
    vars
}

fn is_zh() -> bool {
    argus_core::i18n::shown_tag().starts_with("zh")
}

pub fn set_mode(
    app: &Host,
    enabled: bool,
    _defer: bool,
    _repair: Option<bool>,
) -> Result<argus_service::admin::Status, Guided> {
    if !enabled || argus_core::privilege::is_elevated() {
        return Ok(status(app));
    }

    let exe = std::env::current_exe().map_err(|e| {
        let msg = if is_zh() {
            format!("无法定位 Argus 可执行文件：{e}")
        } else {
            format!("Cannot resolve Argus executable: {e}")
        };
        Guided::new(msg, None)
    })?;

    let bridge = crate::shell::bridge::prepare(&exe)
        .map_err(|e| Guided::new(format!("Argus Desktop Bridge: {e}"), None))?;
    let env_args = collect_elevated_env();
    let mut base_args = vec!["/usr/bin/env".to_owned()];
    base_args.extend(env_args);
    base_args.push("/usr/bin/setsid".to_owned());
    base_args.push("-f".to_owned());
    base_args.push(exe.to_string_lossy().into_owned());
    base_args.push(crate::shell::bridge::LINK_MODE.into());
    base_args.push("--page".to_owned());
    base_args.push("settings".to_owned());

    // Only the private bridge endpoint survives the detached relaunch on fd 0.
    let pk_result = Command::new("/usr/bin/pkexec")
        .arg("--disable-internal-agent")
        .args(&base_args)
        .stdin(std::os::fd::OwnedFd::from(
            bridge
                .try_clone()
                .map_err(|e| Guided::new(e.to_string(), None))?,
        ))
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let status_out = match pk_result {
        Ok(st) => st,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut sudo_args = vec!["-n".to_owned()];
            sudo_args.extend(base_args);
            Command::new("/usr/bin/sudo")
                .args(&sudo_args)
                .stdin(std::os::fd::OwnedFd::from(bridge))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| {
                    let msg = if is_zh() {
                        format!("未找到 pkexec 或无法运行 sudo：{e}")
                    } else {
                        format!("pkexec not found and sudo failed: {e}")
                    };
                    Guided::new(msg, None)
                })?
        }
        Err(err) => {
            let msg = if is_zh() {
                format!("启动 pkexec 失败：{err}")
            } else {
                format!("Failed to launch pkexec: {err}")
            };
            return Err(Guided::new(msg, None));
        }
    };

    if !status_out.success() {
        let msg = match status_out.code() {
            Some(126 | 127) => {
                if is_zh() {
                    "已取消管理员授权".to_owned()
                } else {
                    "Administrator authorization was cancelled".to_owned()
                }
            }
            Some(code) => {
                if is_zh() {
                    format!("获取 root 权限失败（退出码 {code}）")
                } else {
                    format!("Failed to acquire root privileges (exit code {code})")
                }
            }
            None => {
                if is_zh() {
                    "获取 root 权限失败".to_owned()
                } else {
                    "Failed to acquire root privileges".to_owned()
                }
            }
        };
        return Err(Guided::new(msg, None));
    }

    // Flush the reply and exit cleanly so the elevated instance can take over the lock.
    crate::instance::shutdown(app);
    app.exit(0);
    let _ = std::thread::Builder::new()
        .name("argus-elevate-exit".into())
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(150));
            std::process::exit(0);
        });

    Ok(argus_service::admin::Status {
        elevated: true,
        ..Default::default()
    })
}

pub fn apply_mode(_app: &Host) -> Result<(), Guided> {
    Ok(())
}
