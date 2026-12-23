//! The background: drawing the preview, reading files, playing sound.
//!
//! Nothing here makes the editor wait. The preview is drawn on a thread that
//! always takes the newest request, so scrubbing faster than frames can be
//! read skips frames rather than falling behind.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use bevy::asset::RenderAssetUsages;
use bevy::image::{Image, ImageSampler};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};
use renzora::audio::AudioLink;

use crate::audio::{limit, prune_cache, Mixer, Store, PEAKS};
use crate::compose::Frame;
use crate::export::{output_size, CANCELLED};
use crate::ffmpeg::{hardware_encoder, probe, thumb_count, thumb_width, thumbnails, Tools};
use crate::model::{Doc, Id, Media, MediaKind, Place};
use crate::render::{relative, resolve, Renderer};
use crate::state::*;
use crate::titles::Fonts;

// ── The preview ────────────────────────────────────────────────────────────

struct Setup {
    tools: Tools,
    root: Option<PathBuf>,
    fonts: Fonts,
}

struct Request {
    doc: Arc<Doc>,
    frame: i64,
    w: u32,
    h: u32,
    playing: bool,
}

enum ToPreview {
    /// Start over: another project, or FFmpeg was just found.
    Setup(Setup),
    Draw(Request),
}

struct Drawn {
    frame: Frame,
    problem: String,
}

#[derive(Resource)]
pub struct Preview {
    pub image: Handle<Image>,
    send: Mutex<Sender<ToPreview>>,
    drawn: Arc<Mutex<Option<Drawn>>>,
    asked: Option<(Arc<Doc>, i64, u32)>,
    set_up: bool,
}

pub fn picture(f: Frame) -> Image {
    let mut img = Image::new(
        Extent3d { width: f.w.max(1), height: f.h.max(1), depth_or_array_layers: 1 },
        TextureDimension::D2,
        f.px,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::default(),
    );
    img.sampler = ImageSampler::linear();
    img
}

fn preview_thread(rx: Receiver<ToPreview>, drawn: Arc<Mutex<Option<Drawn>>>) {
    let mut renderer: Option<Renderer> = None;
    while let Ok(first) = rx.recv() {
        // Everything already waiting: set-ups all count, only the last frame
        // asked for does.
        let mut wanted = None;
        for m in std::iter::once(first).chain(rx.try_iter()) {
            match m {
                ToPreview::Setup(s) => renderer = Some(Renderer::new(s.tools, s.root, s.fonts, false)),
                ToPreview::Draw(r) => wanted = Some(r),
            }
        }
        let (Some(r), Some(q)) = (&mut renderer, wanted) else { continue };
        let frame = r.render(&q.doc, q.frame, q.w, q.h);
        let problem = r.errors.first().cloned().unwrap_or_default();
        *drawn.lock().unwrap_or_else(|e| e.into_inner()) = Some(Drawn { frame, problem });
        if q.playing {
            let ahead = q.doc.fps() as i64 * 2;
            r.warm(&q.doc, q.frame, ahead, q.w, q.h);
        }
    }
}

pub fn preview_request(mut preview: ResMut<Preview>, editor: Res<Editor>, transport: Res<Transport>, mut setup: Local<Option<(Option<PathBuf>, usize)>>) {
    let Some(tools) = editor.tools() else { return };
    let key = (editor.root.clone(), editor.fonts.list.len());
    if !preview.set_up || setup.as_ref() != Some(&key) {
        let s = Setup { tools: tools.clone(), root: editor.root.clone(), fonts: editor.fonts.clone() };
        if let Ok(tx) = preview.send.lock() {
            let _ = tx.send(ToPreview::Setup(s));
        }
        preview.set_up = true;
        preview.asked = None;
        *setup = Some(key);
    }
    let height = editor.preview_height.min(editor.doc.height);
    let same = preview.asked.as_ref().is_some_and(|(d, f, h)| Arc::ptr_eq(d, &editor.doc) && *f == transport.frame && *h == height);
    if same {
        return;
    }
    let (w, h) = output_size(&editor.doc, height);
    let q = Request { doc: editor.doc.clone(), frame: transport.frame, w, h, playing: transport.playing };
    if let Ok(tx) = preview.send.lock() {
        let _ = tx.send(ToPreview::Draw(q));
    }
    preview.asked = Some((editor.doc.clone(), transport.frame, height));
}

pub fn preview_show(preview: Res<Preview>, mut editor: ResMut<Editor>, mut images: ResMut<Assets<Image>>) {
    let Some(d) = preview.drawn.lock().ok().and_then(|mut d| d.take()) else { return };
    if let Some(mut img) = images.get_mut(&preview.image) {
        *img = picture(d.frame);
    }
    if editor.problem != d.problem {
        editor.problem = d.problem;
    }
}

// ── Jobs ───────────────────────────────────────────────────────────────────

/// Where imported files go once read.
#[derive(Clone, Debug)]
pub enum Then {
    Bin,
    Timeline { at: i64, row: Option<usize>, insert: bool },
}

enum Job {
    Setup,
    Fonts(Option<PathBuf>),
    Import { tools: Tools, root: Option<PathBuf>, paths: Vec<PathBuf>, then: Then },
    Thumbs { tools: Tools, path: PathBuf, media: Media },
}

enum Done {
    Setup(Option<Tools>),
    Hardware(Option<&'static str>),
    Fonts(Fonts),
    Import { found: Vec<Result<Media, String>>, then: Then },
    Thumbs { key: String, media: Media, result: Result<Frame, String> },
}

#[derive(Resource)]
pub struct Jobs {
    send: Mutex<Sender<Job>>,
    done: Mutex<Receiver<Done>>,
    /// Files whose picture and sound have been asked for.
    seen: HashSet<String>,
    pub store: Store,
}

impl Jobs {
    fn add(&self, j: Job) {
        if let Ok(tx) = self.send.lock() {
            let _ = tx.send(j);
        }
    }

    /// Looks for FFmpeg (again).
    pub fn look_for_tools(&self) {
        self.add(Job::Setup);
    }

    pub fn import(&self, editor: &mut Editor, paths: Vec<PathBuf>, then: Then) {
        let Some(tools) = editor.tools().cloned() else {
            editor.status = "FFmpeg is needed to read media; see the Media panel".into();
            return;
        };
        if paths.is_empty() {
            return;
        }
        editor.importing += 1;
        self.add(Job::Import { tools, root: editor.root.clone(), paths, then });
    }
}

fn worker(rx: Arc<Mutex<Receiver<Job>>>, tx: Sender<Done>) {
    loop {
        let job = {
            let Ok(rx) = rx.lock() else { return };
            match rx.recv() {
                Ok(j) => j,
                Err(_) => return,
            }
        };
        let done = match job {
            Job::Setup => {
                prune_cache();
                let tools = Tools::find();
                let _ = tx.send(Done::Setup(tools.clone()));
                Done::Hardware(tools.and_then(|t| hardware_encoder(&t)))
            }
            Job::Fonts(root) => Done::Fonts(Fonts::scan(root.as_deref())),
            Job::Import { tools, root, paths, then } => {
                let found = paths
                    .iter()
                    .map(|p| probe(&tools, p).map(|m| Media { path: relative(root.as_deref(), p), ..m }))
                    .collect();
                Done::Import { found, then }
            }
            Job::Thumbs { tools, path, media } => {
                let result = thumbnails(&tools, &path, &media);
                Done::Thumbs { key: media.path.clone(), media, result }
            }
        };
        if tx.send(done).is_err() {
            return;
        }
    }
}

pub fn start(world: &mut World) {
    let image = world.resource_mut::<Assets<Image>>().add(picture(Frame::filled(16, 9, [0; 3])));
    let (send, rx) = channel();
    let drawn = Arc::new(Mutex::new(None));
    let out = drawn.clone();
    std::thread::spawn(move || preview_thread(rx, out));
    world.insert_resource(Preview { image, send: Mutex::new(send), drawn, asked: None, set_up: false });

    let (send, rx) = channel();
    let (tx, done) = channel();
    let rx = Arc::new(Mutex::new(rx));
    // Two, so a long file's thumbnails do not hold up the next import.
    for _ in 0..2 {
        let (rx, tx) = (rx.clone(), tx.clone());
        std::thread::spawn(move || worker(rx, tx));
    }
    let jobs = Jobs { send: Mutex::new(send), done: Mutex::new(done), seen: HashSet::new(), store: Store::default() };
    jobs.look_for_tools();
    world.insert_resource(jobs);
}

/// Follows the open project: its folder is where media paths start and where
/// its fonts are.
pub fn track_project(
    project: Option<Res<renzora::CurrentProject>>,
    mut editor: ResMut<Editor>,
    mut view: ResMut<View>,
    jobs: Res<Jobs>,
    mut asked: Local<bool>,
) {
    let root = project.map(|p| p.path.clone());
    if editor.root == root && *asked {
        return;
    }
    *asked = true;
    jobs.add(Job::Fonts(root.clone()));
    if editor.root != root {
        editor.root = root;
        editor.recovery = crate::io::find_recovery(&editor);
        if crate::io::reopen_last(&mut editor) {
            view.fit = true;
        }
    }
}

pub fn collect(
    jobs: Res<Jobs>,
    mut editor: ResMut<Editor>,
    mut art: ResMut<MediaArt>,
    mut images: ResMut<Assets<Image>>,
    mut transport: ResMut<Transport>,
    mut clock: ResMut<Clock>,
) {
    let done: Vec<Done> = jobs.done.lock().map(|rx| rx.try_iter().collect()).unwrap_or_default();
    for d in done {
        match d {
            Done::Setup(t) => editor.tools = Some(t),
            Done::Hardware(h) => {
                editor.hardware = h;
                editor.export.hardware = h.is_some();
            }
            Done::Fonts(f) => editor.fonts = f,
            Done::Import { found, then } => {
                editor.importing = editor.importing.saturating_sub(1);
                let (media, bad): (Vec<_>, Vec<_>) = found.into_iter().partition(Result::is_ok);
                let media: Vec<Media> = media.into_iter().flatten().collect();
                let n = media.len();
                let ids = editor.edit("import", |d| add_to_bin(d, media));
                if let Some(id) = ids.last() {
                    editor.media = Some(*id);
                }
                if let Then::Timeline { at, row, insert } = then {
                    if !ids.is_empty() {
                        let place = if insert { Place::Insert } else { Place::Overwrite };
                        editor.add_to_timeline(&ids, at, row, place);
                        let f = transport.frame;
                        transport.seek(&mut clock, &editor.doc, f);
                    }
                } else if n > 0 {
                    editor.status = format!("Imported {}", plural(n, "file"));
                }
                if let Some(Err(e)) = bad.into_iter().next() {
                    editor.status = format!("Could not import {e}");
                }
            }
            Done::Thumbs { key, media, result } => {
                let a = art.items.entry(key).or_default();
                match result {
                    Ok(f) => {
                        let n = if media.kind == MediaKind::Image { 1 } else { thumb_count(media.duration) };
                        a.thumbs = Some((images.add(picture(f)), thumb_width(&media), n));
                    }
                    Err(e) => a.problem = Some(e),
                }
            }
        }
    }
}

/// Adds files to the bin, reusing the entry of one already there.
fn add_to_bin(d: &mut Doc, media: Vec<Media>) -> Vec<Id> {
    let mut ids = Vec::new();
    for m in media {
        if let Some(have) = d.media.iter().find(|x| x.path == m.path) {
            ids.push(have.id);
            continue;
        }
        let id = d.new_id();
        d.media.push(Media { id, ..m });
        ids.push(id);
    }
    ids
}

/// Asks for the pictures and sound of files new to the document, and draws
/// each waveform once its sound has been read.
pub fn media_art(
    mut jobs: ResMut<Jobs>,
    editor: Res<Editor>,
    mut art: ResMut<MediaArt>,
    mut images: ResMut<Assets<Image>>,
    mut waiting: Local<Vec<(String, f64)>>,
) {
    let Some(tools) = editor.tools() else { return };
    if editor.is_changed() {
        for m in &editor.doc.media {
            if jobs.seen.contains(&m.path) {
                continue;
            }
            jobs.seen.insert(m.path.clone());
            let path = resolve(editor.root.as_deref(), &m.path);
            if m.kind != MediaKind::Audio {
                jobs.add(Job::Thumbs { tools: tools.clone(), path: path.clone(), media: m.clone() });
            }
            if m.has_audio {
                jobs.store.load(tools, &path);
                waiting.push((m.path.clone(), m.duration));
            }
        }
    }
    if waiting.is_empty() {
        return;
    }
    waiting.retain(|(key, _)| {
        let Some(pcm) = jobs.store.get(&resolve(editor.root.as_deref(), key)) else { return false };
        if !pcm.finished() {
            return true;
        }
        let peaks = pcm.peaks.lock().unwrap_or_else(|e| e.into_inner());
        let a = art.items.entry(key.clone()).or_default();
        if peaks.is_empty() {
            a.problem = pcm.failed.lock().unwrap_or_else(|e| e.into_inner()).clone();
        } else {
            a.wave = Some((images.add(picture(waveform(&peaks))), peaks.len() as f64 / PEAKS as f64));
        }
        false
    });
}

/// A file's loudness as one wide white picture, tinted and cropped where it is
/// shown. Within what every graphics card can hold.
fn waveform(peaks: &[u8]) -> Frame {
    const H: u32 = 48;
    let w = peaks.len().clamp(1, 8192);
    let mut f = Frame::new(w as u32, H);
    for x in 0..w {
        let (a, b) = (x * peaks.len() / w, ((x + 1) * peaks.len() / w).max(x * peaks.len() / w + 1));
        let top = peaks[a..b.min(peaks.len())].iter().copied().max().unwrap_or(0);
        // Closer to how loud it sounds than the raw level, which leaves
        // speech as a flat line.
        let half = ((top as f32 / 255.0).powf(0.6) * H as f32 / 2.0).max(0.5);
        for y in 0..H {
            let d = (y as f32 + 0.5 - H as f32 / 2.0).abs();
            let a = (half - d + 0.5).clamp(0.0, 1.0);
            let i = ((y * w as u32 + x as u32) * 4) as usize;
            f.px[i..i + 4].copy_from_slice(&[255, 255, 255, (a * 255.0) as u8]);
        }
    }
    f
}

// ── Playing ────────────────────────────────────────────────────────────────

/// Moves the playhead, and hands the speakers the sound it passed over.
///
/// Sound goes to the engine's mixer as a stream that it drains at the
/// speaker's pace, so what matters is that exactly as many samples are pushed
/// as time has passed, with a small cushion against a late frame.
#[derive(Default)]
pub struct Feed {
    /// Samples the mixer is thought to still hold.
    held: f64,
    carry: f64,
    mixer: Option<(Option<PathBuf>, Mixer)>,
}

/// Seconds of cushion.
const CUSHION: f64 = 0.06;

pub fn playback(
    time: Res<Time<Real>>,
    editor: Res<Editor>,
    jobs: Res<Jobs>,
    mut transport: ResMut<Transport>,
    mut clock: ResMut<Clock>,
    mut meter: ResMut<Meter>,
    link: Option<ResMut<AudioLink>>,
    mut feed: Local<Feed>,
) {
    if !transport.playing {
        if meter.0 != [0.0; 2] {
            meter.0 = [0.0; 2];
        }
        feed.held = 0.0;
        return;
    }
    // A long stall is skipped over rather than raced through.
    let dt = time.delta_secs_f64().min(0.25);
    let doc = editor.doc.clone();
    let (start, end) = play_range(&transport, &doc);
    let (from, limit_s) = (clock.0, doc.seconds(end));
    let mut to = from + dt * transport.rate;
    let mut stop = false;
    if transport.rate > 0.0 && to >= limit_s {
        if transport.looping && end > start {
            to = doc.seconds(start);
        } else {
            to = doc.seconds((end - 1).max(0));
            stop = true;
        }
    } else if transport.rate < 0.0 && to <= 0.0 {
        to = 0.0;
        stop = true;
    }
    clock.0 = to;
    let frame = (to * doc.fps() + 1e-6).floor() as i64;
    if transport.frame != frame {
        transport.frame = frame;
    }

    if let Some(mut link) = link {
        if let Some(rate) = link.info().map(|i| i.sample_rate as f64) {
            feed.held = (feed.held - dt * rate).max(0.0);
            feed.carry += dt * rate;
            let n = feed.carry.floor() as usize;
            feed.carry -= n as f64;
            let mut out = vec![0f32; n * 2];
            if feed.mixer.as_ref().map(|m| &m.0) != Some(&editor.root) {
                feed.mixer = Some((editor.root.clone(), Mixer::new(jobs.store.clone(), editor.root.clone())));
            }
            // A jump back to the start of a loop is not something to play
            // through backwards.
            let jumped = (to - from) * transport.rate < 0.0 || stop;
            if let Some((_, m)) = feed.mixer.as_mut().filter(|_| !jumped) {
                m.mix(&doc, from, to, &mut out);
            }
            limit(&mut out);
            let peak = |c: usize| out.iter().skip(c).step_by(2).fold(0f32, |a, b| a.max(b.abs()));
            // Falls slowly, as a meter's needle does.
            let fall = (-dt * 6.0).exp() as f32;
            let level = [peak(0).max(meter.0[0] * fall), peak(1).max(meter.0[1] * fall)];
            if meter.0 != level {
                meter.0 = level;
            }
            let short = (CUSHION * rate - feed.held).max(0.0) as usize;
            if short > 0 {
                link.push_frames("Master", &vec![0.0; short * 2]);
            }
            link.push_frames("Master", &out);
            feed.held += (short + n) as f64;
        }
    }
    if stop {
        transport.playing = false;
    }
}

// ── Exporting ──────────────────────────────────────────────────────────────

pub fn export_progress(mut exporting: ResMut<Exporting>, mut editor: ResMut<Editor>, toasts: Option<ResMut<renzora::ui::widgets::ToastQueue>>) {
    use renzora::ui::widgets::Tone;
    // Read without marking it changed; the panel's bar has its own way of
    // following (see `panel::export`).
    let Some(result) = exporting.bypass_change_detection().0.as_mut().and_then(|j| j.finished()) else { return };
    let Some(job) = exporting.0.take() else { return };
    let name = job.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (tone, text) = match result {
        Ok(()) => {
            editor.export.last = Some(job.path.clone());
            (Tone::Success, format!("Exported {name} in {:.0} s", job.started.elapsed().as_secs_f32().max(1.0)))
        }
        Err(e) if e == CANCELLED => (Tone::Info, "Export cancelled".to_string()),
        Err(e) => (Tone::Error, format!("The export failed: {e}")),
    };
    editor.status = text.clone();
    if let Some(mut t) = toasts {
        t.push(tone, text);
    }
}
