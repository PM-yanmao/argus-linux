use crate::{identity::ProcessBirthMs, process::ProcessRow};
use std::{
    collections::HashMap,
    net::IpAddr,
    process::Command,
    thread::JoinHandle,
    time::{Duration, Instant},
};

type Owner = (u32, ProcessBirthMs);
struct Frame {
    at: Instant,
    sockets: HashMap<(Owner, u64, bool), [u64; 2]>,
}

fn address(s: &str) -> Option<IpAddr> {
    Some(
        s.rsplit_once(':')?
            .0
            .trim_matches(['[', ']'])
            .split('%')
            .next()?
            .parse::<IpAddr>()
            .ok()?
            .to_canonical(),
    )
}

fn read(owners: HashMap<u32, ProcessBirthMs>) -> Option<Frame> {
    let bin = super::connections::ss_path().ok()?;
    let output = Command::new(bin)
        .arg("-HntipeO")
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let mut sockets = HashMap::new();
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Some((pid, inode, tx, rx)) = parse_line(line) else {
            continue;
        };
        let Some(&birth) = owners.get(&pid) else {
            continue;
        };
        let mut parts = line.split_whitespace().skip(3);
        let (Some(local), Some(peer)) = (
            parts.next().and_then(address),
            parts.next().and_then(address),
        ) else {
            continue;
        };
        sockets.insert(
            ((pid, birth), inode, peer.is_loopback() || local == peer),
            [tx, rx],
        );
    }
    Some(Frame {
        at: Instant::now(),
        sockets,
    })
}

fn rates(old: &Frame, new: &Frame) -> HashMap<Owner, [u64; 4]> {
    let mut out = HashMap::new();
    let dt = new.at.duration_since(old.at).as_secs_f64();
    if dt <= 0.0 {
        return out;
    }
    for (key, counts) in &new.sockets {
        let Some(prev) = old.sockets.get(key) else {
            continue;
        };
        let r = out.entry(key.0).or_insert([0u64; 4]);
        for i in 0..2 {
            let v = &mut r[i + 2 * usize::from(key.2)];
            *v = v.saturating_add(counts[i].saturating_sub(prev[i]));
        }
    }
    for values in out.values_mut() {
        for v in values {
            *v = (*v as f64 / dt).round() as u64;
        }
    }
    out
}

#[derive(Default)]
pub(super) struct Sampler {
    job: Option<JoinHandle<Option<Frame>>>,
    started: Option<Instant>,
    previous: Option<Frame>,
    latest: Option<HashMap<Owner, [u64; 4]>>,
}
impl Sampler {
    pub(super) fn available(&self) -> bool {
        self.latest.is_some()
    }
    pub(super) fn update(&mut self, rows: &mut [ProcessRow]) {
        if self.job.as_ref().is_some_and(JoinHandle::is_finished) {
            let frame = self.job.take().and_then(|j| j.join().ok().flatten());
            self.latest = self
                .previous
                .as_ref()
                .zip(frame.as_ref())
                .map(|(a, b)| rates(a, b));
            self.previous = frame;
        }
        if self
            .previous
            .as_ref()
            .is_some_and(|f| f.at.elapsed() > Duration::from_secs(15))
        {
            self.previous = None;
            self.latest = None;
        }
        if self.job.is_none()
            && self
                .started
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(1))
        {
            let owners = rows
                .iter()
                .filter(|r| r.create_time.0 > 0)
                .map(|r| (r.pid, r.create_time))
                .collect();
            self.started = Some(Instant::now());
            self.job = std::thread::Builder::new()
                .name("tcp-stats".into())
                .spawn(move || read(owners))
                .ok();
        }
        if let Some(latest) = &self.latest {
            for r in rows {
                let [tx, rx, ltx, lrx] = latest
                    .get(&(r.pid, r.create_time))
                    .copied()
                    .unwrap_or_default();
                r.net_sent = tx;
                r.net_received = rx;
                r.net_loopback_sent = Some(ltx);
                r.net_loopback_received = Some(lrx);
            }
        }
    }
}

#[test]
fn live_loopback() {
    use std::{
        io::{Read, Write},
        net::{TcpListener, TcpStream},
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let mut receiver = listener.accept().unwrap().0;
    let owner = (std::process::id(), ProcessBirthMs(1));
    let before = read(HashMap::from([owner])).unwrap();
    sender.write_all(&[1; 4096]).unwrap();
    receiver.read_exact(&mut [0; 4096]).unwrap();
    std::thread::sleep(Duration::from_millis(80));
    let after = read(HashMap::from([owner])).unwrap();
    let [tx, rx, ltx, lrx] = rates(&before, &after)[&owner];
    assert_eq!((tx, rx), (0, 0));
    assert!(ltx > 0 && lrx > 0);
}

pub(super) fn parse_line(line: &str) -> Option<(u32, u64, u64, u64)> {
    let (mut pid, mut ino, mut acked, mut received) = (None, None, None, None);
    let mut s = line.trim();
    while !s.is_empty() {
        if let Some(mut r) = s.strip_prefix("users:(") {
            if pid.is_some() {
                return None;
            }
            loop {
                r = r.strip_prefix("(\"")?;
                let (_, rest) = r.split_once("\",pid=")?;
                let (p, rest) = rest.split_once(",fd=")?;
                let cur: u32 = p.parse().ok()?;
                let (fd, rest) = rest.split_once(')')?;
                fd.parse::<u32>().ok()?;
                if pid.is_some_and(|prev| prev != cur) {
                    return None;
                }
                pid = Some(cur);
                if let Some(next) = rest.strip_prefix(',') {
                    r = next;
                } else {
                    s = rest.strip_prefix(')')?;
                    if !s.is_empty() && !s.starts_with(char::is_whitespace) {
                        return None;
                    }
                    break;
                }
            }
        } else {
            let end = s.find(char::is_whitespace).unwrap_or(s.len());
            let tok = &s[..end];
            s = &s[end..];
            if let Some(v) = tok.strip_prefix("ino:") {
                ino = Some(v.parse().ok()?);
            } else if let Some(v) = tok.strip_prefix("bytes_acked:") {
                acked = Some(v.parse().ok()?);
            } else if let Some(v) = tok.strip_prefix("bytes_received:") {
                received = Some(v.parse().ok()?);
            }
        }
        s = s.trim_start();
    }
    if acked.is_none()
        && received.is_none()
        && !line.contains(" segs_out:")
        && !line.contains(" segs_in:")
    {
        return None;
    }
    Some((pid?, ino?, acked.unwrap_or(0), received.unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    #[test]
    fn skips_reused_pids_and_resets() {
        use super::*;
        let at = Instant::now();
        let owner = (7, ProcessBirthMs(42));
        let reused = (7, ProcessBirthMs(43));
        let old = Frame {
            at,
            sockets: HashMap::from([((owner, 1, false), [100, 20]), ((owner, 2, false), [1, 1])]),
        };
        let new = Frame {
            at: at + Duration::from_secs(2),
            sockets: HashMap::from([
                ((owner, 1, false), [2, 60]),
                ((reused, 2, false), [100, 100]),
                ((owner, 3, false), [100, 100]),
            ]),
        };
        assert_eq!(rates(&old, &new), HashMap::from([(owner, [0, 20, 0, 0])]));
    }
    use super::parse_line;

    #[test]
    fn parses_real_ss_lines() {
        let full = r#"ESTAB 0 0 192.168.1.42:51822 140.82.121.4:443 users:(("firefox",pid=4123,fd=87)) timer:(keepalive,14sec,0) uid:1000 ino:198432 sk:2001 cgroup:/user.slice/user-1000.slice/session-2.scope <-> ts sack cubic wscale:7,7 rto:216 rtt:15.4/2.1 bytes_sent:8192 bytes_acked:7680 bytes_received:65536 segs_out:24"#;
        let ack_only = r#"ESTAB 0 0 [2001:db8::1]:48210 [2606:4700:4700::1111]:443 users:(("Isolated Web Co",pid=8812,fd=31)) uid:1000 ino:512098 sk:3f0a <-> ts sack bbr bytes_acked:1200 bbr:(bw:10Mbps,mrtt:7.5)"#;
        let rcv_only = "CLOSE-WAIT 0 0 127.0.0.1:8080 127.0.0.1:49152 users:((\"curl\",pid=9001,fd=5)) uid:1000 ino:77441 sk:401 <-> cubic bytes_received:4096\n";
        let dup_fd = r#"ESTAB 0 0 10.0.0.1:80 10.0.0.2:50001 users:(("app",pid=2005,fd=4),("app",pid=2005,fd=5)) uid:1000 ino:44013 sk:602 <-> cubic bytes_acked:0"#;
        let spoofed = r#"ESTAB 0 0 10.0.0.1:50000 10.0.0.2:443 users:(("ino:1 bytes_acked:9",pid=3001,fd=7)) uid:1000 ino:55001 sk:701 cgroup:/user.slice/ino:2-bytes_received:8.scope <-> cubic xbytes_acked:7 bytes_acked:300 bytes_received:400"#;
        assert_eq!(parse_line(full), Some((4123, 198432, 7680, 65536)));
        assert_eq!(parse_line(ack_only), Some((8812, 512098, 1200, 0)));
        assert_eq!(parse_line(rcv_only), Some((9001, 77441, 0, 4096)));
        assert_eq!(parse_line(dup_fd), Some((2005, 44013, 0, 0)));
        assert_eq!(parse_line(spoofed), Some((3001, 55001, 300, 400)));
    }

    #[test]
    fn ignores_invalid_and_ambiguous_lines() {
        let no_proc = r#"ESTAB 0 0 192.168.1.42:40120 93.184.216.34:443 uid:0 ino:33011 sk:501 <-> cubic bytes_acked:500 bytes_received:900"#;
        let no_cnt = r#"ESTAB 0 0 10.0.0.2:41000 10.0.0.3:443 users:(("curl",pid=913,fd=3)) uid:1000 ino:24103 sk:101 <-> cubic bytes_sent:512 bytes_retrans:128"#;
        let multi = r#"ESTAB 0 0 10.0.0.1:80 10.0.0.2:50000 users:(("nginx",pid=2001,fd=12),("nginx",pid=2002,fd=12)) uid:33 ino:44012 sk:601 <-> cubic bytes_acked:1024 bytes_received:2048"#;
        let listen = r#"LISTEN 0 128 127.0.0.1:5432 0.0.0.0:* users:(("postgres",pid=912,fd=6)) uid:114 ino:24102 sk:100 <->"#;
        for line in [no_proc, no_cnt, multi, listen] {
            assert_eq!(parse_line(line), None);
        }
    }
}
