//! Video Monitor: the picture at the playhead, and the controls under it.
//!
//! The selected clip has a box round it. Drag inside to move the clip, or a
//! corner to scale it, straight on the picture.

use std::sync::Arc;

use bevy::prelude::*;
use renzora::ui::font::{ui_font, EmberFonts};
use renzora::ui::interaction::BLOCK;
use renzora::ui::reactive::tracked::{bind_text, bind_with};
use renzora::ui::theme::{accent, border, header_bg, play_green, rgb, text_muted, text_primary, warn_amber};
use renzora::ui::{UiCursor, UiInteraction};

use super::*;
use crate::titles::Titler;
use crate::work::Preview;

/// Everything between the panel's edge and the controls.
#[derive(Component)]
pub struct Stage;

/// The picture, fitted into the stage.
#[derive(Component)]
pub struct Screen;

#[derive(Component)]
pub struct Outline_;

/// One of the box's corners: left or right, top or bottom.
#[derive(Component)]
pub struct Corner(f32, f32);

/// A level meter's bar, left or right.
#[derive(Component)]
pub struct Level(usize);

pub fn build(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let root = panel_root(commands, "video-monitor-panel");
    let stage = commands
        .spawn((
            Node { flex_grow: 1.0, min_height: Val::Px(0.0), overflow: Overflow::clip(), ..default() },
            // Black round the picture whatever the theme: a bright surround
            // makes it impossible to judge a shot.
            BackgroundColor(Color::srgb(0.03, 0.03, 0.035)),
            Stage,
            UiCursor::default(),
            UiInteraction::default(),
            renzora::ui::cursor_icon::NoAutoCursor,
            BLOCK,
            Name::new("video-stage"),
        ))
        .id();
    let screen = commands
        .spawn((
            Node { position_type: PositionType::Absolute, ..default() },
            ImageNode { image_mode: NodeImageMode::Stretch, ..default() },
            Screen,
            UiCursor::default(),
            Pickable::IGNORE,
            Name::new("video-screen"),
        ))
        .id();
    commands.queue(move |world: &mut World| {
        let image = world.resource::<Preview>().image.clone();
        if let Some(mut n) = world.get_mut::<ImageNode>(screen) {
            n.image = image;
        }
    });
    let outline = commands
        .spawn((
            Node { position_type: PositionType::Absolute, display: Display::None, border: UiRect::all(Val::Px(1.5)), ..default() },
            BorderColor::all(rgb(accent())),
            UiTransform::default(),
            Outline_,
            Pickable::IGNORE,
        ))
        .id();
    for (x, y) in [(0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
        let c = commands
            .spawn((
                Node {
                    position_type: PositionType::Absolute,
                    left: Val::Percent(x * 100.0),
                    top: Val::Percent(y * 100.0),
                    width: Val::Px(10.0),
                    height: Val::Px(10.0),
                    margin: UiRect { left: Val::Px(-5.0), top: Val::Px(-5.0), ..default() },
                    border: UiRect::all(Val::Px(1.0)),
                    ..default()
                },
                BackgroundColor(Color::WHITE),
                BorderColor::all(rgb(accent())),
                Corner(x, y),
                Pickable::IGNORE,
            ))
            .id();
        commands.entity(outline).add_child(c);
    }
    let problem = commands
        .spawn((
            Node {
                position_type: PositionType::Absolute,
                left: Val::Px(8.0),
                top: Val::Px(8.0),
                padding: UiRect::axes(Val::Px(8.0), Val::Px(4.0)),
                border_radius: BorderRadius::all(Val::Px(RADIUS)),
                ..default()
            },
            BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.75)),
            Pickable::IGNORE,
        ))
        .id();
    let t = live(commands, fonts, SMALL, warn_amber(), |rx| rx.resource::<Editor>().problem.clone());
    commands.entity(problem).add_child(t);
    shown(commands, problem, |e| !e.problem.is_empty());
    commands.entity(stage).add_children(&[screen, outline, problem]);

    let bar = strip(commands);
    commands.entity(bar).insert((BackgroundColor(rgb(header_bg())), BorderColor::all(rgb(border()))));
    commands.entity(bar).entry::<Node>().and_modify(|mut n| n.border = UiRect::top(Val::Px(1.0)));
    let time = commands
        .spawn((Text::new(""), ui_font(&fonts.mono, 13.0), TextColor(rgb(text_primary())), Node { min_width: Val::Px(150.0), flex_shrink: 0.0, ..default() }, TextLayout::no_wrap()))
        .id();
    bind_text(commands, time, |rx| {
        let e = rx.resource::<Editor>();
        let fps = e.doc.fps();
        format!("{} / {}", timecode(rx.resource::<Transport>().frame, fps), timecode(e.doc.duration(), fps))
    });
    let play = icon_btn_sized(commands, "play", Act::Play, "Play or pause (Space)", 34.0, 20.0);
    let mut kids = vec![
        time,
        spacer(commands),
        icon_btn(commands, "skip-back", Act::ToStart, "To the start (Home)"),
        icon_btn(commands, "caret-double-left", Act::Cut(false), "Previous cut (Up)"),
        icon_btn(commands, "caret-left", Act::Step(-1), "Back a frame (Left)"),
        play,
        icon_btn(commands, "caret-right", Act::Step(1), "On a frame (Right)"),
        icon_btn(commands, "caret-double-right", Act::Cut(true), "Next cut (Down)"),
        icon_btn(commands, "skip-forward", Act::ToEnd, "To the end (End)"),
        icon_btn(commands, "repeat", Act::Loop, "Loop, between the in and out points if set"),
        spacer(commands),
        meter(commands),
        icon_btn(commands, "camera", Act::SaveFrame, "Save this frame as a picture"),
    ];
    const SIZES: &[u32] = &[360, 540, 720, 1080];
    let quality = choice(
        commands,
        fonts,
        &["Draft", "Good", "Fine", "Full HD"],
        |e| SIZES.iter().position(|s| *s == e.preview_height).unwrap_or(1),
        |e, v| e.preview_height = SIZES[v.min(3)],
    );
    commands.entity(quality).entry::<Node>().and_modify(|mut n| n.min_width = Val::Px(88.0));
    kids.push(quality);
    commands.entity(bar).add_children(&kids);

    let status = commands
        .spawn(Node { padding: UiRect::axes(Val::Px(10.0), Val::Px(3.0)), min_height: Val::Px(20.0), flex_shrink: 0.0, ..default() })
        .id();
    let t = live(commands, fonts, SMALL, text_muted(), |rx| {
        let e = rx.resource::<Editor>();
        if !e.status.is_empty() {
            return e.status.clone();
        }
        let d = &e.doc;
        format!("{} x {}, {:.2} fps{}", d.width, d.height, d.fps(), if e.dirty() { ", not saved" } else { "" })
    });
    commands.entity(status).add_child(t);
    commands.entity(root).add_children(&[stage, bar, status]);
    root
}

fn meter(commands: &mut Commands) -> Entity {
    let m = commands
        .spawn(Node { column_gap: Val::Px(2.0), height: Val::Px(24.0), align_items: AlignItems::FlexEnd, margin: UiRect::right(Val::Px(6.0)), ..default() })
        .id();
    for c in 0..2 {
        let back = commands
            .spawn((
                Node { width: Val::Px(4.0), height: Val::Percent(100.0), align_items: AlignItems::FlexEnd, ..default() },
                BackgroundColor(rgb(border())),
            ))
            .id();
        let bar = commands
            .spawn((Node { width: Val::Percent(100.0), height: Val::Px(0.0), ..default() }, BackgroundColor(rgb(play_green())), Level(c)))
            .id();
        bind_with(
            commands,
            bar,
            move |rx| (rx.resource::<Meter>().0[c].clamp(0.0, 1.0).sqrt() * 24.0).round() as u32,
            |world, e, v: &u32| {
                if let Some(mut n) = world.get_mut::<Node>(e) {
                    n.height = Val::Px(*v as f32);
                }
            },
        );
        commands.entity(back).add_child(bar);
        commands.entity(m).add_child(back);
    }
    m
}

/// The primary clip's size at scale 1, in project pixels.
///
/// A title has to be laid out to be measured, so the last answer is kept.
#[derive(Default)]
pub struct Measure {
    titler: Option<(usize, Titler)>,
    last: Option<(Title, (f32, f32))>,
}

impl Measure {
    fn size(&mut self, e: &Editor, clip: &Clip) -> Option<(f32, f32)> {
        let d = &e.doc;
        let (w, h) = (d.width as f32, d.height as f32);
        match &clip.content {
            Content::Adjustment => None,
            Content::Solid(_) => Some((w, h)),
            Content::Media(id) => {
                let m = d.media(*id).filter(|m| m.kind != MediaKind::Audio)?;
                let (mw, mh) = (m.width.max(1) as f32, m.height.max(1) as f32);
                Some(match clip.fit {
                    Fit::Stretch => (w, h),
                    Fit::Original => (mw, mh),
                    f => {
                        let s = if f == Fit::Fit { (w / mw).min(h / mh) } else { (w / mw).max(h / mh) };
                        (mw * s, mh * s)
                    }
                })
            }
            Content::Title(t) => {
                if let Some((last, size)) = &self.last {
                    if last == t {
                        return Some(*size);
                    }
                }
                let n = e.fonts.list.len();
                if self.titler.as_ref().map(|t| t.0) != Some(n) {
                    self.titler = Some((n, Titler::new(e.fonts.clone())));
                }
                // An eighth of the size measures as well and costs little.
                let f = self.titler.as_mut()?.1.draw(t, 0.125).ok()?;
                let size = (f.w as f32 * 8.0, f.h as f32 * 8.0);
                self.last = Some((t.clone(), size));
                Some(size)
            }
        }
    }
}

/// The video-track clip the monitor's box is for: the primary one, or the
/// picture it is linked to when the sound was clicked.
fn boxed(e: &Editor, frame: i64) -> Option<&Clip> {
    let on_video = |id: &Id| {
        let (t, i) = e.doc.locate(*id)?;
        let t = &e.doc.tracks[t];
        (t.kind == TrackKind::Video && !t.locked && !t.off).then(|| &t.clips[i])
    };
    e.selection.iter().rev().filter_map(on_video).find(|c| c.contains(frame))
}

/// Fits the picture into the stage and the box onto the clip.
#[allow(clippy::type_complexity)]
pub fn layout(
    editor: Res<Editor>,
    transport: Res<Transport>,
    stages: Query<&ComputedNode, With<Stage>>,
    mut screens: Query<&mut Node, (With<Screen>, Without<Outline_>)>,
    mut boxes: Query<(&mut Node, &mut UiTransform), With<Outline_>>,
    mut measure: Local<Measure>,
) {
    let Ok(stage) = stages.single() else { return };
    let size = stage.size() * stage.inverse_scale_factor();
    if size.x < 8.0 || size.y < 8.0 {
        return;
    }
    let (dw, dh) = (editor.doc.width as f32, editor.doc.height as f32);
    let k = ((size.x - 16.0) / dw).min((size.y - 16.0) / dh).max(0.001);
    let (w, h) = (dw * k, dh * k);
    let (left, top) = ((size.x - w) / 2.0, (size.y - h) / 2.0);
    for mut n in &mut screens {
        set_rect(&mut n, left, top, w, h);
    }
    let found = boxed(&editor, transport.frame).filter(|_| !transport.playing);
    let found = found.and_then(|c| Some((c, measure.size(&editor, c)?)));
    for (mut n, mut tf) in &mut boxes {
        let want = if found.is_some() { Display::Flex } else { Display::None };
        if n.display != want {
            n.display = want;
        }
        let Some((c, (cw, ch))) = found else { continue };
        let t = (transport.frame - c.start) as f64;
        let s = c.scale.at(t) * k;
        let (bw, bh) = (cw * s, ch * s);
        let (cx, cy) = (left + w / 2.0 + c.x.at(t) * k, top + h / 2.0 + c.y.at(t) * k);
        set_rect(&mut n, cx - bw / 2.0, cy - bh / 2.0, bw, bh);
        let rot = Rot2::degrees(c.rotation.at(t));
        if tf.rotation != rot {
            tf.rotation = rot;
        }
    }
}

fn set_rect(n: &mut Mut<Node>, x: f32, y: f32, w: f32, h: f32) {
    let want = (Val::Px(x), Val::Px(y), Val::Px(w.max(1.0)), Val::Px(h.max(1.0)));
    if (n.left, n.top, n.width, n.height) != want {
        (n.left, n.top, n.width, n.height) = want;
    }
}

pub struct Grab {
    id: Id,
    before: Arc<Doc>,
    /// The pointer when it went down, in project pixels from the middle.
    from: Vec2,
    /// Where the clip was, and how big.
    at: Vec2,
    scale: f32,
    /// Scaling, by a corner, rather than moving.
    corner: bool,
    moved: bool,
}

/// Moves and scales the clip on the picture, and picks clips by clicking them.
pub fn drag(
    mut editor: ResMut<Editor>,
    transport: Res<Transport>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    stages: Query<&UiCursor, With<Stage>>,
    screens: Query<&UiCursor, With<Screen>>,
    mut grab: Local<Option<Grab>>,
    mut measure: Local<Measure>,
) {
    let Some(n) = screens.iter().find_map(|c| c.normalized) else { return };
    let (dw, dh) = (editor.doc.width as f32, editor.doc.height as f32);
    let at = Vec2::new(n.x * dw, n.y * dh);
    let frame = transport.frame;

    if mouse.just_pressed(MouseButton::Left) && stages.iter().any(|s| s.cursor_over()) && !transport.playing {
        let inside = |e: &Editor, c: &Clip, m: &mut Measure| -> Option<(bool, bool)> {
            let (w, h) = m.size(e, c)?;
            let t = (frame - c.start) as f64;
            let s = c.scale.at(t);
            let half = Vec2::new(w, h) * s / 2.0;
            let p = at - Vec2::new(c.x.at(t), c.y.at(t));
            let (sin, cos) = (-c.rotation.at(t).to_radians()).sin_cos();
            let p = Vec2::new(p.x * cos - p.y * sin, p.x * sin + p.y * cos);
            // Corners are easier to hit than they look, at any zoom.
            let near = dh * 0.03;
            let corner = (p.x.abs() - half.x).abs() < near && (p.y.abs() - half.y).abs() < near;
            Some((corner, p.x.abs() <= half.x && p.y.abs() <= half.y))
        };
        let mut hit = boxed(&editor, frame).and_then(|c| Some((c.id, inside(&editor, c, &mut measure)?))).filter(|(_, (a, b))| *a || *b);
        if hit.is_none() {
            // Not the selected one: whatever is on top there.
            let top = editor
                .doc
                .tracks
                .iter()
                .filter(|t| t.kind == TrackKind::Video && !t.off && !t.locked)
                .filter_map(|t| t.clip_at(frame).map(|i| &t.clips[i]))
                .find(|c| inside(&editor, c, &mut measure).is_some_and(|h| h.1))
                .map(|c| c.id);
            match top {
                Some(id) => {
                    editor.select(id, false);
                    hit = Some((id, (false, true)));
                }
                None if !editor.selection.is_empty() => editor.selection.clear(),
                None => {}
            }
        }
        if let Some((id, (corner, _))) = hit {
            if let Some(c) = editor.doc.clip(id) {
                let t = (frame - c.start) as f64;
                *grab = Some(Grab {
                    id,
                    before: editor.doc.clone(),
                    from: at,
                    at: Vec2::new(c.x.at(t), c.y.at(t)),
                    scale: c.scale.at(t),
                    corner,
                    moved: false,
                });
            }
        }
    }

    let Some(g) = grab.as_mut() else { return };
    if mouse.pressed(MouseButton::Left) {
        let by = at - g.from;
        // A click that wobbles is still a click.
        if !g.moved && by.length() < dh * 0.006 {
            return;
        }
        g.moved = true;
        let mut doc = (*g.before).clone();
        let Some(c) = doc.clip_mut(g.id) else { return };
        let t = frame - c.start;
        if g.corner {
            let (a, b) = ((g.from - g.at).length().max(1.0), (at - g.at).length());
            c.scale.set(t, (g.scale * b / a).clamp(0.01, 20.0));
        } else {
            let mut to = g.at + by;
            // Along one direction with Shift; to the middle when near it.
            if keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
                if by.x.abs() > by.y.abs() {
                    to.y = g.at.y;
                } else {
                    to.x = g.at.x;
                }
            }
            if editor.snap {
                for v in [&mut to.x, &mut to.y] {
                    if v.abs() < dh * 0.012 {
                        *v = 0.0;
                    }
                }
            }
            c.x.set(t, to.x.round());
            c.y.set(t, to.y.round());
        }
        if doc != *editor.doc {
            editor.show(doc);
        }
    } else {
        if g.moved {
            let before = g.before.clone();
            editor.record(if g.corner { "scale" } else { "move" }, before, None);
        }
        *grab = None;
    }
}
