use super::{TaskbarGroup, TaskbarLook, TaskbarPreview};
use argus_view_logic::taskbar_layout::{self as bar, Paint, Target, Tone};
use std::cell::RefCell;
#[path = "preview_text.rs"]
mod text;
thread_local! {static TEXT:RefCell<Option<text::Text>>=const{RefCell::new(None)};}
pub(super) fn clear() {
    TEXT.with(|f| *f.borrow_mut() = None);
}
struct Fonts<'a>(&'a str, RefCell<&'a mut text::Text>, bool);
impl bar::Fonts for Fonts<'_> {
    fn width(&self, s: &str, size: i32, bold: bool) -> i32 {
        self.1.borrow_mut().width(self.0, s, size, bold || self.2)
    }
    fn cap(&self, size: i32) -> f32 {
        size as f32 * 0.73
    }
}
pub(super) fn color(p: Paint, light: bool) -> [u8; 3] {
    match p {
        Paint::Custom(c) => c,
        Paint::Critical => [255, 103, 105],
        Paint::High | Paint::Tone(Tone::Disk) => [248, 185, 86],
        Paint::Tone(Tone::Cpu) => [89, 200, 255],
        Paint::Tone(Tone::Memory | Tone::Battery) => [115, 214, 172],
        Paint::Tone(Tone::Gpu | Tone::Npu) => [185, 151, 252],
        Paint::Tone(Tone::Network) => [76, 215, 213],
        _ if light => [25, 30, 36],
        _ => [240, 243, 247],
    }
}
pub(super) fn plate(style: argus_core::monitors::BarPlate) -> Option<(f32, f32)> {
    use argus_core::monitors::BarPlate::*;
    match style {
        Card => Some((0.13, 5.)),
        Capsule => Some((0.22, 20.)),
        None => Option::None,
    }
}

pub(super) fn panel_layout(
    groups: &[TaskbarGroup],
    mut look: TaskbarLook,
    family: &str,
    (vertical, height): (bool, i32),
) -> bar::Layout {
    TEXT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let fonts = Fonts(
            family,
            RefCell::new(slot.get_or_insert_with(text::Text::new)),
            look.font_weight >= 600,
        );
        if vertical {
            return bar::lay_out_column(groups, height, 1., look, &fonts, None, 8192);
        }
        if height < 36 {
            look.rows = 1;
        }
        bar::lay_out(groups, height, 1., look, &fonts, None)
    })
}

pub(super) fn draw(
    groups: &[TaskbarGroup],
    look: TaskbarLook,
    family: &str,
    light: bool,
    scale: f32,
) -> Option<TaskbarPreview> {
    if groups.is_empty() {
        return None;
    }
    TEXT.with(|slot| {
        let mut slot = slot.borrow_mut();
        let text = slot.get_or_insert_with(text::Text::new);
        let layout = bar::lay_out(
            groups,
            (44. * scale).round() as i32,
            scale,
            look,
            &Fonts(family, RefCell::new(text), look.font_weight >= 600),
            None,
        );
        let (w, h) = (layout.width, layout.height);
        if !(1..=32768).contains(&w) || !(1..=512).contains(&h) {
            return None;
        }
        let mut pixels = if light {
            [242, 242, 242, 255u8]
        } else {
            [34, 30, 27, 255]
        }
        .repeat((w * h) as usize);
        let mut fill = |[l, t, r, b]: [i32; 4], paint: Paint, alpha: f32, radius: f32| {
            let rgb = color(paint, light);
            for y in t.max(0)..b.min(h) {
                for x in l.max(0)..r.min(w) {
                    let at = ((y * w + x) * 4) as usize;
                    let a = if radius > 0. {
                        alpha
                            * super::pixels::rounded(
                                x as f32 + 0.5,
                                y as f32 + 0.5,
                                [l as f32, t as f32, r as f32, b as f32],
                                radius,
                            )
                    } else {
                        alpha
                    };
                    for i in 0..3 {
                        pixels[at + i] =
                            (pixels[at + i] as f32 * (1. - a) + rgb[2 - i] as f32 * a) as u8;
                    }
                }
            }
        };
        for pill in &layout.pills {
            if let Some((alpha, radius)) = plate(pill.plate) {
                fill(pill.rect, pill.paint, alpha, radius * scale);
            }
            if let Some(([x, y], r)) = pill.dot {
                fill(
                    [
                        (x - r) as i32,
                        (y - r) as i32,
                        (x + r) as i32,
                        (y + r) as i32,
                    ],
                    pill.paint,
                    1.,
                    r,
                );
            }
        }
        for tile in &layout.tiles {
            if let Some((alpha, radius)) = plate(tile.plate) {
                fill(tile.rect, tile.paint, alpha, radius * scale);
            }
        }
        for ([l, t, r, b], history, paint) in layout
            .tiles
            .iter()
            .map(|v| (v.curve, &v.history, v.paint))
            .chain(layout.bands.iter().map(|v| (v.curve, &v.history, v.paint)))
        {
            if history.is_empty() {
                continue;
            }
            for x in l..r {
                let v = history
                    [((x - l) as usize * history.len() / (r - l) as usize).min(history.len() - 1)];
                if v.is_finite() {
                    let y = b - ((b - t) as f32 * v.clamp(0., 1.)) as i32;
                    fill([x, y, x + 1, b], paint, 0.26, 0.);
                    fill([x, y, x + 1, y + 2], paint, 0.7, 0.);
                }
            }
        }
        for m in layout.meters {
            let [l, t, r, b] = m.rect;
            fill(
                [l, t, l + ((r - l) as f32 * m.share) as i32, b],
                m.paint,
                0.7,
                0.,
            );
        }
        for d in layout.dividers {
            fill(d.rect, Paint::Ink, 0.3, if d.dot { 2. * scale } else { 0. });
        }
        for run in layout.runs {
            text.draw(
                family,
                &run.text,
                run.size,
                run.value || look.font_weight >= 600,
                run.x,
                run.baseline,
                color(run.paint, light),
                &mut pixels,
                w as usize,
                h as usize,
            );
        }
        if layout.opacity < 100 {
            let ground = if light { [242, 242, 242] } else { [34, 30, 27] };
            for pixel in pixels.chunks_exact_mut(4) {
                for (channel, base) in pixel.iter_mut().zip(ground) {
                    *channel = (base as f32
                        + (*channel as f32 - base as f32) * layout.opacity as f32 / 100.)
                        .round() as u8;
                }
            }
        }
        let values = layout
            .spots
            .into_iter()
            .filter_map(|s| match s.reading {
                Target::Reading(key) => Some((key, s.rect)),
                _ => None,
            })
            .collect();
        Some(TaskbarPreview {
            width: w as u32,
            height: h as u32,
            pixels,
            values,
            seams: layout.seams,
        })
    })
}

#[test]
fn five_styles_render_distinct_previews() {
    use crate::settings::TaskbarStyle::*;
    use argus_view_logic::monitor_projection as projection;
    let mut s = crate::settings::Settings::default();
    let b = &mut s.taskbar_monitor;
    let gauges = projection::gauges(
        Some(&argus_core::Snapshot::default()),
        &b.readings(),
        false,
        &s.thresholds,
    );
    let mut groups = projection::taskbar_shown(&gauges, None, b);
    for g in &mut groups {
        g.history = vec![0.1, 0.8, 0.3];
    }
    let mut seen = std::collections::HashSet::new();
    for style in [Labels, Graphs, Curves, Capsules, Figures] {
        b.style = style;
        let d = draw(&groups, TaskbarLook::from(&*b), "sans-serif", false, 1.).unwrap();
        assert!(!d.values.is_empty());
        assert!(seen.insert(d.pixels));
    }
}

#[test]
fn panel_controls_change_layout_and_preview() {
    use argus_core::monitors::{Align, BarGraph, BarPlate, Gap, Separator, TaskbarStyle};
    let group = |label: &str, run| TaskbarGroup {
        cells: vec![bar::Cell {
            label: label.into(),
            key: label.into(),
            value: "25%".into(),
            widest: "100%".into(),
            run,
            ..Default::default()
        }],
        history: vec![0.2, 0.25],
        ..Default::default()
    };
    let groups = [group("CPU", 1), group("RAM", 2)];
    let mut look = TaskbarLook {
        style: TaskbarStyle::Curves,
        ..Default::default()
    };
    let preview = |style| {
        draw(&groups, style, "sans-serif", false, 1.)
            .unwrap()
            .pixels
    };
    let layout = |style| panel_layout(&groups, style, "sans-serif", (false, 44));
    look.plate = Some(BarPlate::None);
    let clear = preview(look);
    look.plate = Some(BarPlate::Card);
    let card = preview(look);
    assert!(card != clear);
    look.plate = Some(BarPlate::Capsule);
    assert!(card != preview(look));
    look.graph = Some(BarGraph::Bar);
    assert_eq!(layout(look).meters.len(), 2);
    look.graph = Some(BarGraph::None);
    assert!(layout(look).meters.is_empty());
    assert!(
        layout(look)
            .tiles
            .iter()
            .all(|tile| tile.history.is_empty())
    );
    look.separator = Separator::Dot;
    assert!(layout(look).dividers[0].dot);
    look.separator = Separator::Line;
    assert!(!layout(look).dividers[0].dot);
    let column = panel_layout(&groups, look, "sans-serif", (true, 48));
    assert!(column.vertical && column.width == 48 && column.height > 0);
    let width = layout(look).width;
    look.gaps.set(Gap::Edge, Some(16));
    assert!(layout(look).width > width);
    look.style = TaskbarStyle::Labels;
    look.align = Align::Left;
    let left = preview(look);
    look.align = Align::Right;
    assert!(left != preview(look));
}
