use super::{
    super::tray_icon::{self, FRAMES, Look, RECENT, Spec},
    reading::{Meter, Sample},
};
use crate::settings::{Settings, TrayIcon};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct Live {
    meter: Meter,
    recent: [Option<u8>; RECENT],
    frame: u8,
    next: Option<Instant>,
    spec: Option<Spec>,
}
impl Live {
    pub(super) fn deadline(&self, other: Instant) -> Instant {
        self.next.map_or(other, |n| n.min(other))
    }
    pub(super) fn update(
        &mut self,
        settings: &Settings,
        sample: Option<Sample>,
    ) -> Option<Vec<u8>> {
        let now = Instant::now();
        let changed = self.meter.select(settings.tray_metric);
        if changed {
            self.recent = [None; RECENT];
        }
        if let Some(s) = sample {
            self.meter.latest = s;
        }
        self.meter.limits = settings.thresholds.clone();
        let (load, level) = self.meter.reading(now);
        if sample.is_some() || changed {
            self.recent.rotate_left(1);
            self.recent[RECENT - 1] = load;
        }
        let look = match settings.tray_icon {
            TrayIcon::Logo => {
                self.next = None;
                return self.spec.take().map(|_| Vec::new());
            }
            TrayIcon::Load => Look::Load,
            TrayIcon::Share => Look::Share,
            TrayIcon::Number => Look::Number,
            TrayIcon::Runner => Look::Runner,
        };
        if look == Look::Runner && settings.tray_visible {
            if self.next.is_none_or(|time| time <= now) {
                self.frame = (self.frame + 1) % FRAMES as u8;
                self.next = Some(
                    now + Duration::from_millis(220 - 170 * u64::from(load.unwrap_or(0)) / 100),
                );
            }
        } else {
            self.next = None;
        }
        let spec = Spec {
            look,
            load,
            level,
            recent: self.recent,
            frame: self.frame,
            memory: self.meter.latest.memory(),
            light: false,
            badge: false,
        };
        if self.spec == Some(spec) {
            return None;
        }
        self.spec = Some(spec);
        let mut pixels = tray_icon::render(spec, 32, &digits);
        for px in pixels.chunks_exact_mut(4) {
            px.rotate_right(1);
        }
        Some(pixels)
    }
}
fn digits(s: &str, rect: [f32; 4], _: f32) -> Option<Vec<u8>> {
    const GLYPHS: [[u8; 5]; 10] = [
        [7, 5, 5, 5, 7],
        [2, 6, 2, 2, 7],
        [7, 1, 7, 4, 7],
        [7, 1, 7, 1, 7],
        [5, 5, 7, 1, 1],
        [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7],
        [7, 1, 2, 2, 2],
        [7, 5, 7, 5, 7],
        [7, 5, 7, 1, 7],
    ];
    let mut pixels = vec![0; 32 * 32];
    let cols = s.len() * 4 - 1;
    let w = 4.min(rect[2] as usize / cols);
    let h = 4;
    let x0 = (rect[2] as usize - cols * w) / 2;
    let y0 = (rect[3] as usize - 5 * h) / 2;
    for (i, d) in s.bytes().enumerate() {
        for (y, bits) in GLYPHS[(d - b'0') as usize].iter().enumerate() {
            for x in 0..3 {
                if bits & (4 >> x) != 0 {
                    for row in 0..h {
                        let pos = (y0 + y * h + row) * 32 + x0 + (4 * i + x) * w;
                        pixels[pos..pos + w].fill(255);
                    }
                }
            }
        }
    }
    Some(pixels)
}

#[test]
fn distinct_live_icons_and_logo_reset() {
    let mut l = Live::default();
    let mut s = Settings::default();
    let mut seen = std::collections::HashSet::new();
    let mut snap = argus_core::Snapshot::default();
    snap.system.cpu = 67.;
    for style in [
        TrayIcon::Load,
        TrayIcon::Share,
        TrayIcon::Number,
        TrayIcon::Runner,
    ] {
        s.tray_icon = style;
        let pixels = l.update(&s, Some(Sample::from(&snap))).unwrap();
        assert_eq!(pixels.len(), 4096);
        assert!(seen.insert(pixels));
    }
    s.tray_icon = TrayIcon::Logo;
    assert!(l.update(&s, None).unwrap().is_empty());
}
