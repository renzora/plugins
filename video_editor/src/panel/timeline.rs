//! Video Timeline: tracks down the side, clips along the ruler, on the same
//! timeline widget the editor's animation timeline uses.
//!
//! One transparent surface over the lanes takes every press, and what is under
//! the pointer is worked out from the document (see [`hit`]). Clips are only
//! pictures: were they buttons, a clip rebuilt mid-drag (its thumbnails change
//! as it is trimmed) would lose the press that is dragging it.
//!
//! For the same reason a clip's place is not part of what it is built from.
//! [`place`] moves the nodes, so dragging or scrolling rebuilds nothing.

use std::sync::Arc;

use bevy::input::mouse::{MouseScrollUnit, MouseWheel};
use bevy::prelude::*;
use bevy::window::SystemCursorIcon;
use renzora::ui::cursor_icon::HoverCursor;
use renzora::ui::font::{icon_item, ui_font, EmberFonts};
use renzora::ui::interaction::{BLOCK, PASS_THROUGH};
use renzora::ui::reactive::tracked::keyed_list;
use renzora::ui::reactive::KeyedSnapshot;
use renzora::ui::style::Theme;
use renzora::ui::theme::{accent, border, header_bg, rgb, text_muted, text_primary, warn_amber};
use renzora::ui::widgets::{timeline_view, TimelineView, LANE_INSET};
use renzora::ui::{UiCursor, UiInteraction};
use renzora::AssetDragPayload;

use super::media::BinDrag;
use super::*;
use crate::ffmpeg::{is_media, thumb_width, THUMB_H};
use crate::model::Place;
use crate::work::{Jobs, Then};

/// Height of a track.
const ROW: f32 = 54.0;
/// Space between a clip and its track's edges.
const PAD: f32 = 2.0;
/// The strip along a clip's top that holds its name.
const TITLE_H: f32 = 15.0;
/// How near the pointer has to be to an edge to take it.
const GRIP: f32 = 7.0;
/// How near a cut has to be to be snapped to.
const SNAP: f32 = 9.0;
/// Where the handle of a fade that is not there yet sits, in from the edge.
const FADE_REST: f32 = 9.0;

const MIN_ZOOM: f32 = 0.2;
const MAX_ZOOM: f32 = 2400.0;

#[derive(Component)]
pub struct VideoTimeline;

/// The surface over the lanes.
#[derive(Component)]
pub struct Lanes;

#[derive(Component)]
pub struct Headers;

/// A clip's node, by the clip's id.
#[derive(Component)]
pub struct ClipNode(Id);

/// Lines and boxes drawn over the clips.
#[derive(Component, Clone, Copy, PartialEq)]
pub enum Guide {
    Playhead,
    Snap,
    Band,
    Drop,
}

/// What the guides show, in frames and rows so scrolling does not move them.
#[derive(Resource, Default, PartialEq, Clone)]
pub struct Hints {
    snap: Option<i64>,
    /// Seconds and content pixels, corner to corner.
    band: Option<(Vec2, Vec2)>,
    /// Frame, row, length.
    drop: Option<(i64, usize, i64)>,
}

// ── Building ───────────────────────────────────────────────────────────────

pub fn build(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let root = panel_root(commands, "video-timeline-panel");
    let bar = strip(commands);
    commands.entity(bar).insert((BackgroundColor(rgb(header_bg())), BorderColor::all(rgb(border()))));
    commands.entity(bar).entry::<Node>().and_modify(|mut n| n.border = UiRect::bottom(Val::Px(1.0)));
    let kids = [
        icon_btn(commands, "cursor", Act::Tool(Tool::Select), "Select: click, drag to move, drag an edge to trim (V)"),
        icon_btn(commands, "scissors", Act::Tool(Tool::Razor), "Razor: click a clip to cut it there (C)"),
        icon_btn(commands, "arrows-horizontal", Act::Tool(Tool::Slip), "Slip: drag to change which part of its file a clip shows (Y)"),
        sep(commands),
        icon_btn(commands, "magnet", Act::Snap, "Snap to cuts, markers and the playhead (N)"),
        icon_btn(commands, "link", Act::Linked, "Move picture and sound together"),
        sep(commands),
        icon_btn(commands, "arrow-u-up-left", Act::Undo, "Undo (Ctrl+Z)"),
        icon_btn(commands, "arrow-u-up-right", Act::Redo, "Redo (Ctrl+Shift+Z)"),
        sep(commands),
        icon_btn(commands, "split-horizontal", Act::Split, "Cut at the playhead (S)"),
        icon_btn(commands, "trash", Act::Delete, "Delete, leaving a gap (Delete)"),
        icon_btn(commands, "arrow-line-left", Act::RippleDelete, "Delete and close the gap (Shift+Delete)"),
        icon_btn(commands, "link-simple", Act::Link, "Link the selected clips"),
        icon_btn(commands, "link-break", Act::Unlink, "Unlink, so picture and sound can be edited apart"),
        sep(commands),
        icon_btn(commands, "bookmark-simple", Act::Marker, "Add or remove a marker at the playhead (M)"),
        icon_btn(commands, "caret-line-right", Act::MarkIn, "In point: looping and exporting start here (I)"),
        icon_btn(commands, "caret-line-left", Act::MarkOut, "Out point: looping and exporting end here (O)"),
        icon_btn(commands, "x", Act::ClearRange, "Clear the in and out points"),
        spacer(commands),
        icon_btn(commands, "magnifying-glass-minus", Act::ZoomOut, "Zoom out (-)"),
        icon_btn(commands, "corners-in", Act::Fit, "Fit everything (Shift+Z)"),
        icon_btn(commands, "magnifying-glass-plus", Act::ZoomIn, "Zoom in (+)"),
    ];
    commands.entity(bar).add_children(&kids);

    let tl = timeline_view(commands, fonts);
    commands.entity(tl.root).insert((VideoTimeline, UiCursor::default()));

    let corner = [
        row_btn(commands, "film-strip", Act::AddTrack(TrackKind::Video), "Add a video track"),
        row_btn(commands, "waveform", Act::AddTrack(TrackKind::Audio), "Add a sound track"),
        label(commands, fonts, "Tracks", SMALL, text_muted()),
    ];
    commands.entity(tl.header_corner).add_children(&corner);
    commands.entity(tl.header_list).insert(Headers);
    keyed_list(commands, tl.header_list, |rx| {
        let tracks: Vec<Track> = rx.resource::<Editor>().doc.tracks.iter().map(|t| Track { clips: Vec::new(), ..t.clone() }).collect();
        KeyedSnapshot {
            items: tracks.iter().map(|t| (t.id, hash(&(t.name.as_str(), t.kind, t.off, t.solo, t.locked)))).collect(),
            build: Box::new(move |cmds, fonts, i| header(cmds, fonts, &tracks[i])),
        }
    });

    // Markers and the in to out range, on the ruler. The ruler's own scrub
    // surface is under this, so none of it may take the pointer.
    let flags = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                top: Val::Px(0.0),
                width: Val::Percent(100.0),
                height: Val::Percent(100.0),
                overflow: Overflow::clip(),
                ..default()
            },
            Pickable::IGNORE,
        ))
        .id();
    keyed_list(commands, flags, flags_snapshot);

    let lanes = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(0.0),
                right: Val::Px(0.0),
                top: Val::Px(24.0),
                bottom: Val::Px(0.0),
                overflow: Overflow::clip(),
                ..default()
            },
            Lanes,
            UiCursor::default(),
            UiInteraction::default(),
            HoverCursor(SystemCursorIcon::Default),
            BLOCK,
            Name::new("video-lanes"),
        ))
        .id();
    let clips = commands
        .spawn((
            Node { position_type: PositionType::Absolute, left: Val::Px(0.0), top: Val::Px(0.0), width: Val::Percent(100.0), height: Val::Percent(100.0), ..default() },
            Pickable::IGNORE,
        ))
        .id();
    keyed_list(commands, clips, clips_snapshot);
    commands.entity(lanes).add_child(clips);
    for g in [Guide::Drop, Guide::Band, Guide::Snap, Guide::Playhead] {
        let color = match g {
            Guide::Playhead => Color::WHITE,
            Guide::Snap => rgb(warn_amber()),
            Guide::Band | Guide::Drop => rgb(accent()).with_alpha(0.25),
        };
        let boxed = matches!(g, Guide::Band | Guide::Drop);
        let e = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    display: Display::None,
                    border: UiRect::all(Val::Px(if boxed { 1.0 } else { 0.0 })),
                    ..default()
                },
                BackgroundColor(color),
                BorderColor::all(rgb(accent())),
                g,
                Pickable::IGNORE,
            ))
            .id();
        if g == Guide::Playhead {
            // The widget's own playhead runs under the clips; this one carries
            // it on over them, in the same colour.
            renzora::ui::reactive::tracked::bind_bg(commands, e, |rx| rx.get_resource::<Theme>().map_or(Color::WHITE, |t| t.timeline.playhead.color()));
        }
        commands.entity(lanes).add_child(e);
    }
    let hint = label(
        commands,
        fonts,
        "Drag media here to start: from Video Media, or straight from the Assets panel",
        TEXT,
        text_muted(),
    );
    commands.entity(hint).entry::<Node>().and_modify(|mut n| {
        n.position_type = PositionType::Absolute;
        n.left = Val::Px(LANE_INSET + 16.0);
        n.top = Val::Px(ROW * 0.5 - 8.0);
    });
    shown(commands, hint, |e| e.doc.duration() == 0);
    commands.entity(lanes).add_child(hint);

    commands.entity(tl.markers).insert(PASS_THROUGH).add_children(&[flags, lanes]);
    commands.entity(root).add_children(&[bar, tl.root]);
    root
}

fn header(cmds: &mut Commands, fonts: &EmberFonts, t: &Track) -> Entity {
    let r = cmds
        .spawn((
            Node {
                height: Val::Px(ROW),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                row_gap: Val::Px(2.0),
                padding: UiRect::horizontal(Val::Px(6.0)),
                border: UiRect::bottom(Val::Px(1.0)),
                overflow: Overflow::clip(),
                ..default()
            },
            BorderColor::all(rgb(border())),
        ))
        .id();
    let top = cmds.spawn(Node { align_items: AlignItems::Center, column_gap: Val::Px(2.0), ..default() }).id();
    let audio = t.kind == TrackKind::Audio;
    let icon = icon_item(cmds, if audio { "waveform" } else { "film-strip" }, text_muted(), 13.0);
    let name = label(cmds, fonts, &t.name, TEXT, if t.off { text_muted() } else { text_primary() });
    let gap = spacer(cmds);
    let del = row_btn(cmds, "trash", Act::TrackDelete(t.id), "Delete this track and what is on it");
    cmds.entity(top).add_children(&[icon, name, gap, del]);

    let low = cmds.spawn(Node { align_items: AlignItems::Center, column_gap: Val::Px(2.0), ..default() }).id();
    let mut kids = vec![if audio {
        row_btn(cmds, if t.off { "speaker-slash" } else { "speaker-high" }, Act::TrackOff(t.id), "Mute")
    } else {
        row_btn(cmds, if t.off { "eye-slash" } else { "eye" }, Act::TrackOff(t.id), "Hide")
    }];
    if audio {
        kids.push(row_btn(cmds, "headphones", Act::TrackSolo(t.id), "Solo: hear only this"));
    }
    kids.push(row_btn(cmds, if t.locked { "lock-simple" } else { "lock-simple-open" }, Act::TrackLock(t.id), "Lock against changes"));
    if audio {
        let id = t.id;
        let vol = number(
            cmds,
            fonts,
            Num { min: 0.0, max: 200.0, step: 1.0 },
            move |rx| rx.resource::<Editor>().doc.tracks.iter().find(|t| t.id == id).map_or(100.0, |t| t.volume * 100.0),
            move |world, v| {
                world.resource_mut::<Editor>().edit_merging("track volume", Some(id ^ 0xA000_0000), |d| {
                    if let Some(t) = d.tracks.iter_mut().find(|t| t.id == id) {
                        t.volume = v / 100.0;
                    }
                });
            },
        );
        cmds.entity(vol).insert(HoverTooltip::new("Track volume, percent"));
        cmds.entity(vol).entry::<Node>().and_modify(|mut n| {
            n.width = Val::Px(58.0);
            n.height = Val::Px(20.0);
        });
        kids.push(vol);
    }
    cmds.entity(low).add_children(&kids);
    cmds.entity(r).add_children(&[top, low]);
    r
}

fn flags_snapshot(rx: &renzora::ui::reactive::Rx) -> KeyedSnapshot {
    let d = rx.resource::<Editor>().doc.clone();
    let v = rx.resource::<View>();
    let h = rx.get_resource::<Theme>().map_or(24.0, |t| t.timeline.ruler_height);
    let x = |f: i64| LANE_INSET + (d.seconds(f) as f32 - v.scroll) * v.zoom;
    // The range first, so markers draw over it. Marker keys start at 1.
    let mut items: Vec<(u64, u64)> = Vec::new();
    let mut at: Vec<(f32, f32, String)> = Vec::new();
    if let Some((a, b)) = d.range {
        items.push((0, hash(&(x(a) as i32, x(b) as i32, h as i32))));
        at.push((x(a), x(b) - x(a), String::new()));
    }
    for (i, m) in d.markers.iter().enumerate() {
        items.push((i as u64 + 1, hash(&(x(m.frame) as i32, m.name.as_str(), h as i32))));
        at.push((x(m.frame), 0.0, m.name.clone()));
    }
    KeyedSnapshot {
        items,
        build: Box::new(move |cmds, fonts, i| {
            let (x, w, name) = &at[i];
            if name.is_empty() && *w > 0.0 {
                return cmds
                    .spawn((
                        Node {
                            position_type: PositionType::Absolute,
                            left: Val::Px(*x),
                            top: Val::Px(h - 6.0),
                            width: Val::Px(w.max(2.0)),
                            height: Val::Px(6.0),
                            border: UiRect::horizontal(Val::Px(2.0)),
                            ..default()
                        },
                        BackgroundColor(rgb(accent()).with_alpha(0.45)),
                        BorderColor::all(rgb(accent())),
                        Pickable::IGNORE,
                    ))
                    .id();
            }
            let e = cmds
                .spawn((
                    Node {
                        position_type: PositionType::Absolute,
                        left: Val::Px(*x),
                        top: Val::Px(0.0),
                        height: Val::Px(h),
                        padding: UiRect::left(Val::Px(4.0)),
                        border: UiRect::left(Val::Px(2.0)),
                        align_items: AlignItems::FlexEnd,
                        ..default()
                    },
                    BorderColor::all(rgb(warn_amber())),
                    Pickable::IGNORE,
                ))
                .id();
            let l = label(cmds, fonts, name, 9.0, warn_amber());
            cmds.entity(l).insert(TextLayout::no_wrap());
            cmds.entity(e).add_child(l);
            e
        }),
    }
}

/// What a clip's node is built from.
struct Look {
    clip: Clip,
    media: Option<Media>,
    art: Art,
    selected: bool,
    off: bool,
    missing: bool,
    fps: f64,
    /// Pixels each thumbnail is wide, and which of them to draw.
    thumb: f32,
    slots: (i64, i64),
    zoom: f32,
    sound: bool,
}

fn clips_snapshot(rx: &renzora::ui::reactive::Rx) -> KeyedSnapshot {
    let e = rx.resource::<Editor>();
    let v = rx.resource::<View>();
    let art = rx.resource::<MediaArt>();
    let d = e.doc.clone();
    let fps = d.fps();
    let width = v.size.x.max(1600.0);
    let mut looks = Vec::new();
    let mut items = Vec::new();
    for (ti, t) in d.tracks.iter().enumerate() {
        let sound = t.kind == TrackKind::Audio;
        let off = t.off || (sound && !d.audible(ti));
        for c in &t.clips {
            let x = LANE_INSET + (d.seconds(c.start) as f32 - v.scroll) * v.zoom;
            let w = d.seconds(c.len) as f32 * v.zoom;
            // Well past the edges, so scrolling brings on clips already made.
            if x > width * 2.0 || x + w < -width {
                continue;
            }
            let media = c.media().and_then(|m| d.media(m)).cloned();
            let a = media.as_ref().and_then(|m| art.items.get(&m.path)).cloned().unwrap_or_default();
            let thumb = media.as_ref().map_or(80.0, |m| (ROW - 2.0 * PAD - TITLE_H) * thumb_width(m) as f32 / THUMB_H as f32).max(12.0);
            // Only the thumbnails near the view, in blocks of eight so that
            // scrolling does not rebuild the clip at every step.
            let block = |px: f32| (px / thumb / 8.0).floor() as i64;
            let last = (w / thumb).ceil() as i64;
            let slots = if sound || a.thumbs.is_none() {
                (0, 0)
            } else {
                ((block(-x) * 8).clamp(0, last), ((block(width - x) + 1) * 8).clamp(0, last))
            };
            let look = Look {
                selected: e.selected(c.id),
                missing: c.media().is_some() && media.is_none() || a.problem.is_some(),
                media,
                art: a,
                off: off || !c.enabled,
                fps,
                thumb,
                slots,
                zoom: v.zoom,
                sound,
                clip: c.clone(),
            };
            items.push((c.id, look_hash(&look, v.zoom)));
            looks.push(look);
        }
    }
    KeyedSnapshot { items, build: Box::new(move |cmds, fonts, i| clip_node(cmds, fonts, &looks[i])) }
}

/// Everything that changes how a clip looks, and not where it is.
fn look_hash(l: &Look, zoom: f32) -> u64 {
    let c = &l.clip;
    let content = match &c.content {
        Content::Solid(rgb) => hash(&(1, rgb)),
        Content::Title(t) => hash(&(2, t.text.as_str())),
        Content::Media(m) => hash(&(3, m)),
        Content::Adjustment => 4,
    };
    // Zoom only matters to what is spaced in pixels.
    let spacing = if l.slots.1 > l.slots.0 { zoom.to_bits() } else { 0 };
    let keys: Vec<i64> = if l.selected { key_frames(c) } else { Vec::new() };
    hash(&(
        (content, c.name.as_str(), c.len, c.source_in.to_bits(), c.speed.to_bits(), c.reverse),
        (c.fade_in, c.fade_out, c.transition, c.has_effects(), keys),
        (l.selected, l.off, l.missing, l.art.thumbs.is_some(), l.art.wave.is_some()),
        (spacing, l.slots),
    ))
}

fn key_frames(c: &Clip) -> Vec<i64> {
    let mut k: Vec<i64> = Prop::ALL.iter().flat_map(|p| c.param(*p).keys.iter().map(|k| k.t)).filter(|t| (0..c.len).contains(t)).collect();
    k.sort_unstable();
    k.dedup();
    k
}

fn clip_node(cmds: &mut Commands, fonts: &EmberFonts, l: &Look) -> Entity {
    let c = &l.clip;
    let base = match &c.content {
        Content::Media(_) if l.sound => Color::srgb(0.13, 0.36, 0.30),
        Content::Media(_) => Color::srgb(0.17, 0.30, 0.48),
        Content::Title(_) => Color::srgb(0.42, 0.25, 0.52),
        Content::Solid([r, g, b]) => Color::srgb_u8(*r, *g, *b),
        Content::Adjustment => Color::srgb(0.50, 0.36, 0.16),
    };
    let fade = if l.off { 0.35 } else { 1.0 };
    let node = cmds
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                display: Display::None,
                overflow: Overflow::clip(),
                border: UiRect::all(Val::Px(if l.selected { 2.0 } else { 1.0 })),
                border_radius: BorderRadius::all(Val::Px(4.0)),
                ..default()
            },
            BackgroundColor(base.with_alpha(fade)),
            BorderColor::all(if l.selected {
                rgb(accent())
            } else if l.missing {
                rgb(warn_amber())
            } else {
                Color::srgba(0.0, 0.0, 0.0, 0.6)
            }),
            ClipNode(c.id),
            Pickable::IGNORE,
        ))
        .id();
    let mut kids = Vec::new();
    let absolute = |left: Val, top: f32, width: Val, height: Val| Node { position_type: PositionType::Absolute, left, top: Val::Px(top), width, height, ..default() };

    if let (Some(m), false) = (&l.media, l.sound) {
        if let Some((image, tw, n)) = &l.art.thumbs {
            let total = c.len as f64 / l.fps;
            for slot in l.slots.0..l.slots.1 {
                let px = slot as f32 * l.thumb;
                // The second of the clip under the thumbnail's middle.
                let along = (slot as f64 + 0.5) * l.thumb as f64 / l.zoom as f64;
                let s = c.source_time(along.min(total) * l.fps, l.fps);
                let k = ((s / m.duration.max(0.04) * *n as f64) as i64).clamp(0, *n as i64 - 1) as u32;
                let rect = Rect::new((k * tw) as f32, 0.0, ((k + 1) * tw) as f32, THUMB_H as f32);
                let t = cmds
                    .spawn((
                        absolute(Val::Px(px), TITLE_H, Val::Px(l.thumb), Val::Px(ROW - 2.0 * PAD - TITLE_H)),
                        ImageNode { image: image.clone(), rect: Some(rect), color: Color::WHITE.with_alpha(fade), image_mode: NodeImageMode::Stretch, ..default() },
                        Pickable::IGNORE,
                    ))
                    .id();
                kids.push(t);
            }
        }
    }
    if let (true, Some((image, covers))) = (l.sound, &l.art.wave) {
        // As wide a piece of the file's waveform as the clip plays.
        let size = (covers * crate::audio::PEAKS as f64).clamp(1.0, 8192.0);
        let used = c.len as f64 / l.fps * c.speed;
        let (a, b) = (c.source_in / covers * size, (c.source_in + used) / covers * size);
        let rect = Rect::new(a as f32, 0.0, (b as f32).min(size as f32).max(a as f32 + 1.0), 48.0);
        let w = cmds
            .spawn((
                absolute(Val::Px(0.0), TITLE_H, Val::Percent(100.0), Val::Px(ROW - 2.0 * PAD - TITLE_H)),
                ImageNode {
                    image: image.clone(),
                    rect: Some(rect),
                    flip_x: c.reverse,
                    color: Color::srgba(0.45, 0.90, 0.72, fade),
                    image_mode: NodeImageMode::Stretch,
                    ..default()
                },
                Pickable::IGNORE,
            ))
            .id();
        kids.push(w);
    }

    let share = |frames: i64| Val::Percent(frames as f32 / c.len.max(1) as f32 * 100.0);
    let dark = Color::srgba(0.0, 0.0, 0.0, 0.75);
    if c.fade_in > 0 {
        kids.push(gradient(cmds, absolute(Val::Px(0.0), 0.0, share(c.fade_in), Val::Percent(100.0)), dark, Color::NONE));
    }
    if c.fade_out > 0 {
        let n = Node { left: Val::Auto, right: Val::Px(0.0), ..absolute(Val::Auto, 0.0, share(c.fade_out), Val::Percent(100.0)) };
        kids.push(gradient(cmds, n, Color::NONE, dark));
    }
    if let Some(t) = c.transition {
        let e = cmds
            .spawn((
                Node { border: UiRect::right(Val::Px(1.0)), overflow: Overflow::clip(), ..absolute(Val::Px(0.0), TITLE_H, share(t.len), Val::Percent(100.0)) },
                BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.28)),
                BorderColor::all(Color::WHITE),
                Pickable::IGNORE,
            ))
            .id();
        let i = icon_item(cmds, "intersect", (255, 255, 255), 13.0);
        cmds.entity(i).insert(Pickable::IGNORE);
        cmds.entity(e).add_child(i);
        kids.push(e);
    }

    // The name goes over the pictures, on its own dark strip.
    let title = cmds
        .spawn((
            Node {
                align_items: AlignItems::Center,
                column_gap: Val::Px(2.0),
                padding: UiRect::horizontal(Val::Px(4.0)),
                overflow: Overflow::clip(),
                ..absolute(Val::Px(0.0), 0.0, Val::Percent(100.0), Val::Px(TITLE_H))
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.35)),
            Pickable::IGNORE,
        ))
        .id();
    if l.missing {
        let i = icon_item(cmds, "warning", warn_amber(), 11.0);
        cmds.entity(title).add_child(i);
    }
    if c.has_effects() {
        let i = icon_item(cmds, "sparkle", (255, 255, 255), 10.0);
        cmds.entity(title).add_child(i);
    }
    let mut text = match &c.content {
        Content::Title(t) => t.text.lines().next().unwrap_or("Title").to_string(),
        _ => c.name.clone(),
    };
    if (c.speed - 1.0).abs() > 1e-3 || c.reverse {
        text = format!("{text}  {}{:.0}%", if c.reverse { "-" } else { "" }, c.speed * 100.0);
    }
    let name = cmds
        .spawn((
            Text::new(text),
            ui_font(&fonts.ui, 10.0),
            TextColor(Color::WHITE.with_alpha(if l.off { 0.5 } else { 0.92 })),
            TextLayout::no_wrap(),
            Node::default(),
            Pickable::IGNORE,
        ))
        .id();
    cmds.entity(title).add_child(name);
    kids.push(title);

    if l.selected {
        for t in key_frames(c) {
            let k = cmds
                .spawn((
                    Node {
                        margin: UiRect::left(Val::Px(-3.0)),
                        top: Val::Auto,
                        bottom: Val::Px(4.0),
                        ..absolute(share(t), 0.0, Val::Px(7.0), Val::Px(7.0))
                    },
                    BackgroundColor(rgb(warn_amber())),
                    UiTransform::from_rotation(Rot2::degrees(45.0)),
                    Pickable::IGNORE,
                ))
                .id();
            kids.push(k);
        }
        // Matches where `hit` looks for them.
        for (out, frames) in [(false, c.fade_in), (true, c.fade_out)] {
            let at = if frames > 0 { share(frames) } else { Val::Px(FADE_REST) };
            let mut n = Node { border: UiRect::all(Val::Px(1.0)), border_radius: BorderRadius::MAX, ..absolute(at, 1.0, Val::Px(9.0), Val::Px(9.0)) };
            if out {
                (n.left, n.right) = (Val::Auto, at);
                n.margin = UiRect::right(Val::Px(-4.5));
            } else {
                n.margin = UiRect::left(Val::Px(-4.5));
            }
            let h = cmds.spawn((n, BackgroundColor(Color::WHITE), BorderColor::all(Color::BLACK), Pickable::IGNORE)).id();
            kids.push(h);
        }
    }
    cmds.entity(node).add_children(&kids);
    node
}

fn gradient(cmds: &mut Commands, node: Node, from: Color, to: Color) -> Entity {
    let stops = vec![ColorStop::percent(from, 0.0), ColorStop::percent(to, 100.0)];
    cmds.spawn((node, BackgroundGradient::from(LinearGradient::to_right(stops)), Pickable::IGNORE)).id()
}

// ── Geometry ───────────────────────────────────────────────────────────────

/// Scales the timeline by `k`, keeping second `at` where it is on screen (or
/// bringing it to the middle, if it is off it).
pub fn zoom_about(v: &mut View, at: f32, k: f32) {
    let mut px = (at - v.scroll) * v.zoom;
    if px < 0.0 || px > v.size.x {
        px = v.size.x / 2.0;
    }
    let zoom = (v.zoom * k).clamp(MIN_ZOOM, MAX_ZOOM);
    let scroll = (at - px / zoom).max(0.0);
    if (v.zoom, v.scroll) != (zoom, scroll) {
        (v.zoom, v.scroll) = (zoom, scroll);
    }
}

fn frame_x(d: &Doc, v: &View, frame: i64) -> f32 {
    LANE_INSET + (d.seconds(frame) as f32 - v.scroll) * v.zoom
}

/// Seconds at a place along the lanes.
fn time_at(v: &View, x: f32) -> f64 {
    ((x - LANE_INSET) / v.zoom + v.scroll) as f64
}

fn max_vscroll(d: &Doc, v: &View) -> f32 {
    (d.tracks.len() as f32 * ROW - v.size.y).max(0.0)
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Zone {
    Body,
    Start,
    End,
    FadeIn,
    FadeOut,
}

/// The clip under a point in the lanes, and which part of it.
fn hit(e: &Editor, v: &View, p: Vec2) -> Option<(Id, Zone)> {
    let d = &e.doc;
    let y = p.y + v.vscroll;
    if p.x < 0.0 || y < 0.0 {
        return None;
    }
    let row = (y / ROW) as usize;
    let track = d.tracks.get(row)?;
    let c = track.clips.iter().find(|c| (frame_x(d, v, c.start)..frame_x(d, v, c.end())).contains(&p.x))?;
    let (a, b) = (frame_x(d, v, c.start), frame_x(d, v, c.end()));
    let w = b - a;
    let within = y - row as f32 * ROW - PAD;
    if e.selected(c.id) && w > 44.0 && within < 14.0 {
        let rest = |frames: i64| if frames > 0 { d.seconds(frames) as f32 * v.zoom } else { FADE_REST };
        if (p.x - (a + rest(c.fade_in))).abs() < 6.0 {
            return Some((c.id, Zone::FadeIn));
        }
        if (p.x - (b - rest(c.fade_out))).abs() < 6.0 {
            return Some((c.id, Zone::FadeOut));
        }
    }
    // Never so wide that a short clip has no middle left to drag.
    let grip = GRIP.min(w / 4.0);
    let zone = if p.x - a < grip {
        Zone::Start
    } else if b - p.x < grip {
        Zone::End
    } else {
        Zone::Body
    };
    Some((c.id, zone))
}

/// Shifts `frame` onto the nearest of `points`, if one is near enough.
fn snap_to(points: &[i64], frame: i64, reach: i64) -> Option<i64> {
    points.iter().copied().filter(|p| (p - frame).abs() <= reach).min_by_key(|p| (p - frame).abs())
}

// ── Systems ────────────────────────────────────────────────────────────────

fn set<T: PartialEq>(at: &mut T, to: T) {
    if *at != to {
        *at = to;
    }
}

/// Keeps the widget, the view and the playhead agreeing.
#[allow(clippy::too_many_arguments)]
pub fn sync(
    editor: Res<Editor>,
    mut transport: ResMut<Transport>,
    mut clock: ResMut<Clock>,
    mut view: ResMut<View>,
    theme: Option<Res<Theme>>,
    mut widgets: Query<&mut TimelineView, With<VideoTimeline>>,
    mut lanes: Query<(&ComputedNode, &mut Node), With<Lanes>>,
) {
    let d = &editor.doc;
    let ruler = theme.map_or(24.0, |t| t.timeline.ruler_height);
    for (c, mut n) in &mut lanes {
        if n.top != Val::Px(ruler) {
            n.top = Val::Px(ruler);
        }
        let size = c.size() * c.inverse_scale_factor();
        if size.x > 1.0 && view.size != size {
            view.size = size;
        }
    }
    if view.fit && view.size.x > 1.0 {
        let long = d.seconds(d.duration()) as f32;
        let zoom = if long > 0.0 { ((view.size.x - LANE_INSET - 48.0) / long).clamp(MIN_ZOOM, 400.0) } else { 60.0 };
        (view.zoom, view.scroll, view.fit) = (zoom, 0.0, false);
    }
    let most = max_vscroll(d, &view);
    if view.vscroll > most {
        view.vscroll = most;
    }
    for mut w in &mut widgets {
        // Compared first: a widget written every frame lays its ruler out
        // again every frame.
        let want = (view.zoom, view.scroll, d.seconds(transport.frame) as f32, d.seconds(d.duration()) as f32, d.tracks.len(), view.vscroll);
        if (w.zoom, w.scroll, w.playhead, w.duration, w.track_count, w.vscroll) != want || w.track_height != ROW {
            w.set_geom(want.0, want.1, want.2, want.3, ROW, want.4);
            w.vscroll = want.5;
        }
        if w.scrub_out.is_some() {
            if let Some(t) = w.take_scrub() {
                let f = d.frames(t.max(0.0) as f64);
                transport.playing = false;
                transport.seek(&mut clock, d, f);
            }
        }
    }
}

/// The wheel scrolls along, Shift with it (or the pointer over the track
/// names) scrolls through the tracks, Ctrl zooms about the pointer.
pub fn wheel(
    editor: Res<Editor>,
    mut view: ResMut<View>,
    keys: Res<ButtonInput<KeyCode>>,
    panels: Query<&UiCursor, With<VideoTimeline>>,
    lanes: Query<&UiCursor, With<Lanes>>,
    mut events: MessageReader<MouseWheel>,
) {
    let over = panels.iter().any(|c| c.cursor_over());
    let x = lanes.iter().find_map(|c| c.normalized).map_or(0.0, |n| (n.x + 0.5) * view.size.x);
    for ev in events.read() {
        if !over {
            continue;
        }
        let k = if ev.unit == MouseScrollUnit::Line { 1.0 } else { 1.0 / 40.0 };
        let (dx, dy) = (ev.x * k, ev.y * k);
        if keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]) {
            let at = time_at(&view, x).max(0.0) as f32;
            zoom_about(&mut view, at, 1.2f32.powf(dy));
        } else if x < 0.0 || keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
            let to = (view.vscroll - (dx + dy) * 40.0).clamp(0.0, max_vscroll(&editor.doc, &view));
            if view.vscroll != to {
                view.vscroll = to;
            }
        } else {
            scroll_by(&mut view, &editor.doc, -(dx + dy) * 70.0);
        }
    }
}

fn scroll_by(v: &mut ResMut<View>, d: &Doc, px: f32) {
    let end = d.seconds(d.duration()) as f32;
    let to = (v.scroll + px / v.zoom).clamp(0.0, end.max(v.scroll));
    if v.scroll != to {
        v.scroll = to;
    }
}

enum What {
    Move { ids: Vec<Id>, kind: TrackKind, row: i64, clicked: Id, grouped: bool },
    Trim { ids: Vec<Id>, start: bool, edge: i64 },
    Fade { id: Id, out: bool },
    Slip { ids: Vec<Id> },
    Band { keep: Vec<Id> },
    Pan { scroll: f32, vscroll: f32 },
}

pub struct Drag {
    what: What,
    before: Arc<Doc>,
    /// The pointer when it went down: seconds along, and pixels.
    time: f64,
    at: Vec2,
    /// The far end of the content in y, for the rubber band.
    content_y: f32,
    moved: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn input(
    mut editor: ResMut<Editor>,
    mut view: ResMut<View>,
    mut hints: ResMut<Hints>,
    mut transport: ResMut<Transport>,
    mut clock: ResMut<Clock>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    mut lanes: Query<(&UiCursor, &UiInteraction, &mut HoverCursor), With<Lanes>>,
    mut drag: Local<Option<Drag>>,
    mut last_click: Local<(f64, Vec2)>,
) {
    let Ok((cursor, over, mut icon)) = lanes.single_mut() else { return };
    let Some(n) = cursor.normalized else { return };
    let p = (n + 0.5) * view.size;
    let now = time_at(&view, p.x);
    let add = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight, KeyCode::ShiftLeft, KeyCode::ShiftRight]);

    if drag.is_none() {
        let under = hit(&editor, &view, p).filter(|_| cursor.cursor_over());
        let want = match (editor.tool, under) {
            (_, None) => SystemCursorIcon::Default,
            (Tool::Razor, _) => SystemCursorIcon::Crosshair,
            (Tool::Slip, _) => SystemCursorIcon::ColResize,
            (_, Some((_, Zone::Start | Zone::End))) => SystemCursorIcon::EwResize,
            (_, Some((_, Zone::FadeIn | Zone::FadeOut))) => SystemCursorIcon::Pointer,
            (_, Some(_)) => SystemCursorIcon::Default,
        };
        if icon.0 != want {
            icon.0 = want;
        }
        // Hovered is known before the press is, and nothing on top of the
        // lanes leaves it set.
        if *over == UiInteraction::None || !cursor.cursor_over() {
            return;
        }
        let before = editor.doc.clone();
        let content_y = p.y + view.vscroll;
        let start = |what| Drag { what, before: before.clone(), time: now, at: p, content_y, moved: false };
        if mouse.just_pressed(MouseButton::Middle) {
            *drag = Some(start(What::Pan { scroll: view.scroll, vscroll: view.vscroll }));
            return;
        }
        if !mouse.just_pressed(MouseButton::Left) {
            return;
        }
        let double = time.elapsed_secs_f64() - last_click.0 < 0.35 && last_click.1.distance(p) < 5.0;
        *last_click = (time.elapsed_secs_f64(), p);

        let Some((id, zone)) = under else {
            if double {
                let (row, f) = (((p.y + view.vscroll) / ROW) as usize, editor.doc.frames(now.max(0.0)));
                if editor.edit("close gap", |d| d.close_gap(row, f)) {
                    editor.status = "Closed the gap".into();
                }
                return;
            }
            let keep = if add { editor.selection.clone() } else { Vec::new() };
            if !add && !editor.selection.is_empty() {
                editor.selection.clear();
            }
            *drag = Some(start(What::Band { keep }));
            return;
        };
        if editor.doc.locked(id) {
            editor.status = "That track is locked".into();
            return;
        }
        let group = |e: &Editor| if e.linked { e.doc.with_linked(&[id]) } else { vec![id] };
        let free = |e: &Editor, ids: Vec<Id>| -> Vec<Id> { ids.into_iter().filter(|i| !e.doc.locked(*i)).collect() };
        if editor.tool == Tool::Razor {
            let mut f = editor.doc.frames(now);
            if editor.snap {
                // Cutting exactly on the playhead is the common wish.
                f = snap_to(&[transport.frame], f, reach(&editor.doc, &view)).unwrap_or(f);
            }
            let ids = free(&editor, group(&editor));
            editor.edit("cut", |d| d.split_many(&ids, f));
            return;
        }
        if add && zone == Zone::Body {
            editor.select(id, true);
            return;
        }
        let grouped = editor.selected(id) && editor.selection.len() > 1;
        if editor.selected(id) {
            // Already selected: it becomes the primary, the rest stay so they
            // can be dragged together.
            if editor.selection.last() != Some(&id) {
                editor.selection.retain(|s| *s != id);
                editor.selection.push(id);
            }
        } else {
            editor.select(id, false);
        }
        let Some((t, i)) = editor.doc.locate(id) else { return };
        let (kind, clip) = (editor.doc.tracks[t].kind, &editor.doc.tracks[t].clips[i]);
        let what = if editor.tool == Tool::Slip {
            What::Slip { ids: free(&editor, group(&editor)) }
        } else {
            match zone {
                Zone::Body => What::Move { ids: editor.editable(), kind, row: t as i64, clicked: id, grouped },
                Zone::FadeIn | Zone::FadeOut => What::Fade { id, out: zone == Zone::FadeOut },
                Zone::Start | Zone::End => {
                    let start = zone == Zone::Start;
                    let edge = |c: &Clip| if start { c.start } else { c.end() };
                    let at = edge(clip);
                    // Only the linked clips that end where this one does.
                    let ids = free(&editor, group(&editor)).into_iter().filter(|i| editor.doc.clip(*i).is_some_and(|c| edge(c) == at)).collect();
                    What::Trim { ids, start, edge: at }
                }
            }
        };
        *drag = Some(start(what));
        return;
    }

    let Some(g) = drag.as_mut() else { return };
    let button = if matches!(g.what, What::Pan { .. }) { MouseButton::Middle } else { MouseButton::Left };
    let held = mouse.pressed(button);
    if keys.just_pressed(KeyCode::Escape) && g.moved {
        let before = (*g.before).clone();
        editor.show(before);
        set_hints(&mut hints, Hints::default());
        *drag = None;
        return;
    }
    if !held {
        let g = drag.take();
        set_hints(&mut hints, Hints::default());
        if let Some(g) = g {
            release(&mut editor, &mut transport, &mut clock, g, add);
        }
        return;
    }
    if !g.moved && p.distance(g.at) < 4.0 {
        return;
    }
    g.moved = true;

    if let What::Pan { scroll, vscroll } = g.what {
        let to = (scroll - (p.x - g.at.x) / view.zoom).max(0.0);
        let vto = (vscroll - (p.y - g.at.y)).clamp(0.0, max_vscroll(&editor.doc, &view));
        if (view.scroll, view.vscroll) != (to, vto) {
            (view.scroll, view.vscroll) = (to, vto);
        }
        return;
    }
    // Dragging past either side scrolls that way.
    let past = if p.x < 0.0 { p.x } else { (p.x - view.size.x).max(0.0) };
    if past != 0.0 {
        let to = (view.scroll + past.clamp(-80.0, 80.0) * 12.0 * time.delta_secs() / view.zoom).max(0.0);
        if to != view.scroll {
            view.scroll = to;
        }
    }

    let by = g.before.frames((now - g.time).abs()) * if now < g.time { -1 } else { 1 };
    let near = if editor.snap && !keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]) { reach(&g.before, &view) } else { -1 };
    let mut hint = Hints::default();
    let mut doc = (*g.before).clone();
    match &g.what {
        What::Move { ids, kind, row, .. } => {
            let mut points = g.before.snap_points(ids);
            points.push(transport.frame);
            // Whichever edge of whichever clip lands nearest to something.
            let best = ids
                .iter()
                .filter_map(|i| g.before.clip(*i))
                .flat_map(|c| [c.start + by, c.end() + by])
                .filter_map(|f| snap_to(&points, f, near).map(|s| (s - f, s)))
                .min_by_key(|(off, _)| off.abs());
            let off = best.map_or(0, |b| b.0);
            hint.snap = best.map(|b| b.1);
            let to = ((p.y + view.vscroll) / ROW).floor() as i64;
            doc.move_clips(ids, by + off, *kind, to - row);
        }
        What::Trim { ids, start, edge } => {
            let mut points = g.before.snap_points(ids);
            points.push(transport.frame);
            let snapped = snap_to(&points, edge + by, near);
            hint.snap = snapped;
            let to = snapped.unwrap_or(edge + by);
            for id in ids {
                if *start {
                    doc.trim_start(*id, to);
                } else {
                    doc.trim_end(*id, to);
                }
            }
            if let Some(c) = ids.first().and_then(|i| doc.clip(*i)) {
                let s = format!("Length {}", timecode(c.len, doc.fps()));
                set(&mut editor.bypass_change_detection().status, s);
            }
        }
        What::Fade { id, out } => {
            if let Some(c) = doc.clip_mut(*id) {
                let at = g.before.frames(now.max(0.0));
                if *out {
                    c.fade_out = (c.end() - at).clamp(0, c.len - c.fade_in);
                } else {
                    c.fade_in = (at - c.start).clamp(0, c.len - c.fade_out);
                }
            }
        }
        What::Slip { ids } => {
            // Dragging right pulls earlier material in from the left.
            for id in ids {
                doc.slip(*id, -by);
            }
        }
        What::Band { keep } => {
            let (a, b) = (Vec2::new(g.time as f32, g.content_y), Vec2::new(now as f32, p.y + view.vscroll));
            hint.band = Some((a.min(b), a.max(b)));
            let (lo, hi) = (a.min(b), a.max(b));
            let mut found = keep.clone();
            for (r, t) in g.before.tracks.iter().enumerate().filter(|(_, t)| !t.locked) {
                let top = r as f32 * ROW;
                if top + ROW < lo.y || top > hi.y {
                    continue;
                }
                let in_time = |c: &&Clip| (g.before.seconds(c.end()) as f32) > lo.x && (g.before.seconds(c.start) as f32) < hi.x;
                found.extend(t.clips.iter().filter(in_time).map(|c| c.id).filter(|i| !keep.contains(i)));
            }
            // The other half of a linked pair comes too, or dragging what was
            // caught would pull the sound off its picture.
            if editor.linked {
                for id in g.before.with_linked(&found) {
                    if !found.contains(&id) {
                        found.push(id);
                    }
                }
            }
            if editor.selection != found {
                editor.selection = found;
            }
        }
        What::Pan { .. } => {}
    }
    if !matches!(g.what, What::Band { .. }) && doc != *editor.doc {
        editor.show(doc);
    }
    set_hints(&mut hints, hint);
}

fn set_hints(hints: &mut ResMut<Hints>, to: Hints) {
    hints.set_if_neq(to);
}

fn reach(d: &Doc, v: &View) -> i64 {
    d.frames((SNAP / v.zoom) as f64)
}

/// Ends a drag: a step in the history if it moved, a click if it did not.
fn release(editor: &mut Editor, transport: &mut ResMut<Transport>, clock: &mut Clock, g: Drag, add: bool) {
    if g.moved {
        let label = match g.what {
            What::Move { .. } => "move",
            What::Trim { .. } => "trim",
            What::Fade { .. } => "fade",
            What::Slip { .. } => "slip",
            What::Band { .. } | What::Pan { .. } => return,
        };
        editor.record(label, g.before, None);
        return;
    }
    match g.what {
        // A click on one of several selected clips picks just that one.
        What::Move { clicked, grouped: true, .. } if !add => editor.select(clicked, false),
        // A click on empty space moves the playhead there.
        What::Band { .. } if !add => {
            let f = editor.doc.frames(g.time.max(0.0));
            transport.seek(clock, &editor.doc, f);
        }
        _ => {}
    }
}

/// Files dragged in: from the media list, or from the Assets panel.
#[allow(clippy::too_many_arguments)]
pub fn drops(
    mut editor: ResMut<Editor>,
    view: Res<View>,
    mut hints: ResMut<Hints>,
    mut transport: ResMut<Transport>,
    mut clock: ResMut<Clock>,
    jobs: Res<Jobs>,
    bin: Res<BinDrag>,
    payload: Option<Res<AssetDragPayload>>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    lanes: Query<&UiCursor, With<Lanes>>,
) {
    let from_bin = bin.media.filter(|_| bin.moving);
    let files: Vec<_> = payload
        .as_ref()
        .filter(|p| p.is_detached)
        .map(|p| p.paths.iter().filter(|p| is_media(p)).cloned().collect())
        .unwrap_or_default();
    let p = lanes.iter().find(|c| c.cursor_over()).and_then(|c| c.normalized).map(|n| (n + 0.5) * view.size);
    let Some(p) = p.filter(|_| from_bin.is_some() || !files.is_empty()) else {
        if hints.drop.is_some() {
            hints.drop = None;
        }
        return;
    };
    let d = &editor.doc;
    let media = from_bin.and_then(|m| d.media(m));
    let len = match media {
        Some(m) if m.kind != MediaKind::Image => d.frames(m.duration).max(1),
        // A file not read yet: its length is not known.
        _ => d.default_len(),
    };
    let row = ((p.y + view.vscroll) / ROW).max(0.0) as usize;
    let mut at = d.frames(time_at(&view, p.x).max(0.0));
    if editor.snap {
        let mut points = d.snap_points(&[]);
        points.push(transport.frame);
        let r = reach(d, &view);
        let start = snap_to(&points, at, r);
        let end = snap_to(&points, at + len, r).map(|e| e - len);
        at = start.or(end).unwrap_or(at).max(0);
    }
    if mouse.just_released(MouseButton::Left) {
        // Ctrl pushes what follows along instead of covering it.
        let insert = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
        if let Some(m) = from_bin {
            editor.add_to_timeline(&[m], at, Some(row), if insert { Place::Insert } else { Place::Overwrite });
            // The project's rate may just have changed with it.
            let f = transport.frame;
            transport.seek(&mut clock, &editor.doc, f);
        } else {
            jobs.import(&mut editor, files, Then::Timeline { at, row: Some(row), insert });
        }
        hints.drop = None;
    } else if hints.drop != Some((at, row, len)) {
        hints.drop = Some((at, row, len));
    }
}

/// Puts every clip and guide where the view has it.
#[allow(clippy::type_complexity)]
pub fn place(
    editor: Res<Editor>,
    view: Res<View>,
    hints: Res<Hints>,
    transport: Res<Transport>,
    mut clips: Query<(&ClipNode, &mut Node), (Without<Guide>, Without<Headers>)>,
    mut guides: Query<(&Guide, &mut Node), (Without<ClipNode>, Without<Headers>)>,
    mut headers: Query<&mut Node, (With<Headers>, Without<ClipNode>, Without<Guide>)>,
) {
    let d = &editor.doc;
    let v = &*view;
    let row_y = |r: usize| r as f32 * ROW - v.vscroll;
    for (id, mut n) in &mut clips {
        // One that has just been removed is about to be despawned.
        let Some((t, i)) = d.locate(id.0) else { continue };
        let c = &d.tracks[t].clips[i];
        let (a, b) = (frame_x(d, v, c.start), frame_x(d, v, c.end()));
        // A pixel apart, so a cut in one shot can be seen.
        rect(&mut n, a, row_y(t) + PAD, (b - a - 1.0).max(2.0), ROW - 2.0 * PAD);
    }
    for (g, mut n) in &mut guides {
        let line = |f: i64| (frame_x(d, v, f) - 0.75, 0.0, 1.5, v.size.y);
        let want = match g {
            Guide::Playhead => Some(line(transport.frame)),
            Guide::Snap => hints.snap.map(line),
            Guide::Band => hints.band.map(|(a, b)| {
                let x = |s: f32| LANE_INSET + (s - v.scroll) * v.zoom;
                (x(a.x), a.y - v.vscroll, x(b.x) - x(a.x), b.y - a.y)
            }),
            Guide::Drop => hints.drop.map(|(at, r, len)| {
                let r = r.min(d.tracks.len().saturating_sub(1));
                (frame_x(d, v, at), row_y(r) + PAD, d.seconds(len) as f32 * v.zoom, ROW - 2.0 * PAD)
            }),
        };
        match want {
            Some((x, y, w, h)) => rect(&mut n, x, y, w, h),
            None => {
                if n.display != Display::None {
                    n.display = Display::None;
                }
            }
        }
    }
    for mut n in &mut headers {
        let top = Val::Px(-v.vscroll);
        if n.top != top {
            n.top = top;
        }
    }
}

fn rect(n: &mut Mut<Node>, x: f32, y: f32, w: f32, h: f32) {
    let want = (Val::Px(x), Val::Px(y), Val::Px(w), Val::Px(h));
    if (n.left, n.top, n.width, n.height) != want || n.display != Display::Flex {
        (n.left, n.top, n.width, n.height) = want;
        n.display = Display::Flex;
    }
}

/// Keeps the playhead in view: a page at a time while playing, and after a
/// jump. Not while it stands still, or the timeline could not be scrolled
/// away from it.
pub fn scroll_to_playhead(editor: Res<Editor>, transport: Res<Transport>, mut view: ResMut<View>, mut last: Local<i64>) {
    if *last == transport.frame || view.size.x < 1.0 {
        return;
    }
    *last = transport.frame;
    let x = frame_x(&editor.doc, &view, transport.frame);
    if x < 0.0 || x > view.size.x - 8.0 {
        let to = (editor.doc.seconds(transport.frame) as f32 - view.size.x * 0.1 / view.zoom).max(0.0);
        if view.scroll != to {
            view.scroll = to;
        }
    }
}
