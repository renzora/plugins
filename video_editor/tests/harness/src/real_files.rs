//! Real files through the real FFmpeg: the parts unit tests cannot reach.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::audio::{Store, RATE};
use crate::compose::Frame;
use crate::export::{self, Format, Settings};
use crate::ffmpeg::*;
use crate::model::*;
use crate::render::Renderer;
use crate::titles::Fonts;

fn tools() -> Tools {
    Tools::find().expect("these tests need FFmpeg")
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("video_editor_tests").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn make(args: &[&str], out: &Path) {
    let r = ffmpeg(&tools()).arg("-y").args(args).arg(out).output().unwrap();
    assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
}

/// Four seconds at 30 fps whose brightness says which frame it is (1.8 levels
/// a frame), with a beep a second in. Long gaps between keyframes, so a careless
/// seek lands on the wrong frame.
fn ramp(d: &Path) -> PathBuf {
    let p = d.join("ramp.mp4");
    make(
        &[
            "-f", "lavfi", "-i", "nullsrc=s=640x360:r=30:d=4,format=yuv420p,geq=lum='round(16+N*1.8)':cb=128:cr=128",
            "-f", "lavfi", "-i", "sine=f=1000:d=4,volume='if(between(t,1,1.5),1,0)':eval=frame",
            "-c:v", "libx264", "-g", "100", "-bf", "3", "-crf", "5", "-c:a", "aac",
        ],
        &p,
    );
    p
}

fn add(doc: &mut Doc, p: &Path) -> Id {
    let id = doc.new_id();
    let m = probe(&tools(), p).unwrap();
    doc.media.push(Media { id, path: p.to_string_lossy().into_owned(), ..m });
    id
}

/// Which frame of the ramp a picture shows.
fn number(f: &Frame) -> f64 {
    let v = f.at(f.w / 2, f.h / 2)[1] as f64;
    // Back to studio range, where the luma was written. FFmpeg rounds down on
    // the way out, so aim for the middle.
    (v + 0.5) * 219.0 / 255.0 / 1.8
}

fn close(got: f64, want: f64) {
    assert!((got - want).abs() < 0.8, "frame {got}, wanted {want}");
}

#[test]
fn every_seek_lands_on_the_right_frame() {
    let d = dir("seek");
    let p = ramp(&d);
    let mut doc = Doc::new(640, 360, 30, 1);
    let id = add(&mut doc, &p);
    let m = doc.media(id).unwrap().clone();
    assert_eq!((m.width, m.height, m.has_audio, m.fps.round()), (640, 360, true, 30.0));
    assert!((m.duration - 4.0).abs() < 0.1);
    let mut r = VideoReader::new(&tools(), p, &m, (30, 1), 640, 360, false);
    // Forward, a jump, back a little, back a lot, and one at a time backwards.
    for n in [10, 11, 12, 40, 100, 98, 97, 96, 30, 29, 28, 27, 60, 110] {
        close(number(&r.get(n).unwrap()), n as f64);
    }
    // Past the end is the last frame, however it is asked for.
    close(number(&r.get(5000).unwrap()), 119.0);
    close(number(&r.get(119).unwrap()), 119.0);
    close(number(&r.get(50).unwrap()), 50.0);
}

#[test]
fn an_edit_renders_what_its_clips_say() {
    let d = dir("edit");
    let p = ramp(&d);
    let mut doc = Doc::new(640, 360, 30, 1);
    let m = add(&mut doc, &p);
    let (ids, _) = doc.add_media(m, 0, None, None, Place::Overwrite);
    let mut r = Renderer::new(tools(), None, Fonts::scan(None), false);
    let mut show = |doc: &Doc, f: i64| {
        let out = r.render(doc, f, 640, 360);
        assert!(r.errors.is_empty(), "{:?}", r.errors);
        number(&out)
    };
    close(show(&doc, 45), 45.0);
    let right = doc.split_many(&ids, 60)[0];
    doc.trim_start(right, 80);
    close(show(&doc, 85), 85.0);
    close(show(&doc, 70), 0.0); // Nothing there: black.
    doc.clip_mut(ids[0]).unwrap().reverse = true;
    for f in 0..12 {
        close(show(&doc, f), (59 - f) as f64);
    }
    doc.clip_mut(ids[0]).unwrap().reverse = false;
    doc.set_speed(ids[0], 2.0);
    close(show(&doc, 20), 40.0);

    // Halfway through a dissolve is halfway between the two. The clip before
    // plays on past its cut.
    let mut doc = Doc::new(640, 360, 30, 1);
    let m = add(&mut doc, &p);
    let (ids, _) = doc.add_media(m, 0, None, None, Place::Overwrite);
    let b = doc.split_many(&ids[..1], 30)[0];
    doc.clip_mut(b).unwrap().source_in = 3.0;
    doc.clip_mut(b).unwrap().len = 30;
    doc.clip_mut(b).unwrap().transition = Some(Transition { kind: TransitionKind::Dissolve, len: 9 });
    close(show(&doc, 29), 29.0);
    close(show(&doc, 34), (34.0 + 94.0) / 2.0);
    close(show(&doc, 39), 99.0);
}

#[test]
fn pictures_titles_and_missing_files() {
    let d = dir("stills");
    let p = d.join("half.png");
    make(&["-f", "lavfi", "-i", "color=red@0.5:s=100x100,format=rgba", "-frames:v", "1"], &p);
    let mut doc = Doc::new(640, 360, 30, 1);
    let m = add(&mut doc, &p);
    assert_eq!(doc.media(m).unwrap().kind, MediaKind::Image);
    doc.background = [0, 0, 255];
    let (ids, _) = doc.add_media(m, 0, None, None, Place::Overwrite);
    let mut r = Renderer::new(tools(), None, Fonts::scan(None), false);
    let c = r.render(&doc, 3, 640, 360).at(320, 180);
    assert!(c[0].abs_diff(127) < 4 && c[2].abs_diff(127) < 4, "see-through: {c:?}");
    doc.clip_mut(ids[0]).unwrap().enabled = false;
    let t = doc.free_track(TrackKind::Video, 0, 100);
    let title = Title { text: "WWW".into(), size: 200.0, shadow: 0.0, ..Title::default() };
    doc.put(t, Clip { content: Content::Title(title), len: 100, ..Clip::default() }, Place::Overwrite);
    let f = r.render(&doc, 3, 640, 360);
    let white = f.px.chunks_exact(4).filter(|p| p[0] > 250 && p[1] > 250).count();
    assert!(white > 5000, "{white}");
    std::fs::remove_file(&p).unwrap();
    doc.clip_mut(ids[0]).unwrap().enabled = true;
    r.render(&doc, 3, 320, 180);
    assert_eq!(r.errors.len(), 1, "said, not hidden");
}

#[test]
fn thumbnails_run_along_the_file() {
    let d = dir("thumbs");
    let p = d.join("k.mp4");
    // A keyframe a second.
    make(&["-f", "lavfi", "-i", "nullsrc=s=320x180:r=30:d=4,format=gray,geq=lum='16+N*1.5',format=yuv420p", "-g", "30", "-crf", "5"], &p);
    let m = probe(&tools(), &p).unwrap();
    let f = thumbnails(&tools(), &p, &m).unwrap();
    assert_eq!((f.w, f.h), (96 * 4, 54));
    let v: Vec<u8> = (0..4).map(|i| f.at(i * 96 + 48, 27)[0]).collect();
    assert!(v.windows(2).all(|w| w[1] > w[0] + 20), "{v:?}");
}

fn wait(mut job: export::Job) -> Result<(), String> {
    let t = Instant::now();
    loop {
        if let Some(r) = job.finished() {
            return r;
        }
        assert!(t.elapsed() < Duration::from_secs(120), "stuck");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn every_format_exports_the_right_length_and_frames() {
    let d = dir("export");
    let p = ramp(&d);
    let mut doc = Doc::new(640, 360, 30, 1);
    let m = add(&mut doc, &p);
    doc.add_media(m, 0, None, None, Place::Overwrite);
    let doc = Arc::new(doc);
    let hw = hardware_encoder(&tools());
    println!("hardware encoder: {hw:?}");
    let mut runs: Vec<(Format, Option<&'static str>)> = Format::ALL.iter().map(|f| (*f, None)).collect();
    if hw.is_some() {
        runs.extend([(Format::H264, hw), (Format::H265, hw)]);
    }
    for (format, hardware) in runs {
        let path = export::free_name(&d, "o/u:t", format.ext());
        let s = Settings { format, quality: 90.0, height: 360, hardware, range: (15, 90), path: path.clone() };
        wait(export::start(tools(), None, Fonts::default(), Store::default(), doc.clone(), s)).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        let m = probe(&tools(), &path).unwrap();
        assert!((m.duration - 2.5).abs() < 0.12, "{format:?} is {} s", m.duration);
        assert_eq!(m.has_audio, format.has_sound(), "{format:?}");
        if format.has_picture() && format != Format::Gif {
            let mut r = VideoReader::new(&tools(), path.clone(), &m, (30, 1), 640, 360, false);
            close(number(&r.get(30).unwrap()), 45.0);
        }
        if format.has_sound() {
            // The beep runs from second 1 to 1.5, so 0.5 to 1 here.
            let pcm = Store::default().load(&tools(), &path);
            while !pcm.finished() {
                std::thread::sleep(Duration::from_millis(5));
            }
            let peaks = pcm.peaks.lock().unwrap();
            let on = peaks.iter().position(|p| *p > 8).unwrap() as f64 / 50.0;
            let off = peaks.iter().rposition(|p| *p > 8).unwrap() as f64 / 50.0;
            assert!((on - 0.5).abs() < 0.05 && (off - 1.0).abs() < 0.08, "{format:?}: heard {on} to {off}");
        }
    }
    assert!(std::fs::read_dir(&d).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".exporting")));
}

#[test]
fn cancelling_and_failing_leave_nothing_behind() {
    let d = dir("cancel");
    let p = ramp(&d);
    let mut doc = Doc::new(1920, 1080, 30, 1);
    let m = add(&mut doc, &p);
    doc.add_media(m, 0, None, None, Place::Overwrite);
    let s = |name: &str| Settings { format: Format::H264, quality: 90.0, height: 1080, hardware: None, range: (0, 120), path: d.join(name) };
    let job = export::start(tools(), None, Fonts::default(), Store::default(), Arc::new(doc.clone()), s("a.mp4"));
    while job.progress.done.load(Ordering::Relaxed) < 5 {
        std::thread::sleep(Duration::from_millis(1));
    }
    job.cancel();
    assert_eq!(wait(job).unwrap_err(), export::CANCELLED);
    doc.media[0].path = d.join("gone.mp4").to_string_lossy().into_owned();
    let e = wait(export::start(tools(), None, Fonts::default(), Store::default(), Arc::new(doc), s("b.mp4"))).unwrap_err();
    assert!(!e.is_empty());
    let left: Vec<_> = std::fs::read_dir(&d).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(left, ["ramp.mp4"]);
}

#[test]
fn colours_come_back_as_they_went() {
    let d = dir("colour");
    let mut doc = Doc::new(1280, 720, 30, 1);
    for (i, c) in [[200u8, 30, 30], [30, 180, 40], [40, 60, 220], [128, 128, 128]].into_iter().enumerate() {
        doc.put(1, Clip { content: Content::Solid(c), start: i as i64 * 10, len: 10, ..Clip::default() }, Place::Overwrite);
    }
    let path = d.join("c.mp4");
    let s = Settings { format: Format::H264, quality: 100.0, height: 720, hardware: None, range: (0, 40), path: path.clone() };
    wait(export::start(tools(), None, Fonts::default(), Store::default(), Arc::new(doc), s)).unwrap();
    let mut back = Doc::new(1280, 720, 30, 1);
    let m = add(&mut back, &path);
    back.add_media(m, 0, None, None, Place::Overwrite);
    let mut r = Renderer::new(tools(), None, Fonts::default(), false);
    for (f, c) in [(5, [200u8, 30, 30]), (15, [30, 180, 40]), (25, [40, 60, 220]), (35, [128, 128, 128])] {
        let got = r.render(&back, f, 1280, 720).at(600, 300);
        assert!((0..3).all(|k| got[k].abs_diff(c[k]) <= 5), "{c:?} came back {got:?}");
    }
}

/// Not a pass or fail: how fast it is on this machine.
#[test]
fn speed() {
    let d = dir("speed");
    let p = d.join("hd.mp4");
    make(&["-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=30:d=5", "-c:v", "libx264", "-pix_fmt", "yuv420p"], &p);
    let mut doc = Doc::new(1920, 1080, 30, 1);
    let m = add(&mut doc, &p);
    let (ids, _) = doc.add_media(m, 0, None, None, Place::Overwrite);
    for (w, h) in [(960, 540), (1920, 1080)] {
        for heavy in [false, true] {
            let mut doc = doc.clone();
            if heavy {
                let c = doc.clip_mut(ids[0]).unwrap();
                c.grade = Grade { contrast: 0.2, saturation: 0.3, ..Grade::default() };
                c.blur = Param::new(12.0);
                c.scale = Param::new(1.1);
            }
            let mut r = Renderer::new(tools(), None, Fonts::default(), false);
            let t = Instant::now();
            r.render(&doc, 0, w, h);
            let first = t.elapsed();
            let t = Instant::now();
            for f in 1..100 {
                r.render(&doc, f, w, h);
            }
            println!("{w}x{h} heavy={heavy}: first {first:?}, then {:?} a frame", t.elapsed() / 99);
        }
    }
    let _ = RATE;
}
