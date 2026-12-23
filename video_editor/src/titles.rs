//! Drawing text into a picture.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ab_glyph::{Font, FontVec, Glyph, PxScale, ScaleFont};

use crate::compose::Frame;
use crate::model::{Align, Title};

/// Offered first, where the machine has them. A full list of a Windows
/// machine's fonts runs to hundreds of near-duplicates.
const KNOWN: &[(&str, &[&str])] = &[
    ("Sans", &["segoeui", "SFNS", "Helvetica", "DejaVuSans", "NotoSans-Regular", "LiberationSans-Regular", "arial"]),
    ("Sans Bold", &["segoeuib", "HelveticaNeue", "DejaVuSans-Bold", "NotoSans-Bold", "LiberationSans-Bold", "arialbd"]),
    ("Arial", &["arial", "Arial"]),
    ("Arial Bold", &["arialbd", "Arial Bold"]),
    ("Arial Black", &["ariblk", "Arial Black"]),
    ("Bahnschrift", &["bahnschrift"]),
    ("Impact", &["impact", "Impact"]),
    ("Trebuchet", &["trebuc", "Trebuchet MS"]),
    ("Verdana", &["verdana", "Verdana"]),
    ("Georgia", &["georgia", "Georgia"]),
    ("Times", &["times", "Times New Roman", "LiberationSerif-Regular", "DejaVuSerif"]),
    ("Garamond", &["GARA"]),
    ("Courier", &["cour", "Courier New", "LiberationMono-Regular", "DejaVuSansMono"]),
    ("Consolas", &["consola"]),
    ("Comic Sans", &["comic", "Comic Sans MS"]),
    ("Script", &["segoesc", "Brush Script"]),
    ("Ink Free", &["Inkfree"]),
];

fn system_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default();
    if cfg!(windows) {
        let win = std::env::var_os("WINDIR").map_or_else(|| PathBuf::from("C:/Windows"), PathBuf::from);
        vec![win.join("Fonts"), home.join("AppData/Local/Microsoft/Windows/Fonts")]
    } else if cfg!(target_os = "macos") {
        vec!["/System/Library/Fonts".into(), "/System/Library/Fonts/Supplemental".into(), "/Library/Fonts".into(), home.join("Library/Fonts")]
    } else {
        vec!["/usr/share/fonts".into(), "/usr/local/share/fonts".into(), home.join(".fonts"), home.join(".local/share/fonts")]
    }
}

fn font_files(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for p in entries.flatten().map(|e| e.path()) {
        let ext = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        match ext.as_deref() {
            Some("ttf" | "otf" | "ttc") => out.push(p),
            _ if depth > 0 && p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) => {
                font_files(&p, depth - 1, out)
            }
            _ => {}
        }
    }
}

/// The fonts a title can use, by the name it is saved under.
#[derive(Clone, Default, Debug)]
pub struct Fonts {
    pub list: Vec<(String, PathBuf)>,
}

impl Fonts {
    /// The known system fonts, then every font in the project.
    pub fn scan(project: Option<&Path>) -> Self {
        let mut files = Vec::new();
        for d in system_dirs() {
            font_files(&d, 4, &mut files);
        }
        let by_stem: HashMap<String, &PathBuf> =
            files.iter().filter_map(|p| Some((p.file_stem()?.to_string_lossy().to_ascii_lowercase(), p))).collect();
        let mut list: Vec<(String, PathBuf)> = KNOWN
            .iter()
            .filter_map(|(name, stems)| {
                let p = stems.iter().find_map(|s| by_stem.get(&s.to_ascii_lowercase()))?;
                Some((name.to_string(), p.to_path_buf()))
            })
            .collect();
        if list.is_empty() {
            // A machine with none of the usual fonts still has some font.
            list.extend(files.first().map(|p| ("Sans".to_string(), p.clone())));
        }
        if let Some(root) = project {
            let mut own = Vec::new();
            font_files(root, 5, &mut own);
            own.sort();
            for p in own {
                if let Some(stem) = p.file_stem().map(|s| s.to_string_lossy().into_owned()) {
                    if !list.iter().any(|(n, _)| *n == stem) {
                        list.push((stem, p));
                    }
                }
            }
        }
        Self { list }
    }

    pub fn index(&self, name: &str) -> usize {
        self.list.iter().position(|(n, _)| n == name).unwrap_or(0)
    }
}

/// Draws titles, keeping the fonts it has opened.
#[derive(Default)]
pub struct Titler {
    pub fonts: Fonts,
    open: HashMap<String, Arc<FontVec>>,
}

impl Titler {
    pub fn new(fonts: Fonts) -> Self {
        Self { fonts, open: HashMap::new() }
    }

    fn font(&mut self, name: &str) -> Result<Arc<FontVec>, String> {
        if let Some(f) = self.open.get(name) {
            return Ok(f.clone());
        }
        let (_, path) = self.fonts.list.get(self.fonts.index(name)).ok_or("no fonts were found for titles")?;
        let bytes = std::fs::read(path).map_err(|e| format!("cannot read the font {} ({e})", path.display()))?;
        let f = FontVec::try_from_vec_and_index(bytes, 0).map_err(|_| format!("{} is not a usable font", path.display()))?;
        let f = Arc::new(f);
        self.open.insert(name.to_string(), f.clone());
        Ok(f)
    }

    /// The title at `k` output pixels per project pixel, in a picture just big
    /// enough for it.
    pub fn draw(&mut self, t: &Title, k: f32) -> Result<Frame, String> {
        let font = self.font(&t.font)?;
        // `PxScale` is the height of a line, where a point size is the em, so
        // correct for the font's own proportions: the same number is then the
        // same size in every font.
        let em = font.units_per_em().unwrap_or(1000.0);
        let size = (t.size * k).clamp(2.0, 2000.0);
        let scaled = font.as_scaled(PxScale::from(size * font.height_unscaled() / em));
        let line_h = size * t.line_spacing.clamp(0.5, 4.0);
        let outline = (t.outline * k).max(0.0);
        let shadow = if t.shadow > 0.0 { size * 0.05 } else { 0.0 };
        let pad = (outline + shadow * 2.5 + size * 0.2).ceil();

        // Lay the lines out from zero, then shift them for alignment.
        let mut lines: Vec<(Vec<Glyph>, f32)> = Vec::new();
        for text in t.text.lines() {
            let mut x = 0.0;
            let mut last = None;
            let mut glyphs = Vec::new();
            for c in text.chars().filter(|c| !c.is_control()) {
                let id = font.glyph_id(c);
                if let Some(l) = last {
                    x += scaled.kern(l, id);
                }
                last = Some(id);
                glyphs.push(id.with_scale_and_position(scaled.scale(), ab_glyph::point(x, 0.0)));
                x += scaled.h_advance(id);
            }
            lines.push((glyphs, x));
        }
        let widest = lines.iter().map(|l| l.1).fold(1.0, f32::max);
        let w = (widest + pad * 2.0).ceil().clamp(1.0, 8192.0) as u32;
        let text_h = scaled.ascent() - scaled.descent() + line_h * (lines.len().max(1) - 1) as f32;
        let h = (text_h + pad * 2.0).ceil().clamp(1.0, 8192.0) as u32;

        // How much of each pixel the letters cover.
        let mut cover = vec![0f32; (w * h) as usize];
        for (n, (glyphs, width)) in lines.into_iter().enumerate() {
            let left = pad
                + match t.align {
                    Align::Left => 0.0,
                    Align::Center => (widest - width) / 2.0,
                    Align::Right => widest - width,
                };
            let base = pad + scaled.ascent() + n as f32 * line_h;
            for mut g in glyphs {
                g.position.x += left;
                g.position.y += base;
                let Some(o) = font.outline_glyph(g) else { continue };
                let b = o.px_bounds();
                o.draw(|x, y, c| {
                    let (x, y) = (b.min.x as i32 + x as i32, b.min.y as i32 + y as i32);
                    if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h {
                        let p = &mut cover[(y as u32 * w + x as u32) as usize];
                        *p = (*p + c).min(1.0);
                    }
                });
            }
        }

        let mut out = Frame::new(w, h);
        if t.box_opacity > 0.0 {
            for p in out.px.chunks_exact_mut(4) {
                p[..3].copy_from_slice(&t.box_color);
                p[3] = (t.box_opacity.min(1.0) * 255.0) as u8;
            }
        }
        if t.shadow > 0.0 {
            let soft = soften(&cover, w, h, (shadow * 0.8).max(1.0) as usize);
            let by = shadow.round() as i32;
            lay(&mut out, [0, 0, 0], |x, y| at(&soft, w, h, x - by, y - by) * t.shadow.min(1.0));
        }
        if outline > 0.1 {
            let fat = fatten(&cover, w, h, outline);
            lay(&mut out, t.outline_color, |x, y| at(&fat, w, h, x, y));
        }
        lay(&mut out, t.color, |x, y| at(&cover, w, h, x, y));
        Ok(out)
    }
}

fn at(m: &[f32], w: u32, h: u32, x: i32, y: i32) -> f32 {
    if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 {
        return 0.0;
    }
    m[(y as u32 * w + x as u32) as usize]
}

/// Paints a colour over the picture as solidly as `cover` says.
fn lay(f: &mut Frame, c: [u8; 3], cover: impl Fn(i32, i32) -> f32) {
    let w = f.w as usize;
    for (i, p) in f.px.chunks_exact_mut(4).enumerate() {
        let a = cover((i % w) as i32, (i / w) as i32);
        if a <= 0.0 {
            continue;
        }
        let under = p[3] as f32 / 255.0;
        let out = a + under * (1.0 - a);
        for k in 0..3 {
            p[k] = ((c[k] as f32 * a + p[k] as f32 * under * (1.0 - a)) / out + 0.5) as u8;
        }
        p[3] = (out * 255.0 + 0.5) as u8;
    }
}

fn soften(m: &[f32], w: u32, h: u32, r: usize) -> Vec<f32> {
    let (w, h, r) = (w as i32, h as i32, r as i32);
    let n = (2 * r + 1) as f32;
    let pass = |m: &[f32], dx: i32, dy: i32| -> Vec<f32> {
        let mut out = vec![0f32; m.len()];
        let (lines, len) = if dx == 1 { (h, w) } else { (w, h) };
        for l in 0..lines {
            let get = |i: i32| if i < 0 || i >= len { 0.0 } else { m[if dx == 1 { l * w + i } else { i * w + l } as usize] };
            let mut sum: f32 = (-r..=r).map(get).sum();
            for i in 0..len {
                out[(if dx == 1 { l * w + i } else { i * w + l }) as usize] = (sum / n).max(0.0);
                sum += get(i + r + 1) - get(i - r);
            }
        }
        let _ = dy;
        out
    };
    let once = pass(&pass(m, 1, 0), 0, 1);
    pass(&pass(&once, 1, 0), 0, 1)
}

/// Grows the letters by `r` pixels with a smooth edge.
fn fatten(m: &[f32], w: u32, h: u32, r: f32) -> Vec<f32> {
    // Every offset within the radius, with how much it still counts.
    let n = r.ceil() as i32;
    let mut ring = Vec::new();
    for dy in -n..=n {
        for dx in -n..=n {
            let k = (r + 0.5 - ((dx * dx + dy * dy) as f32).sqrt()).clamp(0.0, 1.0);
            if k > 0.0 {
                ring.push((dx, dy, k));
            }
        }
    }
    let mut out = vec![0f32; m.len()];
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let c = at(m, w, h, x, y);
            if c <= 0.0 {
                continue;
            }
            // The inside of a letter is already covered by its edges' rings,
            // so only edges need stamping.
            let inside = c >= 1.0 && [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().all(|(a, b)| at(m, w, h, x + a, y + b) >= 1.0);
            if inside {
                out[(y as u32 * w + x as u32) as usize] = 1.0;
                continue;
            }
            for &(dx, dy, k) in &ring {
                let (px, py) = (x + dx, y + dy);
                if px >= 0 && py >= 0 && px < w as i32 && py < h as i32 {
                    let o = &mut out[(py as u32 * w + px as u32) as usize];
                    *o = o.max(c * k);
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_draws_letters_in_its_colour() {
        let fonts = Fonts::scan(None);
        assert!(!fonts.list.is_empty(), "no fonts on this machine");
        let mut t = Titler::new(fonts);
        let title = Title { text: "Hello\nthere, Renzora".into(), color: [250, 20, 20], outline: 6.0, outline_color: [0, 0, 250], ..Title::default() };
        let f = t.draw(&title, 1.0).unwrap();
        assert!(f.w > 400 && f.h > 180, "{}x{}", f.w, f.h);
        let near = |c: [u8; 3]| f.px.chunks_exact(4).filter(|p| p[3] > 250 && (0..3).all(|k| p[k].abs_diff(c[k]) < 4)).count();
        assert!(near([250, 20, 20]) > 1000 && near([0, 0, 250]) > 500);
        assert_eq!(f.at(0, 0)[3], 0);
        // Half the scale is half the size.
        let g = t.draw(&title, 0.5).unwrap();
        assert!((g.w as f32 / f.w as f32 - 0.5).abs() < 0.05);
        // Nothing typed is a clear picture rather than a failure.
        assert!(t.draw(&Title { text: String::new(), ..title }, 1.0).unwrap().px.chunks_exact(4).all(|p| p[3] == 0));
    }
}
