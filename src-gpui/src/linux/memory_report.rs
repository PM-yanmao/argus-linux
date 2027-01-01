//! Numeric diagnostics for Argus itself. No process names or command lines.
#[path = "../memory_report/allocator.rs"]
pub(crate) mod allocator;

use argus_core::diagnostics::memory::Estimate;
use argus_view_logic::page::Page;
use std::{
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

pub(crate) struct HostStats {
    pub metadata: Option<[Estimate; 2]>,
    pub services: Option<Estimate>,
    pub taskbar: usize,
}

type UiSizes = [(&'static str, Option<Estimate>); 10];
static UI: Mutex<Option<(Instant, UiSizes)>> = Mutex::new(None);
static PAGE: Mutex<Option<Page>> = Mutex::new(None);
static MONITORS: Mutex<[bool; 3]> = Mutex::new([false; 3]);
static STOP: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>> = Mutex::new(None);

pub(crate) fn publish_ui(sizes: UiSizes) {
    if let Ok(mut ui) = UI.try_lock() {
        *ui = Some((Instant::now(), sizes));
    }
}
pub(crate) fn monitors(taskbar: bool, desk: bool, tray: bool) {
    if let Ok(mut value) = MONITORS.try_lock() {
        *value = [taskbar, desk, tray];
    }
}
pub(crate) fn page(page: Page) {
    if let Ok(mut value) = PAGE.try_lock() {
        *value = Some(page);
    }
}

fn report(started: Instant, host: HostStats) {
    use std::fmt::Write;
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let [rss, anon, swap, peak] = memory_kib(&status);
    let mut line = format!("memory uptime_s={}", started.elapsed().as_secs());
    for (key, value) in [
        ("rss", rss),
        ("anon", anon),
        ("swap", swap),
        ("peak_rss", peak),
    ] {
        if let Some(n) = value {
            let _ = write!(line, " {key}_kib={n}");
        }
    }
    if let Some(heap) = allocator::live() {
        let _ = write!(
            line,
            " heap_bytes={} blocks={} peak_heap_bytes={}",
            heap.bytes, heap.blocks, heap.peak
        );
    }
    let page = PAGE.lock().ok().and_then(|p| *p).map(Page::as_str);
    let monitors = MONITORS.lock().ok().map(|m| *m);
    let _ = write!(
        line,
        " page={} monitors={monitors:?} taskbar={} metadata={:?} services={:?}",
        page.unwrap_or("unknown"),
        host.taskbar,
        host.metadata,
        host.services
    );
    let ui = UI.lock().ok().and_then(|u| *u);
    if let Some((at, sizes)) = ui {
        let _ = write!(line, " ui_age_s={}", at.elapsed().as_secs());
        for (name, size) in sizes {
            if let Some(s) = size {
                let _ = write!(line, " {name}_count={} {name}_bytes={}", s.count, s.bytes);
            }
        }
    }
    log::info!(target:"argus_diagnostics","{line}");
}

pub(crate) fn start<F: Fn() -> HostStats + Send + 'static>(started: Instant, stats: F) {
    let Ok(mut slot) = STOP.lock() else { return };
    if slot.is_some() {
        return;
    }
    let (tx, rx) = mpsc::channel();
    let (done, finished) = mpsc::channel();
    let worker = std::thread::Builder::new()
        .name("argus-diagnostics".into())
        .spawn(move || {
            argus_core::privilege::lower_current_thread_priority();
            let mut watch = crate::ui_stall::Watch::default();
            let mut next = Instant::now() + Duration::from_secs(5);
            while let Err(mpsc::RecvTimeoutError::Timeout) =
                rx.recv_timeout(Duration::from_millis(500))
            {
                watch.poll();
                if Instant::now() >= next {
                    report(started, stats());
                    next = Instant::now() + Duration::from_secs(60);
                }
            }
            report(started, stats());
            let _ = done.send(());
        });
    match worker {
        Ok(_) => *slot = Some((tx, finished)),
        Err(e) => argus_core::diagnostics::warn("memory worker", argus_core::diagnostics::io(&e)),
    }
}
pub(crate) fn finish() {
    if let Some((tx, done)) = STOP.lock().ok().and_then(|mut s| s.take()) {
        let _ = tx.send(());
        let _ = done.recv_timeout(Duration::from_millis(300));
    }
}

fn memory_kib(status: &str) -> [Option<u64>; 4] {
    let mut out = [None; 4];
    for line in status.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let i = match k {
            "VmRSS" => 0,
            "RssAnon" => 1,
            "VmSwap" => 2,
            "VmHWM" => 3,
            _ => continue,
        };
        let mut p = v.split_ascii_whitespace();
        out[i] = match (p.next(), p.next(), p.next()) {
            (Some(n), Some("kB"), None) if n.bytes().all(|b| b.is_ascii_digit()) => n.parse().ok(),
            _ => None,
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::memory_kib;

    #[test]
    fn test_memory_kib() {
        let s = "Name:\tapp\nVmHWM:\t 200 kB\nVmRSS:\t 100 kB\nRssAnon:\t40 kB\nVmSwap:\t 0 kB\n";
        assert_eq!(memory_kib(s), [Some(100), Some(40), Some(0), Some(200)]);

        let bad = "VmRSS:\t100 MB\nRssAnon:\t+10 kB\nVmSwap:\t5 kB extra\n";
        assert_eq!(memory_kib(bad), [None, None, None, None]);
    }
}
