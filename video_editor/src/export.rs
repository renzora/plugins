//! Writing the finished video, on a thread of its own.
//!
//! The sound is mixed first, to a temporary file, then frames are drawn on
//! one thread and handed to FFmpeg on another. The result is written under a
//! temporary name and renamed when it is whole, so a cancelled or failed
//! export leaves no broken video behind.

use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::mpsc::sync_channel;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::audio::{limit, Mixer, Store, RATE};
use crate::ffmpeg::{ffmpeg, Errors, Owned, Tools};
use crate::model::{Doc, TrackKind};
use crate::render::{resolve, Renderer};
use crate::titles::Fonts;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Format {
    #[default]
    H264,
    H265,
    Vp9,
    ProRes,
    Gif,
    Wav,
    Mp3,
}

impl Format {
    pub const ALL: &'static [Format] =
        &[Format::H264, Format::H265, Format::Vp9, Format::ProRes, Format::Gif, Format::Wav, Format::Mp3];

    pub fn name(self) -> &'static str {
        match self {
            Format::H264 => "MP4 (H.264)",
            Format::H265 => "MP4 (H.265)",
            Format::Vp9 => "WebM (VP9)",
            Format::ProRes => "MOV (ProRes 422)",
            Format::Gif => "Animated GIF",
            Format::Wav => "Sound only (WAV)",
            Format::Mp3 => "Sound only (MP3)",
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Format::H264 | Format::H265 => "mp4",
            Format::Vp9 => "webm",
            Format::ProRes => "mov",
            Format::Gif => "gif",
            Format::Wav => "wav",
            Format::Mp3 => "mp3",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Format::H264 => "Plays everywhere, and in a Renzora game as a Video.",
            Format::H265 => "About half the size of H.264, for newer devices.",
            Format::Vp9 => "For the web. Slow to write.",
            Format::ProRes => "Large and nearly lossless, for more editing elsewhere.",
            Format::Gif => "Silent and short. Best under ten seconds.",
            Format::Wav => "Uncompressed.",
            Format::Mp3 => "Small, for sharing.",
        }
    }

    pub fn has_picture(self) -> bool {
        !matches!(self, Format::Wav | Format::Mp3)
    }

    pub fn has_sound(self) -> bool {
        self != Format::Gif
    }
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub format: Format,
    /// 0 (smallest) to 100 (best).
    pub quality: f32,
    /// Output height; the width follows the project's shape.
    pub height: u32,
    /// The graphics card's encoder family, to use it.
    pub hardware: Option<&'static str>,
    /// Frames, first and one past the last.
    pub range: (i64, i64),
    pub path: PathBuf,
}

/// The output size: the project's shape at the chosen height, both even.
pub fn output_size(doc: &Doc, height: u32) -> (u32, u32) {
    let h = height.clamp(16, 4320) & !1;
    let w = (h as f64 * doc.width as f64 / doc.height as f64 / 2.0).round() as u32 * 2;
    (w.max(16), h)
}

/// A name that does not replace anything: `cut.mp4`, then `cut 2.mp4`.
pub fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let bad = |c: char| c.is_control() || "<>:\"/\\|?*".contains(c);
    let clean: String = stem.chars().map(|c| if bad(c) { '_' } else { c }).collect();
    let clean = clean.trim().trim_end_matches('.');
    let stem = if clean.is_empty() { "video" } else { clean };
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{stem} {n}.{ext}"));
        n += 1;
    }
    p
}

#[derive(Default)]
pub struct Progress {
    pub done: AtomicI64,
    pub cancel: AtomicBool,
}

pub struct Job {
    pub progress: Arc<Progress>,
    pub total: i64,
    pub path: PathBuf,
    pub started: Instant,
    thread: Option<JoinHandle<Result<(), String>>>,
}

impl Job {
    pub fn fraction(&self) -> f32 {
        (self.progress.done.load(Ordering::Relaxed) as f32 / self.total.max(1) as f32).clamp(0.0, 1.0)
    }

    pub fn cancel(&self) {
        self.progress.cancel.store(true, Ordering::Relaxed);
    }

    /// The outcome, once there is one.
    pub fn finished(&mut self) -> Option<Result<(), String>> {
        if !self.thread.as_ref()?.is_finished() {
            return None;
        }
        Some(self.thread.take()?.join().unwrap_or_else(|_| Err("the export crashed".into())))
    }
}

pub const CANCELLED: &str = "cancelled";

pub fn start(tools: Tools, root: Option<PathBuf>, fonts: Fonts, store: Store, doc: Arc<Doc>, s: Settings) -> Job {
    let progress = Arc::new(Progress::default());
    let (total, path, p) = ((s.range.1 - s.range.0).max(1), s.path.clone(), progress.clone());
    let thread = std::thread::spawn(move || run(&tools, root, fonts, store, &doc, &s, &p));
    Job { progress, total, path, started: Instant::now(), thread: Some(thread) }
}

/// Deletes a temporary file however the export ends.
struct Temp(PathBuf);

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run(tools: &Tools, root: Option<PathBuf>, fonts: Fonts, store: Store, doc: &Arc<Doc>, s: &Settings, progress: &Arc<Progress>) -> Result<(), String> {
    let (first, last) = s.range;
    if last <= first {
        return Err("there is nothing on the timeline to export".into());
    }
    if let Some(dir) = s.path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {} ({e})", dir.display()))?;
    }
    // Hidden and with its real extension last, which is how FFmpeg picks the
    // container.
    let name = s.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let part = Temp(s.path.with_file_name(format!(".exporting-{name}")));

    let heard = s.format.has_sound()
        && doc.tracks.iter().enumerate().any(|(i, t)| t.kind == TrackKind::Audio && doc.audible(i) && !t.clips.is_empty());
    if !heard && !s.format.has_picture() {
        return Err("there is no sound on the timeline to export".into());
    }
    let sound = match heard {
        true => Some(mix_to_file(tools, &root, &store, doc, s, progress)?),
        false => None,
    };

    let mut cmd = ffmpeg(tools);
    cmd.arg("-y");
    let (w, h) = output_size(doc, s.height);
    if s.format.has_picture() {
        cmd.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-video_size", &format!("{w}x{h}")]);
        cmd.args(["-framerate", &format!("{}/{}", doc.fps_num, doc.fps_den), "-i", "pipe:0"]);
    }
    if let Some(t) = &sound {
        cmd.args(["-f", "f32le", "-ac", "2", "-ar", &RATE.to_string(), "-i"]).arg(&t.0);
    }
    encode_args(&mut cmd, s, sound.is_some());
    cmd.arg(&part.0);
    let child = cmd
        .stdin(if s.format.has_picture() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start FFmpeg ({e})"))?;
    let mut child = Owned(child);
    let errors = child.0.stderr.take().map(Errors::read);

    let mut fed = Ok(());
    if let Some(mut stdin) = child.0.stdin.take() {
        // A few frames of slack, so drawing and encoding overlap without
        // piling up pictures.
        let (tx, rx) = sync_channel::<Vec<u8>>(3);
        let writer = std::thread::spawn(move || -> std::io::Result<()> {
            for px in rx {
                stdin.write_all(&px)?;
            }
            Ok(())
        });
        let mut r = Renderer::new(tools.clone(), root, fonts, true);
        for f in first..last {
            if progress.cancel.load(Ordering::Relaxed) {
                fed = Err(CANCELLED.to_string());
                break;
            }
            let frame = r.render(doc, f, w, h);
            // A preview can shrug off a missing clip; a finished video with
            // one silently gone is worse than no video.
            if let Some(e) = r.errors.first() {
                fed = Err(e.clone());
                break;
            }
            if tx.send(frame.px).is_err() {
                // FFmpeg has gone; its own message says why.
                break;
            }
            progress.done.store(f - first + 1, Ordering::Relaxed);
        }
        if fed.is_err() {
            // Before waiting for the writer, which may be stuck on a full pipe.
            let _ = child.0.kill();
        }
        drop(tx);
        let _ = writer.join();
    }
    fed?;
    let status = loop {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        match child.0.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(e) => return Err(format!("FFmpeg did not finish ({e})")),
        }
    };
    if !status.success() {
        return Err(errors.map_or_else(|| "FFmpeg failed".into(), Errors::last));
    }
    std::fs::rename(&part.0, &s.path).map_err(|e| format!("cannot write {} ({e})", s.path.display()))?;
    progress.done.store(last - first, Ordering::Relaxed);
    Ok(())
}

fn mix_to_file(tools: &Tools, root: &Option<PathBuf>, store: &Store, doc: &Doc, s: &Settings, progress: &Progress) -> Result<Temp, String> {
    // Every file's sound has to be decoded first.
    for c in doc.tracks.iter().filter(|t| t.kind == TrackKind::Audio).flat_map(|t| &t.clips) {
        let Some(m) = c.media().and_then(|id| doc.media(id)) else { continue };
        let pcm = store.load(tools, &resolve(root.as_deref(), &m.path));
        while !pcm.finished() {
            if progress.cancel.load(Ordering::Relaxed) {
                return Err(CANCELLED.into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let failed = pcm.failed.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(e) = failed {
            return Err(format!("{}: {e}", m.name));
        }
    }
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let temp = Temp(std::env::temp_dir().join(format!("renzora-export-{}-{unique}.f32", std::process::id())));
    let full = |e: std::io::Error| format!("cannot write to the temporary folder ({e})");
    let mut out = BufWriter::new(std::fs::File::create(&temp.0).map_err(full)?);
    let mut mixer = Mixer::new(store.clone(), root.clone());
    let total = (doc.seconds(s.range.1 - s.range.0) * RATE as f64).round() as u64;
    let from = doc.seconds(s.range.0);
    let at = |i: u64| from + i as f64 / RATE as f64;
    let mut i = 0;
    while i < total {
        if progress.cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let n = (total - i).min(RATE as u64);
        let mut block = vec![0f32; n as usize * 2];
        mixer.mix(doc, at(i), at(i + n), &mut block);
        limit(&mut block);
        let bytes: Vec<u8> = block.iter().flat_map(|v| v.to_le_bytes()).collect();
        out.write_all(&bytes).map_err(full)?;
        i += n;
    }
    out.flush().map_err(full)?;
    Ok(temp)
}

fn encode_args(cmd: &mut std::process::Command, s: &Settings, sound: bool) {
    let q = s.quality.clamp(0.0, 100.0);
    // From `worst` at quality 0 to `best` at 100, on a scale where less is
    // better.
    let rate = |worst: f32, best: f32| format!("{:.0}", worst + (best - worst) * q / 100.0);
    // HD video is BT.709, and has to be both converted that way and marked as
    // such, or players guess and the colours shift.
    let yuv = |fmt: &str| format!("scale=out_color_matrix=bt709:out_range=tv:flags=accurate_rnd+full_chroma_int,format={fmt}");
    let tags = ["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709", "-color_range", "tv"];
    match s.format {
        Format::H264 | Format::H265 => {
            let hevc = s.format == Format::H265;
            cmd.args(["-vf", &yuv("yuv420p")]);
            match s.hardware {
                Some(hw) => {
                    cmd.args(["-c:v", &format!("{}_{hw}", if hevc { "hevc" } else { "h264" })]);
                    match hw {
                        "nvenc" => cmd.args(["-preset", "p5", "-rc", "vbr", "-cq", &rate(38.0, 15.0), "-b:v", "0"]),
                        "qsv" => cmd.args(["-global_quality", &rate(38.0, 15.0)]),
                        "amf" => cmd.args(["-rc", "cqp", "-qp_i", &rate(38.0, 15.0), "-qp_p", &rate(40.0, 17.0)]),
                        _ => cmd.args(["-q:v", &format!("{:.0}", 30.0 + q * 0.5)]),
                    };
                }
                None if hevc => {
                    cmd.args(["-c:v", "libx265", "-preset", "medium", "-crf", &rate(36.0, 16.0), "-x265-params", "log-level=error"]);
                }
                None => {
                    cmd.args(["-c:v", "libx264", "-preset", "medium", "-crf", &rate(34.0, 14.0)]);
                }
            }
            if hevc {
                // Without this tag Apple's players refuse the file.
                cmd.args(["-tag:v", "hvc1"]);
            }
            cmd.args(tags).args(["-movflags", "+faststart"]);
        }
        Format::Vp9 => {
            cmd.args(["-vf", &yuv("yuv420p"), "-c:v", "libvpx-vp9", "-b:v", "0", "-crf", &rate(48.0, 18.0)]);
            cmd.args(["-row-mt", "1", "-deadline", "good", "-cpu-used", "3"]).args(tags);
        }
        Format::ProRes => {
            cmd.args(["-vf", &yuv("yuv422p10le"), "-c:v", "prores_ks", "-profile:v", if q >= 60.0 { "3" } else { "2" }]);
            cmd.args(["-vendor", "apl0"]).args(tags);
        }
        Format::Gif => {
            // A palette made from the video itself: the fixed one bands badly.
            // GIF times frames in hundredths, so past 25 a second it runs slow
            // in most viewers.
            cmd.args(["-filter_complex", "fps='min(25,source_fps)',split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=sierra2_4a"]);
            cmd.args(["-loop", "0"]);
        }
        Format::Wav | Format::Mp3 => {}
    }
    if sound {
        match s.format {
            Format::H264 | Format::H265 => cmd.args(["-c:a", "aac", "-b:a", "192k"]),
            Format::Vp9 => cmd.args(["-c:a", "libopus", "-b:a", "160k"]),
            Format::ProRes | Format::Wav => cmd.args(["-c:a", "pcm_s16le"]),
            Format::Mp3 => cmd.args(["-c:a", "libmp3lame", "-b:a", "256k"]),
            Format::Gif => cmd,
        };
    }
}
