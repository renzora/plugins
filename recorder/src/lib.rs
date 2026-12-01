//! Recorder: capture the editor window or the scene viewport to a video.
//!
//! **Window** records the whole editor as you see it, panels, menus and the
//! Key Display overlay included: the one to use for a tutorial. **Viewport**
//! records only what the scene camera renders, at the viewport's render
//! resolution, with no editor chrome: the one for a trailer or a bug report.
//!
//! Start and stop it with the record button in the top bar, with F9, or by
//! clicking the red timer in the status bar. Recordings go to the project's
//! `recordings/` folder, or to `Videos/Renzora` when no project is open.
//!
//! Frames are taken with Bevy's `Screenshot`, which reads back from the GPU
//! asynchronously, and handed to a writer thread (see [`encoder`]); nothing on
//! the main thread waits for the GPU or for the encoder.

mod encoder;
mod settings;

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;

use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, ScreenshotCaptured};
use renzora::core::console_log::{console_error, console_info, console_success, console_warn};
use renzora::core::keybindings::KeyBinding;
use renzora::core::viewport_types::ViewportState;
use renzora::{
    AppEditorExt, RenzoraShellExt, ShellActionInvoked, ShellActionItem, ShellStatusAlign, ShellStatusItem,
    ShellStatusSegment, ShortcutEntry, SplashState,
};

use encoder::{Frame, Output, Progress, Summary};

const CATEGORY: &str = "Recorder";
const ACTION_TOGGLE: &str = "recorder.toggle";
const ACTION_OPEN: &str = "recorder.open_folder";
/// Screenshots allowed in flight at once. Enough to cover the GPU readback
/// latency at 60 fps; past it, capture waits and the next frame repeats over
/// the gap (see [`encoder`]), which is what keeps memory flat when the encoder
/// is slower than the editor.
const MAX_INFLIGHT: usize = 4;
/// How long a stalled pipeline is given before its lost screenshots are
/// written off. Long enough that a slow PNG encode is not mistaken for one.
const STALL_SECS: f32 = 3.0;
/// How long the "saved" segment stays in the status bar.
const SAVED_SECS: f32 = 12.0;

pub(crate) const FPS_CHOICES: [u32; 3] = [24, 30, 60];

#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Config {
    /// 0 the editor window, 1 the scene viewport.
    pub source: usize,
    /// Index into [`FPS_CHOICES`].
    pub fps: usize,
    /// 0 MP4 (needs ffmpeg), 1 PNG sequence.
    pub format: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self { source: 0, fps: 1, format: 0 }
    }
}

impl Config {
    fn fps(&self) -> u32 {
        FPS_CHOICES[self.fps.min(FPS_CHOICES.len() - 1)]
    }
}

/// A recording in progress.
struct Session {
    source: usize,
    fps: u32,
    started: f32,
    /// Video frames covered by screenshots requested so far.
    covered: u64,
    next_seq: u64,
    tx: Sender<Frame>,
    handle: JoinHandle<Result<Summary, String>>,
    progress: Arc<Progress>,
    path: PathBuf,
    /// For the stall check: what `written` was, and when it last moved.
    last_written: u64,
    last_progress: f32,
}

/// A recording that has stopped capturing and is still being written out.
struct Finishing {
    handle: JoinHandle<Result<Summary, String>>,
    path: PathBuf,
    fps: u32,
    stopped: f32,
}

#[derive(Resource)]
pub(crate) struct Recorder {
    pub config: Config,
    session: Option<Session>,
    finishing: Vec<Finishing>,
    /// The last file written and when, for the status bar's "saved" link.
    saved: Option<(PathBuf, f32)>,
}

impl Default for Recorder {
    fn default() -> Self {
        Self { config: settings::load_config(), session: None, finishing: Vec::new(), saved: None }
    }
}

/// Marks our screenshot entities, so a recording that stops with some never
/// delivered can despawn them. Each one's observer holds a sender, and the
/// writer thread only finishes once every sender is gone.
#[derive(Component)]
struct RecorderShot;

fn now(world: &World) -> f32 {
    world.get_resource::<Time<Real>>().map(|t| t.elapsed_secs()).unwrap_or(0.0)
}

fn toggle(world: &mut World) {
    let recording = world.get_resource::<Recorder>().is_some_and(|r| r.session.is_some());
    if recording {
        stop(world);
    } else {
        start(world);
    }
}

fn start(world: &mut World) {
    let t = now(world);
    let Some(config) = world.get_resource::<Recorder>().map(|r| r.config.clone()) else { return };

    if config.source == 1 && world.get_resource::<ViewportState>().and_then(|v| v.image_handle.clone()).is_none() {
        console_warn(CATEGORY, "There is no scene viewport to record. Open the Scene panel, or record the window.");
        return;
    }

    let dir = output_dir(world);
    let ffmpeg = if config.format == 0 { find_ffmpeg() } else { None };
    if config.format == 0 && ffmpeg.is_none() {
        console_warn(
            CATEGORY,
            "ffmpeg was not found on PATH, so this recording is saved as PNG frames. Install ffmpeg to record MP4.",
        );
    }
    let (output, path) = match ffmpeg {
        Some(ffmpeg) => {
            let path = next_free(&dir, "mp4");
            (Output::Mp4 { ffmpeg, path: path.clone() }, path)
        }
        None => {
            let path = next_free(&dir, "");
            (Output::Png { dir: path.clone() }, path)
        }
    };

    let fps = config.fps();
    let progress = Arc::new(Progress::default());
    let (tx, handle) = encoder::spawn(output, fps, progress.clone());
    let what = if config.source == 0 { "the editor window" } else { "the scene viewport" };
    console_info(CATEGORY, format!("Recording {what} at {fps} fps to {}", path.display()));

    if let Some(mut r) = world.get_resource_mut::<Recorder>() {
        r.session = Some(Session {
            source: config.source,
            fps,
            started: t,
            covered: 0,
            next_seq: 0,
            tx,
            handle,
            progress,
            path,
            last_written: 0,
            last_progress: t,
        });
    }
}

fn stop(world: &mut World) {
    let t = now(world);
    let Some(mut r) = world.get_resource_mut::<Recorder>() else { return };
    let Some(session) = r.session.take() else { return };
    // Dropping our sender is half of ending the stream; the screenshots still
    // in flight hold the rest and let go as they land.
    let Session { handle, path, tx, fps, .. } = session;
    drop(tx);
    r.finishing.push(Finishing { handle, path, fps, stopped: t });
}

/// Request a screenshot whenever the clock says a new video frame is due.
fn capture(
    mut commands: Commands,
    mut recorder: ResMut<Recorder>,
    viewport: Option<Res<ViewportState>>,
    shots: Query<Entity, With<RecorderShot>>,
    time: Res<Time<Real>>,
) {
    let t = time.elapsed_secs();
    let Some(s) = recorder.session.as_mut() else { return };

    let written = s.progress.written.load(Ordering::Relaxed);
    if written != s.last_written {
        s.last_written = written;
        s.last_progress = t;
    }
    let inflight = s.progress.inflight.load(Ordering::Relaxed);
    if inflight >= MAX_INFLIGHT {
        // Full, and nothing has been written for a while: the screenshots out
        // there are not coming back (a minimised window presents nothing).
        // Write them off so the recording resumes when the window does.
        if t - s.last_progress > STALL_SECS {
            for e in &shots {
                commands.entity(e).try_despawn();
            }
            s.progress.inflight.store(0, Ordering::Relaxed);
            s.last_progress = t;
        }
        return;
    }

    let due = ((t - s.started) * s.fps as f32).floor() as u64 + 1;
    if due <= s.covered {
        return;
    }

    let shot = if s.source == 0 {
        Screenshot::primary_window()
    } else {
        match viewport.as_ref().and_then(|v| v.image_handle.clone()) {
            Some(h) => Screenshot::image(h),
            // The viewport went away mid-recording (its panel was closed).
            // Skip; the next frame that can be taken repeats over the gap.
            None => return,
        }
    };

    let repeat = due - s.covered;
    s.covered = due;
    let seq = s.next_seq;
    s.next_seq += 1;
    s.progress.inflight.fetch_add(1, Ordering::Relaxed);
    let tx = s.tx.clone();
    commands
        .spawn((shot, RecorderShot, renzora::HideInHierarchy))
        .observe(move |mut captured: On<ScreenshotCaptured>, mut commands: Commands| {
            commands.entity(captured.event_target()).try_despawn();
            // Taken, not cloned: a 1080p frame is 8 MB, sixty times a second.
            let image = std::mem::take(&mut captured.event_mut().image);
            let _ = tx.send(Frame { seq, repeat, image });
        });
}

/// Collect finished recordings and report them.
fn finish(mut commands: Commands, mut recorder: ResMut<Recorder>, shots: Query<Entity, With<RecorderShot>>, time: Res<Time<Real>>) {
    let t = time.elapsed_secs();
    let recording = recorder.session.is_some();
    let mut i = 0;
    while i < recorder.finishing.len() {
        let f = &recorder.finishing[i];
        if !f.handle.is_finished() {
            // A screenshot that will never be delivered keeps its sender, and
            // with it the writer thread, alive. Past a grace period, drop them.
            if !recording && t - f.stopped > 1.5 {
                for e in &shots {
                    commands.entity(e).try_despawn();
                }
            }
            i += 1;
            continue;
        }
        let f = recorder.finishing.remove(i);
        match f.handle.join() {
            Ok(Ok(summary)) => {
                let secs = summary.frames as f32 / f.fps as f32;
                console_success(
                    CATEGORY,
                    format!(
                        "Saved {} ({}x{}, {:.1} s, {} fps)",
                        f.path.display(),
                        summary.width,
                        summary.height,
                        secs,
                        f.fps
                    ),
                );
                recorder.saved = Some((f.path, t));
            }
            Ok(Err(e)) => console_error(CATEGORY, format!("Recording failed: {e}")),
            Err(_) => console_error(CATEGORY, "Recording failed: the encoder thread panicked"),
        }
    }
}

/// The top-bar button and the status-bar segments both arrive as shell actions.
fn actions(mut commands: Commands, mut invoked: MessageReader<ShellActionInvoked>) {
    for action in invoked.read() {
        match action.0 {
            ACTION_TOGGLE => commands.queue(toggle),
            ACTION_OPEN => commands.queue(open_saved),
            _ => {}
        }
    }
}

fn open_saved(world: &mut World) {
    let dir = world
        .get_resource::<Recorder>()
        .and_then(|r| r.saved.as_ref())
        .and_then(|(p, _)| p.parent().map(Path::to_path_buf));
    if let Some(dir) = dir {
        open_folder(&dir);
    }
}

/// Red, as in the status bar's `REC` timer.
const REC_RED: [u8; 3] = [235, 72, 72];
/// One full pulse of the recording button, in seconds.
const PULSE_SECS: f32 = 1.2;

/// While recording, turn the top bar's record glyph red and pulse it; put it
/// back to the theme's muted grey when recording stops.
///
/// The shell API has no "active" state for a tool button, so this reaches the
/// button the shell built by the name it gives every action
/// (`top-action:<id>`) and recolours the glyph, which the shell styles once
/// and never binds.
///
/// Every button with that name, not the first: the shell can hold more than
/// one copy of the top bar (a rebuilt chrome, a hidden one), and tinting
/// whichever the query happened to return first left the visible one grey.
/// Looked up each frame for the same reason, since a theme or layout change
/// rebuilds them; it only runs while recording and for one frame after.
fn tint_button(
    recorder: Res<Recorder>,
    time: Res<Time<Real>>,
    buttons: Query<(&Name, &Children)>,
    mut texts: Query<&mut TextColor>,
    mut lit: Local<bool>,
) {
    let recording = recorder.session.is_some();
    if !recording && !*lit {
        return;
    }
    let target = format!("top-action:{ACTION_TOGGLE}");

    let color = if recording {
        // Eased between full red and a dimmed red, never off, so the button
        // still reads as "this is the one that is recording" at the trough.
        let phase = (time.elapsed_secs() / PULSE_SECS) * std::f32::consts::TAU;
        let k = 0.5 + 0.5 * phase.cos();
        let [r, g, b] = REC_RED;
        Color::srgba_u8(r, g, b, 255).with_alpha(0.35 + 0.65 * k)
    } else {
        renzora::ui::theme::rgb(renzora::ui::theme::text_muted())
    };
    for (_, children) in buttons.iter().filter(|(n, _)| n.as_str() == target) {
        for child in children.iter() {
            if let Ok(mut t) = texts.get_mut(child) {
                if t.0 != color {
                    t.0 = color;
                }
            }
        }
    }
    *lit = recording;
}

fn status(world: &World) -> Vec<ShellStatusSegment> {
    let Some(r) = world.get_resource::<Recorder>() else { return Vec::new() };
    let t = now(world);
    if let Some(s) = &r.session {
        let secs = (t - s.started).max(0.0) as u64;
        return vec![ShellStatusSegment::new("record", format!("REC {}:{:02}", secs / 60, secs % 60), [235, 72, 72])
            .action(ACTION_TOGGLE)];
    }
    if !r.finishing.is_empty() {
        return vec![ShellStatusSegment::new("hourglass", "Saving recording...", [170, 170, 170])];
    }
    if let Some((path, at)) = &r.saved {
        if t - at < SAVED_SECS {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return vec![ShellStatusSegment::new("folder-open", format!("Saved {name}"), [110, 200, 120]).action(ACTION_OPEN)];
        }
    }
    Vec::new()
}

/// `<project>/recordings`, or `Videos/Renzora` with no project open.
fn output_dir(world: &World) -> PathBuf {
    if let Some(p) = world.get_resource::<renzora::CurrentProject>() {
        return p.path.join("recordings");
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join("Videos").join("Renzora")
}

/// `recording-001.mp4`, `recording-002.mp4`, ...: the first name not taken.
/// Numbered rather than timestamped because the standard library has no local
/// time, and a UTC stamp in a filename reads as the wrong hour to most people.
/// `ext` empty names a folder, for a PNG sequence.
fn next_free(dir: &Path, ext: &str) -> PathBuf {
    for n in 1.. {
        let name = if ext.is_empty() { format!("recording-{n:03}") } else { format!("recording-{n:03}.{ext}") };
        let p = dir.join(name);
        if !p.exists() {
            return p;
        }
    }
    unreachable!("an unbounded range always yields a free name")
}

fn find_ffmpeg() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(exe))
        .find(|p| p.is_file())
}

fn open_folder(dir: &Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if let Err(e) = std::process::Command::new(program).arg(dir).spawn() {
        console_warn(CATEGORY, format!("Could not open {} ({e})", dir.display()));
    }
}

#[derive(Default)]
pub struct RecorderPlugin;

impl Plugin for RecorderPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Recorder>()
            .add_systems(
                Update,
                (actions, capture, finish, tint_button).chain().run_if(in_state(SplashState::Editor)),
            );
        app.register_shell_tool(ShellActionItem {
            id: ACTION_TOGGLE,
            icon: "record",
            label: None,
            color: None,
            tooltip: || "Start or stop recording (F9)".to_string(),
            order: 0,
        });
        app.register_shell_status_item(ShellStatusItem {
            id: "recorder",
            align: ShellStatusAlign::Left,
            order: -100,
            render: status,
        });
        app.register_shortcut(ShortcutEntry::new(
            "recorder.toggle",
            "Start / Stop Recording",
            "Tools",
            KeyBinding::new(KeyCode::F9),
            toggle,
        ));
        settings::register(app);
    }
}

renzora::plugin!(RecorderPlugin, Editor);
