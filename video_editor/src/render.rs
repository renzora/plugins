//! Turns "frame 1234 of this edit" into a picture.
//!
//! [`Renderer`] keeps the open decoders, still pictures, titles and LUTs. The
//! preview has one and an export has another, so exporting never fights the
//! preview over where a file is up to.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::compose::{adjust, blur, draw, incoming_draws_over_outgoing, transition, transition_moves, Cube, Frame, Grader, Layer, Place};
use crate::ffmpeg::{read_image, Tools, VideoReader};
use crate::model::*;
use crate::titles::{Fonts, Titler};

/// A media path as a real one: project-relative unless absolute.
pub fn resolve(root: Option<&Path>, path: &str) -> PathBuf {
    match root {
        Some(r) if !Path::new(path).is_absolute() => r.join(path),
        _ => PathBuf::from(path),
    }
}

/// How `resolve` would want `path` written.
pub fn relative(root: Option<&Path>, path: &Path) -> String {
    let inside = root.and_then(|r| path.strip_prefix(r).ok());
    match inside {
        Some(p) => p.to_string_lossy().replace('\\', "/"),
        None => path.to_string_lossy().into_owned(),
    }
}

struct Open {
    reader: VideoReader,
    path: PathBuf,
    used: u64,
}

struct Still {
    frame: Arc<Frame>,
    used: u64,
}

pub struct Renderer {
    tools: Tools,
    pub root: Option<PathBuf>,
    /// Slower, better scaling: for export.
    best: bool,
    titler: Titler,
    readers: HashMap<Id, Open>,
    stills: HashMap<u64, Still>,
    luts: HashMap<String, Option<Arc<Cube>>>,
    /// Counts frames rendered, to tell what has not been used for a while.
    tick: u64,
    /// What went wrong in the last frame. The frame is still drawn, without
    /// whatever failed.
    pub errors: Vec<String>,
}

fn hash_of(h: impl FnOnce(&mut std::collections::hash_map::DefaultHasher)) -> u64 {
    let mut s = std::collections::hash_map::DefaultHasher::new();
    h(&mut s);
    s.finish()
}

/// The size to decode a picture at so that it is no bigger than it will be
/// drawn: decoding 4K to show it 500 pixels wide wastes most of the work.
/// Even, and never larger than the file.
fn decode_size(m: &Media, shown_w: f32, shown_h: f32) -> (u32, u32) {
    let even = |shown: f32, own: u32| {
        let own = own.max(2);
        // Within a pixel or two of its own size, use its own size.
        let want = shown.ceil().max(2.0) as u32;
        let v = if want + 2 >= own { own } else { want };
        ((v + 1) & !1).max(2)
    };
    (even(shown_w, m.width), even(shown_h, m.height))
}

impl Renderer {
    pub fn new(tools: Tools, root: Option<PathBuf>, fonts: Fonts, best: bool) -> Self {
        Self {
            tools,
            root,
            best,
            titler: Titler::new(fonts),
            readers: HashMap::new(),
            stills: HashMap::new(),
            luts: HashMap::new(),
            tick: 0,
            errors: Vec::new(),
        }
    }

    /// Draws `frame` of the edit at `w` by `h`.
    pub fn render(&mut self, doc: &Doc, frame: i64, w: u32, h: u32) -> Frame {
        self.tick += 1;
        self.errors.clear();
        let mut canvas = Frame::filled(w, h, doc.background);
        // Bottom to top.
        for track in doc.tracks.iter().rev().filter(|t| t.kind == TrackKind::Video && !t.off) {
            let Some(i) = track.clip_at(frame) else { continue };
            let clip = &track.clips[i];
            let t = (frame - clip.start) as f64;
            let trans = clip.transition.filter(|tr| t < tr.len as f64);
            let Some(tr) = trans else {
                self.draw_clip(doc, clip, t, &mut canvas, (0.0, 0.0, 1.0));
                continue;
            };
            // The first frame already shows a little of the new clip and the
            // last a little of the old, so neither end is a frame wasted.
            let p = ((t + 1.0) / (tr.len + 1) as f64) as f32;
            let [out, into] = transition_moves(tr.kind, p);
            let bare = (!incoming_draws_over_outgoing(tr.kind)).then(|| canvas.clone());
            if let Some(prev) = track.before(i) {
                self.draw_clip(doc, prev, (frame - prev.start) as f64, &mut canvas, out);
            }
            match bare {
                None => self.draw_clip(doc, clip, t, &mut canvas, into),
                Some(mut next) => {
                    self.draw_clip(doc, clip, t, &mut next, into);
                    transition(&mut canvas, &next, tr.kind, p);
                }
            }
        }
        self.forget();
        canvas
    }

    /// Opens what the next `ahead` frames will need, so playback runs into a
    /// new clip without a hitch.
    pub fn warm(&mut self, doc: &Doc, frame: i64, ahead: i64, w: u32, h: u32) {
        for track in doc.tracks.iter().filter(|t| t.kind == TrackKind::Video && !t.off) {
            for clip in track.clips.iter().filter(|c| c.start > frame && c.start <= frame + ahead && c.enabled) {
                let Some(m) = clip.media().and_then(|id| doc.media(id)).filter(|m| m.kind == MediaKind::Video) else { continue };
                let (dw, dh) = self.media_size(doc, clip, m, w, h);
                let n = (clip.source_time(0.0, doc.fps()) * doc.fps()).round() as i64;
                if self.readers.contains_key(&clip.id) {
                    // Still wanted, though nothing has drawn it yet.
                    self.readers.entry(clip.id).and_modify(|o| o.used = self.tick);
                    continue;
                }
                self.reader(doc, clip, m, dw, dh).warm(n);
                // One a call: the caller has frames to show.
                return;
            }
        }
    }

    /// The canvas pixels a clip's picture covers at scale 1.
    fn fitted(doc: &Doc, clip: &Clip, m: &Media, w: u32, h: u32) -> (f32, f32) {
        let k = w as f32 / doc.width as f32;
        let (mw, mh) = (m.width.max(1) as f32, m.height.max(1) as f32);
        let (cw, ch) = (w as f32, h as f32);
        match clip.fit {
            Fit::Stretch => (cw, ch),
            Fit::Original => (mw * k, mh * k),
            Fit::Fit | Fit::Fill => {
                let (a, b) = (cw / mw, ch / mh);
                let s = if clip.fit == Fit::Fit { a.min(b) } else { a.max(b) };
                (mw * s, mh * s)
            }
        }
    }

    fn media_size(&self, doc: &Doc, clip: &Clip, m: &Media, w: u32, h: u32) -> (u32, u32) {
        let (fw, fh) = Self::fitted(doc, clip, m, w, h);
        // The most it ever grows to, not what it is now: a zoom would
        // otherwise reopen the file every frame.
        let big = clip.scale.max().max(0.05);
        decode_size(m, fw * big, fh * big)
    }

    fn reader(&mut self, doc: &Doc, clip: &Clip, m: &Media, w: u32, h: u32) -> &mut VideoReader {
        let path = resolve(self.root.as_deref(), &m.path);
        let tick = self.tick;
        let (tools, best) = (&self.tools, self.best);
        let make = || Open {
            reader: VideoReader::new(tools, path.clone(), m, (doc.fps_num, doc.fps_den), w, h, best),
            path: path.clone(),
            used: tick,
        };
        let open = self.readers.entry(clip.id).or_insert_with(make);
        if open.path != path || (open.reader.w, open.reader.h) != (w, h) {
            *open = make();
        }
        open.used = tick;
        &mut open.reader
    }

    /// Closes decoders nothing has asked for lately. Each is a running
    /// FFmpeg holding a whole video's decoding state.
    fn forget(&mut self) {
        let tick = self.tick;
        self.readers.retain(|_, o| tick - o.used < 60);
        while self.readers.len() > 8 {
            let Some(oldest) = self.readers.iter().min_by_key(|(_, o)| o.used).map(|(k, _)| *k) else { break };
            self.readers.remove(&oldest);
        }
        self.stills.retain(|_, s| tick - s.used < 240);
    }

    fn still(&mut self, key: u64, make: impl FnOnce(&mut Self) -> Result<Frame, String>) -> Result<Arc<Frame>, String> {
        let tick = self.tick;
        if let Some(s) = self.stills.get_mut(&key) {
            s.used = tick;
            return Ok(s.frame.clone());
        }
        let frame = Arc::new(make(self)?);
        self.stills.insert(key, Still { frame: frame.clone(), used: tick });
        Ok(frame)
    }

    fn lut(&mut self, path: &str) -> Option<Arc<Cube>> {
        if path.is_empty() {
            return None;
        }
        if let Some(c) = self.luts.get(path) {
            return c.clone();
        }
        let file = resolve(self.root.as_deref(), path);
        let cube = std::fs::read_to_string(&file).map_err(|e| e.to_string()).and_then(|t| Cube::parse(&t));
        let cube = match cube {
            Ok(c) => Some(Arc::new(c)),
            Err(e) => {
                self.errors.push(format!("{path}: {e}"));
                None
            }
        };
        self.luts.insert(path.to_string(), cube.clone());
        cube
    }

    /// Draws one clip as it is `t` frames in. `moved` is what a transition
    /// adds: an offset as a fraction of the frame, and a scale.
    fn draw_clip(&mut self, doc: &Doc, clip: &Clip, t: f64, canvas: &mut Frame, moved: (f32, f32, f32)) {
        if !clip.enabled {
            return;
        }
        let (w, h) = (canvas.w, canvas.h);
        // Output pixels per project pixel.
        let k = w as f32 / doc.width as f32;
        // Past its end (running on under a transition) a clip holds the look
        // it ended with rather than fading or animating further.
        let inside = t.min(clip.len as f64);
        let fade = if t >= clip.len as f64 { 1.0 } else { clip.fade(t + 0.5) };
        let opacity = clip.opacity.at(inside).clamp(0.0, 1.0) * fade;
        if opacity <= 0.001 {
            return;
        }
        let blur_px = clip.blur.at(inside).max(0.0) * k;
        let cube = self.lut(&clip.grade.lut);
        let grade = Grader::new(&clip.grade, cube.as_deref());

        let scale = clip.scale.at(inside).max(0.0) * moved.2;
        let (src, shown) = match &clip.content {
            Content::Adjustment => {
                adjust(canvas, grade, blur_px, clip.vignette, opacity);
                return;
            }
            Content::Solid(c) => {
                // Two pixels stretched: a flat colour needs no more. Big
                // enough to blur, which the edge handling does for free.
                (Ok(Arc::new(Frame::filled(4, 4, *c))), (w as f32, h as f32))
            }
            Content::Title(title) => {
                // Drawn at the size it is shown, so it stays sharp scaled up.
                let k = k * clip.scale.max().clamp(0.25, 4.0);
                let key = hash_of(|s| {
                    renzora::serde_json::to_string(title).unwrap_or_default().hash(s);
                    k.to_bits().hash(s);
                });
                let f = self.still(key, |r| r.titler.draw(title, k));
                let size = f.as_ref().map_or((1.0, 1.0), |f| {
                    let back = 1.0 / clip.scale.max().clamp(0.25, 4.0);
                    (f.w as f32 * back, f.h as f32 * back)
                });
                (f, size)
            }
            Content::Media(id) => {
                let Some(m) = doc.media(*id) else { return };
                let (dw, dh) = self.media_size(doc, clip, m, w, h);
                let shown = Self::fitted(doc, clip, m, w, h);
                let f = match m.kind {
                    MediaKind::Audio => return,
                    MediaKind::Image => {
                        let path = resolve(self.root.as_deref(), &m.path);
                        // The time it was saved too, so a picture redrawn in
                        // another program shows its new self.
                        let saved = std::fs::metadata(&path).and_then(|d| d.modified()).ok();
                        let key = hash_of(|s| (&path, dw, dh, saved).hash(s));
                        self.still(key, |r| read_image(&r.tools, &path, m, dw, dh))
                    }
                    MediaKind::Video => {
                        let n = (clip.source_time(t, doc.fps()) * doc.fps()).round() as i64;
                        self.reader(doc, clip, m, dw, dh).get(n)
                    }
                };
                (f, shown)
            }
        };
        let src = match src {
            Ok(f) => f,
            Err(e) => {
                self.errors.push(e);
                return;
            }
        };
        let (sx, sy) = (shown.0 / src.w as f32 * scale, shown.1 / src.h as f32 * scale);
        // Blurred at its own size, by as much as makes `blur_px` once drawn.
        let soft = (blur_px >= 0.5 && !matches!(clip.content, Content::Solid(_))).then(|| blur(&src, blur_px / sy.max(0.01)));
        let layer = Layer {
            src: soft.as_ref().unwrap_or(&src),
            place: Place {
                cx: w as f32 / 2.0 + clip.x.at(inside) * k + moved.0 * w as f32,
                cy: h as f32 / 2.0 + clip.y.at(inside) * k + moved.1 * h as f32,
                sx: if clip.flip_h { -sx } else { sx },
                sy: if clip.flip_v { -sy } else { sy },
                rot: clip.rotation.at(inside).to_radians(),
            },
            opacity,
            crop: clip.crop,
            blend: clip.blend,
            grade,
            chroma: clip.chroma,
            vignette: clip.vignette,
        };
        draw(canvas, &layer);
    }

    /// The size a clip's picture is drawn at scale 1, in project pixels, for
    /// the box the monitor draws round it.
    pub fn natural_size(&mut self, doc: &Doc, clip: &Clip) -> Option<(f32, f32)> {
        match &clip.content {
            Content::Media(id) => Some(Self::fitted(doc, clip, doc.media(*id)?, doc.width, doc.height)),
            Content::Solid(_) => Some((doc.width as f32, doc.height as f32)),
            Content::Title(t) => {
                // A quarter of the size measures as well and costs little.
                let f = self.titler.draw(t, 0.25).ok()?;
                Some((f.w as f32 * 4.0, f.h as f32 * 4.0))
            }
            Content::Adjustment => None,
        }
    }
}
