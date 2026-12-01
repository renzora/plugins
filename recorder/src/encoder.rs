//! The writer thread: puts captured frames in order and hands them to ffmpeg
//! or writes them as PNGs.
//!
//! Capture and encoding are decoupled on purpose. A screenshot arrives on the
//! main thread, and encoding a 1080p frame (PNG especially) takes longer than
//! a frame, so doing it there would drop the editor's frame rate by exactly the
//! amount the recording is trying to capture.
//!
//! **Real time, not frame count.** Each frame carries `repeat`: how many video
//! frames of wall-clock time it stands for. When the editor or the encoder
//! falls behind, fewer screenshots are taken and each one is written more
//! times, so a 30-second recording is always 30 seconds long, just choppier,
//! rather than a 30-second recording that plays back in 12.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;

use bevy::asset::RenderAssetUsages;
use bevy::image::Image;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

/// One captured screenshot, standing for `repeat` frames of video.
pub(crate) struct Frame {
    pub seq: u64,
    pub repeat: u64,
    pub image: Image,
}

pub(crate) enum Output {
    Mp4 { ffmpeg: PathBuf, path: PathBuf },
    Png { dir: PathBuf },
}

pub(crate) struct Summary {
    pub frames: u64,
    pub width: u32,
    pub height: u32,
}

/// Counters the main thread reads to pace capture.
#[derive(Default)]
pub(crate) struct Progress {
    /// Screenshots requested and not yet written. Capture holds off while this
    /// is high, which is the back-pressure that keeps memory flat when the
    /// encoder cannot keep up.
    pub inflight: AtomicUsize,
    /// Screenshots written so far, so the main thread can tell a stalled
    /// pipeline from a slow one.
    pub written: AtomicU64,
}

pub(crate) fn spawn(output: Output, fps: u32, progress: Arc<Progress>) -> (Sender<Frame>, JoinHandle<Result<Summary, String>>) {
    let (tx, rx) = channel();
    let handle = std::thread::Builder::new()
        .name("recorder-encoder".into())
        .spawn(move || run(rx, output, fps, progress))
        .expect("spawning the recorder's encoder thread");
    (tx, handle)
}

/// Channel order in the bytes handed to the sink.
#[derive(Clone, Copy, PartialEq)]
enum Order {
    Rgba,
    Bgra,
}

impl Order {
    fn ffmpeg_name(self) -> &'static str {
        match self {
            Order::Rgba => "rgba",
            Order::Bgra => "bgra",
        }
    }
}

/// What every frame is converted to before it is written: one size and one
/// channel order, fixed by the first frame.
struct Stream {
    width: u32,
    height: u32,
    order: Order,
}

enum Sink {
    Mp4 { child: Child, stdin: ChildStdin, errors: JoinHandle<String> },
    Png { dir: PathBuf, index: u64 },
}

fn run(rx: Receiver<Frame>, output: Output, fps: u32, progress: Arc<Progress>) -> Result<Summary, String> {
    // Screenshots finish in whatever order the GPU readbacks complete, so hold
    // early arrivals until the frame before them has been written.
    let mut pending: BTreeMap<u64, Frame> = BTreeMap::new();
    let mut next = 0u64;
    let mut stream: Option<Stream> = None;
    let mut sink: Option<Sink> = None;
    let mut frames = 0u64;
    let mut failure: Option<String> = None;

    let mut write = |frame: Frame, stream: &mut Option<Stream>, sink: &mut Option<Sink>| -> Result<(), String> {
        let (bytes, w, h, order) = to_bytes(frame.image)?;
        let s = stream.get_or_insert_with(|| Stream {
            // yuv420p, which is what every player expects, needs even sides.
            width: (w & !1).max(2),
            height: (h & !1).max(2),
            // PNG wants RGBA; ffmpeg takes either, so keep the capture's own
            // order and skip a swizzle per frame.
            order: if matches!(output, Output::Png { .. }) { Order::Rgba } else { order },
        });
        let bytes = fit(&bytes, w, h, order, s);
        if sink.is_none() {
            *sink = Some(open(&output, s, fps)?);
        }
        match sink.as_mut().expect("opened above") {
            Sink::Mp4 { stdin, .. } => {
                for _ in 0..frame.repeat {
                    stdin
                        .write_all(&bytes)
                        .map_err(|e| format!("ffmpeg stopped accepting frames ({e})"))?;
                }
            }
            Sink::Png { dir, index } => write_png(dir, index, &bytes, s, frame.repeat)?,
        }
        frames += frame.repeat;
        Ok(())
    };

    for frame in rx {
        pending.insert(frame.seq, frame);
        // A screenshot that never arrives (the window was minimised, the
        // viewport target was replaced) would hold every later frame forever.
        // Past a handful waiting, give up on the gap; the frame after it
        // repeats over the missing time anyway.
        if pending.len() > 8 {
            next = *pending.keys().next().expect("not empty");
        }
        while let Some(frame) = pending.remove(&next) {
            next += 1;
            if failure.is_none() {
                if let Err(e) = write(frame, &mut stream, &mut sink) {
                    failure = Some(e);
                }
            }
            progress.inflight.fetch_sub(1, Ordering::Relaxed);
            progress.written.fetch_add(1, Ordering::Relaxed);
        }
    }
    // The channel closed: recording stopped. Anything still out of order is
    // written as it stands rather than dropped.
    for (_, frame) in std::mem::take(&mut pending) {
        if failure.is_none() {
            if let Err(e) = write(frame, &mut stream, &mut sink) {
                failure = Some(e);
            }
        }
    }

    let closed = close(sink);
    if let Some(e) = failure {
        return Err(e);
    }
    closed?;
    let s = stream.ok_or_else(|| "no frames were captured".to_string())?;
    Ok(Summary { frames, width: s.width, height: s.height })
}

/// The frame's pixels as 8-bit, four channels, in the order they came in.
/// Window and viewport targets are 8-bit BGRA on every desktop backend, so the
/// conversion branch only runs for an unusual target (an HDR float viewport).
fn to_bytes(image: Image) -> Result<(Vec<u8>, u32, u32, Order), String> {
    let (w, h) = (image.width(), image.height());
    let format = image.texture_descriptor.format;
    match format {
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb => {
            Ok((image.data.ok_or("empty frame")?, w, h, Order::Bgra))
        }
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb => {
            Ok((image.data.ok_or("empty frame")?, w, h, Order::Rgba))
        }
        _ => {
            let rgba = image
                .try_into_dynamic()
                .map_err(|e| format!("cannot read a {format:?} frame ({e})"))?
                .to_rgba8()
                .into_raw();
            Ok((rgba, w, h, Order::Rgba))
        }
    }
}

/// Make a frame match the stream: same channel order, same size.
///
/// The size changes when the window or viewport is resized mid-recording. A
/// video cannot change size, so the frame is scaled to the size it started at
/// (nearest-neighbour: cheap, and only the frames during a resize pay for it).
/// The usual case, a one-pixel trim to even sides, is a crop.
fn fit(src: &[u8], w: u32, h: u32, order: Order, s: &Stream) -> Vec<u8> {
    let (dw, dh) = (s.width as usize, s.height as usize);
    let (sw, sh) = (w as usize, h as usize);
    let mut out = Vec::with_capacity(dw * dh * 4);
    if sw == dw && sh == dh {
        out.extend_from_slice(&src[..dw * dh * 4]);
    } else if sw >= dw && sh >= dh && sw - dw <= 1 && sh - dh <= 1 {
        for y in 0..dh {
            let row = y * sw * 4;
            out.extend_from_slice(&src[row..row + dw * 4]);
        }
    } else {
        for y in 0..dh {
            let sy = (y * sh / dh).min(sh - 1);
            for x in 0..dw {
                let sx = (x * sw / dw).min(sw - 1);
                let i = (sy * sw + sx) * 4;
                out.extend_from_slice(&src[i..i + 4]);
            }
        }
    }
    if order != s.order {
        for px in out.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
    }
    out
}

fn open(output: &Output, s: &Stream, fps: u32) -> Result<Sink, String> {
    match output {
        Output::Png { dir } => {
            std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {} ({e})", dir.display()))?;
            Ok(Sink::Png { dir: dir.clone(), index: 0 })
        }
        Output::Mp4 { ffmpeg, path } => {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {} ({e})", dir.display()))?;
            }
            let mut cmd = Command::new(ffmpeg);
            cmd.args(["-hide_banner", "-loglevel", "error", "-y", "-f", "rawvideo", "-pix_fmt"])
                .arg(s.order.ffmpeg_name())
                .arg("-video_size")
                .arg(format!("{}x{}", s.width, s.height))
                .arg("-framerate")
                .arg(fps.to_string())
                .args(["-i", "pipe:0"])
                // CRF 18 is visually lossless for UI; `veryfast` keeps the
                // encoder ahead of a 60 fps capture on an ordinary CPU.
                .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "18", "-pix_fmt", "yuv420p"])
                // Index at the front, so the file plays while it is still
                // being uploaded or scrubbed in a browser.
                .args(["-movflags", "+faststart"])
                .arg(path)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                // CREATE_NO_WINDOW: otherwise every recording flashes up a
                // console window over the editor, and into the recording.
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let mut child = cmd.spawn().map_err(|e| format!("cannot start ffmpeg ({e})"))?;
            let stdin = child.stdin.take().ok_or("ffmpeg has no stdin")?;
            // Drained on its own thread: an undrained stderr pipe fills, ffmpeg
            // blocks writing to it, and then so do we writing frames to it.
            let mut stderr = child.stderr.take().ok_or("ffmpeg has no stderr")?;
            let errors = std::thread::spawn(move || {
                let mut text = String::new();
                let _ = stderr.read_to_string(&mut text);
                text
            });
            Ok(Sink::Mp4 { child, stdin, errors })
        }
    }
}

fn close(sink: Option<Sink>) -> Result<(), String> {
    match sink {
        None | Some(Sink::Png { .. }) => Ok(()),
        Some(Sink::Mp4 { mut child, stdin, errors }) => {
            // Closing stdin is ffmpeg's end-of-stream: it flushes and writes
            // the index. Kept open, `wait` would never return.
            drop(stdin);
            let status = child.wait().map_err(|e| format!("ffmpeg did not finish ({e})"))?;
            let text = errors.join().unwrap_or_default();
            if status.success() {
                Ok(())
            } else {
                let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no message");
                Err(format!("ffmpeg failed: {last}"))
            }
        }
    }
}

fn write_png(dir: &Path, index: &mut u64, rgba: &[u8], s: &Stream, repeat: u64) -> Result<(), String> {
    let first = dir.join(format!("frame_{:06}.png", *index));
    let image = Image::new(
        Extent3d { width: s.width, height: s.height, depth_or_array_layers: 1 },
        TextureDimension::D2,
        rgba.to_vec(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::MAIN_WORLD,
    );
    image
        .try_into_dynamic()
        .map_err(|e| e.to_string())?
        .save(&first)
        .map_err(|e| format!("cannot write {} ({e})", first.display()))?;
    *index += 1;
    // A repeated frame is a copy of the file just encoded, not a second
    // encode: identical bytes for a fraction of the cost.
    for _ in 1..repeat {
        let next = dir.join(format!("frame_{:06}.png", *index));
        std::fs::copy(&first, &next).map_err(|e| format!("cannot write {} ({e})", next.display()))?;
        *index += 1;
    }
    Ok(())
}
