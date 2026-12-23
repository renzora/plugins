//! Opening, saving, and not losing work.

use std::path::{Path, PathBuf};
use std::time::Instant;

use bevy::prelude::*;

use crate::export::free_name;
use crate::ffmpeg;
use crate::model::Doc;
use crate::state::{stem, Clock, Editor, Exporting, Pending, Transport};
use crate::work::{Jobs, Then};

pub const EXTENSION: &str = "rvideo";

/// Where edits and exports are kept.
pub fn videos_dir(editor: &Editor) -> Option<PathBuf> {
    match &editor.path {
        Some(p) => p.parent().map(Path::to_path_buf),
        None => editor.root.as_ref().map(|r| r.join("videos")),
    }
}

/// Writes through a temporary file, so a crash midway leaves the old one.
fn write(path: &Path, text: &str) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("Could not save {}: {e}", path.display());
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(fail)?;
    }
    let part = path.with_extension("tmp");
    std::fs::write(&part, text).map_err(fail)?;
    std::fs::rename(&part, path).map_err(fail)
}

/// Saves under the project's name. A new name is a new file, leaving the old
/// one as it was.
pub fn save(editor: &mut Editor) -> bool {
    let Some(dir) = videos_dir(editor) else {
        editor.status = "Open a Renzora project first, to have somewhere to save".into();
        return false;
    };
    let same = editor.path.as_ref().is_some_and(|p| stem(p) == editor.name);
    // `free_name` also takes out what a file name cannot hold.
    let path = if same { editor.path.clone().unwrap_or_default() } else { free_name(&dir, &editor.name, EXTENSION) };
    let result = editor.doc.to_json().and_then(|t| write(&path, &t));
    match result {
        Ok(()) => {
            editor.name = stem(&path);
            editor.status = format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy());
            editor.path = Some(path);
            editor.mark_saved();
            discard_recovery(editor);
            remember(editor);
            true
        }
        Err(e) => {
            editor.status = e;
            false
        }
    }
}

/// Opens or starts something else, asking first if there is work to lose.
pub fn request(world: &mut World, what: Pending) {
    let mut editor = world.resource_mut::<Editor>();
    if editor.dirty() {
        editor.pending = Some(what);
        return;
    }
    go(world, what);
}

pub fn go(world: &mut World, what: Pending) {
    {
        let mut editor = world.resource_mut::<Editor>();
        editor.pending = None;
        match what {
            Pending::New => {
                editor.load(Doc::default(), "Untitled".into(), None);
                editor.status = "New edit".into();
            }
            Pending::Open(path) => {
                let doc = std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|t| Doc::from_json(&t));
                match doc {
                    Ok(d) => {
                        editor.load(d, stem(&path), Some(path));
                        remember(&editor);
                        editor.status.clear();
                    }
                    Err(e) => {
                        editor.status = format!("Could not open {}: {e}", path.display());
                        return;
                    }
                }
            }
        }
    }
    rewind(world);
}

fn rewind(world: &mut World) {
    let doc = world.resource::<Editor>().doc.clone();
    world.resource_scope(|world, mut t: Mut<Transport>| {
        t.playing = false;
        t.seek(&mut world.resource_mut::<Clock>(), &doc, 0);
    });
    world.resource_mut::<crate::state::View>().fit = true;
}

/// The system's own file dialog. Blocks while it is open, as the editor's
/// other dialogs do.
pub fn import_dialog(world: &mut World) {
    let all: Vec<&str> = [ffmpeg::VIDEO_EXT, ffmpeg::AUDIO_EXT, ffmpeg::IMAGE_EXT].concat();
    let start = world.resource::<Editor>().root.clone();
    let mut d = rfd::FileDialog::new()
        .set_title("Import media")
        .add_filter("Video, sound and pictures", &all)
        .add_filter("Video", ffmpeg::VIDEO_EXT)
        .add_filter("Sound", ffmpeg::AUDIO_EXT)
        .add_filter("Pictures", ffmpeg::IMAGE_EXT);
    if let Some(s) = start {
        d = d.set_directory(s);
    }
    if let Some(paths) = d.pick_files() {
        world.resource_scope(|world, mut e: Mut<Editor>| {
            world.resource::<Jobs>().import(&mut e, paths, Then::Bin);
        });
    }
}

// ── Picking up where it was left ───────────────────────────────────────────

fn last_path(editor: &Editor) -> Option<PathBuf> {
    Some(editor.root.as_ref()?.join(".renzora/video_editor/last.txt"))
}

/// Notes which edit is open, for the next session.
fn remember(editor: &Editor) {
    if let (Some(at), Some(p)) = (last_path(editor), &editor.path) {
        // Only a convenience: failing to note it is not worth a message.
        let _ = write(&at, &crate::render::relative(editor.root.as_deref(), p));
    }
}

/// Opens the edit this project had open last, unless there is work in hand.
/// Answers whether it did.
pub fn reopen_last(editor: &mut Editor) -> bool {
    if editor.dirty() || editor.doc.duration() > 0 {
        return false;
    }
    let Some(text) = last_path(editor).and_then(|p| std::fs::read_to_string(p).ok()) else { return false };
    let path = crate::render::resolve(editor.root.as_deref(), text.trim());
    let Some(doc) = std::fs::read_to_string(&path).ok().and_then(|t| Doc::from_json(&t).ok()) else { return false };
    editor.load(doc, stem(&path), Some(path));
    true
}

// ── Recovery ───────────────────────────────────────────────────────────────

fn recovery_path(editor: &Editor) -> Option<PathBuf> {
    Some(editor.root.as_ref()?.join(".renzora/video_editor").join(format!("recovery.{EXTENSION}")))
}

pub fn find_recovery(editor: &Editor) -> Option<PathBuf> {
    recovery_path(editor).filter(|p| p.is_file())
}

pub fn restore_recovery(world: &mut World) {
    {
        let mut editor = world.resource_mut::<Editor>();
        let Some(p) = editor.recovery.take() else { return };
        match std::fs::read_to_string(&p).map_err(|e| e.to_string()).and_then(|t| Doc::from_json(&t)) {
            Ok(d) => {
                editor.load(d, "Recovered".into(), None);
                editor.mark_unsaved();
                editor.status = "Restored the unsaved edit. Name it and save it to keep it".into();
            }
            Err(e) => {
                editor.status = format!("The unsaved edit could not be read: {e}");
                return;
            }
        }
    }
    rewind(world);
}

pub fn discard_recovery(editor: &mut Editor) {
    editor.recovery = None;
    if let Some(p) = recovery_path(editor) {
        let _ = std::fs::remove_file(p);
    }
}

/// Keeps a copy of unsaved work. Not while an older one is still waiting to be
/// restored or thrown away, which it would replace.
pub fn autosave(editor: Res<Editor>, mut last: Local<Option<(Instant, std::sync::Arc<Doc>)>>) {
    let due = last.as_ref().is_none_or(|(t, _)| t.elapsed().as_secs() >= 20);
    if !due || editor.recovery.is_some() {
        return;
    }
    let unchanged = last.as_ref().is_some_and(|(_, d)| std::sync::Arc::ptr_eq(d, &editor.doc));
    *last = Some((Instant::now(), editor.doc.clone()));
    if unchanged || !editor.dirty() {
        return;
    }
    if let (Some(p), Ok(text)) = (recovery_path(&editor), editor.doc.to_json()) {
        // Off the main thread: a disk that is slow to answer is not worth a
        // hitch every twenty seconds.
        std::thread::spawn(move || {
            let _ = write(&p, &text);
        });
    }
}

// ── Exporting ──────────────────────────────────────────────────────────────

pub fn start_export(world: &mut World) {
    use crate::state::HEIGHTS;
    if world.resource::<Exporting>().0.is_some() {
        return;
    }
    let store = world.resource::<Jobs>().store.clone();
    let mut editor = world.resource_mut::<Editor>();
    let Some(tools) = editor.tools().cloned() else {
        editor.status = "FFmpeg is needed to export; see the Media panel".into();
        return;
    };
    let Some(dir) = videos_dir(&editor) else {
        editor.status = "Open a Renzora project first, to have somewhere to export to".into();
        return;
    };
    if editor.doc.duration() == 0 {
        editor.status = "There is nothing on the timeline yet".into();
        return;
    }
    let f = &editor.export;
    let settings = crate::export::Settings {
        format: f.format,
        quality: f.quality,
        height: match HEIGHTS.get(f.height) {
            Some(0) | None => editor.doc.height,
            Some(h) => *h,
        },
        hardware: editor.hardware.filter(|_| f.hardware),
        range: editor.doc.range.filter(|_| f.range_only).unwrap_or((0, editor.doc.duration())),
        path: free_name(&dir, &editor.name, f.format.ext()),
    };
    let job = crate::export::start(tools, editor.root.clone(), editor.fonts.clone(), store, editor.doc.clone(), settings);
    editor.status = format!("Exporting {}", job.path.file_name().unwrap_or_default().to_string_lossy());
    world.resource_mut::<Exporting>().0 = Some(job);
}

/// The frame under the playhead as a PNG, at full size.
pub fn save_frame(world: &mut World) {
    let frame = world.resource::<Transport>().frame;
    let mut editor = world.resource_mut::<Editor>();
    let (Some(tools), Some(dir)) = (editor.tools().cloned(), videos_dir(&editor)) else {
        editor.status = "Saving a frame needs FFmpeg and an open project".into();
        return;
    };
    let path = free_name(&dir, &format!("{} frame {frame}", editor.name), "png");
    let (doc, root, fonts) = (editor.doc.clone(), editor.root.clone(), editor.fonts.clone());
    editor.status = format!("Saved {}", path.file_name().unwrap_or_default().to_string_lossy());
    std::thread::spawn(move || {
        let mut r = crate::render::Renderer::new(tools, root, fonts, true);
        let f = r.render(&doc, frame, doc.width, doc.height);
        let saved = std::fs::create_dir_all(&dir).map_err(|e| e.to_string()).and_then(|_| {
            crate::work::picture(f).try_into_dynamic().map_err(|e| e.to_string())?.to_rgb8().save(&path).map_err(|e| e.to_string())
        });
        if let Err(e) = saved {
            renzora::console_log::console_error("Video Editor", format!("Could not save {} ({e})", path.display()));
        }
    });
}
