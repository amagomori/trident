//! Incremental DEC Sixel decoder. Each data byte paints one six-dot column;
//! `$` rewinds the current band so a second color can paint over the first.

use crate::{Image, PlaceOptions, Terminal, colors::Rgb};

#[cfg(test)]
mod tests;

const REGISTERS: usize = 256;
const SIDE: usize = 4096;
type Pixel = [u8; 4];

fn opaque((r, g, b): Rgb) -> Pixel {
    [r, g, b, 255]
}

pub(super) struct Decoder {
    colors: [Pixel; REGISTERS],
    ink: Pixel,
    background: Pixel,
    command: u8,
    params: [u16; 5],
    param: usize,
    x: usize,
    y: usize,
    width: usize,
    height: usize,
    scale: (usize, usize),
    // Only completed bands at the original raster stride are packed. Later
    // bands grow as independent rows so widening never repacks earlier pixels.
    raster: (usize, usize),
    packed: Vec<Pixel>,
    packed_rows: usize,
    rows: Vec<Vec<Pixel>>,
    pixel_limit: usize,
    paint_budget: usize,
}

impl Decoder {
    pub(super) fn new(term: &Terminal, aspect: u16, transparent: bool) -> Self {
        let palette = &term.palette;
        let pixel_limit = (term.images.quota / 4).min(SIDE * SIDE);
        // VT340's initial color registers (RGB percentages).
        let mut colors = [[0, 0, 0, 255]; REGISTERS];
        for (slot, (r, g, b)) in colors.iter_mut().zip([
            (0, 0, 0),
            (20, 20, 80),
            (80, 13, 13),
            (20, 80, 20),
            (80, 20, 80),
            (20, 80, 80),
            (80, 80, 20),
            (53, 53, 53),
            (26, 26, 26),
            (33, 33, 60),
            (60, 26, 26),
            (33, 60, 33),
            (60, 33, 60),
            (33, 60, 60),
            (60, 60, 33),
            (80, 80, 80),
        ]) {
            *slot = rgb(r, g, b);
        }
        Self {
            colors,
            ink: opaque(palette.resolve(term.cursor.template.fg)),
            background: if transparent {
                [0; 4]
            } else {
                opaque(palette.resolve(term.cursor.template.bg))
            },
            command: 0,
            params: [0; 5],
            param: 0,
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            scale: (
                1,
                match aspect {
                    2 => 5,
                    3 | 4 => 3,
                    7..=9 => 1,
                    _ => 2,
                },
            ),
            raster: (0, 0),
            packed: Vec::new(),
            packed_rows: 0,
            rows: Vec::new(),
            pixel_limit,
            paint_budget: SIDE * SIDE * 8,
        }
    }

    pub(super) fn put(&mut self, byte: u8) -> Option<()> {
        if byte < b' ' {
            return Some(());
        }
        if self.command != 0 {
            match byte {
                b'0'..=b'9' => {
                    let p = &mut self.params[self.param];
                    *p = p.checked_mul(10)?.checked_add(u16::from(byte - b'0'))?;
                    return Some(());
                }
                b';' => {
                    self.param += 1;
                    return (self.param < self.params.len()).then_some(());
                }
                _ => {}
            }
        }
        let repeat = self.end_command()?;
        match byte {
            b'!' | b'#' | b'"' => {
                self.command = byte;
                self.params = [0; 5];
                self.param = 0;
            }
            b'$' => self.x = 0,
            b'-' => {
                self.pack_band();
                self.x = 0;
                self.y += 6;
                if self.y > SIDE + 5 {
                    return None;
                }
            }
            b'?'..=b'~' => self.paint(byte - b'?', repeat)?,
            _ => {}
        }
        Some(())
    }

    fn end_command(&mut self) -> Option<usize> {
        match std::mem::take(&mut self.command) {
            b'!' if self.param == 0 => return Some(usize::from(self.params[0]).max(1)),
            b'#' => {
                let [n, space, a, b, c] = self.params;
                let color = self.colors.get_mut(usize::from(n))?;
                match (self.param, space) {
                    (0, _) => {}
                    (4, 1) if a <= 360 && b <= 100 && c <= 100 => *color = hls(a, b, c),
                    (4, 2) if a <= 100 && b <= 100 && c <= 100 => *color = rgb(a, b, c),
                    _ => return None,
                }
                self.ink = *color;
            }
            b'"' if self.param <= 3 => {
                let [pan, pad, w, h, _] = self.params.map(usize::from);
                let (pan, pad) = (pan.max(1), pad.max(1));
                self.scale = if pan >= pad {
                    (1, (pan + pad / 2) / pad)
                } else {
                    ((pad + pan / 2) / pan, 1)
                };
                self.grow(w, h)?;
                if self.y == 0 {
                    self.raster = (w, h);
                }
            }
            0 => {}
            _ => return None,
        }
        Some(1)
    }

    fn grow(&mut self, width: usize, height: usize) -> Option<()> {
        self.width = self.width.max(width);
        self.height = self.height.max(height);
        let w = self.width.checked_mul(self.scale.0)?;
        let h = self.height.checked_mul(self.scale.1)?;
        (w <= SIDE && h <= SIDE && w * h <= self.pixel_limit).then_some(())
    }

    fn paint(&mut self, bits: u8, repeat: usize) -> Option<()> {
        let end = self.x + repeat;
        let dots = (u8::BITS - bits.leading_zeros()) as usize;
        self.grow(end, if dots == 0 { 0 } else { self.y + dots })?;
        // Repeated carriage returns can otherwise repaint a small canvas without bound.
        self.paint_budget = self
            .paint_budget
            .checked_sub(repeat * bits.count_ones() as usize)?;
        for bit in 0..dots {
            if bits & (1 << bit) == 0 {
                continue;
            }
            let y = self.y - self.packed_rows + bit;
            if self.rows.len() <= y {
                self.rows.resize_with(y + 1, Vec::new);
            }
            let row = &mut self.rows[y];
            if row.len() < end {
                row.resize(end, self.background);
            }
            row[self.x..end].fill(self.ink);
        }
        self.x = end;
        Some(())
    }

    fn pack_band(&mut self) {
        let (stride, height) = self.raster;
        if self.y != self.packed_rows
            || self.y + 6 > height
            || self.width != stride
            || self.scale != (1, 1)
            || self.rows.len() != 6
            || !self.rows.iter().all(|row| row.len() == stride)
        {
            return;
        }
        let needed = (self.y + 6) * stride;
        let cap = self.packed.capacity();
        if needed > cap {
            let raster_len = height * stride;
            let target = needed.max(cap * 2).min(raster_len);
            // ST need not follow a band advance. Leave room for the last
            // (possibly partial) band if it would otherwise grow the buffer.
            let target = if raster_len - target <= 6 * stride {
                raster_len
            } else {
                target
            };
            self.packed.reserve_exact(target - self.packed.len());
        }
        for row in self.rows.drain(..) {
            self.packed.extend_from_slice(&row);
        }
        self.packed_rows += 6;
    }

    pub(super) fn finish(mut self) -> Option<Image> {
        self.end_command()?;
        if self.width == 0 {
            return None;
        }
        self.grow(0, 1)?;
        let width = self.width * self.scale.0;
        let height = self.height * self.scale.1;
        let (mut pixels, start_row) = if self.width == self.raster.0 && self.scale == (1, 1) {
            (
                std::mem::take(&mut self.packed).into_flattened(),
                self.packed_rows,
            )
        } else {
            (Vec::new(), 0)
        };
        pixels.reserve_exact(width * height * 4 - pixels.len());
        let rows = self
            .packed
            .chunks(self.raster.0.max(1))
            .chain(self.rows.iter().map(Vec::as_slice))
            .chain(std::iter::repeat(&[][..]));
        for row in rows.take(self.height - start_row) {
            let start = pixels.len();
            for &pixel in row
                .iter()
                .chain(std::iter::repeat(&self.background))
                .take(self.width)
            {
                for _ in 0..self.scale.0 {
                    pixels.extend_from_slice(&pixel);
                }
            }
            for _ in 1..self.scale.1 {
                pixels.extend_from_within(start..start + width * 4);
            }
        }
        Some(Image {
            width: width as u32,
            height: height as u32,
            pixels,
        })
    }
}

fn rgb(r: u16, g: u16, b: u16) -> Pixel {
    let channel = |p| ((p * 255 + 50) / 100) as u8;
    [channel(r), channel(g), channel(b), 255]
}

fn hls(hue: u16, lightness: u16, saturation: u16) -> Pixel {
    // DEC hue starts at blue, not red.
    let h = f32::from((hue + 240) % 360) / 30.;
    let l = f32::from(lightness) / 100.;
    let a = f32::from(saturation) / 100. * l.min(1. - l);
    let channel = |n: f32| {
        let k = (n + h) % 12.;
        ((l - a * (k - 3.).min(9. - k).clamp(-1., 1.)) * 255.).round() as u8
    };
    [channel(0.), channel(8.), channel(4.), 255]
}

impl Terminal {
    pub(super) fn place_sixel(&mut self, image: Image) {
        let id = self.free_image_id();
        let cell = self.cell_pixels.1.max(1.);
        let rows = crate::images::span(image.height, 0, cell);
        if self.add_image(id, image).is_err() {
            return;
        }

        // If the anchor would be evicted, scroll the discarded bands first and
        // anchor only the remaining source rectangle. Keep a row for following text.
        let inside = (self.scroll_top..=self.scroll_bottom).contains(&self.cursor.row);
        let capacity = if inside {
            let history = if self.alt_active || self.scroll_top != 0 {
                0
            } else {
                self.max_scrollback
            };
            (self.scroll_bottom - self.scroll_top).saturating_add(history)
        } else {
            // The anchor is fixed outside the margins. Clip the bottom at the
            // last reachable cursor row rather than scrolling any source bands.
            let bottom = if self.cursor.row < self.scroll_top {
                self.scroll_bottom
            } else {
                self.rows - 1
            };
            bottom - self.cursor.row
        };
        let skipped = if inside {
            rows.saturating_sub(capacity.max(1))
        } else {
            0
        };
        for _ in 0..skipped {
            self.linefeed();
        }
        let opts = PlaceOptions {
            source: Some(crate::images::Rect {
                y: (skipped as f32 * cell).floor() as u32,
                height: (rows.min(capacity.max(1)) as f32 * cell).floor() as u32,
                ..Default::default()
            }),
            // On a single-row region the image and subsequent text must share a cell.
            z: if capacity == 0 { -1 } else { 0 },
            ..Default::default()
        };
        if self.place_image(id, opts).is_ok() {
            self.cursor.pending_wrap = false;
            for _ in 0..rows.min(capacity) {
                self.linefeed();
            }
        }
    }

    pub(super) fn report_graphics(&mut self, item: u16, action: u16) {
        let reply = match (item, action) {
            (1, 1 | 4) => format!("\x1b[?1;0;{REGISTERS}S"),
            (2, 1) => {
                let (w, h) = self.cell_pixels;
                let w = ((self.cols as f32 * w) as usize).min(SIDE);
                let h = ((self.rows as f32 * h) as usize).min(SIDE);
                format!("\x1b[?2;0;{w};{h}S")
            }
            (2, 4) => format!("\x1b[?2;0;{SIDE};{SIDE}S"),
            (1 | 2, _) => format!("\x1b[?{item};2S"),
            _ => format!("\x1b[?{item};1S"),
        };
        self.responses.extend_from_slice(reply.as_bytes());
    }
}
