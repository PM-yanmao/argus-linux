use cosmic_text::{
    Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};

pub(super) struct Text {
    font_system: FontSystem,
    cache: SwashCache,
    buffer: Buffer,
}

impl Text {
    pub(super) fn new() -> Self {
        let mut font_system = FontSystem::new();
        let mut buffer = Buffer::new(&mut font_system, Metrics::new(14.0, 17.0));
        buffer.set_wrap(Wrap::None);
        buffer.set_size(None, None);
        Self {
            font_system,
            cache: SwashCache::new(),
            buffer,
        }
    }

    pub(super) fn width(&mut self, family: &str, text: &str, size: i32, bold: bool) -> i32 {
        if size <= 0 || text.is_empty() {
            return 0;
        }
        self.shape(family, text, size, bold);
        self.buffer
            .layout_runs()
            .map(|run| run.line_w)
            .fold(0.0_f32, f32::max)
            .ceil()
            .clamp(0.0, i32::MAX as f32) as i32
    }

    pub(super) fn draw(
        &mut self,
        family: &str,
        text: &str,
        size: i32,
        bold: bool,
        x: i32,
        baseline: i32,
        rgb: [u8; 3],
        pixels: &mut [u8],
        width: usize,
        height: usize,
    ) {
        if size <= 0 || text.is_empty() || width == 0 || height == 0 {
            return;
        }
        let Some(stride) = width.checked_mul(4) else {
            return;
        };
        let Some(needed) = stride.checked_mul(height) else {
            return;
        };
        if pixels.len() < needed {
            return;
        }

        self.shape(family, text, size, bold);

        let origin = self
            .buffer
            .layout_runs()
            .next()
            .map_or(0, |run| run.line_y.round() as i32);
        self.buffer.draw(
            &mut self.font_system,
            &mut self.cache,
            Color::rgb(rgb[0], rgb[1], rgb[2]),
            |dx, dy, w, h, c| {
                for sy in 0..h as i32 {
                    let py = baseline - origin + dy + sy;
                    if py < 0 || py as usize >= height {
                        continue;
                    }
                    for sx in 0..w as i32 {
                        let px = x + dx + sx;
                        if px < 0 || px as usize >= width {
                            continue;
                        }
                        let at = (py as usize * width + px as usize) * 4;
                        for (dst, src) in pixels[at..at + 3].iter_mut().zip([c.b(), c.g(), c.r()]) {
                            *dst = blend(*dst, src, c.a());
                        }
                    }
                }
            },
        );
    }

    fn shape(&mut self, family: &str, text: &str, size: i32, bold: bool) {
        let font_size = size as f32;
        let line_height = (font_size * 1.2).ceil().max(1.0);
        self.buffer
            .set_metrics(Metrics::new(font_size, line_height));
        let attrs = Attrs::new().family(parse_family(family)).weight(if bold {
            Weight::BOLD
        } else {
            Weight::NORMAL
        });
        self.buffer.set_text(text, &attrs, Shaping::Advanced, None);
        self.buffer.shape_until_scroll(&mut self.font_system, false);
    }
}

fn parse_family(name: &str) -> Family<'_> {
    match name.trim() {
        "" | "sans-serif" => Family::SansSerif,
        "serif" => Family::Serif,
        "monospace" => Family::Monospace,
        "cursive" => Family::Cursive,
        "fantasy" => Family::Fantasy,
        other => Family::Name(other),
    }
}

#[inline]
fn blend(dst: u8, src: u8, alpha: u8) -> u8 {
    let a = u16::from(alpha);
    ((u16::from(src) * a + u16::from(dst) * (255 - a) + 127) / 255) as u8
}
