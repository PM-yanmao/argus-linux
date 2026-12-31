//! A watched program is identified from the validated process handle, never a UI label.
use super::WatchError;
use crate::identity::UnixBirthMs;
#[cfg(windows)]
use crate::identity::{NtBirthTicks, ProcessBirthMs};
#[cfg(windows)]
use crate::util::{OwnedHandle, filetime_ticks};
use serde::{Deserialize, Serialize};
#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::{FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_NAME_FORMAT, PROCESS_NAME_NATIVE,
            PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW,
            WaitForSingleObject,
        },
    },
    core::PWSTR,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProgramIdentity {
    /// The native image path avoids conflating two executables with the same basename.
    pub native_path: String,
    pub display_path: String,
}

impl ProgramIdentity {
    pub fn valid(&self) -> bool {
        [&self.native_path, &self.display_path].iter().all(|path| {
            !path.is_empty() && path.encode_utf16().count() < 32768 && !path.contains('\0')
        })
    }

    /// Exact native identity is deliberately conservative around case-sensitive directories.
    pub fn same_program(&self, other: &Self) -> bool {
        self.native_path == other.native_path
    }
}

#[cfg(windows)]
pub(super) struct Instance {
    handle: OwnedHandle,
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) struct Instance;

#[cfg(target_os = "linux")]
pub(super) struct Instance {
    pid: u32,
    expected_birth_ms: i64,
}

#[cfg(target_os = "linux")]
fn linux_birth_ms(pid: u32) -> Result<crate::identity::ProcessBirthMs, WatchError> {
    let stat_text = std::fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|e| {
        if e.kind() == std::io::ErrorKind::PermissionDenied {
            WatchError::Access
        } else {
            WatchError::Identity
        }
    })?;
    let proc_stat = crate::linux::process::parse_proc_pid_stat(&stat_text)
        .ok_or(WatchError::Identity)?;
    let system_stat = std::fs::read_to_string("/proc/stat").map_err(|_| WatchError::Identity)?;
    let btime = crate::linux::system::parse_proc_stat(&system_stat).btime_secs;
    let clk_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
    Ok(crate::linux::process::birth_ms_from_ticks(
        btime,
        proc_stat.starttime_ticks,
        clk_tck,
    ))
}

#[cfg(windows)]
fn error(error: windows::core::Error) -> WatchError {
    match error.code().0 as u32 {
        0x80070005 => WatchError::Access,
        _ => WatchError::Identity,
    }
}

impl Instance {
    #[cfg(all(windows, any(test, feature = "watch-bench")))]
    pub(super) fn from_handle(handle: OwnedHandle) -> Self {
        Self { handle }
    }

    #[cfg(windows)]
    pub(super) fn open(pid: u32, created: UnixBirthMs) -> Result<Self, WatchError> {
        if pid == 0 {
            return Err(WatchError::Identity);
        }
        let handle = OwnedHandle(
            unsafe {
                OpenProcess(
                    PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                    false,
                    pid,
                )
            }
            .map_err(error)?,
        );
        let (mut birth, mut exited, mut kernel, mut user) = Default::default();
        unsafe { GetProcessTimes(handle.0, &mut birth, &mut exited, &mut kernel, &mut user) }
            .map_err(error)?;
        let birth: FILETIME = birth;
        if NtBirthTicks(filetime_ticks(birth)).to_birth_ms() != ProcessBirthMs::from(created)
            || unsafe { WaitForSingleObject(handle.0, 0) } != WAIT_TIMEOUT
        {
            return Err(WatchError::Identity);
        }
        Ok(Self { handle })
    }

    #[cfg(target_os = "linux")]
    pub(super) fn open(pid: u32, created: UnixBirthMs) -> Result<Self, WatchError> {
        if pid == 0 {
            return Err(WatchError::Identity);
        }
        let birth = linux_birth_ms(pid)?;
        if birth != crate::identity::ProcessBirthMs::from(created) {
            return Err(WatchError::Identity);
        }
        Ok(Self {
            pid,
            expected_birth_ms: created.get(),
        })
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub(super) fn open(_pid: u32, _created: UnixBirthMs) -> Result<Self, WatchError> {
        Err(WatchError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub(super) fn program(&self) -> Result<ProgramIdentity, WatchError> {
        fn image(handle: &OwnedHandle, flags: PROCESS_NAME_FORMAT) -> Result<String, WatchError> {
            let mut buffer = vec![0u16; 32768];
            let mut length = buffer.len() as u32;
            unsafe {
                QueryFullProcessImageNameW(handle.0, flags, PWSTR(buffer.as_mut_ptr()), &mut length)
            }
            .map_err(error)?;
            String::from_utf16(&buffer[..length as usize]).map_err(|_| WatchError::Identity)
        }
        let identity = ProgramIdentity {
            native_path: image(&self.handle, PROCESS_NAME_NATIVE)?,
            display_path: image(&self.handle, PROCESS_NAME_FORMAT(0))?,
        };
        if !identity.valid() || unsafe { WaitForSingleObject(self.handle.0, 0) } != WAIT_TIMEOUT {
            return Err(WatchError::Identity);
        }
        Ok(identity)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn program(&self) -> Result<ProgramIdentity, WatchError> {
        let exe = std::fs::read_link(format!("/proc/{}/exe", self.pid)).map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                WatchError::Access
            } else {
                WatchError::Identity
            }
        })?;
        let native_path = exe.to_string_lossy().into_owned();
        let birth = linux_birth_ms(self.pid)?;
        if birth != crate::identity::ProcessBirthMs(self.expected_birth_ms) {
            return Err(WatchError::Identity);
        }
        let display_path = native_path
            .strip_suffix(" (deleted)")
            .unwrap_or(&native_path)
            .to_owned();
        let identity = ProgramIdentity {
            native_path,
            display_path,
        };
        if !identity.valid() {
            return Err(WatchError::Identity);
        }
        Ok(identity)
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub(super) fn program(&self) -> Result<ProgramIdentity, WatchError> {
        Err(WatchError::UnsupportedPlatform)
    }

    #[cfg(windows)]
    pub(super) fn has_exited(&self) -> Option<bool> {
        match unsafe { WaitForSingleObject(self.handle.0, 0) } {
            WAIT_TIMEOUT => Some(false),
            WAIT_OBJECT_0 => Some(true),
            _ => None,
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn has_exited(&self) -> Option<bool> {
        Some(linux_birth_ms(self.pid).ok() != Some(crate::identity::ProcessBirthMs(self.expected_birth_ms)))
    }

    #[cfg(not(any(windows, target_os = "linux")))]
    pub(super) fn has_exited(&self) -> Option<bool> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_and_case_sensitive_paths_are_not_program_identity() {
        let identity = |path: &str| ProgramIdentity {
            native_path: path.into(),
            display_path: String::new(),
        };
        assert!(
            !identity("\\Device\\disk\\one\\same.exe")
                .same_program(&identity("\\Device\\disk\\two\\same.exe"))
        );
        assert!(
            !identity("\\Device\\disk\\Folder\\same.exe")
                .same_program(&identity("\\Device\\disk\\folder\\same.exe"))
        );
        assert!(UnixBirthMs::try_from(0_i64).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_instance_identifies_current_process() {
        let pid = std::process::id();
        let birth = linux_birth_ms(pid).unwrap();
        let created = UnixBirthMs::try_from(birth).unwrap();
        let inst = Instance::open(pid, created).unwrap();
        let identity = inst.program().unwrap();
        assert!(identity.valid());
        assert_eq!(inst.has_exited(), Some(false));
        assert!(
            Instance::open(pid, UnixBirthMs::new(created.get() + 1000).unwrap()).is_err()
        );
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "owned hidden child images in two temporary folders; run explicitly"]
    fn two_copies_stay_distinct_and_restarting_the_same_copy_keeps_program_identity() {
        use std::{
            os::windows::{io::AsRawHandle, process::CommandExt},
            process::{Child, Command, Stdio},
        };
        use windows::Win32::Foundation::HANDLE;
        fn birth(child: &Child) -> UnixBirthMs {
            let (mut created, mut exited, mut kernel, mut user) = Default::default();
            unsafe {
                GetProcessTimes(
                    HANDLE(child.as_raw_handle()),
                    &mut created,
                    &mut exited,
                    &mut kernel,
                    &mut user,
                )
            }
            .unwrap();
            UnixBirthMs::try_from(NtBirthTicks(filetime_ticks(created)).to_birth_ms()).unwrap()
        }
        fn start(path: &std::path::Path) -> Child {
            Command::new(path)
                .args(["--exact", "process::tests::liveness_child", "--ignored"])
                .creation_flags(0x08000000)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        }
        fn exit(mut child: Child) {
            drop(child.stdin.take());
            assert!(child.wait().unwrap().success());
        }
        let suffix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "argus-program-identity-{}-{suffix}",
            std::process::id()
        ));
        std::fs::create_dir(&dir).unwrap();
        for name in ["one", "two"] {
            std::fs::create_dir(dir.join(name)).unwrap();
            std::fs::copy(
                std::env::current_exe().unwrap(),
                dir.join(name).join("same.exe"),
            )
            .unwrap();
        }
        let one = dir.join("one/same.exe");
        let two = dir.join("two/same.exe");
        let a = start(&one);
        let b = start(&two);
        let first = Instance::open(a.id(), birth(&a)).unwrap();
        let second = Instance::open(b.id(), birth(&b)).unwrap();
        let a_program = first.program().unwrap();
        assert!(!a_program.same_program(&second.program().unwrap()));
        let first_pid = a.id();
        exit(a);
        let again = start(&one);
        assert_ne!(again.id(), first_pid);
        let restarted = Instance::open(again.id(), birth(&again)).unwrap();
        assert!(a_program.same_program(&restarted.program().unwrap()));
        assert!(
            Instance::open(
                again.id(),
                UnixBirthMs::new(birth(&again).get() + 1000).unwrap()
            )
            .is_err()
        );
        exit(again);
        exit(b);
        drop((first, second, restarted));
        for path in [&one, &two] {
            std::fs::remove_file(path).unwrap();
        }
        for name in ["one", "two"] {
            std::fs::remove_dir(dir.join(name)).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();
    }
}
