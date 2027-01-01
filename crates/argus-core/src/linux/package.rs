use crate::meta::VersionInfo;
use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Stdio};

const RPM_BINS: &[&str] = &["/usr/bin/rpm", "/bin/rpm"];
const DPKG_BINS: &[&str] = &["/usr/bin/dpkg-query", "/bin/dpkg-query"];
const RPM_FMT: &str = "%{SUMMARY}\x1f%{VENDOR}\x1f%{NAME}\x1f%{VERSION}\x1f%{RELEASE}\n";
const DPKG_FMT: &str =
    "${db:Status-Status}\x1f${binary:Summary}\x1f${Maintainer}\x1f${Package}\x1f${Version}\n";
const PLACEHOLDERS: &[&str] = &["(none)", "(null)", "none", "null", "unknown", "n/a", "-"];

pub(super) fn package_version(path: &std::path::Path) -> crate::meta::VersionInfo {
    let bytes = path.as_os_str().as_encoded_bytes();
    if !path.is_absolute()
        || bytes
            .iter()
            .any(|&b| matches!(b, 0 | b'*' | b'?' | b'[' | b'\\' | b'\n' | b'\r'))
    {
        return VersionInfo::default();
    }
    query_rpm(path)
        .or_else(|| query_dpkg(path))
        .unwrap_or_default()
}

fn run_cmd(bins: &[&str], args: &[&OsStr]) -> Option<String> {
    for &bin in bins {
        let Ok(out) = Command::new(bin)
            .args(args)
            .env_remove("LC_ALL")
            .env_remove("LANGUAGE")
            .env("LC_MESSAGES", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
        else {
            continue;
        };
        return out
            .status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned());
    }
    None
}

fn clean(raw: &str) -> Option<String> {
    let s = raw.trim();
    let bad = s.is_empty()
        || (s.starts_with("%{") && s.ends_with('}'))
        || (s.starts_with("${") && s.ends_with('}'))
        || PLACEHOLDERS.iter().any(|p| s.eq_ignore_ascii_case(p));
    (!bad).then(|| s.to_owned())
}

fn build_info(
    desc: Option<String>,
    comp: Option<String>,
    name: Option<String>,
    ver: Option<String>,
) -> Option<VersionInfo> {
    if desc.is_none() && comp.is_none() && name.is_none() && ver.is_none() {
        return None;
    }
    let mut info = VersionInfo::default();
    (
        info.description,
        info.company,
        info.product_name,
        info.file_version,
    ) = (desc, comp, name, ver);
    Some(info)
}

fn query_rpm(path: &Path) -> Option<VersionInfo> {
    let args = [
        OsStr::new("-qf"),
        OsStr::new("--queryformat"),
        OsStr::new(RPM_FMT),
        OsStr::new("--"),
        path.as_os_str(),
    ];
    parse_rpm(&run_cmd(RPM_BINS, &args)?)
}

fn parse_rpm(out: &str) -> Option<VersionInfo> {
    let mut p = out.lines().find(|l| !l.is_empty())?.split('\x1f');
    let (desc, comp, name) = (clean(p.next()?), clean(p.next()?), clean(p.next()?));
    let ver = match (clean(p.next()?), clean(p.next()?)) {
        (Some(v), Some(r)) => Some(format!("{v}-{r}")),
        (Some(v), None) => Some(v),
        _ => None,
    };
    build_info(desc, comp, name, ver)
}

fn query_dpkg(path: &Path) -> Option<VersionInfo> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes
        .iter()
        .any(|&b| matches!(b, b'*' | b'?' | b'[' | b']' | b'\\'))
    {
        return None;
    }
    let owner = run_cmd(
        DPKG_BINS,
        &[OsStr::new("-S"), OsStr::new("--"), path.as_os_str()],
    )?;
    let pkg = parse_dpkg_owner(&owner)?;
    let args = [
        OsStr::new("-W"),
        OsStr::new("-f"),
        OsStr::new(DPKG_FMT),
        OsStr::new("--"),
        OsStr::new(&pkg),
    ];
    parse_dpkg_show(&run_cmd(DPKG_BINS, &args)?)
}

fn parse_dpkg_owner(out: &str) -> Option<String> {
    for line in out.lines() {
        let Some((lhs, _)) = line.split_once(": ") else {
            continue;
        };
        if lhs.starts_with("diversion ") || lhs.starts_with("local diversion ") {
            continue;
        }
        let pkg = lhs.split(',').next()?.trim();
        let ok = !pkg.is_empty()
            && !pkg.starts_with('-')
            && pkg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-' | b':'));
        if ok {
            return Some(pkg.to_owned());
        }
    }
    None
}

fn parse_dpkg_show(out: &str) -> Option<VersionInfo> {
    let mut p = out.lines().find(|l| !l.is_empty())?.split('\x1f');
    if p.next()?.trim() != "installed" {
        return None;
    }
    build_info(
        clean(p.next()?),
        clean(p.next()?),
        clean(p.next()?),
        clean(p.next()?),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires a system sleep binary installed by RPM or dpkg"]
    fn installed_sleep() {
        let v = package_version(Path::new("/usr/bin/sleep"));
        assert!(v.product_name.is_some() && v.file_version.is_some());
    }
    use super::*;

    #[test]
    fn rejects_relative_path() {
        let v = package_version(Path::new("bin/ls"));
        assert!(
            v.description.is_none()
                && v.company.is_none()
                && v.product_name.is_none()
                && v.file_version.is_none()
        );
    }

    #[test]
    fn parses_rpm_and_placeholders() {
        let v = parse_rpm("Core utils\x1fFedora\x1fcoreutils\x1f9.4\x1f5.fc40\n").unwrap();
        assert_eq!(
            (
                v.description.as_deref(),
                v.company.as_deref(),
                v.product_name.as_deref(),
                v.file_version.as_deref()
            ),
            (
                Some("Core utils"),
                Some("Fedora"),
                Some("coreutils"),
                Some("9.4-5.fc40")
            )
        );
        let p = parse_rpm("(none)\x1fUnknown\x1f%{NAME}\x1f1.2\x1f(none)\n").unwrap();
        assert_eq!(
            (
                p.description,
                p.company,
                p.product_name,
                p.file_version.as_deref()
            ),
            (None, None, None, Some("1.2"))
        );
        assert!(parse_rpm("(none)\x1f(none)\x1f(none)\x1f(none)\x1f(none)\n").is_none());
    }

    #[test]
    fn parses_dpkg_owner_and_show() {
        assert_eq!(
            parse_dpkg_owner("diversion by dash from: /bin/sh\nlibc6:amd64: /usr/lib/libc.so.6\n")
                .as_deref(),
            Some("libc6:amd64")
        );
        let v =
            parse_dpkg_show("installed\x1fGNU C Library\x1fDebian\x1flibc6\x1f2.38-1\n").unwrap();
        assert_eq!(
            (
                v.description.as_deref(),
                v.company.as_deref(),
                v.product_name.as_deref(),
                v.file_version.as_deref()
            ),
            (
                Some("GNU C Library"),
                Some("Debian"),
                Some("libc6"),
                Some("2.38-1")
            )
        );
        assert!(parse_dpkg_show("config-files\x1fdesc\x1fvend\x1fpkg\x1f1.0\n").is_none());
    }
}
