//! Check foreground executor progress even when there are no window events.
use std::{
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

static ORIGIN: OnceLock<Instant> = OnceLock::new();
static HEARTBEAT: AtomicU64 = AtomicU64::new(0);
static CHECKING: AtomicBool = AtomicBool::new(false);

fn now() -> u64 {
    ORIGIN.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

pub(crate) fn install() {
    HEARTBEAT.store(now(), Relaxed);
}

pub(crate) fn observe(cx: &mut gpui_kit::App) {
    cx.spawn(async move |_| {
        loop {
            HEARTBEAT.store(now(), Relaxed);
            smol::Timer::after(Duration::from_millis(500)).await;
        }
    })
    .detach();
}

pub(crate) fn checking<T>(f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            CHECKING.store(false, Relaxed);
        }
    }
    CHECKING.store(true, Relaxed);
    let _reset = Reset;
    f()
}

#[derive(Default)]
pub(crate) struct Watch {
    reported: Option<u64>,
    last_warning: u64,
}

impl Watch {
    fn transition(&mut self, time: u64, beat: u64) -> Option<(bool, u64)> {
        if beat == 0 {
            return None;
        }
        let delay = time.saturating_sub(beat);
        if let Some(old) = self.reported {
            if beat == old {
                return None;
            }
            self.reported = None;
            return Some((false, beat.saturating_sub(old)));
        }
        if delay >= 2000
            && (self.last_warning == 0 || time.saturating_sub(self.last_warning) >= 60000)
        {
            self.reported = Some(beat);
            self.last_warning = time;
            return Some((true, delay));
        }
        None
    }
    pub(crate) fn poll(&mut self) {
        match self.transition(now(), HEARTBEAT.load(Relaxed)) {
            Some((true, delay)) => {
                log::warn!(target:"argus_diagnostics","UI heartbeat delayed ms={delay} checking={}",CHECKING.load(Relaxed))
            }
            Some((false, delay)) => {
                log::info!(target:"argus_diagnostics","UI heartbeat resumed gap_ms={delay}")
            }
            None => (),
        }
    }
}

#[test]
fn reports_once_then_recovers_and_limits_frequency() {
    let mut w = Watch::default();
    assert_eq!(w.transition(3000, 0), None);
    assert_eq!(w.transition(3000, 1500), None);
    assert_eq!(w.transition(3500, 1500), Some((true, 2000)));
    assert_eq!(w.transition(4000, 1500), None);
    assert_eq!(w.transition(4600, 4500), Some((false, 3000)));
    assert_eq!(w.transition(8500, 4500), None);
    assert_eq!(w.transition(65000, 62000), Some((true, 3000)));
}
