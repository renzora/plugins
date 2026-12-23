//! Sound: decoded once to a plain file, then mixed from it.
//!
//! Playback has to hand over sound every frame without ever waiting for a
//! decoder, and has to be able to start anywhere at once. So each file's sound
//! is decoded whole, in the background, to 16-bit stereo in the temporary
//! folder, and everything (playback, waveforms, export) reads that. It takes
//! 11 MB a minute, is reused the next time the project opens, and is cleared
//! out when it has not been used for two weeks.

use std::collections::HashMap;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crate::ffmpeg::{ffmpeg, Errors, Owned, Tools};
use crate::model::{Clip, Doc, TrackKind};
use crate::render::resolve;

pub const RATE: u32 = 48_000;
/// Loudness readings a second, for waveforms.
pub const PEAKS: usize = 50;
const SAMPLES_PER_PEAK: usize = RATE as usize / PEAKS;

/// One file's sound, being decoded or done.
#[derive(Debug)]
pub struct Pcm {
    path: PathBuf,
    /// Stereo samples readable so far.
    ready: AtomicU64,
    pub done: AtomicBool,
    pub failed: Mutex<Option<String>>,
    /// The loudest sample in each fiftieth of a second, 0 to 255.
    pub peaks: Mutex<Vec<u8>>,
}

impl Pcm {
    pub fn ready(&self) -> u64 {
        self.ready.load(Ordering::Acquire)
    }

    pub fn finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }
}

fn cache_dir() -> PathBuf {
    std::env::temp_dir().join("renzora_video_editor")
}

/// Deletes decoded sound nothing has used for two weeks.
pub fn prune_cache() {
    let Ok(entries) = std::fs::read_dir(cache_dir()) else { return };
    for e in entries.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() > 14 * 24 * 3600);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Every file's sound, by its real path. Shared by playback and export.
#[derive(Clone, Default)]
pub struct Store(Arc<Mutex<HashMap<PathBuf, Arc<Pcm>>>>);

impl Store {
    pub fn get(&self, path: &Path) -> Option<Arc<Pcm>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).get(path).cloned()
    }

    /// Starts decoding a file's sound, unless it has been already.
    pub fn load(&self, tools: &Tools, path: &Path) -> Arc<Pcm> {
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = all.get(path) {
            return p.clone();
        }
        let mut h = std::collections::hash_map::DefaultHasher::new();
        path.hash(&mut h);
        if let Ok(m) = std::fs::metadata(path) {
            (m.len(), m.modified().ok()).hash(&mut h);
        }
        let pcm = Arc::new(Pcm {
            path: cache_dir().join(format!("{:016x}.pcm", h.finish())),
            ready: AtomicU64::new(0),
            done: AtomicBool::new(false),
            failed: Mutex::new(None),
            peaks: Mutex::new(Vec::new()),
        });
        all.insert(path.to_path_buf(), pcm.clone());
        let (tools, from, out) = (tools.clone(), path.to_path_buf(), pcm.clone());
        std::thread::spawn(move || {
            if let Err(e) = decode(&tools, &from, &out) {
                *out.failed.lock().unwrap_or_else(|e| e.into_inner()) = Some(e);
            }
            out.done.store(true, Ordering::Release);
        });
        pcm
    }

    /// Lets a file be decoded again, after it changed on disk.
    pub fn forget(&self, path: &Path) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(path);
    }
}

fn decode(tools: &Tools, from: &Path, to: &Pcm) -> Result<(), String> {
    let marker = to.path.with_extension("done");
    if marker.is_file() && to.path.is_file() {
        let mut f = File::open(&to.path).map_err(|e| e.to_string())?;
        // Touched, so it is not cleared out while still in use.
        let _ = File::create(&marker);
        let _ = File::options().append(true).open(&to.path).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        return tally(&mut f, None, to);
    }
    std::fs::create_dir_all(cache_dir()).map_err(|e| format!("cannot use the temporary folder ({e})"))?;
    let mut file = File::create(&to.path).map_err(|e| format!("cannot write to the temporary folder ({e})"))?;
    let child = ffmpeg(tools)
        .arg("-i")
        .arg(from)
        // Padded to start with the picture: sound that starts late in its
        // file would otherwise play early.
        .args(["-map", "0:a:0", "-vn", "-af", "aresample=async=1:first_pts=0", "-ac", "2", "-ar"])
        .arg(RATE.to_string())
        .args(["-f", "s16le", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start FFmpeg ({e})"))?;
    let mut child = Owned(child);
    let errors = child.0.stderr.take().map(Errors::read);
    let mut out = child.0.stdout.take().ok_or("FFmpeg has no output")?;
    tally(&mut out, Some(&mut file), to)?;
    let ok = child.0.wait().is_ok_and(|s| s.success());
    if to.ready() == 0 {
        return Err(errors.map_or_else(|| "no sound could be read".into(), Errors::last));
    }
    if ok {
        let _ = File::create(marker);
    }
    Ok(())
}

/// Reads samples to the end, noting how loud they are and copying them to
/// `copy` on the way.
fn tally(from: &mut impl Read, mut copy: Option<&mut File>, to: &Pcm) -> Result<(), String> {
    let mut buf = vec![0u8; SAMPLES_PER_PEAK * 4 * 25];
    let mut total = 0u64;
    loop {
        // Whole peaks each time, except at the very end.
        let mut n = 0;
        while n < buf.len() {
            match from.read(&mut buf[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        let n = n / 4 * 4;
        if n == 0 {
            return Ok(());
        }
        if let Some(f) = copy.as_mut() {
            f.write_all(&buf[..n]).map_err(|e| format!("the temporary folder is full ({e})"))?;
        }
        let peaks = buf[..n].chunks(SAMPLES_PER_PEAK * 4).map(|c| {
            let top = c.chunks_exact(2).map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs()).max().unwrap_or(0);
            (top >> 7).min(255) as u8
        });
        to.peaks.lock().unwrap_or_else(|e| e.into_inner()).extend(peaks);
        total += n as u64 / 4;
        to.ready.store(total, Ordering::Release);
    }
}

/// Samples read from the file at a time.
const BLOCK: usize = 16_384;

/// Reads one [`Pcm`] from anywhere in it.
struct Reader {
    pcm: Arc<Pcm>,
    file: Option<File>,
    start: i64,
    block: Vec<i16>,
}

impl Reader {
    fn new(pcm: Arc<Pcm>) -> Self {
        Self { pcm, file: None, start: 0, block: Vec::new() }
    }

    #[inline]
    fn at(&mut self, i: i64) -> [f32; 2] {
        if i < 0 || i as u64 >= self.pcm.ready() {
            return [0.0; 2];
        }
        let mut k = i - self.start;
        if k < 0 || k as usize * 2 + 1 >= self.block.len() {
            self.fill(i);
            k = i - self.start;
            if k < 0 || k as usize * 2 + 1 >= self.block.len() {
                return [0.0; 2];
            }
        }
        let k = k as usize * 2;
        [self.block[k] as f32 / 32768.0, self.block[k + 1] as f32 / 32768.0]
    }

    fn fill(&mut self, i: i64) {
        self.block.clear();
        if self.file.is_none() {
            self.file = File::open(&self.pcm.path).ok();
        }
        let Some(f) = &mut self.file else { return };
        // A little before it too, so playing backwards is not a read a
        // sample.
        let start = if i < self.start { (i - BLOCK as i64 + 64).max(0) } else { (i - 16).max(0) };
        self.start = start;
        let mut bytes = vec![0u8; BLOCK * 4];
        if f.seek(SeekFrom::Start(start as u64 * 4)).is_err() {
            return;
        }
        let mut n = 0;
        while n < bytes.len() {
            match f.read(&mut bytes[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        self.block.extend(bytes[..n / 4 * 4].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
    }

    /// The sound at `s` samples in, between the two either side of it.
    #[inline]
    fn between(&mut self, s: f64) -> [f32; 2] {
        let i = s.floor();
        let f = (s - i) as f32;
        let a = self.at(i as i64);
        if f < 1e-4 {
            return a;
        }
        let b = self.at(i as i64 + 1);
        [a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]
    }
}

/// Mixes every audible track.
pub struct Mixer {
    store: Store,
    root: Option<PathBuf>,
    /// By clip, not file: two clips of one file read different parts of it.
    readers: HashMap<u64, Reader>,
}

/// How loud a clip is, left and right, `t` frames in.
fn gain(clip: &Clip, next: Option<&Clip>, track_volume: f32, t: f64) -> [f32; 2] {
    let len = clip.len as f64;
    let mut g = clip.volume.at(t.min(len)).max(0.0) * track_volume;
    if t < len {
        g *= clip.fade(t);
    }
    // Equal power, so a crossfade does not dip in the middle.
    if let Some(tr) = clip.transition.filter(|tr| t < tr.len as f64) {
        g *= ((t / tr.len as f64) as f32 * std::f32::consts::FRAC_PI_2).sin();
    }
    if t >= len {
        let tail = next.and_then(|n| n.transition).map_or(0, |tr| tr.len);
        let p = if tail > 0 { ((t - len) / tail as f64).min(1.0) as f32 } else { 1.0 };
        g *= (p * std::f32::consts::FRAC_PI_2).cos();
    }
    let pan = clip.pan.clamp(-1.0, 1.0);
    [g * (1.0 - pan.max(0.0)), g * (1.0 + pan.min(0.0))]
}

impl Mixer {
    pub fn new(store: Store, root: Option<PathBuf>) -> Self {
        Self { store, root, readers: HashMap::new() }
    }

    /// Adds the sound from second `from` to second `to` of the edit into
    /// `out` (left, right, left, ...), spread evenly over it.
    pub fn mix(&mut self, doc: &Doc, from: f64, to: f64, out: &mut [f32]) {
        let n = out.len() / 2;
        if n == 0 {
            return;
        }
        let fps = doc.fps();
        let step = (to - from) / n as f64;
        let (lo, hi) = (from.min(to) * fps, from.max(to) * fps);
        for (ti, track) in doc.tracks.iter().enumerate() {
            if track.kind != TrackKind::Audio || !doc.audible(ti) {
                continue;
            }
            for (ci, clip) in track.clips.iter().enumerate() {
                // Sound runs on under the next clip's transition.
                let next = track.clips.get(ci + 1).filter(|n| n.start == clip.end() && n.enabled);
                let tail = next.and_then(|n| n.transition).map_or(0, |t| t.len);
                let (start, end) = (clip.start as f64, (clip.end() + tail) as f64);
                if !clip.enabled || end <= lo || start >= hi {
                    continue;
                }
                let Some(m) = clip.media().and_then(|id| doc.media(id)) else { continue };
                if !self.readers.contains_key(&clip.id) {
                    let Some(pcm) = self.store.get(&resolve(self.root.as_deref(), &m.path)) else { continue };
                    self.readers.insert(clip.id, Reader::new(pcm));
                }
                let Some(reader) = self.readers.get_mut(&clip.id) else { continue };
                // Gain at both ends of each short stretch and a line between:
                // the curves are smooth, and working them out per sample
                // would cost more than the sound.
                const STRETCH: usize = 128;
                let mut i = 0;
                while i < n {
                    let j = (i + STRETCH).min(n);
                    let (t0, t1) = ((from + step * i as f64) * fps - start, (from + step * j as f64) * fps - start);
                    let span = end - start;
                    if (t0 < 0.0 && t1 < 0.0) || (t0 >= span && t1 >= span) {
                        i = j;
                        continue;
                    }
                    let (g0, g1) = (gain(clip, next, track.volume, t0.max(0.0)), gain(clip, next, track.volume, t1.max(0.0)));
                    for x in i..j {
                        let p = (x - i) as f32 / (j - i) as f32;
                        let t = t0 + (t1 - t0) * p as f64;
                        if t < 0.0 || t >= span {
                            continue;
                        }
                        let seconds = if clip.reverse {
                            clip.source_in + (clip.len as f64 - t) / fps * clip.speed
                        } else {
                            clip.source_in + t / fps * clip.speed
                        };
                        let s = reader.between(seconds * RATE as f64);
                        out[x * 2] += s[0] * (g0[0] + (g1[0] - g0[0]) * p);
                        out[x * 2 + 1] += s[1] * (g0[1] + (g1[1] - g0[1]) * p);
                    }
                    i = j;
                }
            }
        }
        // Readers of clips that are gone.
        if self.readers.len() > 64 {
            self.readers.retain(|id, _| doc.clip(*id).is_some());
        }
    }

    /// Starts afresh, for another project or a changed file.
    pub fn reset(&mut self, root: Option<PathBuf>) {
        self.root = root;
        self.readers.clear();
    }
}

/// Rounds off what is too loud instead of cutting it square. Silent below
/// 0.9, so ordinary sound passes untouched.
pub fn limit(samples: &mut [f32]) {
    const KNEE: f32 = 0.9;
    for s in samples {
        let a = s.abs();
        if a > KNEE {
            *s = s.signum() * (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh());
        }
    }
}

/// The loudest sample a clip plays, from its file's peaks; `None` until they
/// are known.
pub fn clip_peak(doc: &Doc, clip: &Clip, pcm: &Pcm) -> Option<f32> {
    if !pcm.finished() {
        return None;
    }
    let peaks = pcm.peaks.lock().unwrap_or_else(|e| e.into_inner());
    let a = (clip.source_in * PEAKS as f64) as usize;
    let b = ((clip.source_in + clip.len as f64 / doc.fps() * clip.speed) * PEAKS as f64).ceil() as usize;
    let part = peaks.get(a.min(peaks.len())..b.min(peaks.len()))?;
    part.iter().max().map(|p| *p as f32 / 255.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Content, Media, MediaKind, Place, Transition, TransitionKind};

    /// A store holding one "file" of constant sound, left 0.5, right -0.25.
    fn store(seconds: usize) -> (Store, PathBuf) {
        let dir = std::env::temp_dir().join("renzora_video_editor_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{:?}.pcm", std::thread::current().id()));
        let one = [16384i16.to_le_bytes(), (-8192i16).to_le_bytes()].concat();
        std::fs::write(&path, one.repeat(seconds * RATE as usize)).unwrap();
        let pcm = Pcm {
            path,
            ready: AtomicU64::new(0),
            done: AtomicBool::new(true),
            failed: Mutex::new(None),
            peaks: Mutex::new(Vec::new()),
        };
        tally(&mut File::open(&pcm.path).unwrap(), None, &pcm).unwrap();
        let name = PathBuf::from("a.wav");
        let s = Store::default();
        s.0.lock().unwrap().insert(name.clone(), Arc::new(pcm));
        (s, name)
    }

    fn doc(seconds: f64) -> Doc {
        let mut d = Doc::default();
        let id = d.new_id();
        d.media.push(Media { id, path: "a.wav".into(), kind: MediaKind::Audio, duration: seconds, has_audio: true, ..Media::default() });
        d.add_media(id, 30, None, None, Place::Overwrite);
        d
    }

    fn mixed(s: &Store, d: &Doc, from: f64, to: f64) -> Vec<f32> {
        let mut out = vec![0.0; ((to - from) * RATE as f64).round() as usize * 2];
        Mixer::new(s.clone(), None).mix(d, from, to, &mut out);
        out
    }

    #[test]
    fn a_clip_is_heard_where_it_is_and_nowhere_else() {
        let (s, name) = store(4);
        let d = doc(4.0);
        let out = mixed(&s, &d, 0.5, 1.5);
        let at = |sec: f64| out[((sec - 0.5) * RATE as f64) as usize * 2];
        assert_eq!(at(0.99), 0.0);
        assert!((at(1.01) - 0.5).abs() < 1e-3);
        let pcm = s.get(&name).unwrap();
        assert_eq!(pcm.peaks.lock().unwrap().len(), 200);
        assert!((clip_peak(&d, d.clips().next().unwrap(), &pcm).unwrap() - 0.5).abs() < 0.01);
    }

    #[test]
    fn solo_mute_pan_and_fades() {
        let (s, _) = store(4);
        let mut d = doc(4.0);
        d.tracks[2].clips[0].pan = 1.0;
        let out = mixed(&s, &d, 2.0, 2.1);
        assert_eq!(out[0], 0.0);
        assert!((out[1] + 0.25).abs() < 1e-3);
        d.tracks[2].clips[0].fade_in = 60;
        let out = mixed(&s, &d, 1.99, 2.01);
        assert!((out[out.len() / 2 + 1].abs() - 0.125).abs() < 0.01);
        d.tracks[3].solo = true;
        assert!(mixed(&s, &d, 2.0, 2.1).iter().all(|v| *v == 0.0));
        d.tracks[2].solo = true;
        d.tracks[2].off = true;
        assert!(mixed(&s, &d, 2.0, 2.1).iter().all(|v| *v == 0.0));
    }

    #[test]
    fn a_crossfade_overlaps_both_clips() {
        let (s, _) = store(4);
        let mut d = doc(4.0);
        let id = d.tracks[2].clips[0].id;
        let r = d.split_many(&[id], 90)[0];
        d.clip_mut(r).unwrap().transition = Some(Transition { kind: TransitionKind::Dissolve, len: 30 });
        let out = mixed(&s, &d, 3.0, 4.0);
        // Halfway, both at 0.707.
        let mid = out[(RATE / 2) as usize * 2];
        assert!((mid - 0.707).abs() < 0.01, "{mid}");
        assert!((out[0] - 0.5).abs() < 0.01, "all the old one at first");
        assert!((out[out.len() - 2] - 0.5).abs() < 0.01, "all the new one at last");
    }

    #[test]
    fn two_blocks_join_without_a_seam() {
        let (s, _) = store(4);
        let mut d = doc(4.0);
        let c = &mut d.tracks[2].clips[0];
        assert!(matches!(c.content, Content::Media(_)));
        c.speed = 1.5;
        c.volume.set_key(0, 0.0);
        c.volume.set_key(80, 1.0);
        let whole = mixed(&s, &d, 1.0, 2.0);
        let mut m = Mixer::new(s.clone(), None);
        let mut parts = Vec::new();
        for i in 0..64 {
            let mut p = vec![0.0; 1500];
            m.mix(&d, 1.0 + i as f64 / 64.0, 1.0 + (i + 1) as f64 / 64.0, &mut p);
            parts.extend(p);
        }
        assert!(whole.iter().zip(&parts).all(|(a, b)| (a - b).abs() < 1e-3));
    }

    #[test]
    fn the_limiter_leaves_quiet_sound_alone() {
        let mut s = [0.5, -0.89, 1.5, -40.0];
        limit(&mut s);
        assert_eq!(&s[..2], &[0.5, -0.89]);
        assert!(s[2] > 0.9 && s[2] <= 1.0 && s[3] >= -1.0);
    }
}
