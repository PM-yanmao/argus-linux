use super::{ErrorKind, TaskError, TaskIdentity, TaskOptions, valid};
use std::process::{Command, Stdio};

fn prepare(line: &str) -> Result<Command, TaskError> {
    let invalid = || TaskError::code("command", 87);
    if !valid(line) {
        return Err(invalid());
    }
    let args = if std::path::Path::new(line).is_file() {
        vec![line.to_owned()]
    } else {
        shlex::split(line).ok_or_else(invalid)?
    };
    let (file, rest) = args
        .split_first()
        .filter(|(s, _)| !s.is_empty())
        .ok_or_else(invalid)?;
    let mut cmd = Command::new(file);
    cmd.args(rest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

fn failure(e: std::io::Error) -> TaskError {
    TaskError {
        kind: match e.kind() {
            std::io::ErrorKind::NotFound => ErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied => ErrorKind::AccessDenied,
            _ => ErrorKind::Os,
        },
        stage: "spawn",
        code: e.raw_os_error().unwrap_or(1) as u32,
    }
}

pub fn launch_with(_: usize, options: TaskOptions) -> Result<(), TaskError> {
    let user = match options.effective_identity() {
        TaskIdentity::Standard => None,
        TaskIdentity::Administrator if !options.all_privileges => Some("root"),
        TaskIdentity::OtherUser if !options.other_elevated && !options.all_privileges => {
            Some(options.user.trim())
        }
        _ => {
            return Err(TaskError {
                kind: ErrorKind::IdentityUnavailable,
                stage: "identity",
                code: 95,
            });
        }
    };
    start(&options.command, user)
}

pub fn launch_installed(command: String) -> Result<(), TaskError> {
    launch(0, command, false)
}

pub fn launch(_: usize, command: String, elevated: bool) -> Result<(), TaskError> {
    start(&command, elevated.then_some("root"))
}

fn as_user(cmd: &Command, user: &str) -> Result<Command, TaskError> {
    if user.is_empty()
        || user.starts_with('-')
        || !user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(TaskError::code("user", 87));
    }
    let file = std::path::Path::new(cmd.get_program());
    let path = if file.is_absolute() {
        file.to_owned()
    } else if file.components().count() == 1 {
        ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
            .iter()
            .map(|d| std::path::Path::new(d).join(file))
            .find(|p| p.is_file())
            .ok_or_else(|| TaskError::code("program", 2))?
    } else {
        return Err(TaskError::code("path", 87));
    };
    let mut auth = Command::new("/usr/bin/pkexec");
    auth.args(["--disable-internal-agent", "--user", user])
        .arg(path)
        .args(cmd.get_args())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(auth)
}

fn start(command: &str, user: Option<&str>) -> Result<(), TaskError> {
    if user.is_none() && unsafe { libc::geteuid() } == 0 {
        return Err(TaskError {
            kind: ErrorKind::StandardUnavailable,
            stage: "identity",
            code: 1,
        });
    }
    let mut cmd = prepare(command)?;
    if let Some(user) = user {
        cmd = as_user(&cmd, user)?;
    }
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("argus-launch".into())
        .spawn(move || match cmd.spawn() {
            Ok(mut child) => {
                let _ = tx.send(Ok(()));
                let _ = child.wait();
            }
            Err(e) => {
                let _ = tx.send(Err(failure(e)));
            }
        })
        .map_err(failure)?;
    rx.recv()
        .unwrap_or_else(|_| Err(TaskError::code("worker", 31)))
}

#[test]
fn literal_arguments() {
    let cmd = prepare("echo 'a b' '$HOME' ';'").unwrap();
    assert!(cmd.get_args().eq(["a b", "$HOME", ";"]));
    assert!(prepare("echo '").is_err());
    assert!(as_user(&cmd, "--help").is_err());
    assert_eq!(
        as_user(&cmd, "root").unwrap().get_program(),
        "/usr/bin/pkexec"
    );
    if unsafe { libc::geteuid() } != 0 {
        launch_installed("/bin/true".into()).unwrap();
        assert_eq!(
            launch(0, "/no/such/application".into(), false)
                .unwrap_err()
                .kind,
            ErrorKind::NotFound
        );
    }
}
