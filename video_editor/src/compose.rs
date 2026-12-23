//! Drawing: putting one picture onto another, with colour, keying, blur and
//! transitions.
//!
//! On the CPU, and the only place pictures are combined: the preview and the
//! export both come through here, so what was seen is what is written. Work is
//! split across threads by rows, which keeps a 1080p export well ahead of the
//! encoder.

use crate::model::{Blend, ChromaKey, Grade, TransitionKind};

/// 8-bit RGBA, alpha not multiplied in.
#[derive(Clone, PartialEq, Debug)]
pub struct Frame {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
}

impl Frame {
    pub fn new(w: u32, h: u32) -> Self {
        Self { w, h, px: vec![0; (w * h * 4) as usize] }
    }

    pub fn filled(w: u32, h: u32, c: [u8; 3]) -> Self {
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..w * h {
            px.extend_from_slice(&[c[0], c[1], c[2], 255]);
        }
        Self { w, h, px }
    }

    pub fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * self.w + x) * 4) as usize;
        [self.px[i], self.px[i + 1], self.px[i + 2], self.px[i + 3]]
    }

    /// Copies `f`, which must be as tall and fit, in at column `x`.
    pub fn paste(&mut self, f: &Frame, x: u32) {
        let n = (f.w * 4) as usize;
        for y in 0..self.h.min(f.h) as usize {
            let d = (y * self.w as usize + x as usize) * 4;
            self.px[d..d + n].copy_from_slice(&f.px[y * n..(y + 1) * n]);
        }
    }

    /// Half the size, each pixel the average of four.
    fn halved(&self) -> Frame {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        let mut out = Frame::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let (x0, y0) = ((x * 2).min(self.w - 1), (y * 2).min(self.h - 1));
                let (x1, y1) = ((x0 + 1).min(self.w - 1), (y0 + 1).min(self.h - 1));
                let s = [self.at(x0, y0), self.at(x1, y0), self.at(x0, y1), self.at(x1, y1)];
                // Weighted by alpha, or the hidden colour of clear pixels
                // bleeds into the edges.
                let a: u32 = s.iter().map(|p| p[3] as u32).sum();
                let i = ((y * w + x) * 4) as usize;
                if a > 0 {
                    for c in 0..3 {
                        out.px[i + c] = (s.iter().map(|p| p[c] as u32 * p[3] as u32).sum::<u32>() / a) as u8;
                    }
                }
                out.px[i + 3] = (a / 4) as u8;
            }
        }
        out
    }
}

/// Runs `f` over the rows of `px`, given the first row number of its share.
fn by_rows(px: &mut [u8], w: u32, f: impl Fn(u32, &mut [u8]) + Sync) {
    let row = (w * 4) as usize;
    let rows = px.len() / row.max(1);
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
    // Starting a thread costs about what 20 000 pixels do.
    let n = (px.len() / 4 / 60_000).clamp(1, cores);
    if n == 1 {
        f(0, px);
        return;
    }
    let share = rows.div_ceil(n);
    std::thread::scope(|s| {
        for (i, part) in px.chunks_mut(share * row).enumerate() {
            let f = &f;
            s.spawn(move || f((i * share) as u32, part));
        }
    });
}

// ── Colour ─────────────────────────────────────────────────────────────────

/// A `.cube` colour table.
#[derive(Clone, PartialEq, Debug)]
pub struct Cube {
    size: usize,
    data: Vec<[f32; 3]>,
}

impl Cube {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut size = 0;
        let mut data = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(n) = line.strip_prefix("LUT_3D_SIZE") {
                size = n.trim().parse().map_err(|_| "bad LUT_3D_SIZE")?;
                if !(2..=128).contains(&size) {
                    return Err("a LUT must be 2 to 128 a side".into());
                }
                continue;
            }
            if line.starts_with("LUT_1D_SIZE") {
                return Err("only 3D LUTs are supported".into());
            }
            let mut v = line.split_whitespace().map(|n| n.parse::<f32>());
            if let (Some(Ok(r)), Some(Ok(g)), Some(Ok(b))) = (v.next(), v.next(), v.next()) {
                data.push([r, g, b]);
            }
        }
        if size == 0 || data.len() != size * size * size {
            return Err(format!("the LUT should have {} entries and has {}", size * size * size, data.len()));
        }
        Ok(Self { size, data })
    }

    fn sample(&self, c: [f32; 3]) -> [f32; 3] {
        let n = self.size;
        let mut lo = [0usize; 3];
        let mut f = [0f32; 3];
        for k in 0..3 {
            let x = c[k].clamp(0.0, 1.0) * (n - 1) as f32;
            lo[k] = (x as usize).min(n - 2);
            f[k] = x - lo[k] as f32;
        }
        let mut out = [0f32; 3];
        for corner in 0..8 {
            let at = [corner & 1, corner >> 1 & 1, corner >> 2 & 1];
            let mut weight = 1.0;
            for k in 0..3 {
                weight *= if at[k] == 1 { f[k] } else { 1.0 - f[k] };
            }
            if weight > 0.0 {
                // Red changes fastest in the file.
                let i = (lo[0] + at[0]) + (lo[1] + at[1]) * n + (lo[2] + at[2]) * n * n;
                for k in 0..3 {
                    out[k] += self.data[i][k] * weight;
                }
            }
        }
        out
    }
}

/// A [`Grade`] worked out into tables, so each pixel is a few lookups.
pub struct Grader<'a> {
    curves: [[f32; 256]; 3],
    /// Saturation and hue, or `None` where they change nothing.
    mix: Option<[[f32; 3]; 3]>,
    cube: Option<&'a Cube>,
}

impl<'a> Grader<'a> {
    pub fn new(g: &Grade, cube: Option<&'a Cube>) -> Option<Self> {
        let plain = Grade { lut: String::new(), ..g.clone() }.is_neutral();
        if plain && cube.is_none() {
            return None;
        }
        let gain = 2f32.powf(g.exposure);
        let warm = [1.0 + g.temperature * 0.25, 1.0 - g.tint * 0.15, 1.0 - g.temperature * 0.25];
        let magenta = [1.0 + g.tint * 0.08, 1.0, 1.0 + g.tint * 0.08];
        let slope = if g.contrast >= 0.0 { 1.0 + g.contrast * 1.5 } else { 1.0 + g.contrast };
        let mut curves = [[0f32; 256]; 3];
        for (c, curve) in curves.iter_mut().enumerate() {
            for (i, out) in curve.iter_mut().enumerate() {
                // Exposure and white balance are what a camera would have
                // done to the light, so they are done to light, not to the
                // encoded value.
                let light = (i as f32 / 255.0).powf(2.2) * gain * warm[c] * magenta[c];
                let mut v = light.max(0.0).powf(1.0 / 2.2);
                v += g.brightness * 0.5;
                v = (v - 0.5) * slope + 0.5;
                let v0 = v.clamp(0.0, 1.0);
                v += g.shadows * 0.5 * (1.0 - v0).powi(3);
                v += g.highlights * 0.5 * v0.powi(3);
                *out = v;
            }
        }
        let mix = (g.saturation != 0.0 || g.hue != 0.0).then(|| {
            const L: [f32; 3] = [0.2126, 0.7152, 0.0722];
            let s = (1.0 + g.saturation).max(0.0);
            // Turn about the grey line, then pull towards or from luma.
            let (sin, cos) = g.hue.to_radians().sin_cos();
            let (a, b) = ((1.0 - cos) / 3.0, sin / 3f32.sqrt());
            let hue = [[cos + a, a - b, a + b], [a + b, cos + a, a - b], [a - b, a + b, cos + a]];
            let mut m = [[0f32; 3]; 3];
            for col in 0..3 {
                let luma: f32 = (0..3).map(|r| L[r] * hue[r][col]).sum();
                for row in 0..3 {
                    m[row][col] = luma + (hue[row][col] - luma) * s;
                }
            }
            m
        });
        Some(Self { curves, mix, cube })
    }

    #[inline]
    fn apply(&self, c: [f32; 3]) -> [f32; 3] {
        let i = |v: f32| (v * 255.0 + 0.5) as usize & 255;
        let mut o = [self.curves[0][i(c[0])], self.curves[1][i(c[1])], self.curves[2][i(c[2])]];
        if let Some(m) = &self.mix {
            o = [
                m[0][0] * o[0] + m[0][1] * o[1] + m[0][2] * o[2],
                m[1][0] * o[0] + m[1][1] * o[1] + m[1][2] * o[2],
                m[2][0] * o[0] + m[2][1] * o[1] + m[2][2] * o[2],
            ];
        }
        let o = o.map(|v| v.clamp(0.0, 1.0));
        match self.cube {
            Some(cube) => cube.sample(o).map(|v| v.clamp(0.0, 1.0)),
            None => o,
        }
    }
}

/// Blue and red difference from grey: colour without its brightness, so one
/// tolerance covers a screen's lit and shadowed parts.
#[inline]
fn chroma(c: [f32; 3]) -> [f32; 2] {
    let y = 0.299 * c[0] + 0.587 * c[1] + 0.114 * c[2];
    [(c[2] - y) * 0.564, (c[0] - y) * 0.713]
}

struct Keyer {
    at: [f32; 2],
    tolerance: f32,
    softness: f32,
    /// The screen's strongest channel, whose cast on the subject is removed.
    main: usize,
}

impl Keyer {
    fn new(k: &ChromaKey) -> Self {
        let c = k.color.map(|v| v as f32 / 255.0);
        let main = (0..3).max_by(|a, b| c[*a].total_cmp(&c[*b])).unwrap_or(1);
        Self { at: chroma(c), tolerance: k.tolerance.max(0.0), softness: k.softness.max(0.001), main }
    }

    /// How solid a pixel stays, taking the screen's spill out of it.
    #[inline]
    fn apply(&self, c: &mut [f32; 3]) -> f32 {
        let k = chroma(*c);
        let d = ((k[0] - self.at[0]).powi(2) + (k[1] - self.at[1]).powi(2)).sqrt();
        let a = ((d - self.tolerance) / self.softness).clamp(0.0, 1.0);
        // Only near the key: far from it a green thing is meant to be green.
        let spill = 1.0 - ((d - self.tolerance) / (self.softness + 0.25)).clamp(0.0, 1.0);
        let m = self.main;
        let others = c[(m + 1) % 3].max(c[(m + 2) % 3]);
        if c[m] > others {
            c[m] += (others - c[m]) * spill;
        }
        a * a * (3.0 - 2.0 * a)
    }
}

#[inline]
fn blend(mode: Blend, d: f32, s: f32) -> f32 {
    match mode {
        Blend::Normal => s,
        Blend::Add => (d + s).min(1.0),
        Blend::Screen => 1.0 - (1.0 - d) * (1.0 - s),
        Blend::Multiply => d * s,
        Blend::Overlay => {
            if d < 0.5 {
                2.0 * d * s
            } else {
                1.0 - 2.0 * (1.0 - d) * (1.0 - s)
            }
        }
        Blend::SoftLight => (1.0 - 2.0 * s) * d * d + 2.0 * s * d,
        Blend::Darken => d.min(s),
        Blend::Lighten => d.max(s),
        Blend::Difference => (d - s).abs(),
    }
}

#[inline]
fn vignette(amount: f32, u: f32, v: f32) -> f32 {
    // 0 in the middle, 1 at the corners.
    let d = ((u - 0.5).powi(2) + (v - 0.5).powi(2)).sqrt() * std::f32::consts::SQRT_2;
    let t = ((d - 0.35) / 0.65).clamp(0.0, 1.0);
    1.0 - amount * t * t * (3.0 - 2.0 * t)
}

// ── Drawing a layer ────────────────────────────────────────────────────────

/// How a picture sits on the canvas.
#[derive(Clone, Copy, Debug)]
pub struct Place {
    /// The picture's middle, in canvas pixels.
    pub cx: f32,
    pub cy: f32,
    /// Canvas pixels per picture pixel; negative mirrors.
    pub sx: f32,
    pub sy: f32,
    /// Radians, clockwise.
    pub rot: f32,
}

pub struct Layer<'a> {
    pub src: &'a Frame,
    pub place: Place,
    pub opacity: f32,
    pub crop: [f32; 4],
    pub blend: Blend,
    pub grade: Option<Grader<'a>>,
    pub chroma: Option<ChromaKey>,
    pub vignette: f32,
}

pub fn draw(canvas: &mut Frame, layer: &Layer) {
    let mut place = layer.place;
    if layer.opacity <= 0.001 || place.sx.abs() < 1e-4 || place.sy.abs() < 1e-4 {
        return;
    }
    // Shrinking by more than half skips pixels and shimmers, so halve first.
    let mut small: Option<Frame> = None;
    while place.sx.abs().max(place.sy.abs()) < 0.5 {
        let src = small.as_ref().unwrap_or(layer.src);
        if src.w < 4 || src.h < 4 {
            break;
        }
        let half = src.halved();
        // An odd size loses its last row, so the scale is not exactly double.
        place.sx *= src.w as f32 / half.w as f32;
        place.sy *= src.h as f32 / half.h as f32;
        small = Some(half);
    }
    let src = small.as_ref().unwrap_or(layer.src);
    let (sw, sh) = (src.w as f32, src.h as f32);
    let [cl, ct, cr, cb] = layer.crop.map(|c| c.clamp(0.0, 1.0));
    // The visible part, in picture pixels.
    let (x0, y0, x1, y1) = (cl * sw, ct * sh, (1.0 - cr) * sw, (1.0 - cb) * sh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let (sin, cos) = place.rot.sin_cos();
    // Where its corners land, to touch only those rows and columns.
    let corner = |x: f32, y: f32| {
        let (u, v) = ((x - sw / 2.0) * place.sx, (y - sh / 2.0) * place.sy);
        (place.cx + u * cos - v * sin, place.cy + u * sin + v * cos)
    };
    let corners = [corner(x0, y0), corner(x1, y0), corner(x0, y1), corner(x1, y1)];
    let min = |f: fn(&(f32, f32)) -> f32| corners.iter().map(f).fold(f32::MAX, f32::min);
    let max = |f: fn(&(f32, f32)) -> f32| corners.iter().map(f).fold(f32::MIN, f32::max);
    let (w, h) = (canvas.w, canvas.h);
    let left = (min(|c| c.0) - 1.0).floor().clamp(0.0, w as f32) as u32;
    let right = (max(|c| c.0) + 1.0).ceil().clamp(0.0, w as f32) as u32;
    let top = (min(|c| c.1) - 1.0).floor().clamp(0.0, h as f32) as u32;
    let bottom = (max(|c| c.1) + 1.0).ceil().clamp(0.0, h as f32) as u32;
    if left >= right || top >= bottom {
        return;
    }

    // One pixel for one pixel, squarely placed: no in-between to work out,
    // and nothing softened. The usual case, so worth telling apart.
    let (ox, oy) = (place.cx - sw / 2.0, place.cy - sh / 2.0);
    let exact = place.rot == 0.0
        && (place.sx - 1.0).abs() < 1e-5
        && (place.sy - 1.0).abs() < 1e-5
        && (ox - ox.round()).abs() < 1e-3
        && (oy - oy.round()).abs() < 1e-3
        && layer.crop == [0.0; 4];
    let (ox, oy) = (ox.round() as i64, oy.round() as i64);

    let key = layer.chroma.as_ref().map(Keyer::new);
    let plain = key.is_none()
        && layer.grade.is_none()
        && layer.vignette == 0.0
        && layer.blend == Blend::Normal
        && layer.opacity >= 0.999;
    let row = (w * 4) as usize;
    let part = &mut canvas.px[top as usize * row..bottom as usize * row];
    by_rows(part, w, |first, rows| {
        for (r, line) in rows.chunks_exact_mut(row).enumerate() {
            let y = top + first + r as u32;
            for x in left..right {
                let (mut c, mut a, u, v);
                if exact {
                    let (px, py) = (x as i64 - ox, y as i64 - oy);
                    if px < 0 || py < 0 || px >= src.w as i64 || py >= src.h as i64 {
                        continue;
                    }
                    let i = (py as usize * src.w as usize + px as usize) * 4;
                    let p = &src.px[i..i + 4];
                    if plain && p[3] == 255 {
                        let d = x as usize * 4;
                        line[d..d + 3].copy_from_slice(&p[..3]);
                        continue;
                    }
                    c = [p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0];
                    a = p[3] as f32 / 255.0;
                    (u, v) = (px as f32 / sw, py as f32 / sh);
                } else {
                    let (dx, dy) = (x as f32 + 0.5 - place.cx, y as f32 + 0.5 - place.cy);
                    let fx = (dx * cos + dy * sin) / place.sx + sw / 2.0;
                    let fy = (dy * cos - dx * sin) / place.sy + sh / 2.0;
                    // How much of this pixel the picture covers: a smooth
                    // edge at any angle.
                    let across = ((fx - x0).min(x1 - fx) * place.sx.abs() + 0.5).clamp(0.0, 1.0);
                    let down = ((fy - y0).min(y1 - fy) * place.sy.abs() + 0.5).clamp(0.0, 1.0);
                    let cover = across * down;
                    if cover <= 0.0 {
                        continue;
                    }
                    (c, a) = sample(src, fx - 0.5, fy - 0.5);
                    a *= cover;
                    (u, v) = (fx / sw, fy / sh);
                }
                if a <= 0.0 {
                    continue;
                }
                if let Some(k) = &key {
                    a *= k.apply(&mut c);
                }
                if let Some(g) = &layer.grade {
                    c = g.apply(c);
                }
                if layer.vignette != 0.0 {
                    let f = vignette(layer.vignette, u, v);
                    c = c.map(|v| v * f);
                }
                a *= layer.opacity;
                let i = x as usize * 4;
                for k in 0..3 {
                    let d = line[i + k] as f32 / 255.0;
                    let s = blend(layer.blend, d, c[k]);
                    line[i + k] = ((d + (s - d) * a) * 255.0 + 0.5) as u8;
                }
            }
        }
    });
}

#[inline]
fn sample(src: &Frame, x: f32, y: f32) -> ([f32; 3], f32) {
    let (mx, my) = (src.w as i32 - 1, src.h as i32 - 1);
    let (bx, by) = (x.floor(), y.floor());
    let (tx, ty) = (x - bx, y - by);
    let (ix, iy) = (bx as i32, by as i32);
    let w = src.w as usize;
    let mut c = [0f32; 3];
    let mut a = 0f32;
    for (px, py, k) in [
        (ix, iy, (1.0 - tx) * (1.0 - ty)),
        (ix + 1, iy, tx * (1.0 - ty)),
        (ix, iy + 1, (1.0 - tx) * ty),
        (ix + 1, iy + 1, tx * ty),
    ] {
        let i = (py.clamp(0, my) as usize * w + px.clamp(0, mx) as usize) * 4;
        let p = &src.px[i..i + 4];
        let pa = p[3] as f32 * k;
        c[0] += p[0] as f32 * pa;
        c[1] += p[1] as f32 * pa;
        c[2] += p[2] as f32 * pa;
        a += pa;
    }
    if a <= 0.0 {
        return ([0.0; 3], 0.0);
    }
    let n = 1.0 / (a * 255.0);
    ([c[0] * n, c[1] * n, c[2] * n], (a / 255.0).min(1.0))
}

/// Grades, blurs and darkens the whole canvas, `opacity` of the way.
pub fn adjust(canvas: &mut Frame, grade: Option<Grader>, blur_px: f32, vignette_amount: f32, opacity: f32) {
    if opacity <= 0.001 {
        return;
    }
    let blurred = (blur_px >= 0.5).then(|| blur(canvas, blur_px));
    if grade.is_none() && blurred.is_none() && vignette_amount == 0.0 {
        return;
    }
    let (w, h) = (canvas.w as f32, canvas.h as f32);
    let row = (canvas.w * 4) as usize;
    by_rows(&mut canvas.px, canvas.w, |first, rows| {
        for (r, line) in rows.chunks_exact_mut(row).enumerate() {
            let y = first as usize + r;
            for (x, p) in line.chunks_exact_mut(4).enumerate() {
                let from = match &blurred {
                    Some(b) => &b.px[y * row + x * 4..y * row + x * 4 + 3],
                    None => &p[..3],
                };
                let mut c = [from[0] as f32 / 255.0, from[1] as f32 / 255.0, from[2] as f32 / 255.0];
                if let Some(g) = &grade {
                    c = g.apply(c);
                }
                if vignette_amount != 0.0 {
                    let f = vignette(vignette_amount, (x as f32 + 0.5) / w, (y as f32 + 0.5) / h);
                    c = c.map(|v| v * f);
                }
                for k in 0..3 {
                    let d = p[k] as f32 / 255.0;
                    p[k] = ((d + (c[k] - d) * opacity) * 255.0 + 0.5) as u8;
                }
            }
        }
    });
}

// ── Blur ───────────────────────────────────────────────────────────────────

/// A soft blur: three box blurs, which is within a percent of a Gaussian and
/// costs the same at any radius.
pub fn blur(src: &Frame, radius: f32) -> Frame {
    if radius < 0.5 {
        return src.clone();
    }
    // A wide blur has no detail left to lose, so do it small and stretch it.
    if radius > 8.0 && src.w > 64 && src.h > 64 {
        let half = src.halved();
        let small = blur(&half, radius / 2.0);
        let mut out = Frame::new(src.w, src.h);
        let (kx, ky) = (small.w as f32 / src.w as f32, small.h as f32 / src.h as f32);
        let row = (src.w * 4) as usize;
        by_rows(&mut out.px, src.w, |first, rows| {
            for (r, line) in rows.chunks_exact_mut(row).enumerate() {
                let fy = (first as f32 + r as f32 + 0.5) * ky - 0.5;
                for (x, p) in line.chunks_exact_mut(4).enumerate() {
                    let (c, a) = sample(&small, (x as f32 + 0.5) * kx - 0.5, fy);
                    for k in 0..3 {
                        p[k] = (c[k] * 255.0 + 0.5) as u8;
                    }
                    p[3] = (a * 255.0 + 0.5) as u8;
                }
            }
        });
        return out;
    }
    let r = ((radius * 0.6).round() as usize).max(1);
    let clear = src.px.chunks_exact(4).any(|p| p[3] != 255);
    let mut f = src.clone();
    if clear {
        for p in f.px.chunks_exact_mut(4) {
            for k in 0..3 {
                p[k] = (p[k] as u32 * p[3] as u32 / 255) as u8;
            }
        }
    }
    let w = f.w;
    for _ in 0..2 {
        // Across, turned on its side; twice puts it upright again.
        for (a, b) in [(w, f.h), (f.h, w)] {
            f = box_turned(&f.px, a, b, r);
        }
        for (a, b) in [(w, f.h), (f.h, w)] {
            f = box_turned(&f.px, a, b, r);
        }
    }
    if clear {
        for p in f.px.chunks_exact_mut(4).filter(|p| p[3] > 0) {
            for k in 0..3 {
                p[k] = (p[k] as u32 * 255 / p[3] as u32).min(255) as u8;
            }
        }
    }
    f
}

/// One box blur along the rows of a `w` by `h` picture, written with rows and
/// columns swapped, so both directions read memory in order.
fn box_turned(px: &[u8], w: u32, h: u32, r: usize) -> Frame {
    let (wu, hu) = (w as usize, h as usize);
    let mut out = Frame { w: h, h: w, px: vec![0; px.len()] };
    let n = (2 * r + 1) as u32;
    // Rows are blurred in parallel, then turned in parallel: writing down a
    // column from several threads at once is not something slices allow.
    let mut lines = vec![0u8; px.len()];
    by_rows(&mut lines, w, |first, rows| {
        for (k, line) in rows.chunks_exact_mut(wu * 4).enumerate() {
            let y = first as usize + k;
            let src = &px[y * wu * 4..(y + 1) * wu * 4];
            let at = |x: i64, c: usize| src[x.clamp(0, wu as i64 - 1) as usize * 4 + c] as u32;
            let mut sum = [0u32; 4];
            for (c, s) in sum.iter_mut().enumerate() {
                *s = (-(r as i64)..=r as i64).map(|x| at(x, c)).sum();
            }
            for x in 0..wu {
                for c in 0..4 {
                    line[x * 4 + c] = ((sum[c] + n / 2) / n) as u8;
                    sum[c] = sum[c] + at((x + r + 1) as i64, c) - at(x as i64 - r as i64, c);
                }
            }
        }
    });
    by_rows(&mut out.px, h, |first, rows| {
        for (k, line) in rows.chunks_exact_mut(hu * 4).enumerate() {
            let x = first as usize + k;
            for (y, p) in line.chunks_exact_mut(4).enumerate() {
                let i = (y * wu + x) * 4;
                p.copy_from_slice(&lines[i..i + 4]);
            }
        }
    });
    out
}

// ── Transitions ────────────────────────────────────────────────────────────

/// Mixes `b` into `a`, `p` of the way through a transition. Slides, pushes and
/// zooms also move the clips themselves; see [`transition_moves`].
pub fn transition(a: &mut Frame, b: &Frame, kind: TransitionKind, p: f32) {
    use TransitionKind as K;
    let p = p.clamp(0.0, 1.0);
    let (w, h) = (a.w as f32, a.h as f32);
    let row = (a.w * 4) as usize;
    // Wipes have a soft edge a fiftieth of the way across.
    const SOFT: f32 = 0.02;
    let edge = move |at: f32| ((p * (1.0 + SOFT) - at) / SOFT).clamp(0.0, 1.0);
    by_rows(&mut a.px, a.w, |first, rows| {
        for (r, line) in rows.chunks_exact_mut(row).enumerate() {
            let y = first as usize + r;
            let v = (y as f32 + 0.5) / h;
            let other = &b.px[y * row..(y + 1) * row];
            for (x, (d, s)) in line.chunks_exact_mut(4).zip(other.chunks_exact(4)).enumerate() {
                let u = (x as f32 + 0.5) / w;
                let m = match kind {
                    K::DipBlack | K::DipWhite => {
                        let to = if kind == K::DipBlack { 0.0 } else { 255.0 };
                        let (from, k) = if p < 0.5 { ([d[0], d[1], d[2]], p * 2.0) } else { ([s[0], s[1], s[2]], 2.0 - p * 2.0) };
                        for c in 0..3 {
                            d[c] = (from[c] as f32 + (to - from[c] as f32) * k + 0.5) as u8;
                        }
                        continue;
                    }
                    K::WipeLeft => edge(1.0 - u),
                    K::WipeRight => edge(u),
                    K::WipeUp => edge(1.0 - v),
                    K::WipeDown => edge(v),
                    K::Iris => {
                        let (dx, dy) = ((u - 0.5) * w / h, v - 0.5);
                        let far = (0.25 * (w / h).powi(2) + 0.25).sqrt();
                        edge((dx * dx + dy * dy).sqrt() / far)
                    }
                    K::Clock => {
                        let angle = ((u - 0.5) * w / h).atan2(0.5 - v);
                        edge(angle.rem_euclid(std::f32::consts::TAU) / std::f32::consts::TAU)
                    }
                    // Only the clips move; the later one is simply in front.
                    K::SlideLeft | K::SlideRight | K::SlideUp | K::SlideDown | K::PushLeft | K::PushRight => 1.0,
                    K::Dissolve | K::Zoom => p,
                };
                for c in 0..3 {
                    d[c] = (d[c] as f32 + (s[c] as f32 - d[c] as f32) * m + 0.5) as u8;
                }
            }
        }
    });
}

/// How far a transition has moved each clip: offsets as a fraction of the
/// frame, and a scale. The outgoing clip's first, then the incoming one's.
pub fn transition_moves(kind: TransitionKind, p: f32) -> [(f32, f32, f32); 2] {
    use TransitionKind as K;
    // Eased, so nothing starts or stops with a jerk.
    let e = p * p * (3.0 - 2.0 * p);
    let still = (0.0, 0.0, 1.0);
    match kind {
        K::SlideLeft => [still, (1.0 - e, 0.0, 1.0)],
        K::SlideRight => [still, (e - 1.0, 0.0, 1.0)],
        K::SlideUp => [still, (0.0, 1.0 - e, 1.0)],
        K::SlideDown => [still, (0.0, e - 1.0, 1.0)],
        K::PushLeft => [(-e, 0.0, 1.0), (1.0 - e, 0.0, 1.0)],
        K::PushRight => [(e, 0.0, 1.0), (e - 1.0, 0.0, 1.0)],
        K::Zoom => [(0.0, 0.0, 1.0 + e * 0.6), (0.0, 0.0, 0.7 + e * 0.3)],
        _ => [still, still],
    }
}

/// Whether the outgoing clip leaves the picture with the transition, rather
/// than being covered: its canvas is then the bare one behind both.
pub fn incoming_draws_over_outgoing(kind: TransitionKind) -> bool {
    use TransitionKind as K;
    matches!(kind, K::SlideLeft | K::SlideRight | K::SlideUp | K::SlideDown | K::PushLeft | K::PushRight)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(src: &Frame, cx: f32, cy: f32) -> Layer<'_> {
        Layer {
            src,
            place: Place { cx, cy, sx: 1.0, sy: 1.0, rot: 0.0 },
            opacity: 1.0,
            crop: [0.0; 4],
            blend: Blend::Normal,
            grade: None,
            chroma: None,
            vignette: 0.0,
        }
    }

    fn noise(w: u32, h: u32) -> Frame {
        let mut f = Frame::filled(w, h, [0; 3]);
        let mut s = 12345u32;
        for p in f.px.chunks_exact_mut(4) {
            for c in &mut p[..3] {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                *c = (s >> 24) as u8;
            }
        }
        f
    }

    #[test]
    fn a_picture_drawn_squarely_is_copied_exactly() {
        let src = noise(300, 220);
        let mut c = Frame::filled(300, 220, [9, 9, 9]);
        draw(&mut c, &layer(&src, 150.0, 110.0));
        assert!(c == src);
        // The long way round agrees: a crop of nothing much forces it.
        let mut c = Frame::filled(300, 220, [9, 9, 9]);
        let mut l = layer(&src, 150.0, 110.0);
        l.place.rot = 1e-9;
        draw(&mut c, &l);
        let worst = c.px.iter().zip(&src.px).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert!(worst <= 2, "{worst}");
    }

    #[test]
    fn off_the_edge_and_rotated_pictures_stay_in_bounds() {
        let src = Frame::filled(40, 20, [255, 0, 0]);
        let mut c = Frame::filled(64, 64, [0, 0, 255]);
        draw(&mut c, &layer(&src, 0.0, 0.0));
        assert_eq!(c.at(5, 5), [255, 0, 0, 255]);
        assert_eq!(c.at(25, 5), [0, 0, 255, 255]);
        draw(&mut c, &layer(&src, 500.0, -300.0));
        let mut c = Frame::filled(64, 64, [0, 0, 255]);
        let mut l = layer(&src, 32.0, 32.0);
        l.place.rot = std::f32::consts::FRAC_PI_2;
        draw(&mut c, &l);
        assert_eq!(c.at(32, 15), [255, 0, 0, 255], "now taller than wide");
        assert_eq!(c.at(15, 32), [0, 0, 255, 255]);
    }

    #[test]
    fn shrinking_averages_rather_than_skipping() {
        let mut src = Frame::filled(256, 256, [0; 3]);
        for (i, p) in src.px.chunks_exact_mut(4).enumerate() {
            let v = if (i + i / 256) % 2 == 0 { 255 } else { 0 };
            p[..3].copy_from_slice(&[v, v, v]);
        }
        let mut c = Frame::filled(64, 64, [0; 3]);
        let mut l = layer(&src, 32.0, 32.0);
        (l.place.sx, l.place.sy) = (0.2, 0.2);
        draw(&mut c, &l);
        assert!((120..=135).contains(&c.at(32, 32)[0]), "{:?}", c.at(32, 32));
    }

    #[test]
    fn crop_opacity_and_blend() {
        let src = Frame::filled(64, 64, [200, 200, 200]);
        let mut c = Frame::filled(64, 64, [100, 100, 100]);
        let mut l = layer(&src, 32.0, 32.0);
        l.crop = [0.5, 0.0, 0.0, 0.0];
        l.opacity = 0.5;
        draw(&mut c, &l);
        assert_eq!(c.at(10, 32)[0], 100);
        assert_eq!(c.at(50, 32)[0], 150);
        let mut c = Frame::filled(64, 64, [100, 100, 100]);
        let mut l = layer(&src, 32.0, 32.0);
        l.blend = Blend::Multiply;
        draw(&mut c, &l);
        assert_eq!(c.at(32, 32)[0], 78);
    }

    #[test]
    fn a_green_screen_goes_and_the_subject_stays() {
        let key = ChromaKey { color: [0, 255, 0], ..ChromaKey::default() };
        for (c, stays) in [([0, 250, 5], false), ([10, 200, 20], false), ([220, 170, 140], true), ([30, 30, 200], true), ([255, 255, 255], true)] {
            let src = Frame::filled(8, 8, c);
            let mut canvas = Frame::filled(8, 8, [9, 9, 9]);
            let mut l = layer(&src, 4.0, 4.0);
            l.chroma = Some(key);
            draw(&mut canvas, &l);
            let got = canvas.at(4, 4);
            if stays {
                assert!(got[0].abs_diff(c[0]) < 4 && got[2].abs_diff(c[2]) < 4, "{c:?} became {got:?}");
            } else {
                assert!(got[1] < 30, "{c:?} left {got:?}");
            }
        }
    }

    #[test]
    fn a_grade_does_what_it_says_and_a_neutral_one_nothing() {
        assert!(Grader::new(&Grade::default(), None).is_none());
        let on = |g: Grade, c: [u8; 3]| Grader::new(&g, None).unwrap().apply(c.map(|v| v as f32 / 255.0));
        let grey = on(Grade { saturation: -1.0, ..Grade::default() }, [200, 40, 90]);
        assert!((grey[0] - grey[1]).abs() < 1e-3 && (grey[1] - grey[2]).abs() < 1e-3);
        let warm = on(Grade { temperature: 0.5, ..Grade::default() }, [128, 128, 128]);
        assert!(warm[0] > warm[2]);
        let up = on(Grade { exposure: 1.0, ..Grade::default() }, [100, 100, 100]);
        assert!((up[0] - 0.537).abs() < 0.02, "{up:?}");
        // A third of a turn takes red to green.
        let turned = on(Grade { hue: 120.0, ..Grade::default() }, [255, 0, 0]);
        assert!(turned[1] > 0.9 && turned[0] < 0.1, "{turned:?}");
    }

    #[test]
    fn a_lut_that_changes_nothing_changes_nothing() {
        let n = 5;
        let mut text = format!("TITLE \"x\"\nLUT_3D_SIZE {n}\n");
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    text += &format!("{} {} {}\n", r as f32 / 4.0, g as f32 / 4.0, b as f32 / 4.0);
                }
            }
        }
        let cube = Cube::parse(&text).unwrap();
        for c in [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], [0.13, 0.77, 0.4]] {
            let o = cube.sample(c);
            assert!((0..3).all(|k| (o[k] - c[k]).abs() < 1e-5), "{c:?} {o:?}");
        }
        assert!(Cube::parse("LUT_3D_SIZE 4\n0 0 0").is_err());
    }

    #[test]
    fn a_blur_keeps_flat_colour_and_spreads_a_dot() {
        for r in [1.0, 4.0, 30.0] {
            let f = blur(&Frame::filled(200, 130, [80, 160, 240]), r);
            assert_eq!((f.w, f.h), (200, 130));
            assert!(f.px.chunks_exact(4).all(|p| p[0].abs_diff(80) <= 1 && p[2].abs_diff(240) <= 1 && p[3] >= 254), "radius {r}");
        }
        let mut dot = Frame::filled(61, 41, [0; 3]);
        let i = (20 * 61 + 30) * 4;
        dot.px[i..i + 3].copy_from_slice(&[255; 3]);
        let f = blur(&dot, 3.0);
        assert!(f.at(30, 20)[0] < 255 && f.at(30, 20)[0] > 0 && f.at(32, 20)[0] > 0 && f.at(30, 22)[0] > 0);
        assert_eq!(f.at(0, 0)[0], 0);
    }

    #[test]
    fn transitions_start_on_one_clip_and_end_on_the_other() {
        let (a, b) = (noise(160, 90), Frame::filled(160, 90, [10, 200, 30]));
        for &k in TransitionKind::ALL {
            let moved = incoming_draws_over_outgoing(k);
            let mut f = a.clone();
            transition(&mut f, &b, k, 0.0);
            assert!(moved || f == a, "{k:?} at the start");
            let mut f = a.clone();
            transition(&mut f, &b, k, 1.0);
            assert!(f == b, "{k:?} at the end");
            let [_, (x, y, s)] = transition_moves(k, 1.0);
            assert!(x.abs() < 1e-6 && y.abs() < 1e-6 && (s - 1.0).abs() < 1e-6, "{k:?} ends in place");
        }
    }
}
