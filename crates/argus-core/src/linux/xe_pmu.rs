//! Optional short Xe diagnostic. Never request privileges or change perf policy.
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::fd::FromRawFd;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

struct Engine {
    node: usize,
    active: File,
    total: File,
    prev: Option<(u64, u64)>,
}

pub(super) fn open_event(kind: u32, cpu: i32, config: u64) -> io::Result<File> {
    // perf_event_attr VER0: type, size, config, remaining fields zero.
    let mut attr = [0u64; 8];
    let mut header = [0u8; 8];
    header[..4].copy_from_slice(&kind.to_ne_bytes());
    header[4..].copy_from_slice(&64u32.to_ne_bytes());
    attr[0] = u64::from_ne_bytes(header);
    attr[1] = config;
    // SAFETY: kernel copies the attr synchronously. No sampling buffers are mapped.
    let fd = unsafe {
        libc::syscall(
            libc::SYS_perf_event_open,
            attr.as_ptr(),
            -1i32,
            cpu,
            -1i32,
            8u64,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a successful syscall transfers a fresh descriptor.
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}
pub(super) fn read_ticks(f: &mut File) -> io::Result<u64> {
    let mut bytes = [0; 8];
    f.read_exact(&mut bytes)?;
    Ok(u64::from_ne_bytes(bytes))
}

#[derive(Default)]
pub(super) struct Probe {
    started: bool,
    session: Option<Session>,
}
struct Session {
    engines: Arc<Mutex<Vec<Engine>>>,
    _cancel: mpsc::Sender<()>,
}
impl Session {
    fn open(slot: &str) -> io::Result<Self> {
        let base = format!(
            "/sys/bus/event_source/devices/xe_{}",
            slot.replace(':', "_")
        );
        let read = |key: &str| fs::read_to_string(format!("{base}/{key}"));
        let invalid = || io::Error::from(io::ErrorKind::InvalidData);
        let kind = read("type")?.trim().parse().map_err(|_| invalid())?;
        let cpu = read("cpumask")?
            .trim()
            .split([',', '-'])
            .next()
            .ok_or_else(invalid)?
            .parse()
            .map_err(|_| invalid())?;
        for (key, layout) in [
            ("gt", "60-63"),
            ("engine_class", "20-27"),
            ("engine_instance", "12-19"),
            ("event", "0-11"),
        ] {
            if read(&format!("format/{key}"))?.trim() != format!("config:{layout}") {
                return Err(invalid());
            }
        }
        let event = |name: &str| -> io::Result<u64> {
            let text = read(&format!("events/engine-{name}-ticks"))?;
            u64::from_str_radix(
                text.trim().strip_prefix("event=0x").ok_or_else(invalid)?,
                16,
            )
            .map_err(|_| invalid())
        };
        let active = event("active")?;
        let total = event("total")?;
        let mut engines = Vec::new();
        // Only use the single-tile topology exposed by this adapter.
        let tile = std::path::Path::new("/sys/bus/pci/devices")
            .join(slot)
            .join("tile0");
        if tile.with_file_name("tile1").exists() {
            return Err(invalid());
        }
        for gt in 0..=1u64 {
            for (node, class, name) in [
                (0, 0, "rcs"),
                (1, 4, "ccs"),
                (2, 1, "bcs"),
                (3, 2, "vcs"),
                (4, 3, "vecs"),
            ] {
                if !tile.join(format!("gt{gt}/engines/{name}")).is_dir() {
                    continue;
                }
                for instance in 0..8u64 {
                    let bits = gt << 60 | class << 20 | instance << 12;
                    let a = match open_event(kind, cpu, bits | active) {
                        Ok(f) => f,
                        Err(e)
                            if matches!(
                                e.raw_os_error(),
                                Some(libc::EINVAL | libc::ENOENT | libc::ENODEV)
                            ) =>
                        {
                            continue;
                        }
                        Err(e) => return Err(e),
                    };
                    engines.push(Engine {
                        node,
                        active: a,
                        total: open_event(kind, cpu, bits | total)?,
                        prev: None,
                    });
                }
            }
        }
        if engines.is_empty() {
            return Err(invalid());
        }
        let engines = Arc::new(Mutex::new(engines));
        let shared = engines.clone();
        let (tx, rx) = mpsc::channel();
        // Release forcewake even if the UI or collector stops polling.
        std::thread::Builder::new()
            .name("xe-pmu-timeout".into())
            .spawn(move || {
                let _ = rx.recv_timeout(Duration::from_secs(60));
                shared.lock().unwrap_or_else(|e| e.into_inner()).clear();
            })?;
        Ok(Self {
            engines,
            _cancel: tx,
        })
    }
    fn update(&self, values: &mut [f32; 5]) -> io::Result<bool> {
        let mut engines = self.engines.lock().unwrap_or_else(|e| e.into_inner());
        let mut rates = [None::<f32>; 5];
        for e in engines.iter_mut() {
            let a = read_ticks(&mut e.active)?;
            let t = read_ticks(&mut e.total)?;
            if let Some((x, y)) = e.prev.replace((a, t))
                && a >= x
                && t > y
            {
                let pct = (100.0 * (a - x) as f64 / (t - y) as f64).min(100.0) as f32;
                rates[e.node] = Some(rates[e.node].unwrap_or_default().max(pct));
            }
        }
        for (v, r) in values.iter_mut().zip(rates) {
            if let Some(r) = r {
                *v = r
            }
        }
        Ok(rates.iter().any(Option::is_some))
    }
}
impl Probe {
    pub(super) fn stop(&mut self) {
        self.session = None;
    }
    pub(super) fn update(&mut self, slot: &str, values: &mut [f32; 5]) -> bool {
        if !self.started {
            self.started = true;
            if super::gpu::global_monitor() {
                match Session::open(slot) {
                    Ok(session) => {
                        eprintln!("Xe PMU {slot}: 60 s diagnostic, may prevent GPU sleep");
                        self.session = Some(session)
                    }
                    Err(e) => eprintln!("Xe PMU {slot}: {e}, using fdinfo"),
                }
            }
        }
        let Some(session) = &self.session else {
            return false;
        };
        match session.update(values) {
            Ok(valid) => valid,
            Err(e) => {
                eprintln!("Xe PMU {slot}: {e}, using fdinfo");
                self.stop();
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    fn ticks(pair: [u64; 2]) -> File {
        let (mut tx, rx) = UnixStream::pair().unwrap();
        for v in pair {
            tx.write_all(&v.to_ne_bytes()).unwrap();
        }
        File::from(std::os::fd::OwnedFd::from(rx))
    }
    #[test]
    fn b390_replay_preserves_unavailable_nodes() {
        let (tx, _rx) = mpsc::channel();
        let e = Engine {
            node: 0,
            active: ticks([49019467, 219810945]),
            total: ticks([192003136, 441603370]),
            prev: None,
        };
        let s = Session {
            engines: Arc::new(Mutex::new(vec![e])),
            _cancel: tx,
        };
        let mut v = [42.; 5];
        assert!(!s.update(&mut v).unwrap());
        assert!(s.update(&mut v).unwrap());
        assert!((v[0] - 68.426).abs() < 0.001);
        assert_eq!(v[1..], [42.; 4]);
        assert!(s.update(&mut v).is_err());
    }
}
