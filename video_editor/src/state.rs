//! What the panels show and edit.
//!
//! Split into several resources by how often each changes. Every binding that
//! reads a resource runs again when it changes, so the playhead, which moves
//! every frame of playback, must not share one with the document.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use bevy::prelude::*;

use crate::export::{Format, Job};
use crate::ffmpeg::Tools;
use crate::model::*;
use crate::titles::Fonts;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tool {
    #[default]
    Select,
    Razor,
    Slip,
}

/// Something that would lose unsaved work, waiting to be confirmed.
#[derive(Clone, PartialEq, Debug)]
pub enum Pending {
    New,
    Open(PathBuf),
}

struct Step {
    label: &'static str,
    doc: Arc<Doc>,
    /// Edits of the same thing in quick succession (a slider being dragged)
    /// are one step.
    merge: Option<u64>,
    at: Instant,
}

const MAX_UNDO: usize = 200;

#[derive(Resource)]
pub struct Editor {
    pub doc: Arc<Doc>,
    pub name: String,
    pub path: Option<PathBuf>,
    /// The open Renzora project's folder.
    pub root: Option<PathBuf>,
    /// The document as it was last saved.
    saved: Arc<Doc>,
    undo: Vec<Step>,
    redo: Vec<Step>,

    /// The clip whose properties show is the last.
    pub selection: Vec<Id>,
    pub media: Option<Id>,
    pub tool: Tool,
    pub snap: bool,
    pub linked: bool,
    pub clipboard: Vec<(usize, Clip)>,
    pub status: String,
    /// The last frame could not be drawn whole, and why.
    pub problem: String,
    pub pending: Option<Pending>,
    /// An unsaved edit from a session that ended without saving.
    pub recovery: Option<PathBuf>,
    /// The keyboard is ours.
    pub focused: bool,
    pub importing: usize,

    /// `None` until looked for; then whether it was found.
    pub tools: Option<Option<Tools>>,
    pub hardware: Option<&'static str>,
    pub fonts: Fonts,
    /// Rows of the preview picture.
    pub preview_height: u32,

    pub export: ExportForm,
}

pub struct ExportForm {
    pub format: Format,
    pub quality: f32,
    /// Index into [`HEIGHTS`]; 0 is the project's own.
    pub height: usize,
    pub hardware: bool,
    pub range_only: bool,
    pub last: Option<PathBuf>,
}

pub const HEIGHTS: &[u32] = &[0, 2160, 1440, 1080, 720, 480, 360];

impl Default for ExportForm {
    fn default() -> Self {
        Self { format: Format::H264, quality: 70.0, height: 0, hardware: false, range_only: true, last: None }
    }
}

impl Default for Editor {
    fn default() -> Self {
        let doc = Arc::new(Doc::default());
        Self {
            saved: doc.clone(),
            doc,
            name: "Untitled".into(),
            path: None,
            root: None,
            undo: Vec::new(),
            redo: Vec::new(),
            selection: Vec::new(),
            media: None,
            tool: Tool::Select,
            snap: true,
            linked: true,
            clipboard: Vec::new(),
            status: String::new(),
            problem: String::new(),
            pending: None,
            recovery: None,
            focused: false,
            importing: 0,
            tools: None,
            hardware: None,
            fonts: Fonts::default(),
            preview_height: 540,
            export: ExportForm::default(),
        }
    }
}

impl Editor {
    pub fn tools(&self) -> Option<&Tools> {
        self.tools.as_ref()?.as_ref()
    }

    pub fn dirty(&self) -> bool {
        !Arc::ptr_eq(&self.doc, &self.saved) && *self.doc != *self.saved
    }

    pub fn mark_saved(&mut self) {
        self.saved = self.doc.clone();
    }

    /// Replaces the whole document, forgetting the old one's history.
    pub fn load(&mut self, doc: Doc, name: String, path: Option<PathBuf>) {
        self.doc = Arc::new(doc);
        self.saved = self.doc.clone();
        self.name = name;
        self.path = path;
        self.undo.clear();
        self.redo.clear();
        self.selection.clear();
        self.media = None;
        self.problem.clear();
    }

    /// Counts the open document as unsaved whatever it holds: a recovered
    /// edit.
    pub fn mark_unsaved(&mut self) {
        self.saved = Arc::new(Doc { version: 0, ..Doc::default() });
    }

    // ── Editing ────────────────────────────────────────────────────────────

    /// Makes one undoable change. Nothing is recorded if nothing changed.
    pub fn edit<R>(&mut self, label: &'static str, f: impl FnOnce(&mut Doc) -> R) -> R {
        self.edit_merging(label, None, f)
    }

    pub fn edit_merging<R>(&mut self, label: &'static str, merge: Option<u64>, f: impl FnOnce(&mut Doc) -> R) -> R {
        let before = self.doc.clone();
        let out = f(Arc::make_mut(&mut self.doc));
        self.record(label, before, merge);
        out
    }

    /// Shows a document mid-drag. [`Editor::record`] makes it a step when the
    /// drag ends.
    pub fn show(&mut self, doc: Doc) {
        self.doc = Arc::new(doc);
    }

    pub fn record(&mut self, label: &'static str, before: Arc<Doc>, merge: Option<u64>) {
        if *before == *self.doc {
            return;
        }
        self.redo.clear();
        self.status.clear();
        let now = Instant::now();
        if let Some(last) = self.undo.last_mut() {
            if merge.is_some() && last.merge == merge && last.label == label && now.duration_since(last.at).as_millis() < 800 {
                last.at = now;
                self.tidy_selection();
                return;
            }
        }
        self.undo.push(Step { label, doc: before, merge, at: now });
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.tidy_selection();
    }

    pub fn undo(&mut self) {
        let Some(s) = self.undo.pop() else {
            self.status = "Nothing to undo".into();
            return;
        };
        let now = std::mem::replace(&mut self.doc, s.doc);
        self.status = format!("Undid: {}", s.label);
        self.redo.push(Step { doc: now, merge: None, ..s });
        self.tidy_selection();
    }

    pub fn redo(&mut self) {
        let Some(s) = self.redo.pop() else {
            self.status = "Nothing to redo".into();
            return;
        };
        let now = std::mem::replace(&mut self.doc, s.doc);
        self.status = format!("Redid: {}", s.label);
        self.undo.push(Step { doc: now, merge: None, ..s });
        self.tidy_selection();
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn tidy_selection(&mut self) {
        let doc = self.doc.clone();
        self.selection.retain(|id| doc.clip(*id).is_some());
        if self.media.is_some_and(|m| doc.media(m).is_none()) {
            self.media = None;
        }
    }

    // ── Selection ──────────────────────────────────────────────────────────

    /// The clip whose properties show.
    pub fn primary(&self) -> Option<&Clip> {
        self.doc.clip(*self.selection.last()?)
    }

    pub fn selected(&self, id: Id) -> bool {
        self.selection.contains(&id)
    }

    /// Selects a clip (and what it is linked to). With `add`, on top of what
    /// is selected, or takes it back out if it already is.
    pub fn select(&mut self, id: Id, add: bool) {
        let mut group = if self.linked { self.doc.with_linked(&[id]) } else { vec![id] };
        // The one clicked goes last, which makes it the primary.
        group.retain(|g| *g != id);
        group.push(id);
        if !add {
            self.selection = group;
        } else if self.selected(id) {
            self.selection.retain(|s| !group.contains(s));
        } else {
            self.selection.retain(|s| !group.contains(s));
            self.selection.extend(group);
        }
    }

    /// The selected clips that may be changed.
    pub fn editable(&self) -> Vec<Id> {
        self.selection.iter().copied().filter(|id| !self.doc.locked(*id)).collect()
    }

    /// Changes the primary clip. `merge` names the control, so dragging it is
    /// one step.
    pub fn edit_clip(&mut self, label: &'static str, merge: u64, f: impl FnOnce(&mut Clip)) {
        let Some(id) = self.primary().map(|c| c.id) else { return };
        if self.doc.locked(id) {
            self.status = "That track is locked".into();
            return;
        }
        self.edit_merging(label, Some(merge ^ id << 16), |d| {
            if let Some(c) = d.clip_mut(id) {
                f(c);
            }
        });
    }

    // ── Commands ───────────────────────────────────────────────────────────

    /// Cuts at `frame`: the selected clips it runs through, or every clip on
    /// an unlocked track if none is.
    pub fn split(&mut self, frame: i64) {
        let through = |c: &Clip| c.start < frame && c.end() > frame;
        let mut ids: Vec<Id> = self.editable().into_iter().filter(|id| self.doc.clip(*id).is_some_and(through)).collect();
        if ids.is_empty() {
            ids = self.doc.tracks.iter().filter(|t| !t.locked).flat_map(|t| &t.clips).filter(|c| through(c)).map(|c| c.id).collect();
        }
        if ids.is_empty() {
            self.status = "Nothing to cut at the playhead".into();
            return;
        }
        self.edit("cut", |d| d.split_many(&ids, frame));
    }

    pub fn delete(&mut self, ripple: bool) {
        let ids = self.editable();
        if ids.is_empty() {
            self.status = if self.selection.is_empty() { "Select a clip first" } else { "That track is locked" }.into();
            return;
        }
        self.edit(if ripple { "ripple delete" } else { "delete" }, |d| d.remove(&ids, ripple));
    }

    /// Trims the clips under the playhead to start or end there, closing the
    /// gap.
    pub fn trim_to(&mut self, frame: i64, start: bool) {
        let through = |c: &&Clip| c.start < frame && c.end() > frame;
        let mut ids: Vec<Id> = self.editable().into_iter().filter(|id| self.doc.clip(*id).is_some_and(|c| through(&c))).collect();
        if ids.is_empty() {
            ids = self.doc.tracks.iter().filter(|t| !t.locked).flat_map(|t| &t.clips).filter(through).map(|c| c.id).collect();
        }
        self.edit("trim to playhead", |d| {
            let right = d.split_many(&ids, frame);
            d.remove(if start { &ids } else { &right }, true);
        });
    }

    pub fn copy(&mut self) {
        if !self.selection.is_empty() {
            self.clipboard = self.doc.copy(&self.selection);
            self.status = format!("Copied {}", plural(self.clipboard.len(), "clip"));
        }
    }

    /// Pastes at `at`, answering where the pasted clips end.
    pub fn paste(&mut self, at: i64) -> Option<i64> {
        if self.clipboard.is_empty() {
            return None;
        }
        let clips = self.clipboard.clone();
        let ids = self.edit("paste", |d| d.paste(&clips, at));
        let end = ids.iter().filter_map(|i| self.doc.clip(*i)).map(Clip::end).max();
        self.selection = ids;
        end
    }

    pub fn duplicate(&mut self) {
        let ids = self.selection.clone();
        let Some(end) = ids.iter().filter_map(|i| self.doc.clip(*i)).map(Clip::end).max() else { return };
        let clips = self.doc.copy(&ids);
        let new = self.edit("duplicate", |d| d.paste(&clips, end));
        self.selection = new;
    }

    /// Adds a clip that is not from a file, on a track free above the rest.
    pub fn add_made(&mut self, label: &'static str, clip: Clip) {
        let id = self.edit(label, |d| {
            let (start, len) = (clip.start, clip.len);
            // Above every picture there, or it would be hidden by one.
            let top = (0..d.tracks.len())
                .find(|&t| d.tracks[t].kind == TrackKind::Video && d.tracks[t].clips.iter().any(|c| c.start < start + len && c.end() > start));
            let track = match top {
                Some(0) => d.add_track(TrackKind::Video),
                Some(t) if !d.tracks[t - 1].locked => t - 1,
                Some(_) => d.add_track(TrackKind::Video),
                None => d.free_track(TrackKind::Video, start, start + len),
            };
            d.put(track, clip, crate::model::Place::Overwrite)
        });
        self.selection = vec![id];
    }

    /// Puts a transition on each selected clip that follows another, or on
    /// the cut nearest the playhead.
    pub fn add_transition(&mut self, kind: TransitionKind, frame: i64) {
        let len = self.doc.frames(0.5).max(2);
        let mut ids = self.editable();
        if ids.is_empty() {
            let nearest = self
                .doc
                .tracks
                .iter()
                .filter(|t| !t.locked)
                .flat_map(|t| (1..t.clips.len()).filter(|i| t.before(*i).is_some()).map(|i| &t.clips[i]))
                .min_by_key(|c| (c.start - frame).abs());
            let Some(c) = nearest else {
                self.status = "Select the clip that should come in with it".into();
                return;
            };
            ids = if self.linked { self.doc.with_linked(&[c.id]) } else { vec![c.id] };
        }
        self.edit("transition", |d| {
            for id in ids {
                if let Some(c) = d.clip_mut(id) {
                    let len = c.transition.map_or(len, |t| t.len).min(c.len);
                    c.transition = Some(Transition { kind, len });
                }
            }
        });
    }

    pub fn set_look(&mut self, look: Grade) {
        let ids = self.editable();
        let ids: Vec<Id> = ids.into_iter().filter(|i| self.doc.locate(*i).is_some_and(|(t, _)| self.doc.tracks[t].kind == TrackKind::Video)).collect();
        if ids.is_empty() {
            self.status = "Select a clip to grade".into();
            return;
        }
        self.edit("look", |d| {
            for id in ids {
                if let Some(c) = d.clip_mut(id) {
                    let lut = std::mem::take(&mut c.grade.lut);
                    c.grade = Grade { lut, ..look.clone() };
                }
            }
        });
    }

    /// Adds files already in the bin to the timeline at `at`, one after the
    /// other. The first video on an empty timeline sets the project's size and
    /// frame rate, which is nearly always what is wanted.
    pub fn add_to_timeline(&mut self, media: &[Id], at: i64, row: Option<usize>, place: crate::model::Place) -> i64 {
        let mut said = String::new();
        let (ids, end) = self.edit("add to timeline", |d| {
            if d.duration() == 0 {
                let first = media.iter().filter_map(|m| d.media(*m)).find(|m| m.kind == MediaKind::Video);
                if let Some(m) = first.cloned() {
                    d.width = m.width.clamp(16, 7680) & !1;
                    d.height = m.height.clamp(16, 7680) & !1;
                    (d.fps_num, d.fps_den) = common_rate(m.fps);
                    said = format!("Project set to {} x {} at {:.4} fps, to match {}", d.width, d.height, trim_number(d.fps()), m.name);
                }
            }
            let (mut at, mut ids) = (at, Vec::new());
            let id_of = |d: &Doc, r: usize| d.tracks.get(r).map(|t| t.id);
            let track = row.and_then(|r| id_of(d, r));
            for m in media {
                // Found again each time: adding a track moves the rest.
                let r = track.and_then(|id| d.tracks.iter().position(|t| t.id == id));
                let (made, end) = d.add_media(*m, at, r, r, place);
                ids.extend(made);
                at = end;
            }
            (ids, at)
        });
        self.selection = ids;
        if !said.is_empty() {
            self.status = said;
        }
        end
    }
}

fn trim_number(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// The exact fraction for a measured frame rate: files say 29.97002997 where
/// they mean 30000/1001.
pub fn common_rate(fps: f64) -> (u32, u32) {
    for r in RATES {
        if (r.0 as f64 / r.1 as f64 - fps).abs() < 0.02 {
            return *r;
        }
    }
    // Phones record at whatever rate they manage: 29.6, 58.2.
    if (1.0..=240.0).contains(&fps) {
        let near = RATES.iter().min_by(|a, b| {
            let d = |r: &(u32, u32)| (r.0 as f64 / r.1 as f64 - fps).abs();
            d(a).total_cmp(&d(b))
        });
        return near.copied().unwrap_or((30, 1));
    }
    (30, 1)
}

pub const RATES: &[(u32, u32)] =
    &[(24000, 1001), (24, 1), (25, 1), (30000, 1001), (30, 1), (48, 1), (50, 1), (60000, 1001), (60, 1), (120, 1)];

pub fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

// ── The rest ───────────────────────────────────────────────────────────────

/// The playhead, in whole frames. Changes only when the frame does.
#[derive(Resource, Default)]
pub struct Transport {
    pub frame: i64,
    pub playing: bool,
    /// 1 forwards, -1 backwards, 2 and up shuttling.
    pub rate: f64,
    pub looping: bool,
}

/// The playhead in seconds, exactly. Apart from [`Transport`] because it
/// changes every frame and nothing on screen shows it.
#[derive(Resource, Default)]
pub struct Clock(pub f64);

impl Transport {
    pub fn seek(&mut self, clock: &mut Clock, doc: &Doc, frame: i64) {
        let frame = frame.max(0);
        clock.0 = doc.seconds(frame);
        if self.frame != frame {
            self.frame = frame;
        }
    }

    pub fn play(&mut self, clock: &mut Clock, doc: &Doc, rate: f64) {
        let (start, end) = play_range(self, doc);
        if rate > 0.0 && (self.frame >= end - 1 || self.frame < start) {
            self.seek(clock, doc, start);
        }
        self.rate = rate;
        self.playing = end > start;
    }

    pub fn toggle(&mut self, clock: &mut Clock, doc: &Doc) {
        if self.playing {
            self.playing = false;
        } else {
            self.play(clock, doc, 1.0);
        }
    }
}

/// What plays: all of it, or the in to out range when looping.
pub fn play_range(t: &Transport, doc: &Doc) -> (i64, i64) {
    match doc.range {
        Some(r) if t.looping => r,
        _ => (0, doc.duration()),
    }
}

/// How the timeline is scrolled and zoomed.
#[derive(Resource)]
pub struct View {
    /// Pixels a second.
    pub zoom: f32,
    /// Seconds off the left.
    pub scroll: f32,
    /// Pixels off the top.
    pub vscroll: f32,
    /// The lanes' size, for fitting and following.
    pub size: Vec2,
    pub fit: bool,
}

impl Default for View {
    fn default() -> Self {
        Self { zoom: 60.0, scroll: 0.0, vscroll: 0.0, size: Vec2::ZERO, fit: false }
    }
}

/// Pictures of the media, for the bin and the timeline. By path, not id, so
/// undoing an import and redoing it keeps them.
#[derive(Resource, Default)]
pub struct MediaArt {
    pub items: HashMap<String, Art>,
}

#[derive(Default, Clone)]
pub struct Art {
    /// The strip of thumbnails, with one's width and how many there are.
    pub thumbs: Option<(Handle<Image>, u32, u32)>,
    /// The waveform, and how many seconds it covers.
    pub wave: Option<(Handle<Image>, f64)>,
    pub problem: Option<String>,
}

#[derive(Resource, Default)]
pub struct Exporting(pub Option<Job>);

/// How loud the sound playing is, left and right.
#[derive(Resource, Default, PartialEq)]
pub struct Meter(pub [f32; 2]);

pub fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "Untitled".into())
}
