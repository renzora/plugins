//! Everything that talks to the `ffmpeg` and `ffprobe` programs: finding them,
//! asking what a file holds, and reading its frames.
//!
//! Frames come down a pipe as raw RGBA. [`VideoReader`] numbers them at the
//! project's frame rate whatever the file's own is (FFmpeg's `fps` filter
//! repeats or drops as needed), so "source frame 40" is always the picture at
//! 40 project frames into the file.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use renzora::serde_json::Value;

use crate::compose::Frame;
use crate::model::{Media, MediaKind};

pub const VIDEO_EXT: &[&str] = &["mp4", "mov", "m4v", "mkv", "webm", "avi", "wmv", "mpg", "mpeg", "ts", "gif"];
pub const AUDIO_EXT: &[&str] = &["wav", "mp3", "ogg", "flac", "m4a", "aac", "opus"];
pub const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tga", "tif", "tiff"];

pub fn extension(p: &Path) -> String {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default()
}

pub fn is_media(p: &Path) -> bool {
    let e = extension(p);
    [VIDEO_EXT, AUDIO_EXT, IMAGE_EXT].iter().any(|l| l.contains(&e.as_str()))
}

/// Where the two programs are.
#[derive(Clone, Debug, PartialEq)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
}

impl Tools {
    /// On `PATH`, or where the usual installers put it: an editor started
    /// from a desktop icon does not always get the shell's `PATH`, and on
    /// macOS it never does.
    pub fn find() -> Option<Self> {
        let mut dirs: Vec<PathBuf> = Vec::new();
        if let Some(p) = std::env::var_os("RENZORA_FFMPEG_DIR") {
            dirs.push(p.into());
        }
        if let Some(p) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&p));
        }
        if cfg!(windows) {
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                dirs.push(Path::new(&local).join("Microsoft/WinGet/Links"));
            }
            if let Some(home) = std::env::var_os("USERPROFILE") {
                dirs.push(Path::new(&home).join("scoop/shims"));
            }
            dirs.extend(["C:/ffmpeg/bin", "C:/Program Files/ffmpeg/bin", "C:/ProgramData/chocolatey/bin"].map(PathBuf::from));
        } else {
            dirs.extend(["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin", "/usr/bin"].map(PathBuf::from));
        }
        let exe = std::env::consts::EXE_SUFFIX;
        dirs.into_iter().find_map(|d| {
            let t = Tools { ffmpeg: d.join(format!("ffmpeg{exe}")), ffprobe: d.join(format!("ffprobe{exe}")) };
            (t.ffmpeg.is_file() && t.ffprobe.is_file()).then_some(t)
        })
    }
}

/// A command that does not flash a console window over the editor.
pub fn command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// FFmpeg with the flags every use of it here wants. `-nostdin`, or it reads
/// the terminal the editor was started from.
pub fn ffmpeg(tools: &Tools) -> Command {
    let mut c = command(&tools.ffmpeg);
    c.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    c
}

/// Keeps the last of a process's error output. Read on a thread of its own:
/// left unread the pipe fills, and the process stops to wait for it.
pub struct Errors {
    text: Arc<Mutex<String>>,
    thread: Option<JoinHandle<()>>,
}

impl Errors {
    pub fn read(mut from: impl Read + Send + 'static) -> Self {
        let text = Arc::new(Mutex::new(String::new()));
        let out = text.clone();
        let thread = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while let Ok(n) = from.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut t = out.lock().unwrap_or_else(|e| e.into_inner());
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
                if t.len() > 16_384 {
                    let mut cut = t.len() - 8192;
                    while !t.is_char_boundary(cut) {
                        cut += 1;
                    }
                    t.drain(..cut);
                }
            }
        });
        Self { text, thread: Some(thread) }
    }

    /// The last line said, once the process has ended.
    pub fn last(mut self) -> String {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let t = self.text.lock().unwrap_or_else(|e| e.into_inner());
        t.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("FFmpeg gave no reason").to_string()
    }
}

/// A child process that does not outlive its owner.
pub struct Owned(pub Child);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

// ── Asking about a file ────────────────────────────────────────────────────

/// What a file holds. The caller fills in `id` and `path`.
pub fn probe(tools: &Tools, path: &Path) -> Result<Media, String> {
    let out = command(&tools.ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot start ffprobe ({e})"))?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        let why = why.lines().last().unwrap_or("unreadable").trim().to_string();
        return Err(format!("{name}: {why}"));
    }
    let v: Value = renzora::serde_json::from_slice(&out.stdout).map_err(|e| format!("{name}: {e}"))?;
    parse_probe(&v, &extension(path)).map(|m| Media { name: name.clone(), ..m }).map_err(|e| format!("{name}: {e}"))
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64().or_else(|| v.as_str()?.parse().ok()).filter(|n| n.is_finite())
}

fn ratio(v: &Value) -> Option<f64> {
    let (a, b) = v.as_str()?.split_once('/')?;
    let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
    (b > 0.0 && a > 0.0).then_some(a / b)
}

fn parse_probe(v: &Value, ext: &str) -> Result<Media, String> {
    let none = Vec::new();
    let streams = v["streams"].as_array().unwrap_or(&none);
    // Cover art in a music file is a video stream too, but not a picture
    // anyone means to cut.
    let video = streams.iter().find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);
    let audio = streams.iter().any(|s| s["codec_type"] == "audio");
    let stream_duration = streams.iter().filter_map(|s| number(&s["duration"])).fold(0.0, f64::max);
    let duration = number(&v["format"]["duration"]).unwrap_or(stream_duration);
    let mut m = Media { duration, has_audio: audio, ..Media::default() };
    let Some(s) = video else {
        if !audio {
            return Err("has no picture or sound".into());
        }
        m.kind = MediaKind::Audio;
        return Ok(m);
    };
    let size = |k: &str| s[k].as_u64().unwrap_or(0) as u32;
    let (mut w, mut h) = (size("width"), size("height"));
    if w == 0 || h == 0 {
        return Err("has no picture size".into());
    }
    // Phones film sideways and say so; FFmpeg turns the frames upright.
    let turned = s["side_data_list"].as_array().unwrap_or(&none).iter().filter_map(|d| number(&d["rotation"])).next();
    let turned = turned.or_else(|| number(&s["tags"]["rotate"])).unwrap_or(0.0);
    if (turned.abs() / 90.0).round() as i64 % 2 == 1 {
        std::mem::swap(&mut w, &mut h);
    }
    (m.width, m.height) = (w, h);
    m.fps = ratio(&s["avg_frame_rate"]).or_else(|| ratio(&s["r_frame_rate"])).unwrap_or(0.0);
    let space = s["color_space"].as_str().unwrap_or("unknown");
    let yuv = s["pix_fmt"].as_str().is_some_and(|p| p.starts_with("yuv") || p.starts_with("nv"));
    m.assume_bt709 = yuv && matches!(space, "unknown" | "unspecified") && h.max(w) >= 1280;
    if IMAGE_EXT.contains(&ext) {
        m.kind = MediaKind::Image;
        m.duration = 0.0;
        m.has_audio = false;
    } else if m.duration <= 0.0 {
        return Err("does not say how long it is".into());
    }
    Ok(m)
}

// ── Reading frames ─────────────────────────────────────────────────────────

fn scale_filter(m: &Media, w: u32, h: u32, flags: &str) -> String {
    let matrix = if m.assume_bt709 { ":in_color_matrix=bt709" } else { "" };
    format!("scale={w}:{h}:flags={flags}{matrix},format=rgba")
}

/// Reads one whole frame, or `None` at the end of the stream.
fn read_frame(from: &mut impl Read, w: u32, h: u32) -> Option<Frame> {
    let mut px = vec![0u8; (w * h * 4) as usize];
    from.read_exact(&mut px).ok()?;
    Some(Frame { w, h, px })
}

/// A still picture at the given size.
pub fn read_image(tools: &Tools, path: &Path, m: &Media, w: u32, h: u32) -> Result<Frame, String> {
    let out = ffmpeg(tools)
        .arg("-i")
        .arg(path)
        .args(["-frames:v", "1", "-vf", &scale_filter(m, w, h, "area"), "-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot start FFmpeg ({e})"))?;
    read_frame(&mut out.stdout.as_slice(), w, h).ok_or_else(|| {
        let why = String::from_utf8_lossy(&out.stderr);
        format!("{}: {}", m.name, why.lines().last().unwrap_or("cannot be read").trim())
    })
}

struct Stream {
    out: ChildStdout,
    errors: Option<Errors>,
    /// Source frame the next read gives.
    next: i64,
    started: i64,
    _child: Owned,
}

/// Reads one file's frames at one size, forwards cheaply and backwards in
/// batches.
pub struct VideoReader {
    tools: Tools,
    path: PathBuf,
    media: Media,
    fps: (u32, u32),
    pub w: u32,
    pub h: u32,
    flags: &'static str,
    stream: Option<Stream>,
    /// Frames lately read, oldest first, with their numbers.
    cache: VecDeque<(i64, Arc<Frame>)>,
    cap: usize,
    /// The first frame number past the end, once it has been run into.
    end: Option<i64>,
    last_asked: i64,
}

impl VideoReader {
    pub fn new(tools: &Tools, path: PathBuf, media: &Media, fps: (u32, u32), w: u32, h: u32, best: bool) -> Self {
        // Enough to step back smoothly, within reason: a 4K frame is 33 MB.
        let bytes = (w as usize * h as usize * 4).max(1);
        let cap = (256 * 1024 * 1024 / bytes).clamp(4, 45);
        Self {
            tools: tools.clone(),
            path,
            media: media.clone(),
            fps,
            w,
            h,
            flags: if best { "bicubic" } else { "fast_bilinear" },
            stream: None,
            cache: VecDeque::new(),
            cap,
            end: None,
            last_asked: 0,
        }
    }

    fn rate(&self) -> f64 {
        self.fps.0 as f64 / self.fps.1 as f64
    }

    fn open(&mut self, at: i64) -> Result<(), String> {
        self.stream = None;
        let at = at.max(0);
        let fps = format!("fps={}/{}:start_time=0:round=near", self.fps.0, self.fps.1);
        let filter = format!("{fps},{}", scale_filter(&self.media, self.w, self.h, self.flags));
        let mut cmd = ffmpeg(&self.tools);
        if at > 0 {
            cmd.arg("-ss").arg(format!("{:.6}", at as f64 / self.rate()));
        }
        let mut child = cmd
            .arg("-i")
            .arg(&self.path)
            // Capital V: not a music file's cover art.
            .args(["-map", "0:V:0", "-an", "-sn", "-vf", &filter, "-f", "rawvideo", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start FFmpeg ({e})"))?;
        let errors = child.stderr.take().map(Errors::read);
        let out = child.stdout.take().ok_or("FFmpeg has no output")?;
        self.stream = Some(Stream { out, errors, next: at, started: at, _child: Owned(child) });
        Ok(())
    }

    fn cached(&self, n: i64) -> Option<Arc<Frame>> {
        self.cache.iter().rev().find(|(i, _)| *i == n).map(|(_, f)| f.clone())
    }

    /// Reads forward to frame `n`, or as far as the file goes.
    fn read_to(&mut self, n: i64) -> Option<Arc<Frame>> {
        let (w, h) = (self.w, self.h);
        while let Some(s) = &mut self.stream {
            if s.next > n {
                break;
            }
            let Some(f) = read_frame(&mut s.out, w, h) else {
                // The end, unless nothing came at all, which is a seek past
                // it or a file that cannot be read.
                if s.next > s.started {
                    self.end = Some(s.next);
                }
                break;
            };
            let i = s.next;
            s.next += 1;
            if self.cache.len() >= self.cap {
                self.cache.pop_front();
            }
            self.cache.push_back((i, Arc::new(f)));
        }
        self.cached(n)
    }

    /// The picture at source frame `n`. Before the file it is the first
    /// frame, past the end the last.
    pub fn get(&mut self, n: i64) -> Result<Arc<Frame>, String> {
        // No further than the file says it goes: a clip before a transition can
        // ask for well past its end, and looking back for the last frame from
        // there would never reach it.
        let last = (self.media.duration * self.rate()).ceil() as i64 - 1;
        let mut n = n.min(last).max(0);
        if let Some(end) = self.end {
            n = n.min(end - 1);
        }
        let back = n < self.last_asked;
        self.last_asked = n;
        if let Some(f) = self.cached(n) {
            return Ok(f);
        }
        let rate = self.rate();
        let near = self.stream.as_ref().is_some_and(|s| n >= s.next && ((n - s.next) as f64) < rate * 1.5);
        if !near {
            // Going backwards, start early enough that the next steps back
            // are already read. One start per frame would be ten times slower.
            let lead = if back { self.cap as i64 - 2 } else { 0 };
            self.cache.clear();
            self.open(n - lead)?;
        }
        if let Some(f) = self.read_to(n) {
            return Ok(f);
        }
        if let Some(end) = self.end {
            if let Some(f) = self.cached(end - 1) {
                return Ok(f);
            }
        }
        // Nothing was read at all: the file is a little shorter than it says,
        // as they often are. Go back for its real last frame.
        for lead in [0.5, 2.0, 10.0] {
            let from = (n - (lead * rate) as i64).max(0);
            self.cache.clear();
            self.open(from)?;
            self.read_to(n);
            if let Some((_, f)) = self.cache.back() {
                return Ok(f.clone());
            }
            if from == 0 {
                break;
            }
        }
        let why = self.stream.take().and_then(|mut s| s.errors.take()).map(Errors::last);
        Err(format!("{}: {}", self.media.name, why.unwrap_or_else(|| "no picture there".into())))
    }

    /// Has `n` ready, so the first frame of the next clip is not a wait.
    pub fn warm(&mut self, n: i64) {
        if self.stream.is_none() {
            let _ = self.get(n);
        }
    }
}

/// How many thumbnails a file of this length gets.
pub fn thumb_count(duration: f64) -> u32 {
    (duration.ceil() as u32).clamp(1, 60)
}

pub const THUMB_H: u32 = 54;

pub fn thumb_width(m: &Media) -> u32 {
    let w = THUMB_H as f64 * m.width.max(1) as f64 / m.height.max(1) as f64;
    ((w / 2.0).round() as u32 * 2).clamp(16, 160)
}

/// A row of evenly spaced frames in one picture. Only keyframes are decoded,
/// so an hour of footage takes seconds rather than minutes.
pub fn thumbnails(tools: &Tools, path: &Path, m: &Media) -> Result<Frame, String> {
    let w = thumb_width(m);
    if m.kind == MediaKind::Image {
        return read_image(tools, path, m, w, THUMB_H);
    }
    let n = thumb_count(m.duration);
    let strip = |keyframes: bool| -> Result<(Frame, u32), String> {
        let rate = n as f64 / m.duration.max(0.04);
        let filter = format!("fps={rate:.6}:start_time=0,{}", scale_filter(m, w, THUMB_H, "fast_bilinear"));
        let mut cmd = ffmpeg(tools);
        if keyframes {
            cmd.args(["-skip_frame", "nokey"]);
        }
        let child = cmd
            .arg("-i")
            .arg(path)
            .args(["-map", "0:V:0", "-an", "-sn", "-vf", &filter, "-f", "rawvideo", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot start FFmpeg ({e})"))?;
        let mut child = Owned(child);
        let mut out = child.0.stdout.take().ok_or("FFmpeg has no output")?;
        let mut strip = Frame::new(w * n, THUMB_H);
        let row = (w * 4) as usize;
        let mut got = 0;
        for k in 0..n {
            let Some(f) = read_frame(&mut out, w, THUMB_H) else { break };
            strip.paste(&f, k * w);
            got = k + 1;
        }
        // A short count (the last keyframe is well before the end) repeats
        // the last picture rather than leaving holes.
        if got > 0 {
            let src = ((got - 1) * w * 4) as usize;
            for y in 0..THUMB_H as usize {
                let line = y * strip.w as usize * 4;
                for k in got..n {
                    strip.px.copy_within(line + src..line + src + row, line + (k * w * 4) as usize);
                }
            }
        }
        Ok((strip, got))
    };
    let (f, got) = strip(true)?;
    if got > 0 {
        return Ok(f);
    }
    // Some codecs mark no keyframes.
    let (f, got) = strip(false)?;
    if got == 0 {
        return Err(format!("{}: no picture could be read", m.name));
    }
    Ok(f)
}

// ── What this FFmpeg can encode ────────────────────────────────────────────

/// The graphics card's H.264 and H.265 encoders, if there is a working one.
/// Tried rather than looked up: FFmpeg lists the ones it was built with,
/// whether or not the card is there.
pub fn hardware_encoder(tools: &Tools) -> Option<&'static str> {
    let names: &[&str] = if cfg!(target_os = "macos") {
        &["videotoolbox"]
    } else if cfg!(windows) {
        &["nvenc", "qsv", "amf"]
    } else {
        &["nvenc", "qsv"]
    };
    names.iter().copied().find(|n| {
        ffmpeg(tools)
            .args(["-f", "lavfi", "-i", "color=black:s=640x360:r=30:d=0.2", "-pix_fmt", "yuv420p"])
            .args(["-c:v", &format!("h264_{n}"), "-f", "null", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str, ext: &str) -> Result<Media, String> {
        parse_probe(&renzora::serde_json::from_str(text).unwrap(), ext)
    }

    #[test]
    fn a_sideways_phone_video_is_upright() {
        let m = parse(
            r#"{"streams":[{"codec_type":"video","width":1920,"height":1080,"avg_frame_rate":"30000/1001",
                "pix_fmt":"yuv420p","side_data_list":[{"rotation":-90}]},{"codec_type":"audio"}],
                "format":{"duration":"12.5"}}"#,
            "mov",
        )
        .unwrap();
        assert_eq!((m.width, m.height, m.duration, m.has_audio), (1080, 1920, 12.5, true));
        assert!(m.assume_bt709 && (m.fps - 29.97).abs() < 0.01);
    }

    #[test]
    fn cover_art_does_not_make_a_song_a_video() {
        let m = parse(
            r#"{"streams":[{"codec_type":"video","width":500,"height":500,"disposition":{"attached_pic":1}},
                {"codec_type":"audio"}],"format":{"duration":"200"}}"#,
            "mp3",
        )
        .unwrap();
        assert_eq!(m.kind, MediaKind::Audio);
    }

    #[test]
    fn a_picture_has_no_length_and_an_empty_file_is_refused() {
        let m = parse(r#"{"streams":[{"codec_type":"video","width":64,"height":32}],"format":{}}"#, "png").unwrap();
        assert_eq!((m.kind, m.duration), (MediaKind::Image, 0.0));
        assert!(parse(r#"{"streams":[],"format":{}}"#, "mp4").is_err());
    }
}
