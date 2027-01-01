//! Fixed systemd operations. No caller-provided paths or unit contents.
use super::{ActionError, StartType, valid_unit_name};
use std::{
    fs,
    io::Write,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
};
type Result<T> = std::result::Result<T, ActionError>;
const DIR: &str = "/etc/systemd/system";
const CTL: &str = "/usr/bin/systemctl";

fn timer(name: &str) -> Result<String> {
    if !valid_unit_name(name) || name.contains('@') || name.starts_with('.') || name.len() > 235 {
        return Err(ActionError::Refused);
    }
    Ok(format!(
        "argus-delay-{}.timer",
        name.strip_suffix(".service").unwrap()
    ))
}
fn contents(name: &str) -> String {
    format!(
        "# Managed by Argus Linux\n[Unit]\nDescription=Argus delayed start for {name}\n\n[Timer]\nOnBootSec=120s\nAccuracySec=1s\nUnit={name}\n\n[Install]\nWantedBy=timers.target\n"
    )
}
fn owned(path: &Path, name: &str) -> bool {
    let data = contents(name);
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == data.len() as u64)
        && fs::read(path).is_ok_and(|v| v == data.as_bytes())
}
pub(super) fn delayed(name: &str) -> bool {
    timer(name).is_ok_and(|t| owned(&Path::new(DIR).join(t), name))
}
pub(super) fn enabled_timer(name: &str) -> bool {
    timer(name).is_ok_and(|t| {
        let dir = Path::new(DIR);
        fs::canonicalize(dir.join("timers.target.wants").join(&t))
            .ok()
            .as_deref()
            == Some(dir.join(t).as_path())
            && delayed(name)
    })
}
fn local(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0 && m.nlink() == 1)
}
pub fn can_delete(name: &str) -> bool {
    timer(name).is_ok()
        && local(&Path::new(DIR).join(name))
        && ![
            "/usr/lib/systemd/system",
            "/lib/systemd/system",
            "/usr/local/lib/systemd/system",
            "/run/systemd/system",
        ]
        .iter()
        .any(|d| Path::new(d).join(name).symlink_metadata().is_ok())
}
fn check_owner(path: &Path) -> Result<()> {
    for (cmd, arg) in [
        ("/usr/bin/rpm", "-qf"),
        ("/usr/bin/dpkg-query", "-S"),
        ("/usr/bin/pacman", "-Qo"),
    ] {
        if !Path::new(cmd).is_file() {
            continue;
        }
        let o = Command::new(cmd)
            .args([arg, "--"])
            .arg(path)
            .env("LC_ALL", "C")
            .output()
            .map_err(|_| ActionError::Failed)?;
        let msg = format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        );
        if o.status.code() != Some(1)
            || ![
                "not owned by any package",
                "no path found matching pattern",
                "No package owns",
            ]
            .iter()
            .any(|s| msg.contains(s))
        {
            return Err(ActionError::Refused);
        }
    }
    Ok(())
}

struct Manager {
    dir: PathBuf,
    #[cfg(test)]
    root: Option<PathBuf>,
}
impl Manager {
    fn command(&self) -> Command {
        let mut c = Command::new(CTL);
        c.env("LC_ALL", "C").env("SYSTEMD_PAGER", "cat");
        #[cfg(test)]
        if let Some(root) = &self.root {
            c.arg("--root").arg(root);
        }
        c
    }
    fn ctl(&self, args: &[&str]) -> Result<()> {
        #[cfg(test)]
        if self.root.is_some() && matches!(args[0], "daemon-reload" | "stop") {
            return Ok(());
        }
        let o = self
            .command()
            .args(args)
            .output()
            .map_err(|_| ActionError::Failed)?;
        if o.status.success() {
            Ok(())
        } else {
            Err(super::map_systemctl_error(&String::from_utf8_lossy(
                &o.stderr,
            )))
        }
    }
    fn state(&self, name: &str) -> Result<String> {
        let out = self
            .command()
            .args(["is-enabled", "--", name])
            .output()
            .map_err(|_| ActionError::Failed)?;
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
    fn verify_delete(&self, name: &str) -> Result<()> {
        #[cfg(test)]
        if self.root.is_some() {
            return Ok(());
        }
        if !can_delete(name) {
            return Err(ActionError::Refused);
        }
        let path = self.dir.join(name);
        check_owner(&path)?;
        let out = self
            .command()
            .args([
                "show",
                "--all",
                "-p",
                "Id,ActiveState,FragmentPath,DropInPaths,TriggeredBy",
                "--",
                name,
            ])
            .output()
            .map_err(|_| ActionError::Failed)?;
        let text = String::from_utf8_lossy(&out.stdout);
        let val = |key: &str| text.lines().find_map(|l| l.strip_prefix(key));
        let t = timer(name)?;
        if !out.status.success()
            || val("Id=") != Some(name)
            || val("FragmentPath=") != path.to_str()
            || val("ActiveState=") != Some("inactive")
            || !val("DropInPaths=").is_some_and(|paths| {
                paths.split_whitespace().all(|p| {
                    Path::new(p)
                        .parent()
                        .is_some_and(|dir| dir.ends_with("service.d"))
                })
            })
            || !val("TriggeredBy=").is_some_and(|v| v.is_empty() || (v == t && delayed(name)))
        {
            return Err(ActionError::Refused);
        }
        Ok(())
    }
    fn apply(&self, name: &str, op: &str) -> Result<()> {
        let t = timer(name)?;
        let file = self.dir.join(&t);
        let source = self.dir.join(name);
        let backup = self.dir.join(format!(".{name}.argus-backup"));
        let existing = owned(&file, name);
        if !existing && !matches!(op, "delete" | "delay") {
            return Err(ActionError::Refused);
        }
        if !existing && file.symlink_metadata().is_ok() {
            return Err(ActionError::Refused);
        }
        let state = self.state(name)?;
        if !matches!(state.as_str(), "enabled" | "disabled")
            && !(op == "delete" && state == "static")
        {
            return Err(ActionError::Refused);
        }
        if op == "delay" && !existing && !matches!(self.state(&t)?.as_str(), "not-found" | "") {
            return Err(ActionError::Refused);
        }
        if op == "delete" {
            self.verify_delete(name)?;
            if backup.symlink_metadata().is_ok() {
                return Err(ActionError::Refused);
            }
        }
        let mut created = false;
        let mut removed = false;
        let mut moved = false;
        let mut changed = false;
        let mut stopped = false;
        let result = (|| {
            if op == "delay" {
                if !existing {
                    let mut f = fs::File::create_new(&file).map_err(|_| ActionError::Refused)?;
                    created = true;
                    f.write_all(contents(name).as_bytes())
                        .and_then(|_| f.sync_all())
                        .map_err(|_| ActionError::Failed)?;
                    self.ctl(&["daemon-reload"])?;
                }
                // Never start this timer now. OnBootSec may already have passed.
                self.ctl(&["enable", "--", &t])?;
                if self.state(&t)? != "enabled" {
                    return Err(ActionError::Failed);
                }
            } else if existing {
                self.ctl(&["stop", "--", &t])?;
                stopped = true;
                self.ctl(&["disable", "--", &t])?;
                if !owned(&file, name) {
                    return Err(ActionError::Refused);
                }
                fs::remove_file(&file).map_err(|_| ActionError::Failed)?;
                removed = true;
            }
            let want = match op {
                "auto" => "enabled",
                "delay" | "manual" | "delete" => "disabled",
                "mask" => "masked",
                _ => return Err(ActionError::Refused),
            };
            if state != want && state != "static" {
                changed = true;
                let verb = match want {
                    "enabled" => "enable",
                    "masked" => "mask",
                    _ => "disable",
                };
                self.ctl(&[verb, "--", name])?;
                if self.state(name)? != want {
                    return Err(ActionError::Failed);
                }
            }
            if op == "delete" {
                self.verify_delete(name)?;
                fs::hard_link(&source, &backup).map_err(|_| ActionError::Failed)?;
                if fs::remove_file(&source).is_err() {
                    let _ = fs::remove_file(&backup);
                    return Err(ActionError::Failed);
                }
                moved = true;
            }
            if moved || removed {
                self.ctl(&["daemon-reload"])?;
            }
            Ok(())
        })();
        if result.is_err() {
            if moved {
                let _ = fs::hard_link(&backup, &source).and_then(|_| fs::remove_file(&backup));
            }
            if created {
                let _ = self.ctl(&["disable", "--", &t]);
                let _ = fs::remove_file(&file);
            }
            if removed && let Ok(mut f) = fs::File::create_new(&file) {
                let _ = f.write_all(contents(name).as_bytes());
            }
            let _ = self.ctl(&["daemon-reload"]);
            if changed {
                if op == "mask" {
                    let _ = self.ctl(&["unmask", "--", name]);
                }
                let _ = self.ctl(&[
                    if state == "enabled" {
                        "enable"
                    } else {
                        "disable"
                    },
                    "--",
                    name,
                ]);
            }
            if stopped {
                let _ = self.ctl(&["enable", "--", &t]);
            }
        }
        result
    }
}

pub fn run(args: &[String]) -> Result<()> {
    let [op, name] = args else {
        return Err(ActionError::Refused);
    };
    if !crate::privilege::is_elevated()
        || !matches!(op.as_str(), "delay" | "delete" | "auto" | "manual" | "mask")
    {
        return Err(ActionError::Refused);
    }
    timer(name)?;
    let lock = fs::File::open(DIR).map_err(|_| ActionError::Failed)?;
    lock.try_lock().map_err(|_| ActionError::Failed)?;
    Manager {
        dir: DIR.into(),
        #[cfg(test)]
        root: None,
    }
    .apply(name, op)
}

fn invoke(name: &str, op: &str) -> Result<()> {
    timer(name)?;
    let result = if crate::privilege::is_elevated() {
        run(&[op.into(), name.into()])
    } else {
        let status = Command::new("/usr/bin/pkexec")
            .arg(std::env::current_exe().map_err(|_| ActionError::Failed)?)
            .args(["--argus-service-action", op, name])
            .status()
            .map_err(|_| ActionError::AccessDenied)?;
        match status.code() {
            Some(0) => Ok(()),
            Some(3) => Err(ActionError::Refused),
            Some(126 | 127) => Err(ActionError::AccessDenied),
            _ => Err(ActionError::Failed),
        }
    };
    super::invalidate_caches(true);
    result
}
pub fn delete(name: &str) -> Result<()> {
    if !can_delete(name) {
        return Err(ActionError::Refused);
    }
    invoke(name, "delete")
}
pub(super) fn change(name: &str, kind: StartType) -> Result<()> {
    invoke(
        name,
        match kind {
            StartType::Auto => "auto",
            StartType::Manual => "manual",
            StartType::Disabled => "mask",
            StartType::AutoDelayed => "delay",
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn safe_names() {
        for s in [
            "../demo.service",
            "-a.service",
            "x@a.service",
            "x\nUser=root.service",
            "a.timer",
        ] {
            assert!(timer(s).is_err());
        }
        assert_eq!(
            timer("test.service.service").unwrap(),
            "argus-delay-test.service.timer"
        );
    }
    #[test]
    fn offline_lifecycle() {
        let root = std::env::temp_dir().join(format!(
            "argus-unit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let dir = root.join("etc/systemd/system");
        fs::create_dir_all(&dir).unwrap();
        let m = Manager {
            dir: dir.clone(),
            root: Some(root.clone()),
        };
        let name = "sample.service";
        let t = timer(name).unwrap();
        let original = "[Service]\nExecStart=/bin/true\n[Install]\nWantedBy=multi-user.target\n";
        fs::write(dir.join(name), original).unwrap();
        m.ctl(&["enable", "--", name]).unwrap();
        fs::write(dir.join(&t), "external").unwrap();
        assert!(m.apply(name, "delay").is_err());
        assert_eq!(m.state(name).unwrap(), "enabled");
        fs::remove_file(dir.join(&t)).unwrap();
        m.apply(name, "delay").unwrap();
        assert_eq!(m.state(&t).unwrap(), "enabled");
        assert_eq!(m.state(name).unwrap(), "disabled");
        assert!(owned(&dir.join(&t), name));
        m.apply(name, "auto").unwrap();
        assert_eq!(m.state(name).unwrap(), "enabled");
        assert!(!dir.join(&t).exists());
        m.apply(name, "delay").unwrap();
        m.apply(name, "manual").unwrap();
        assert_eq!(m.state(name).unwrap(), "disabled");
        m.apply(name, "delay").unwrap();
        m.apply(name, "delete").unwrap();
        assert!(!dir.join(name).exists() && !dir.join(&t).exists());
        assert_eq!(
            fs::read_to_string(dir.join(".sample.service.argus-backup")).unwrap(),
            original
        );
        fs::remove_dir_all(root).unwrap();
    }
}
