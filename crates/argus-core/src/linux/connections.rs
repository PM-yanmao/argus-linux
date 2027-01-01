//! TCP and UDP endpoints from `/proc/net/{tcp,tcp6,udp,udp6}` correlated with
//! owning PIDs via `/proc/<pid>/fd/*` socket inodes.

use std::collections::HashMap;
use std::fs;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::connections::Connection;
use crate::error::ActionError;
use std::process::Command;

fn parse_ipv4_hex(hex: &str) -> Option<Ipv4Addr> {
    let raw = u32::from_str_radix(hex, 16).ok()?;
    Some(Ipv4Addr::from(raw.to_ne_bytes()))
}

fn parse_ipv6_hex(hex: &str) -> Option<Ipv6Addr> {
    if hex.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 16];
    for (i, chunk) in hex.as_bytes().chunks_exact(8).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        let word = u32::from_str_radix(s, 16).ok()?;
        bytes[i * 4..i * 4 + 4].copy_from_slice(&word.to_ne_bytes());
    }
    Some(Ipv6Addr::from(bytes))
}

fn parse_endpoint(token: &str, ipv6: bool) -> Option<(String, u16)> {
    let (addr_hex, port_hex) = token.split_once(':')?;
    let port = u16::from_str_radix(port_hex, 16).ok()?;
    let addr = if ipv6 {
        parse_ipv6_hex(addr_hex)?.to_string()
    } else {
        parse_ipv4_hex(addr_hex)?.to_string()
    };
    Some((addr, port))
}

fn tcp_state(hex: &str) -> &'static str {
    match hex {
        "01" => "established",
        "02" => "synSent",
        "03" => "synReceived",
        "04" => "finWait1",
        "05" => "finWait2",
        "06" => "timeWait",
        "07" => "closed",
        "08" => "closeWait",
        "09" => "lastAck",
        "0A" | "0a" => "listen",
        "0B" | "0b" => "closing",
        "0C" | "0c" => "synReceived",
        _ => "closed",
    }
}

pub fn parse_proc_net(
    text: &str,
    protocol: &'static str,
    ipv6: bool,
    inodes: &HashMap<u64, u32>,
) -> Vec<Connection> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let Some((local_address, local_port)) = parse_endpoint(fields[1], ipv6) else {
            continue;
        };
        let Some((remote_addr, remote_port)) = parse_endpoint(fields[2], ipv6) else {
            continue;
        };
        let state = (protocol == "tcp").then(|| tcp_state(fields[3]));
        let inode = fields[9].parse::<u64>().unwrap_or(0);
        let pid = inodes.get(&inode).copied().unwrap_or(0);
        let hide_remote = state == Some("listen") || (protocol == "udp" && remote_port == 0);
        out.push(Connection {
            protocol,
            ipv6,
            local_address,
            local_port,
            remote_address: (!hide_remote).then_some(remote_addr),
            remote_port: (!hide_remote).then_some(remote_port),
            state,
            pid,
        });
    }
    out
}

fn socket_inode_map() -> HashMap<u64, u32> {
    let mut map = HashMap::new();
    let Ok(procs) = fs::read_dir("/proc") else {
        return map;
    };
    for entry in procs.flatten() {
        let name = entry.file_name();
        let Some(pid_str) = name.to_str() else {
            continue;
        };
        if !pid_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        let Ok(fds) = fs::read_dir(entry.path().join("fd")) else {
            continue;
        };
        for fd in fds.flatten() {
            if let Ok(target) = fs::read_link(fd.path())
                && let Some(s) = target.to_str()
                && let Some(rest) = s.strip_prefix("socket:[")
                && let Some(inode_str) = rest.strip_suffix(']')
                && let Ok(inode) = inode_str.parse::<u64>()
            {
                map.entry(inode).or_insert(pid);
            }
        }
    }
    map
}

pub fn list() -> Vec<Connection> {
    let inodes = socket_inode_map();
    let mut out = Vec::new();
    for (path, protocol, ipv6) in [
        ("/proc/net/tcp", "tcp", false),
        ("/proc/net/tcp6", "tcp", true),
        ("/proc/net/udp", "udp", false),
        ("/proc/net/udp6", "udp", true),
    ] {
        if let Ok(text) = fs::read_to_string(path) {
            out.extend(parse_proc_net(&text, protocol, ipv6, &inodes));
        }
    }
    out
}

pub(super) fn ss_path() -> Result<&'static str, ActionError> {
    ["/usr/bin/ss", "/usr/sbin/ss", "/bin/ss", "/sbin/ss"]
        .into_iter()
        .find(|p| std::path::Path::new(p).is_file())
        .ok_or(ActionError::UnsupportedPlatform)
}

fn selector(local: &str, lp: u16, remote: &str, rp: u16) -> Result<String, ActionError> {
    let src = local
        .parse::<Ipv4Addr>()
        .map_err(|_| ActionError::Ipv4Only)?;
    let dst = remote
        .parse::<Ipv4Addr>()
        .map_err(|_| ActionError::Ipv4Only)?;
    if src.is_unspecified() || dst.is_unspecified() || lp == 0 || rp == 0 {
        return Err(ActionError::Refused);
    }
    Ok(format!(
        "src {src}/32 and sport = :{lp} and dst {dst}/32 and dport = :{rp}"
    ))
}

fn matching(filter: &str) -> Result<usize, ActionError> {
    let result = Command::new(ss_path()?)
        .args(["-Hnt4", "state", "established", filter])
        .output()
        .map_err(|_| ActionError::Failed)?;
    if !result.status.success() || !result.stderr.is_empty() {
        return Err(ActionError::Failed);
    }
    Ok(String::from_utf8_lossy(&result.stdout).lines().count())
}

pub fn close_tcp(local: &str, lp: u16, remote: &str, rp: u16) -> Result<(), ActionError> {
    let filter = selector(local, lp, remote, rp)?;
    match matching(&filter)? {
        0 => return Err(ActionError::NotFound),
        1 => (),
        _ => return Err(ActionError::Refused),
    }
    let ss = ss_path()?;
    let mut cmd = if super::privilege::is_elevated() {
        Command::new(ss)
    } else {
        let mut cmd = Command::new("/usr/bin/pkexec");
        cmd.arg(ss);
        cmd
    };
    let result = cmd
        .args(["-KHnt4", "state", "established", &filter])
        .output()
        .map_err(|_| ActionError::UnsupportedPlatform)?;
    if matches!(result.status.code(), Some(126 | 127)) {
        return Err(ActionError::AccessDenied);
    }
    if !result.status.success()
        || !result.stderr.is_empty()
        || result.stdout.is_empty()
        || matching(&filter)? != 0
    {
        return Err(ActionError::Failed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_selection_without_closing() {
        use std::net::{TcpListener, TcpStream};
        let host = "127.0.0.1";
        assert!(selector("*", 1, host, 2).is_err());
        assert!(selector(host, 1, "127.0.0.1 or dst 1.1.1.1", 2).is_err());
        assert!(selector(host, 0, host, 2).is_err());
        let listener = TcpListener::bind((host, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let first = TcpStream::connect(addr).unwrap();
        let _other = TcpStream::connect(addr).unwrap();
        let filter = selector(host, first.local_addr().unwrap().port(), host, addr.port()).unwrap();
        assert_eq!(matching(&filter).unwrap(), 1);
        drop(first);
        assert_eq!(matching(&filter).unwrap(), 0);
    }

    #[test]
    fn parses_proc_net_tcp_and_tcp6() {
        let mut inodes = HashMap::new();
        inodes.insert(12345u64, 4242u32);
        inodes.insert(67890u64, 777u32);

        let tcp4 = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 12345 1 0000 100 0 0 10 0
   1: 0100007F:C350 0100007F:1F90 01 00000000:00000000 00:00000000 00000000  1000        0 67890 1 0000 20 4 30 10 -1
";
        let rows = parse_proc_net(tcp4, "tcp", false, &inodes);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].local_address, "127.0.0.1");
        assert_eq!(rows[0].local_port, 8080);
        assert_eq!(rows[0].state, Some("listen"));
        assert!(rows[0].remote_address.is_none());
        assert_eq!(rows[0].pid, 4242);

        assert_eq!(rows[1].remote_address.as_deref(), Some("127.0.0.1"));
        assert_eq!(rows[1].remote_port, Some(8080));
        assert_eq!(rows[1].state, Some("established"));
        assert_eq!(rows[1].pid, 777);

        let tcp6 = "\
  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:01BB 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 12345 1 0000
";
        let rows6 = parse_proc_net(tcp6, "tcp", true, &inodes);
        assert_eq!(rows6.len(), 1);
        assert_eq!(rows6[0].local_address, "::1");
        assert_eq!(rows6[0].local_port, 443);
        assert!(rows6[0].ipv6);
    }

    #[test]
    fn maps_tcp_new_syn_recv_state() {
        assert_eq!(tcp_state("0C"), "synReceived");
        assert_eq!(tcp_state("0c"), "synReceived");
    }
}
