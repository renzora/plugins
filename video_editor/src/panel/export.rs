//! Video Export: the project's own size and rate, and writing the result out.

use bevy::prelude::*;
use renzora::ui::font::EmberFonts;
use renzora::ui::theme::{accent, border, rgb, text_muted, text_primary};
use renzora::ui::widgets::section;

use super::*;
use crate::export::Format;

/// Common sizes, offered by name.
const SIZES: &[(&str, u32, u32)] = &[
    ("Custom", 0, 0),
    ("1080p, 16:9", 1920, 1080),
    ("4K, 16:9", 3840, 2160),
    ("1440p, 16:9", 2560, 1440),
    ("720p, 16:9", 1280, 720),
    ("Vertical, 9:16", 1080, 1920),
    ("Square, 1:1", 1080, 1080),
    ("Portrait, 4:5", 1080, 1350),
    ("Cinema, 21:9", 2560, 1080),
];

pub fn build(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let root = panel_root(commands, "video-export-panel");
    commands.entity(root).entry::<Node>().and_modify(|mut n| n.height = Val::Auto);

    let (out, sec) = section(commands, fonts, "export", "Export", accent());
    let b = body(commands);
    let formats: Vec<&str> = Format::ALL.iter().map(|f| f.name()).collect();
    let dd = choice(
        commands,
        fonts,
        &formats,
        |e| Format::ALL.iter().position(|f| *f == e.export.format).unwrap_or(0),
        |e, v| e.export.format = Format::ALL.get(v).copied().unwrap_or_default(),
    );
    let format = field(commands, fonts, "Format", dd);
    let about = live(commands, fonts, SMALL, text_muted(), |rx| rx.resource::<Editor>().export.format.about().into());
    let dd = choice(
        commands,
        fonts,
        &["Same as the project", "2160 (4K)", "1440", "1080 (Full HD)", "720 (HD)", "480", "360"],
        |e| e.export.height,
        |e, v| e.export.height = v,
    );
    let height = field(commands, fonts, "Height", dd);
    shown(commands, height, |e| e.export.format.has_picture());
    let n = number(
        commands,
        fonts,
        Num { min: 0.0, max: 100.0, step: 1.0 },
        |rx| rx.resource::<Editor>().export.quality,
        |world, v| world.resource_mut::<Editor>().export.quality = v,
    );
    let quality = field(commands, fonts, "Quality", n);
    shown(commands, quality, |e| !matches!(e.export.format, Format::Wav | Format::Gif));
    let hardware = check(commands, fonts, "Use the graphics card (faster)", |e| e.export.hardware, |e, v| e.export.hardware = v);
    shown(commands, hardware, |e| e.hardware.is_some() && matches!(e.export.format, Format::H264 | Format::H265));
    let range = check(commands, fonts, "Only between the in and out points", |e| e.export.range_only, |e, v| e.export.range_only = v);
    shown(commands, range, |e| e.doc.range.is_some());

    let go = text_btn(commands, fonts, "Export", Act::Export);
    commands.entity(go).insert(BorderColor::all(rgb(accent())));
    bind_display(commands, go, |rx| rx.resource::<Exporting>().0.is_none());
    let busy = progress(commands, fonts);
    bind_display(commands, busy, |rx| rx.resource::<Exporting>().0.is_some());
    let last = live(commands, fonts, SMALL, text_muted(), |rx| {
        let e = rx.resource::<Editor>();
        match &e.export.last {
            Some(p) => format!("Last export: {}", p.display()),
            None => "Exports go beside the saved edit, or in the project's videos folder.".into(),
        }
    });
    commands.entity(b).add_children(&[format, about, height, quality, hardware, range, go, busy, last]);
    commands.entity(sec).add_child(b);

    let (project, sec) = section(commands, fonts, "film-strip", "Project", accent());
    let b = body(commands);
    let names: Vec<&str> = SIZES.iter().map(|s| s.0).collect();
    let dd = choice(
        commands,
        fonts,
        &names,
        |e| SIZES.iter().position(|s| (s.1, s.2) == (e.doc.width, e.doc.height)).unwrap_or(0),
        |e, v| {
            if let Some((_, w, h)) = SIZES.get(v).filter(|s| s.1 > 0) {
                e.edit("project size", |d| (d.width, d.height) = (*w, *h));
            }
        },
    );
    let shape = field(commands, fonts, "Shape", dd);
    let side = |commands: &mut Commands, wide: bool| {
        number(
            commands,
            fonts,
            Num { min: 16.0, max: 7680.0, step: 2.0 },
            move |rx| {
                let d = &rx.resource::<Editor>().doc;
                if wide { d.width as f32 } else { d.height as f32 }
            },
            move |world, v| {
                // Even, which every video format wants.
                let v = (v as u32).clamp(16, 7680) & !1;
                world.resource_mut::<Editor>().edit_merging("project size", Some(0xB000 + wide as u64), |d| {
                    if wide {
                        d.width = v;
                    } else {
                        d.height = v;
                    }
                });
            },
        )
    };
    let pair = row(commands, 4.0);
    let kids = [side(commands, true), side(commands, false)];
    commands.entity(pair).add_children(&kids);
    let size = field(commands, fonts, "Size", pair);
    let rates: Vec<String> = RATES.iter().map(|(n, d)| if *d == 1 { format!("{n}") } else { format!("{:.2}", *n as f64 / *d as f64) }).collect();
    let rates: Vec<&str> = rates.iter().map(String::as_str).collect();
    let dd = choice(
        commands,
        fonts,
        &rates,
        |e| RATES.iter().position(|r| *r == (e.doc.fps_num, e.doc.fps_den)).unwrap_or(4),
        |e, v| {
            let Some(r) = RATES.get(v) else { return };
            e.edit("frame rate", |d| set_rate(d, *r));
        },
    );
    let rate = field(commands, fonts, "Frames a second", dd);
    let hint = effects::note(commands, fonts, "The first video put on an empty timeline sets these to match itself.");
    commands.entity(b).add_children(&[shape, size, rate, hint]);
    commands.entity(sec).add_child(b);

    commands.entity(root).add_children(&[out, project]);
    root
}

/// Changes the frame rate, keeping everything at the same time: positions are
/// counted in frames, and would otherwise all move.
fn set_rate(d: &mut Doc, (num, den): (u32, u32)) {
    let k = (num as f64 / den as f64) / d.fps();
    let f = |v: i64| (v as f64 * k).round() as i64;
    (d.fps_num, d.fps_den) = (num, den);
    for t in &mut d.tracks {
        for c in &mut t.clips {
            // By its two ends, so clips that touched still do.
            let end = f(c.end());
            c.start = f(c.start);
            c.len = (end - c.start).max(1);
            (c.fade_in, c.fade_out) = (f(c.fade_in), f(c.fade_out));
            if let Some(t) = &mut c.transition {
                t.len = f(t.len).max(1);
            }
            for p in Prop::ALL {
                for k in &mut c.param_mut(p).keys {
                    k.t = f(k.t);
                }
                c.param_mut(p).keys.dedup_by_key(|k| k.t);
            }
        }
    }
    for m in &mut d.markers {
        m.frame = f(m.frame);
    }
    d.range = d.range.map(|(a, b)| (f(a), f(b).max(f(a) + 1)));
    d.repair();
}

/// Reads a running export. The job counts its frames on another thread, which
/// no change detection sees, so this looks at the clock to be run again.
fn job(rx: &renzora::ui::reactive::Rx) -> Option<(f32, f32)> {
    let _ = rx.resource::<Time<Real>>().elapsed_secs();
    rx.resource::<Exporting>().0.as_ref().map(|j| (j.fraction(), j.started.elapsed().as_secs_f32()))
}

fn progress(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let e = commands.spawn(Node { flex_direction: FlexDirection::Column, row_gap: Val::Px(6.0), width: Val::Percent(100.0), ..default() }).id();
    let back = commands
        .spawn((
            Node { width: Val::Percent(100.0), height: Val::Px(8.0), border_radius: BorderRadius::MAX, overflow: Overflow::clip(), ..default() },
            BackgroundColor(rgb(border())),
        ))
        .id();
    let bar = commands.spawn((Node { height: Val::Percent(100.0), ..default() }, BackgroundColor(rgb(accent())))).id();
    renzora::ui::reactive::tracked::bind_with(
        commands,
        bar,
        |rx| (job(rx).map_or(0.0, |j| j.0) * 1000.0) as u32,
        |world, e, v: &u32| {
            if let Some(mut n) = world.get_mut::<Node>(e) {
                n.width = Val::Percent(*v as f32 / 10.0);
            }
        },
    );
    commands.entity(back).add_child(bar);
    let text = live(commands, fonts, SMALL, text_primary(), |rx| {
        let Some((f, spent)) = job(rx) else { return String::new() };
        // Too early to guess from the first few frames.
        if f < 0.02 {
            return "Starting...".into();
        }
        let left = (spent / f - spent).ceil() as u32;
        format!("{:.0}%, about {} left", f * 100.0, if left < 60 { format!("{left} s") } else { format!("{} min {} s", left / 60, left % 60) })
    });
    let stop = text_btn(commands, fonts, "Cancel", Act::ExportCancel);
    commands.entity(e).add_children(&[back, text, stop]);
    e
}
