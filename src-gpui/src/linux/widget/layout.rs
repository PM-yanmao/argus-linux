//! Draw the same groups and primitives as the taskbar editor. Plasma uses
//! logical coordinates so Qt can rasterize the text at the screen's scale.
use super::super::preview;
use argus_view_logic::taskbar_layout::{Layout, Paint, Shade};
use serde_json::{Value, json};

pub(super) fn scene(layout: Layout) -> Value {
    let ink = |paint| match paint {
        Paint::Ink | Paint::Monochrome => Value::Null,
        _ => {
            let [r, g, b] = preview::color(paint, false);
            json!(format!("#{r:02x}{g:02x}{b:02x}"))
        }
    };
    let mut boxes = Vec::new();
    let mut curves = Vec::new();
    let mut rect = |bounds: [i32; 4], paint, alpha: f32, radius: f32| {
        boxes.push(json!([bounds, ink(paint), alpha, radius]));
    };
    for pill in layout.pills {
        if let Some((a, r)) = preview::plate(pill.plate) {
            rect(pill.rect, pill.paint, a, r);
        }
        if let Some(([x, y], r)) = pill.dot {
            rect(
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
    for tile in layout.tiles {
        if let Some((a, r)) = preview::plate(tile.plate) {
            rect(tile.rect, tile.paint, a, r);
        }
        if !tile.history.is_empty() {
            curves.push(json!([tile.curve, ink(tile.paint), tile.history]));
        }
    }
    for band in layout.bands {
        if !band.history.is_empty() {
            curves.push(json!([band.curve, ink(band.paint), band.history]));
        }
    }
    for meter in layout.meters {
        let [x, y, right, bottom] = meter.rect;
        rect(
            [
                x,
                y,
                x + ((right - x) as f32 * meter.share).round() as i32,
                bottom,
            ],
            meter.paint,
            0.7,
            0.,
        );
    }
    for divider in layout.dividers {
        rect(
            divider.rect,
            Paint::Ink,
            0.3,
            if divider.dot { 2. } else { 0. },
        );
    }
    let runs = layout
        .runs
        .into_iter()
        .map(|run| {
            let alpha = match run.shade {
                Shade::Full => 1.,
                Shade::Name => 0.88,
                Shade::Unit => 0.78,
            };
            json!([
                run.x,
                run.baseline,
                run.size,
                run.value,
                ink(run.paint),
                alpha,
                run.text
            ])
        })
        .collect::<Vec<_>>();
    json!({"vertical":layout.vertical,"width": layout.width,"height":layout.height,"boxes":boxes,"curves":curves,"runs":runs})
}
