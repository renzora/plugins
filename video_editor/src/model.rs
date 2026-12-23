//! The edit: media, tracks, clips, and every operation on them.
//!
//! Timeline positions are whole frames at the project's frame rate, so two
//! clips that meet really meet; positions inside a source file are seconds,
//! since a source has a frame rate of its own.
//!
//! Tracks are listed top to bottom as the timeline shows them: video tracks
//! first, the topmost drawn over the ones below it, then audio tracks. Clips in
//! a track never overlap and are kept in order of time.

use renzora::serde::{Deserialize, Serialize};

pub type Id = u64;

/// Written to files, so a later version can tell what it is reading.
pub const VERSION: u32 = 1;

// ── Animated values ────────────────────────────────────────────────────────

/// How a key leads into the next one.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "renzora::serde")]
pub enum Ease {
    Linear,
    #[default]
    Smooth,
    Hold,
}

#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(crate = "renzora::serde")]
pub struct Key {
    /// Frames from the start of the clip.
    pub t: i64,
    pub v: f32,
    #[serde(default)]
    pub ease: Ease,
}

/// A value that can be keyframed. Without keys it is just `value`.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "renzora::serde")]
pub struct Param {
    pub value: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<Key>,
}

impl Param {
    pub fn new(value: f32) -> Self {
        Self { value, keys: Vec::new() }
    }

    pub fn animated(&self) -> bool {
        !self.keys.is_empty()
    }

    pub fn at(&self, t: f64) -> f32 {
        let Some(first) = self.keys.first() else { return self.value };
        if t <= first.t as f64 {
            return first.v;
        }
        for w in self.keys.windows(2) {
            let (a, b) = (w[0], w[1]);
            if t < b.t as f64 {
                let p = ((t - a.t as f64) / (b.t - a.t).max(1) as f64) as f32;
                let p = match a.ease {
                    Ease::Linear => p,
                    Ease::Smooth => p * p * (3.0 - 2.0 * p),
                    Ease::Hold => 0.0,
                };
                return a.v + (b.v - a.v) * p;
            }
        }
        self.keys[self.keys.len() - 1].v
    }

    /// Sets the value: on the key at `t` if animated, else everywhere.
    pub fn set(&mut self, t: i64, v: f32) {
        if self.animated() {
            self.set_key(t, v);
        } else {
            self.value = v;
        }
    }

    pub fn set_key(&mut self, t: i64, v: f32) {
        match self.keys.binary_search_by_key(&t, |k| k.t) {
            Ok(i) => self.keys[i].v = v,
            Err(i) => {
                let ease = i.checked_sub(1).map_or(Ease::Smooth, |p| self.keys[p].ease);
                self.keys.insert(i, Key { t, v, ease });
            }
        }
    }

    pub fn key_at(&self, t: i64) -> Option<usize> {
        self.keys.binary_search_by_key(&t, |k| k.t).ok()
    }

    /// Adds a key holding the current value, or removes the one there. The
    /// last key removed leaves its value behind, so nothing jumps.
    pub fn toggle_key(&mut self, t: i64) {
        match self.key_at(t) {
            Some(i) => {
                let k = self.keys.remove(i);
                if self.keys.is_empty() {
                    self.value = k.v;
                }
            }
            None => {
                let v = self.at(t as f64);
                self.set_key(t, v);
            }
        }
    }

    /// The largest value it ever takes.
    pub fn max(&self) -> f32 {
        if self.keys.is_empty() {
            return self.value;
        }
        self.keys.iter().map(|k| k.v).fold(f32::MIN, f32::max)
    }

    /// Moves every key by `by` frames, for a clip whose start moved under it.
    fn shift(&mut self, by: i64) {
        for k in &mut self.keys {
            k.t += by;
        }
    }

    /// The two halves of the curve either side of `t`, each meeting the cut
    /// with the value the whole had there.
    fn split(&self, t: i64) -> (Param, Param) {
        if !self.animated() {
            return (self.clone(), self.clone());
        }
        let v = self.at(t as f64);
        let mut a = self.clone();
        a.set_key(t, v);
        let mut b = a.clone();
        a.keys.retain(|k| k.t <= t);
        b.keys.retain(|k| k.t >= t);
        b.shift(-t);
        (a, b)
    }
}

// ── Looks ──────────────────────────────────────────────────────────────────

/// Colour adjustments. All zero is untouched.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "renzora::serde", default)]
pub struct Grade {
    /// Stops.
    pub exposure: f32,
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    /// Degrees.
    pub hue: f32,
    pub temperature: f32,
    pub tint: f32,
    pub shadows: f32,
    pub highlights: f32,
    /// A `.cube` file, project-relative or absolute; empty for none.
    pub lut: String,
}

impl Grade {
    pub fn is_neutral(&self) -> bool {
        *self == Grade::default()
    }
}

/// Ready-made grades, offered in the Effects panel.
pub fn looks() -> Vec<(&'static str, Grade)> {
    let g = Grade::default;
    vec![
        ("None", g()),
        ("Punchy", Grade { contrast: 0.22, saturation: 0.28, ..g() }),
        ("Warm", Grade { temperature: 0.35, saturation: 0.08, ..g() }),
        ("Cool", Grade { temperature: -0.35, contrast: 0.05, ..g() }),
        ("Golden hour", Grade { temperature: 0.5, tint: 0.08, highlights: 0.12, contrast: 0.1, ..g() }),
        ("Night", Grade { exposure: -0.9, temperature: -0.45, saturation: -0.3, contrast: 0.15, ..g() }),
        ("Faded film", Grade { contrast: -0.2, shadows: 0.25, saturation: -0.22, temperature: 0.12, ..g() }),
        ("Bleach", Grade { contrast: 0.45, saturation: -0.55, highlights: 0.1, ..g() }),
        ("Black and white", Grade { saturation: -1.0, contrast: 0.15, ..g() }),
        ("Noir", Grade { saturation: -1.0, contrast: 0.6, shadows: -0.2, ..g() }),
    ]
}

/// Makes one colour of a clip see-through: a green or blue screen.
#[derive(Clone, Copy, PartialEq, Debug, Serialize, Deserialize)]
#[serde(crate = "renzora::serde", default)]
pub struct ChromaKey {
    pub color: [u8; 3],
    pub tolerance: f32,
    pub softness: f32,
}

impl Default for ChromaKey {
    fn default() -> Self {
        Self { color: [0, 200, 60], tolerance: 0.22, softness: 0.12 }
    }
}

macro_rules! named_enum {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident => $label:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
        #[serde(crate = "renzora::serde")]
        pub enum $name { $($(#[$vm])* $v),* }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),*];
            pub fn name(self) -> &'static str {
                match self { $($name::$v => $label),* }
            }
            pub fn names() -> Vec<&'static str> {
                Self::ALL.iter().map(|v| v.name()).collect()
            }
            pub fn index(self) -> usize {
                Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
            }
            pub fn from_index(i: usize) -> Self {
                Self::ALL.get(i).copied().unwrap_or_default()
            }
        }
    };
}

named_enum!(Blend {
    #[default]
    Normal => "Normal",
    Add => "Add",
    Screen => "Screen",
    Multiply => "Multiply",
    Overlay => "Overlay",
    SoftLight => "Soft light",
    Darken => "Darken",
    Lighten => "Lighten",
    Difference => "Difference",
});

named_enum!(Fit {
    /// All of it shows, with bars where the shapes differ.
    #[default]
    Fit => "Fit",
    /// Covers the whole frame, losing the edges.
    Fill => "Fill",
    Stretch => "Stretch",
    /// Its own size in pixels.
    Original => "Original size",
});

named_enum!(TransitionKind {
    #[default]
    Dissolve => "Dissolve",
    DipBlack => "Dip to black",
    DipWhite => "Dip to white",
    WipeLeft => "Wipe left",
    WipeRight => "Wipe right",
    WipeUp => "Wipe up",
    WipeDown => "Wipe down",
    Iris => "Iris",
    Clock => "Clock wipe",
    SlideLeft => "Slide left",
    SlideRight => "Slide right",
    SlideUp => "Slide up",
    SlideDown => "Slide down",
    PushLeft => "Push left",
    PushRight => "Push right",
    Zoom => "Zoom",
});

/// How a clip comes in over whatever was before it on its track. It plays over
/// the clip's own first frames, while the clip before keeps running past its
/// cut (or holds its last frame, if the file has no more).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(crate = "renzora::serde")]
pub struct Transition {
    pub kind: TransitionKind,
    /// Frames.
    pub len: i64,
}

named_enum!(Align {
    Left => "Left",
    #[default]
    Center => "Centre",
    Right => "Right",
});

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(crate = "renzora::serde", default)]
pub struct Title {
    pub text: String,
    /// A font's file name without its extension, or a path in the project.
    /// Empty picks the machine's plain sans.
    pub font: String,
    /// Pixels at the project's own resolution.
    pub size: f32,
    pub color: [u8; 3],
    pub align: Align,
    pub line_spacing: f32,
    pub outline: f32,
    pub outline_color: [u8; 3],
    pub shadow: f32,
    /// How solid the box behind the text is; 0 for none.
    pub box_opacity: f32,
    pub box_color: [u8; 3],
}

impl Default for Title {
    fn default() -> Self {
        Self {
            text: "Title".into(),
            font: String::new(),
            size: 96.0,
            color: [255, 255, 255],
            align: Align::Center,
            line_spacing: 1.15,
            outline: 0.0,
            outline_color: [0, 0, 0],
            shadow: 0.5,
            box_opacity: 0.0,
            box_color: [0, 0, 0],
        }
    }
}

// ── Media, clips, tracks ───────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "renzora::serde")]
pub enum MediaKind {
    #[default]
    Video,
    Audio,
    Image,
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "renzora::serde", default)]
pub struct Media {
    pub id: Id,
    /// Relative to the project with forward slashes when inside it, so the
    /// project folder can move; absolute otherwise.
    pub path: String,
    pub name: String,
    pub kind: MediaKind,
    /// Seconds; 0 for an image.
    pub duration: f64,
    /// As shown, after any rotation the file asks for.
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_audio: bool,
    /// The file does not say which YUV matrix it uses and is HD, where every
    /// player assumes BT.709 and FFmpeg's scaler assumes BT.601. Without this
    /// its reds and greens shift slightly.
    pub assume_bt709: bool,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(crate = "renzora::serde")]
pub enum Content {
    Media(Id),
    Title(Title),
    Solid([u8; 3]),
    /// Nothing of its own: grades and blurs everything beneath it.
    Adjustment,
}

impl Default for Content {
    fn default() -> Self {
        Content::Solid([0, 0, 0])
    }
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(crate = "renzora::serde", default)]
pub struct Clip {
    pub id: Id,
    pub name: String,
    pub content: Content,
    pub start: i64,
    pub len: i64,
    /// The earliest second of the source used, whichever way it plays.
    pub source_in: f64,
    pub speed: f64,
    pub reverse: bool,
    pub enabled: bool,
    /// Clips sharing a non-zero link select, move and cut together: a
    /// video's picture and its sound.
    pub link: Id,

    /// Offset from the middle of the frame, in project pixels.
    pub x: Param,
    pub y: Param,
    pub scale: Param,
    /// Degrees, clockwise.
    pub rotation: Param,
    pub opacity: Param,
    pub fit: Fit,
    pub flip_h: bool,
    pub flip_v: bool,
    /// Left, top, right, bottom, each a fraction of the picture.
    pub crop: [f32; 4],
    pub blend: Blend,

    pub grade: Grade,
    /// Project pixels.
    pub blur: Param,
    pub vignette: f32,
    pub chroma: Option<ChromaKey>,

    pub volume: Param,
    /// -1 left, 1 right.
    pub pan: f32,

    /// Frames.
    pub fade_in: i64,
    pub fade_out: i64,
    pub transition: Option<Transition>,
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            content: Content::default(),
            start: 0,
            len: 1,
            source_in: 0.0,
            speed: 1.0,
            reverse: false,
            enabled: true,
            link: 0,
            x: Param::new(0.0),
            y: Param::new(0.0),
            scale: Param::new(1.0),
            rotation: Param::new(0.0),
            opacity: Param::new(1.0),
            fit: Fit::Fit,
            flip_h: false,
            flip_v: false,
            crop: [0.0; 4],
            blend: Blend::Normal,
            grade: Grade::default(),
            blur: Param::new(0.0),
            vignette: 0.0,
            chroma: None,
            volume: Param::new(1.0),
            pan: 0.0,
            fade_in: 0,
            fade_out: 0,
            transition: None,
        }
    }
}

/// The clip values that can be keyframed, so the panel and the timeline can
/// treat them alike.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Prop {
    X,
    Y,
    Scale,
    Rotation,
    Opacity,
    Blur,
    Volume,
}

impl Prop {
    pub const ALL: [Prop; 7] = [Prop::X, Prop::Y, Prop::Scale, Prop::Rotation, Prop::Opacity, Prop::Blur, Prop::Volume];
}

impl Clip {
    pub fn end(&self) -> i64 {
        self.start + self.len
    }

    pub fn contains(&self, frame: i64) -> bool {
        frame >= self.start && frame < self.end()
    }

    pub fn media(&self) -> Option<Id> {
        match self.content {
            Content::Media(id) => Some(id),
            _ => None,
        }
    }

    pub fn param(&self, p: Prop) -> &Param {
        match p {
            Prop::X => &self.x,
            Prop::Y => &self.y,
            Prop::Scale => &self.scale,
            Prop::Rotation => &self.rotation,
            Prop::Opacity => &self.opacity,
            Prop::Blur => &self.blur,
            Prop::Volume => &self.volume,
        }
    }

    pub fn param_mut(&mut self, p: Prop) -> &mut Param {
        match p {
            Prop::X => &mut self.x,
            Prop::Y => &mut self.y,
            Prop::Scale => &mut self.scale,
            Prop::Rotation => &mut self.rotation,
            Prop::Opacity => &mut self.opacity,
            Prop::Blur => &mut self.blur,
            Prop::Volume => &mut self.volume,
        }
    }

    /// The second of the source shown `t` frames into the clip. `t` may run
    /// past the end, for the clip before a transition.
    pub fn source_time(&self, t: f64, fps: f64) -> f64 {
        let along = if self.reverse { (self.len - 1) as f64 - t } else { t };
        self.source_in + along / fps * self.speed
    }

    /// How far in or out the clip's fades have it, `t` frames in.
    pub fn fade(&self, t: f64) -> f32 {
        let mut f = 1.0f64;
        if self.fade_in > 0 {
            f = f.min(t / self.fade_in as f64);
        }
        if self.fade_out > 0 {
            f = f.min((self.len as f64 - t) / self.fade_out as f64);
        }
        f.clamp(0.0, 1.0) as f32
    }

    /// Whether it draws anything but its plain self, which the timeline marks.
    pub fn has_effects(&self) -> bool {
        !self.grade.is_neutral()
            || self.blur.animated()
            || self.blur.value != 0.0
            || self.vignette != 0.0
            || self.chroma.is_some()
            || self.blend != Blend::Normal
    }

    /// Takes `n` frames off the front (or gives them back, if negative)
    /// without moving what the rest of the clip shows.
    fn cut_front(&mut self, n: i64, fps: f64) {
        if !self.reverse {
            self.source_in = (self.source_in + n as f64 / fps * self.speed).max(0.0);
        }
        self.start += n;
        self.len -= n;
        for p in Prop::ALL {
            self.param_mut(p).shift(-n);
        }
    }

    fn cut_back(&mut self, n: i64, fps: f64) {
        if self.reverse {
            self.source_in = (self.source_in + n as f64 / fps * self.speed).max(0.0);
        }
        self.len -= n;
    }

    fn tidy(&mut self) {
        self.fade_in = self.fade_in.clamp(0, self.len);
        self.fade_out = self.fade_out.clamp(0, self.len - self.fade_in);
        if let Some(t) = &mut self.transition {
            t.len = t.len.clamp(1, self.len.max(1));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "renzora::serde")]
pub enum TrackKind {
    #[default]
    Video,
    Audio,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(crate = "renzora::serde", default)]
pub struct Track {
    pub id: Id,
    pub kind: TrackKind,
    pub name: String,
    /// Hidden for video, muted for audio.
    pub off: bool,
    pub solo: bool,
    pub locked: bool,
    pub volume: f32,
    pub clips: Vec<Clip>,
}

impl Default for Track {
    fn default() -> Self {
        Self {
            id: 0,
            kind: TrackKind::Video,
            name: String::new(),
            off: false,
            solo: false,
            locked: false,
            volume: 1.0,
            clips: Vec::new(),
        }
    }
}

impl Track {
    pub fn clip_at(&self, frame: i64) -> Option<usize> {
        let i = self.clips.partition_point(|c| c.end() <= frame);
        self.clips.get(i).filter(|c| c.contains(frame)).map(|_| i)
    }

    /// The clip that ends exactly where clip `i` starts.
    pub fn before(&self, i: usize) -> Option<&Clip> {
        let p = self.clips.get(i.checked_sub(1)?)?;
        (p.end() == self.clips[i].start).then_some(p)
    }

    pub fn end(&self) -> i64 {
        self.clips.last().map_or(0, Clip::end)
    }

    fn sort(&mut self) {
        self.clips.sort_by_key(|c| c.start);
    }
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
#[serde(crate = "renzora::serde", default)]
pub struct Marker {
    pub frame: i64,
    pub name: String,
}

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
#[serde(crate = "renzora::serde", default)]
pub struct Doc {
    pub version: u32,
    pub width: u32,
    pub height: u32,
    /// Frame rate as a fraction, so 29.97 is exactly 30000/1001 and sound
    /// does not drift from picture over an hour.
    pub fps_num: u32,
    pub fps_den: u32,
    pub background: [u8; 3],
    pub media: Vec<Media>,
    pub tracks: Vec<Track>,
    pub markers: Vec<Marker>,
    /// The in and out points, for looping a part and exporting only it.
    pub range: Option<(i64, i64)>,
    pub next_id: Id,
}

impl Default for Doc {
    fn default() -> Self {
        Self::new(1920, 1080, 30, 1)
    }
}

/// Where a new clip goes: over what is there, or pushing it along.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Place {
    Overwrite,
    Insert,
}

impl Doc {
    pub fn new(width: u32, height: u32, fps_num: u32, fps_den: u32) -> Self {
        let mut d = Self {
            version: VERSION,
            width,
            height,
            fps_num,
            fps_den,
            background: [0, 0, 0],
            media: Vec::new(),
            tracks: Vec::new(),
            markers: Vec::new(),
            range: None,
            next_id: 1,
        };
        d.add_track(TrackKind::Video);
        d.add_track(TrackKind::Video);
        d.add_track(TrackKind::Audio);
        d.add_track(TrackKind::Audio);
        d
    }

    pub fn fps(&self) -> f64 {
        self.fps_num.max(1) as f64 / self.fps_den.max(1) as f64
    }

    pub fn seconds(&self, frame: i64) -> f64 {
        frame as f64 / self.fps()
    }

    pub fn frames(&self, seconds: f64) -> i64 {
        (seconds * self.fps()).round() as i64
    }

    pub fn new_id(&mut self) -> Id {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// The end of the last clip.
    pub fn duration(&self) -> i64 {
        self.tracks.iter().map(Track::end).max().unwrap_or(0)
    }

    pub fn media(&self, id: Id) -> Option<&Media> {
        self.media.iter().find(|m| m.id == id)
    }

    pub fn clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks.iter().flat_map(|t| t.clips.iter())
    }

    pub fn locate(&self, id: Id) -> Option<(usize, usize)> {
        self.tracks.iter().enumerate().find_map(|(t, tr)| Some((t, tr.clips.iter().position(|c| c.id == id)?)))
    }

    pub fn clip(&self, id: Id) -> Option<&Clip> {
        self.locate(id).map(|(t, i)| &self.tracks[t].clips[i])
    }

    pub fn clip_mut(&mut self, id: Id) -> Option<&mut Clip> {
        self.locate(id).map(|(t, i)| &mut self.tracks[t].clips[i])
    }

    pub fn locked(&self, id: Id) -> bool {
        self.locate(id).is_some_and(|(t, _)| self.tracks[t].locked)
    }

    /// `ids` and everything linked to any of them.
    pub fn with_linked(&self, ids: &[Id]) -> Vec<Id> {
        let links: Vec<Id> = ids.iter().filter_map(|i| self.clip(*i)).map(|c| c.link).filter(|l| *l != 0).collect();
        self.clips().filter(|c| ids.contains(&c.id) || links.contains(&c.link)).map(|c| c.id).collect()
    }

    /// Whether a track is heard: not muted, and soloed if any is.
    pub fn audible(&self, track: usize) -> bool {
        let t = &self.tracks[track];
        let any_solo = self.tracks.iter().any(|t| t.kind == TrackKind::Audio && t.solo);
        !t.off && (!any_solo || t.solo)
    }

    /// How many frames a clip could be, from its `source_in` to the end of
    /// its file. `None` for one that can be any length.
    fn available(&self, c: &Clip) -> Option<i64> {
        let m = self.media(c.media()?)?;
        if m.kind == MediaKind::Image {
            return None;
        }
        Some((((m.duration - c.source_in) / c.speed.max(0.01) * self.fps()) + 1e-6).floor().max(1.0) as i64)
    }

    // ── Tracks ─────────────────────────────────────────────────────────────

    /// New video tracks go on top, new audio tracks at the bottom.
    pub fn add_track(&mut self, kind: TrackKind) -> usize {
        let id = self.new_id();
        let n = self.tracks.iter().filter(|t| t.kind == kind).count() + 1;
        let name = format!("{} {n}", if kind == TrackKind::Video { "Video" } else { "Audio" });
        let t = Track { id, kind, name, ..Track::default() };
        if kind == TrackKind::Video {
            self.tracks.insert(0, t);
            0
        } else {
            self.tracks.push(t);
            self.tracks.len() - 1
        }
    }

    /// Removes a track, unless it is the last of its kind.
    pub fn remove_track(&mut self, i: usize) -> bool {
        let Some(kind) = self.tracks.get(i).map(|t| t.kind) else { return false };
        if self.tracks.iter().filter(|t| t.kind == kind).count() < 2 {
            return false;
        }
        self.tracks.remove(i);
        true
    }

    /// Swaps a track with its neighbour of the same kind.
    pub fn move_track(&mut self, i: usize, up: bool) -> bool {
        let j = if up { i.checked_sub(1) } else { Some(i + 1) };
        match j {
            Some(j) if j < self.tracks.len() && self.tracks[i].kind == self.tracks[j].kind => {
                self.tracks.swap(i, j);
                true
            }
            _ => false,
        }
    }

    /// The first track of a kind, from the bottom for video (where the main
    /// footage goes) and the top for audio, that is free over the span and
    /// not locked; a new track if none is.
    pub fn free_track(&mut self, kind: TrackKind, start: i64, end: i64) -> usize {
        let free = |t: &Track| t.kind == kind && !t.locked && !t.clips.iter().any(|c| c.start < end && c.end() > start);
        let found = if kind == TrackKind::Video {
            self.tracks.iter().rposition(free)
        } else {
            self.tracks.iter().position(free)
        };
        found.unwrap_or_else(|| self.add_track(kind))
    }

    // ── Room on a track ────────────────────────────────────────────────────

    /// Clears a span of a track: clips inside go, clips across an edge are
    /// trimmed to it, and one around the whole span is cut in two.
    pub fn clear(&mut self, track: usize, start: i64, end: i64) {
        let fps = self.fps();
        let mut next = self.next_id;
        let t = &mut self.tracks[track];
        let mut out = Vec::with_capacity(t.clips.len() + 1);
        for mut c in std::mem::take(&mut t.clips) {
            if c.end() <= start || c.start >= end {
                out.push(c);
                continue;
            }
            if c.start < start && c.end() > end {
                let mut right = c.clone();
                right.id = next;
                next += 1;
                right.cut_front(end - c.start, fps);
                right.transition = None;
                right.fade_in = 0;
                right.tidy();
                c.fade_out = 0;
                let n = c.end() - start;
                c.cut_back(n, fps);
                c.tidy();
                out.push(c);
                out.push(right);
            } else if c.start < start {
                let n = c.end() - start;
                c.cut_back(n, fps);
                c.tidy();
                out.push(c);
            } else if c.end() > end {
                let n = end - c.start;
                c.cut_front(n, fps);
                c.transition = None;
                c.tidy();
                out.push(c);
            }
        }
        t.clips = out;
        self.next_id = next;
    }

    /// Opens `len` frames at `at` on every unlocked track, cutting clips that
    /// straddle it, so an insert keeps every track in step.
    pub fn open_gap(&mut self, at: i64, len: i64) {
        let across: Vec<Id> = self
            .tracks
            .iter()
            .filter(|t| !t.locked)
            .flat_map(|t| t.clips.iter())
            .filter(|c| c.start < at && c.end() > at)
            .map(|c| c.id)
            .collect();
        self.split_many(&across, at);
        for t in self.tracks.iter_mut().filter(|t| !t.locked) {
            for c in t.clips.iter_mut().filter(|c| c.start >= at) {
                c.start += len;
            }
        }
        for m in self.markers.iter_mut().filter(|m| m.frame >= at) {
            m.frame += len;
        }
    }

    // ── Adding ─────────────────────────────────────────────────────────────

    pub fn default_len(&self) -> i64 {
        self.frames(5.0).max(1)
    }

    /// Puts a clip on a track, returning its new id.
    pub fn put(&mut self, track: usize, mut clip: Clip, place: Place) -> Id {
        clip.id = self.new_id();
        clip.start = clip.start.max(0);
        clip.len = clip.len.max(1);
        clip.tidy();
        let id = clip.id;
        match place {
            Place::Insert => self.open_gap(clip.start, clip.len),
            Place::Overwrite => self.clear(track, clip.start, clip.end()),
        }
        self.tracks[track].clips.push(clip);
        self.tracks[track].sort();
        id
    }

    /// Adds a media file at `start`: its picture on `video` and its sound on
    /// `audio` (or free tracks, if not given), linked. Returns the clips made
    /// and the frame they end at.
    pub fn add_media(
        &mut self,
        media: Id,
        start: i64,
        video: Option<usize>,
        audio: Option<usize>,
        place: Place,
    ) -> (Vec<Id>, i64) {
        let Some(m) = self.media(media).cloned() else { return (Vec::new(), start) };
        let len = match m.kind {
            MediaKind::Image => self.default_len(),
            _ => (m.duration * self.fps() + 1e-6).floor().max(1.0) as i64,
        };
        let end = start + len;
        if place == Place::Insert {
            self.open_gap(start, len);
        }
        let has_sound = m.kind == MediaKind::Audio || (m.kind == MediaKind::Video && m.has_audio);
        let link = if m.kind == MediaKind::Video && has_sound { self.new_id() } else { 0 };
        let base = Clip { name: m.name.clone(), content: Content::Media(media), start, len, link, ..Clip::default() };
        let usable = |d: &Doc, t: Option<usize>, kind| t.filter(|&t| d.tracks.get(t).is_some_and(|t| t.kind == kind && !t.locked));
        // Tracks are kept by id: adding one shifts the indices of the rest.
        let audio = usable(self, audio, TrackKind::Audio).map(|t| self.tracks[t].id);
        let mut ids = Vec::new();
        if m.kind != MediaKind::Audio {
            let t = match usable(self, video, TrackKind::Video) {
                Some(t) => t,
                None => self.free_track(TrackKind::Video, start, end),
            };
            ids.push(self.put(t, base.clone(), Place::Overwrite));
        }
        if has_sound {
            let t = match audio.and_then(|id| self.tracks.iter().position(|t| t.id == id)) {
                Some(t) => t,
                None => self.free_track(TrackKind::Audio, start, end),
            };
            ids.push(self.put(t, base, Place::Overwrite));
        }
        (ids, end)
    }

    // ── Cutting ────────────────────────────────────────────────────────────

    /// Cuts each clip at `frame`, returning the right-hand halves. Halves of
    /// linked clips stay linked to each other, left with left.
    pub fn split_many(&mut self, ids: &[Id], frame: i64) -> Vec<Id> {
        let mut links: Vec<(Id, Id)> = Vec::new();
        let mut made = Vec::new();
        for &id in ids {
            let Some((t, i)) = self.locate(id) else { continue };
            let c = &self.tracks[t].clips[i];
            if frame <= c.start || frame >= c.end() {
                continue;
            }
            let link = c.link;
            let new = self.new_id();
            let right_link = match links.iter().find(|(l, _)| *l == link) {
                _ if link == 0 => 0,
                Some((_, r)) => *r,
                None => {
                    let r = self.new_id();
                    links.push((link, r));
                    r
                }
            };
            let fps = self.fps();
            let left = &mut self.tracks[t].clips[i];
            let at = frame - left.start;
            let mut right = left.clone();
            for p in Prop::ALL {
                let (a, b) = left.param(p).split(at);
                *left.param_mut(p) = a;
                // `cut_front` below shifts the keys; put them where it
                // expects them.
                let mut b = b;
                b.shift(at);
                *right.param_mut(p) = b;
            }
            right.id = new;
            right.link = right_link;
            right.cut_front(at, fps);
            right.fade_in = 0;
            right.transition = None;
            let n = left.end() - frame;
            left.cut_back(n, fps);
            left.fade_out = 0;
            left.tidy();
            right.tidy();
            self.tracks[t].clips.insert(i + 1, right);
            made.push(new);
        }
        made
    }

    /// Moves a clip's start to `to`, as far as its file and the clip before
    /// allow.
    pub fn trim_start(&mut self, id: Id, to: i64) {
        let Some((t, i)) = self.locate(id) else { return };
        let fps = self.fps();
        let floor = i.checked_sub(1).map_or(0, |p| self.tracks[t].clips[p].end());
        let c = &self.tracks[t].clips[i];
        let mut min = floor;
        if self.media(c.media().unwrap_or(0)).is_some_and(|m| m.kind != MediaKind::Image) {
            let more = if c.reverse {
                self.available(c).unwrap_or(c.len) - c.len
            } else {
                (c.source_in / c.speed.max(0.01) * fps + 1e-6).floor() as i64
            };
            min = min.max(c.start - more.max(0));
        }
        let to = to.clamp(min.min(c.end() - 1), c.end() - 1);
        let c = &mut self.tracks[t].clips[i];
        let n = to - c.start;
        c.cut_front(n, fps);
        c.tidy();
    }

    /// Moves a clip's end to `to`, as far as its file and the clip after
    /// allow.
    pub fn trim_end(&mut self, id: Id, to: i64) {
        let Some((t, i)) = self.locate(id) else { return };
        let fps = self.fps();
        let c = &self.tracks[t].clips[i];
        let mut max = self.tracks[t].clips.get(i + 1).map_or(i64::MAX, |n| n.start);
        if let Some(avail) = self.available(c) {
            let avail = if c.reverse { c.len + (c.source_in / c.speed.max(0.01) * fps + 1e-6).floor() as i64 } else { avail };
            max = max.min(c.start + avail.max(1));
        }
        let to = to.min(max).max(c.start + 1);
        let c = &mut self.tracks[t].clips[i];
        let n = c.end() - to;
        c.cut_back(n, fps);
        c.tidy();
    }

    /// Slides what a clip shows without moving the clip.
    pub fn slip(&mut self, id: Id, frames: i64) {
        let fps = self.fps();
        let Some(c) = self.clip(id) else { return };
        let Some(m) = c.media().and_then(|m| self.media(m)) else { return };
        if m.kind == MediaKind::Image {
            return;
        }
        let used = c.len as f64 / fps * c.speed;
        let max = (m.duration - used).max(0.0);
        let to = (c.source_in + frames as f64 / fps * c.speed).clamp(0.0, max);
        if let Some(c) = self.clip_mut(id) {
            c.source_in = to;
        }
    }

    /// Removes clips. With `ripple`, whatever followed each on its track
    /// closes up.
    pub fn remove(&mut self, ids: &[Id], ripple: bool) {
        for t in &mut self.tracks {
            let gone: Vec<(i64, i64)> = t.clips.iter().filter(|c| ids.contains(&c.id)).map(|c| (c.start, c.len)).collect();
            if gone.is_empty() {
                continue;
            }
            t.clips.retain(|c| !ids.contains(&c.id));
            if ripple {
                for c in &mut t.clips {
                    c.start -= gone.iter().filter(|(s, _)| *s < c.start).map(|(_, l)| l).sum::<i64>();
                }
            }
        }
    }

    /// Closes the empty space around `frame` on a track. Answers whether
    /// there was any.
    pub fn close_gap(&mut self, track: usize, frame: i64) -> bool {
        let Some(t) = self.tracks.get_mut(track) else { return false };
        if t.locked || t.clip_at(frame).is_some() {
            return false;
        }
        let i = t.clips.partition_point(|c| c.end() <= frame);
        if i >= t.clips.len() {
            return false;
        }
        let from = i.checked_sub(1).map_or(0, |p| t.clips[p].end());
        let by = t.clips[i].start - from;
        for c in &mut t.clips[i..] {
            c.start -= by;
        }
        by > 0
    }

    /// Moves clips by `frames` and, for those on tracks of `kind`, `tracks`
    /// rows down. They land over whatever is there. Clamped as a group, so
    /// they keep their spacing at the edges.
    pub fn move_clips(&mut self, ids: &[Id], frames: i64, kind: TrackKind, tracks: i64) {
        let mut first = i64::MAX;
        let (mut lo, mut hi) = (i64::MIN, i64::MAX);
        let same: Vec<usize> = (0..self.tracks.len()).filter(|&t| self.tracks[t].kind == kind).collect();
        let (Some(&top), Some(&bottom)) = (same.first(), same.last()) else { return };
        for &id in ids {
            let Some((t, i)) = self.locate(id) else { continue };
            first = first.min(self.tracks[t].clips[i].start);
            if self.tracks[t].kind == kind {
                lo = lo.max(top as i64 - t as i64);
                hi = hi.min(bottom as i64 - t as i64);
            }
        }
        if first == i64::MAX {
            return;
        }
        let frames = frames.max(-first);
        let mut rows = if lo <= hi { tracks.clamp(lo, hi) } else { 0 };
        let lands_locked = |d: &Doc, rows: i64| {
            ids.iter().filter_map(|i| d.locate(*i)).any(|(t, _)| {
                d.tracks[t].kind == kind && d.tracks[(t as i64 + rows) as usize].locked
            })
        };
        if rows != 0 && lands_locked(self, rows) {
            rows = 0;
        }
        let mut moving: Vec<(usize, Clip)> = Vec::new();
        for t in 0..self.tracks.len() {
            let to = if self.tracks[t].kind == kind { (t as i64 + rows) as usize } else { t };
            let (go, stay): (Vec<Clip>, Vec<Clip>) = std::mem::take(&mut self.tracks[t].clips).into_iter().partition(|c| ids.contains(&c.id));
            self.tracks[t].clips = stay;
            moving.extend(go.into_iter().map(|c| (to, c)));
        }
        for (_, c) in &mut moving {
            c.start += frames;
        }
        for (t, c) in &moving {
            self.clear(*t, c.start, c.end());
        }
        for (t, c) in moving {
            self.tracks[t].clips.push(c);
            self.tracks[t].sort();
        }
    }

    /// Changes how fast a clip plays, keeping what it shows, so its length
    /// changes. Clips it would run into are pushed along.
    pub fn set_speed(&mut self, id: Id, speed: f64) {
        let speed = speed.clamp(0.1, 16.0);
        let Some((t, i)) = self.locate(id) else { return };
        let c = &mut self.tracks[t].clips[i];
        let len = ((c.len as f64 * c.speed / speed).round() as i64).max(1);
        c.speed = speed;
        c.len = len;
        let avail = self.available(&self.tracks[t].clips[i]);
        let c = &mut self.tracks[t].clips[i];
        if let Some(a) = avail {
            c.len = c.len.min(a);
        }
        c.tidy();
        let end = c.end();
        let push = self.tracks[t].clips.get(i + 1).map_or(0, |n| (end - n.start).max(0));
        for c in &mut self.tracks[t].clips[i + 1..] {
            c.start += push;
        }
    }

    pub fn link(&mut self, ids: &[Id]) {
        let link = self.new_id();
        for &id in ids {
            if let Some(c) = self.clip_mut(id) {
                c.link = link;
            }
        }
    }

    pub fn unlink(&mut self, ids: &[Id]) {
        for &id in ids {
            if let Some(c) = self.clip_mut(id) {
                c.link = 0;
            }
        }
    }

    /// Copies of clips, to paste with [`Doc::paste`].
    pub fn copy(&self, ids: &[Id]) -> Vec<(usize, Clip)> {
        self.tracks
            .iter()
            .enumerate()
            .flat_map(|(t, tr)| tr.clips.iter().filter(|c| ids.contains(&c.id)).map(move |c| (t, c.clone())))
            .collect()
    }

    /// Pastes copied clips so the earliest starts at `at`, on the tracks they
    /// came from where those still exist.
    pub fn paste(&mut self, clips: &[(usize, Clip)], at: i64) -> Vec<Id> {
        let Some(first) = clips.iter().map(|(_, c)| c.start).min() else { return Vec::new() };
        let mut links: Vec<(Id, Id)> = Vec::new();
        let mut ids = Vec::new();
        for (t, c) in clips {
            let mut c = c.clone();
            // An audio-only thing on a video track would never be heard.
            let sound_only = c.media().and_then(|m| self.media(m)).is_some_and(|m| m.kind == MediaKind::Audio);
            let kind = match self.tracks.get(*t) {
                Some(t) => t.kind,
                None if sound_only => TrackKind::Audio,
                None => TrackKind::Video,
            };
            c.start = c.start - first + at;
            if c.link != 0 {
                c.link = match links.iter().find(|(o, _)| *o == c.link) {
                    Some((_, n)) => *n,
                    None => {
                        let n = self.new_id();
                        links.push((c.link, n));
                        n
                    }
                };
            }
            let track = match self.tracks.get(*t) {
                Some(tr) if !tr.locked => *t,
                _ => self.free_track(kind, c.start, c.end()),
            };
            ids.push(self.put(track, c, Place::Overwrite));
        }
        ids
    }

    /// Removes a media file and every clip of it.
    pub fn remove_media(&mut self, id: Id) {
        for t in &mut self.tracks {
            t.clips.retain(|c| c.media() != Some(id));
        }
        self.media.retain(|m| m.id != id);
    }

    // ── Finding places ─────────────────────────────────────────────────────

    /// Every frame worth snapping to, except the edges of `skip`.
    pub fn snap_points(&self, skip: &[Id]) -> Vec<i64> {
        let mut p = vec![0];
        for c in self.clips().filter(|c| !skip.contains(&c.id)) {
            p.extend([c.start, c.end()]);
        }
        p.extend(self.markers.iter().map(|m| m.frame));
        if let Some((a, b)) = self.range {
            p.extend([a, b]);
        }
        p.sort_unstable();
        p.dedup();
        p
    }

    /// The next cut after `frame`, or the one before it.
    pub fn next_cut(&self, frame: i64, forward: bool) -> i64 {
        let p = self.snap_points(&[]);
        if forward {
            p.into_iter().find(|&x| x > frame).unwrap_or(frame)
        } else {
            p.into_iter().rev().find(|&x| x < frame).unwrap_or(0)
        }
    }

    /// Puts right anything a hand-edited or damaged file could have wrong, so
    /// the rest of the plugin can rely on the rules in the module docs.
    pub fn repair(&mut self) {
        self.width = self.width.clamp(16, 7680) & !1;
        self.height = self.height.clamp(16, 7680) & !1;
        if self.fps_num == 0 || self.fps_den == 0 || !(1.0..=240.0).contains(&self.fps()) {
            (self.fps_num, self.fps_den) = (30, 1);
        }
        for kind in [TrackKind::Video, TrackKind::Audio] {
            if !self.tracks.iter().any(|t| t.kind == kind) {
                self.add_track(kind);
            }
        }
        self.tracks.sort_by_key(|t| t.kind == TrackKind::Audio);
        let mut top = self.media.iter().map(|m| m.id).max().unwrap_or(0);
        for t in &mut self.tracks {
            top = top.max(t.id);
            t.sort();
            let mut at = 0;
            for c in &mut t.clips {
                c.len = c.len.max(1);
                c.start = c.start.max(at);
                c.speed = if c.speed.is_finite() { c.speed.clamp(0.1, 16.0) } else { 1.0 };
                c.source_in = if c.source_in.is_finite() { c.source_in.max(0.0) } else { 0.0 };
                for p in Prop::ALL {
                    c.param_mut(p).keys.sort_by_key(|k| k.t);
                }
                c.tidy();
                at = c.end();
                top = top.max(c.id).max(c.link);
            }
        }
        self.next_id = self.next_id.max(top + 1);
    }

    pub fn to_json(&self) -> Result<String, String> {
        renzora::serde_json::to_string_pretty(self).map_err(|e| e.to_string())
    }

    pub fn from_json(text: &str) -> Result<Self, String> {
        let mut d: Doc = renzora::serde_json::from_str(text).map_err(|e| format!("not a video project ({e})"))?;
        if d.version > VERSION {
            return Err("this project was saved by a newer Video Editor".into());
        }
        d.repair();
        Ok(d)
    }
}

/// `1:02:03:04`, hours left off when zero.
pub fn timecode(frame: i64, fps: f64) -> String {
    let base = fps.round().max(1.0) as i64;
    let frame = frame.max(0);
    let (s, f) = (frame / base, frame % base);
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}:{f:02}")
    } else {
        format!("{m:02}:{s:02}:{f:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 10 second video with sound in the bin, at 30 fps.
    fn doc() -> (Doc, Id) {
        let mut d = Doc::default();
        let id = d.new_id();
        d.media.push(Media { id, name: "a".into(), duration: 10.0, width: 1920, height: 1080, has_audio: true, ..Media::default() });
        (d, id)
    }

    fn spans(d: &Doc, t: usize) -> Vec<(i64, i64)> {
        d.tracks[t].clips.iter().map(|c| (c.start, c.end())).collect()
    }

    /// No overlaps, in order: what everything else relies on.
    fn sound(d: &Doc) {
        for t in &d.tracks {
            for w in t.clips.windows(2) {
                assert!(w[0].end() <= w[1].start, "overlap on {}: {:?}", t.name, spans(d, 0));
            }
            assert!(t.clips.iter().all(|c| c.len >= 1 && c.start >= 0));
        }
        let mut ids: Vec<Id> = d.clips().map(|c| c.id).collect();
        ids.sort_unstable();
        let n = ids.len();
        ids.dedup();
        assert_eq!(n, ids.len(), "duplicate clip ids");
    }

    #[test]
    fn a_video_lands_as_linked_picture_and_sound() {
        let (mut d, m) = doc();
        let (ids, end) = d.add_media(m, 30, None, None, Place::Overwrite);
        assert_eq!((ids.len(), end), (2, 330));
        // Bottom video track, top audio track.
        assert_eq!(spans(&d, 1), [(30, 330)]);
        assert_eq!(spans(&d, 2), [(30, 330)]);
        assert_eq!(d.with_linked(&ids[..1]).len(), 2);
        // Another on top of it finds the next tracks rather than erasing it.
        d.add_media(m, 60, None, None, Place::Overwrite);
        assert_eq!(spans(&d, 0), [(60, 360)]);
        assert_eq!(spans(&d, 3), [(60, 360)]);
        sound(&d);
    }

    #[test]
    fn a_split_shows_the_same_frames_and_keeps_halves_linked() {
        let (mut d, m) = doc();
        let (ids, _) = d.add_media(m, 0, None, None, Place::Overwrite);
        d.clip_mut(ids[0]).unwrap().speed = 2.0;
        d.clip_mut(ids[0]).unwrap().len = 150;
        let c = d.clip(ids[0]).unwrap().clone();
        let right = d.split_many(&ids, 60);
        assert_eq!(right.len(), 2);
        let (l, r) = (d.clip(ids[0]).unwrap(), d.clip(right[0]).unwrap());
        assert_eq!((l.end(), r.start, r.end()), (60, 60, 150));
        assert!((r.source_time(5.0, 30.0) - c.source_time(65.0, 30.0)).abs() < 1e-9);
        assert_eq!(d.with_linked(&[right[0]]).len(), 2);
        assert!(!d.with_linked(&[right[0]]).contains(&ids[0]));
        sound(&d);
    }

    #[test]
    fn a_reversed_clip_splits_and_trims_without_jumping() {
        let (mut d, m) = doc();
        let (ids, _) = d.add_media(m, 0, None, None, Place::Overwrite);
        let id = ids[0];
        d.clip_mut(id).unwrap().reverse = true;
        let whole = d.clip(id).unwrap().clone();
        let r = d.split_many(&[id], 100)[0];
        let at = |d: &Doc, id, f: i64| {
            let c = d.clip(id).unwrap();
            c.source_time((f - c.start) as f64, 30.0)
        };
        for f in [0, 50, 99] {
            assert!((at(&d, id, f) - whole.source_time(f as f64, 30.0)).abs() < 1e-9, "frame {f}");
        }
        for f in [100, 299] {
            assert!((at(&d, r, f) - whole.source_time(f as f64, 30.0)).abs() < 1e-9, "frame {f}");
        }
        d.trim_start(r, 150);
        assert!((at(&d, r, 200) - whole.source_time(200.0, 30.0)).abs() < 1e-9);
        d.trim_end(r, 250);
        assert!((at(&d, r, 200) - whole.source_time(200.0, 30.0)).abs() < 1e-9);
        sound(&d);
    }

    #[test]
    fn trims_stop_at_the_file_and_the_neighbours() {
        let (mut d, m) = doc();
        let (ids, _) = d.add_media(m, 100, None, None, Place::Overwrite);
        let id = ids[0];
        d.trim_end(id, 9999);
        assert_eq!(d.clip(id).unwrap().end(), 400, "the file has no more");
        d.trim_start(id, 0);
        assert_eq!(d.clip(id).unwrap().start, 100, "nor before its first frame");
        d.trim_start(id, 160);
        assert!((d.clip(id).unwrap().source_in - 2.0).abs() < 1e-9);
        d.trim_start(id, 0);
        assert_eq!(d.clip(id).unwrap().start, 100);
        let r = d.split_many(&[id], 200)[0];
        d.trim_end(id, 250);
        assert_eq!(d.clip(id).unwrap().end(), 200, "stops at the next clip");
        d.trim_start(r, 150);
        assert_eq!(d.clip(r).unwrap().start, 200);
        d.trim_end(r, 0);
        assert_eq!(d.clip(r).unwrap().len, 1, "never to nothing");
    }

    #[test]
    fn moving_overwrites_what_it_lands_on() {
        let (mut d, m) = doc();
        let (a, _) = d.add_media(m, 0, None, None, Place::Overwrite);
        let (b, _) = d.add_media(m, 300, Some(1), Some(2), Place::Overwrite);
        d.trim_end(b[0], 350);
        d.trim_end(b[1], 350);
        // A 50 frame clip into the middle of a 300 frame one: a hole.
        d.move_clips(&b, -200, TrackKind::Video, 0);
        assert_eq!(spans(&d, 1), [(0, 100), (100, 150), (150, 300)]);
        sound(&d);
        // Past the start: held at zero, together.
        d.move_clips(&a, -500, TrackKind::Video, 0);
        assert_eq!(d.clip(a[0]).unwrap().start, 0);
        // Up a row moves the picture only.
        d.move_clips(&b, 0, TrackKind::Video, -1);
        assert_eq!(spans(&d, 0), [(100, 150)]);
        assert_eq!(d.locate(b[1]).unwrap().0, 2);
        // Off the top: stays.
        d.move_clips(&b, 0, TrackKind::Video, -5);
        assert_eq!(d.locate(b[0]).unwrap().0, 0);
        sound(&d);
    }

    #[test]
    fn insert_pushes_every_track_and_ripple_delete_closes_up() {
        let (mut d, m) = doc();
        let (a, _) = d.add_media(m, 0, None, None, Place::Overwrite);
        let (b, _) = d.add_media(m, 100, Some(1), Some(2), Place::Insert);
        assert_eq!(spans(&d, 1), [(0, 100), (100, 400), (400, 600)]);
        assert_eq!(spans(&d, 2), [(0, 100), (100, 400), (400, 600)]);
        sound(&d);
        d.remove(&b, true);
        assert_eq!(spans(&d, 1), [(0, 100), (100, 300)]);
        d.remove(&a, false);
        assert_eq!(spans(&d, 1), [(100, 300)]);
        assert!(d.close_gap(1, 50));
        assert_eq!(spans(&d, 1), [(0, 200)]);
    }

    #[test]
    fn speed_keeps_the_content_and_pushes_the_next_clip() {
        let (mut d, m) = doc();
        let (ids, _) = d.add_media(m, 0, None, None, Place::Overwrite);
        d.split_many(&ids[..1], 100);
        d.set_speed(ids[0], 0.5);
        assert_eq!(spans(&d, 1), [(0, 200), (200, 400)]);
        d.set_speed(ids[0], 2.0);
        assert_eq!(d.clip(ids[0]).unwrap().len, 50);
        sound(&d);
    }

    #[test]
    fn keys_survive_a_split() {
        let mut p = Param::new(0.0);
        p.set_key(0, 0.0);
        p.set_key(100, 1.0);
        p.keys[0].ease = Ease::Linear;
        assert!((p.at(25.0) - 0.25).abs() < 1e-6);
        let (a, b) = p.split(50);
        assert!((a.at(50.0) - 0.5).abs() < 1e-6 && (b.at(0.0) - 0.5).abs() < 1e-6);
        assert!((b.at(50.0) - 1.0).abs() < 1e-6);
        p.toggle_key(0);
        p.toggle_key(100);
        assert!(!p.animated() && p.value == 1.0);

        let (mut d, m) = doc();
        let (ids, _) = d.add_media(m, 0, None, None, Place::Overwrite);
        let c = d.clip_mut(ids[0]).unwrap();
        c.x.set_key(0, 0.0);
        c.x.set_key(200, 200.0);
        c.x.keys[0].ease = Ease::Linear;
        let r = d.split_many(&ids[..1], 80)[0];
        assert!((d.clip(r).unwrap().x.at(20.0) - 100.0).abs() < 0.01);
        d.trim_start(r, 90);
        assert!((d.clip(r).unwrap().x.at(10.0) - 100.0).abs() < 0.01, "a trim leaves the motion where it was");
    }

    #[test]
    fn locked_tracks_are_left_alone() {
        let (mut d, m) = doc();
        d.add_media(m, 0, None, None, Place::Overwrite);
        d.tracks[1].locked = true;
        d.open_gap(50, 10);
        assert_eq!(spans(&d, 1), [(0, 300)]);
        assert_eq!(spans(&d, 2).len(), 2);
        d.add_media(m, 0, Some(1), None, Place::Overwrite);
        assert_eq!(spans(&d, 1), [(0, 300)], "a locked track is not dropped onto");
    }

    #[test]
    fn a_project_survives_saving_and_a_damaged_one_is_repaired() {
        let (mut d, m) = doc();
        let (ids, _) = d.add_media(m, 0, None, None, Place::Overwrite);
        let c = d.clip_mut(ids[0]).unwrap();
        c.transition = Some(Transition { kind: TransitionKind::Iris, len: 12 });
        c.chroma = Some(ChromaKey::default());
        c.scale.set_key(3, 1.5);
        let back = Doc::from_json(&d.to_json().unwrap()).unwrap();
        assert_eq!(d, back);

        d.tracks[1].clips[0].len = -4;
        d.tracks[1].clips[0].speed = 0.0;
        d.next_id = 1;
        let back = Doc::from_json(&d.to_json().unwrap()).unwrap();
        assert!(back.tracks[1].clips[0].len == 1 && back.next_id > ids[1]);
        assert!(Doc::from_json("{}").is_ok(), "missing fields take their defaults");
        assert!(Doc::from_json("nope").is_err());
        assert!(Doc::from_json(r#"{"version": 99}"#).is_err());
    }

    #[test]
    fn pasting_keeps_links_among_the_copies_only() {
        let (mut d, m) = doc();
        let (ids, _) = d.add_media(m, 0, None, None, Place::Overwrite);
        let copied = d.copy(&ids);
        let new = d.paste(&copied, 500);
        assert_eq!(d.clip(new[0]).unwrap().start, 500);
        assert_eq!(d.with_linked(&new[..1]), d.with_linked(&new));
        assert!(!d.with_linked(&new).contains(&ids[0]));
        sound(&d);
    }

    #[test]
    fn timecodes_read_as_expected() {
        assert_eq!(timecode(0, 30.0), "00:00:00");
        assert_eq!(timecode(95, 30.0), "00:03:05");
        assert_eq!(timecode(30 * 3661, 30.0), "1:01:01:00");
    }
}
