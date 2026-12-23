//! Video Clip: everything about the selected clip.
//!
//! Every control is always there and shows only when it applies, rather than
//! the panel being rebuilt per selection, so a value being dragged or typed
//! never loses its field.

use bevy::prelude::*;
use renzora::ui::font::EmberFonts;
use renzora::ui::theme::{accent, border, rgb, text_muted, text_primary, warn_amber};
use renzora::ui::widgets::{bind_hsv_picker, bind_text_input, hsv_picker, section, textarea};

use super::effects::note;
use super::*;

/// What kinds of clip a section is for.
fn is_sound(e: &Editor) -> bool {
    e.primary().and_then(|c| e.doc.locate(c.id)).is_some_and(|(t, _)| e.doc.tracks[t].kind == TrackKind::Audio)
}

fn is_picture(e: &Editor) -> bool {
    e.primary().is_some() && !is_sound(e)
}

fn title(e: &Editor) -> Option<&Title> {
    match &e.primary()?.content {
        Content::Title(t) => Some(t),
        _ => None,
    }
}

/// Has a place and size of its own: not an adjustment, which covers it all.
fn is_placed(e: &Editor) -> bool {
    is_picture(e) && e.primary().is_some_and(|c| c.content != Content::Adjustment)
}

/// Comes from a file that plays, so it has a speed.
fn is_moving(e: &Editor) -> bool {
    let media = e.primary().and_then(Clip::media).and_then(|m| e.doc.media(m));
    media.is_some_and(|m| m.kind != MediaKind::Image)
}

pub fn build(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let root = panel_root(commands, "video-clip-panel");
    commands.entity(root).entry::<Node>().and_modify(|mut n| n.height = Val::Auto);

    let none = body(commands);
    let t = note(commands, fonts, "Select a clip in the timeline, or click the picture in Video Monitor.");
    commands.entity(none).add_child(t);
    shown(commands, none, |e| e.primary().is_none());

    let head = body(commands);
    let name = live(commands, fonts, 13.0, text_primary(), |rx| rx.resource::<Editor>().primary().map(|c| c.name.clone()).unwrap_or_default());
    let about = live(commands, fonts, SMALL, text_muted(), |rx| {
        let e = rx.resource::<Editor>();
        let Some(c) = e.primary() else { return String::new() };
        let fps = e.doc.fps();
        let more = if e.selection.len() > 1 { format!(". Editing 1 of {}", plural(e.selection.len(), "clip")) } else { String::new() };
        format!("{} long, at {}{more}", timecode(c.len, fps), timecode(c.start, fps))
    });
    let on = clip_check(commands, fonts, "On", |c| c.enabled, |c, v| c.enabled = v);
    commands.entity(head).add_children(&[name, about, on]);
    shown(commands, head, |e| e.primary().is_some());

    let kids = [
        none,
        head,
        title_section(commands, fonts),
        solid_section(commands, fonts),
        transform_section(commands, fonts),
        timing_section(commands, fonts),
        transition_section(commands, fonts),
        colour_section(commands, fonts),
        effects_section(commands, fonts),
        chroma_section(commands, fonts),
        sound_section(commands, fonts),
    ];
    commands.entity(root).add_children(&kids);
    root
}

// ── Controls bound to the clip ─────────────────────────────────────────────

/// A section with a body to fill, showing while `when` holds.
fn part(commands: &mut Commands, fonts: &EmberFonts, icon: &str, name: &str, when: fn(&Editor) -> bool) -> (Entity, Entity) {
    let (root, sec) = section(commands, fonts, icon, name, accent());
    let b = body(commands);
    commands.entity(sec).add_child(b);
    shown(commands, root, when);
    (root, b)
}

/// The merge key of a control: its label, so a drag of it is one undo step.
fn key(label: &str) -> u64 {
    hash(&label)
}

/// A number of the clip's. `k` scales it for show: 0.7 stored, 70 shown.
fn value(
    commands: &mut Commands,
    fonts: &EmberFonts,
    name: &'static str,
    n: Num,
    k: f32,
    get: fn(&Clip) -> f32,
    set: fn(&mut Clip, f32),
) -> Entity {
    let v = number(
        commands,
        fonts,
        n,
        move |rx| rx.resource::<Editor>().primary().map_or(0.0, |c| get(c) * k),
        move |world, v| world.resource_mut::<Editor>().edit_clip(name, key(name), |c| set(c, v / k)),
    );
    field(commands, fonts, name, v)
}

/// A keyframable number: its field, a diamond to add or remove a key at the
/// playhead, and arrows to step between keys.
fn animated(commands: &mut Commands, fonts: &EmberFonts, name: &'static str, p: Prop, n: Num, k: f32) -> Entity {
    let at = |e: &Editor, frame: i64| e.primary().map_or(0, |c| (frame - c.start).clamp(0, c.len - 1));
    let v = number(
        commands,
        fonts,
        n,
        move |rx| {
            let e = rx.resource::<Editor>();
            let t = at(e, rx.resource::<Transport>().frame);
            e.primary().map_or(0.0, |c| c.param(p).at(t as f64) * k)
        },
        move |world, v| {
            let frame = world.resource::<Transport>().frame;
            let mut e = world.resource_mut::<Editor>();
            let t = at(&e, frame);
            e.edit_clip(name, key(name), |c| c.param_mut(p).set(t, v / k));
        },
    );
    let r = commands.spawn(Node { align_items: AlignItems::Center, column_gap: Val::Px(1.0), ..default() }).id();
    let prev = row_btn(commands, "caret-left", Act::KeyJump(p, false), "Previous keyframe");
    let next = row_btn(commands, "caret-right", Act::KeyJump(p, true), "Next keyframe");
    for b in [prev, next] {
        bind_display(commands, b, move |rx| rx.resource::<Editor>().primary().is_some_and(|c| c.param(p).animated()));
    }
    // The diamond itself: hollow, half lit while animated, full on a key.
    let dia = commands
        .spawn((
            Node { width: Val::Px(22.0), height: Val::Px(22.0), align_items: AlignItems::Center, justify_content: JustifyContent::Center, ..default() },
            BackgroundColor(Color::NONE),
            Act::Key(p),
            UiInteraction::default(),
            BLOCK,
            HoverTooltip::new("Add or remove a keyframe here. With one, changing the value animates it"),
        ))
        .id();
    let mark = commands
        .spawn((
            Node { width: Val::Px(9.0), height: Val::Px(9.0), border: UiRect::all(Val::Px(1.5)), ..default() },
            BorderColor::all(rgb(text_muted())),
            BackgroundColor(Color::NONE),
            UiTransform::from_rotation(Rot2::degrees(45.0)),
            Pickable::IGNORE,
        ))
        .id();
    renzora::ui::reactive::tracked::bind_bg(commands, mark, move |rx| {
        let e = rx.resource::<Editor>();
        let t = at(e, rx.resource::<Transport>().frame);
        match e.primary().map(|c| c.param(p)) {
            Some(q) if q.key_at(t).is_some() => rgb(warn_amber()),
            Some(q) if q.animated() => rgb(warn_amber()).with_alpha(0.3),
            _ => Color::NONE,
        }
    });
    commands.entity(dia).add_child(mark);
    commands.entity(r).add_children(&[v, prev, dia, next]);
    field(commands, fonts, name, r)
}

fn clip_check(commands: &mut Commands, fonts: &EmberFonts, name: &'static str, get: fn(&Clip) -> bool, set: fn(&mut Clip, bool)) -> Entity {
    let r = commands.spawn(Node { align_items: AlignItems::Center, column_gap: Val::Px(8.0), ..default() }).id();
    let cb = checkbox(commands, false);
    commands.entity(cb).entry::<Node>().and_modify(|mut n| n.flex_shrink = 0.0);
    bind_2way(commands, cb, move |rx| rx.resource::<Editor>().primary().is_some_and(get), move |world, v: &bool| {
        let mut e = world.resource_mut::<Editor>();
        if e.primary().is_some_and(|c| get(c) != *v) {
            e.edit_clip(name, key(name), |c| set(c, *v));
        }
    });
    let l = label(commands, fonts, name, TEXT, text_primary());
    commands.entity(r).add_children(&[cb, l]);
    r
}

fn clip_choice(commands: &mut Commands, fonts: &EmberFonts, name: &'static str, options: &[&str], get: fn(&Clip) -> usize, set: fn(&mut Clip, usize)) -> Entity {
    let dd = dropdown(commands, fonts, options, 0);
    bind_2way(commands, dd, move |rx| rx.resource::<Editor>().primary().map_or(0, get), move |world, v: &usize| {
        let mut e = world.resource_mut::<Editor>();
        if e.primary().is_some_and(|c| get(c) != *v) {
            e.edit_clip(name, key(name), |c| set(c, *v));
        }
    });
    field(commands, fonts, name, dd)
}

/// A colour, as a swatch that opens its picker underneath.
fn colour(commands: &mut Commands, fonts: &EmberFonts, name: &'static str, get: fn(&Clip) -> Option<[u8; 3]>, set: fn(&mut Clip, [u8; 3])) -> Entity {
    let col = commands.spawn(Node { flex_direction: FlexDirection::Column, row_gap: Val::Px(6.0), ..default() }).id();
    let swatch = commands
        .spawn((
            Node { width: Val::Px(84.0), height: Val::Px(22.0), border: UiRect::all(Val::Px(1.0)), border_radius: BorderRadius::all(Val::Px(4.0)), ..default() },
            BorderColor::all(rgb(border())),
            BackgroundColor(Color::NONE),
            UiInteraction::default(),
            Swatch,
            BLOCK,
            HoverTooltip::new("Change the colour"),
        ))
        .id();
    renzora::ui::reactive::tracked::bind_bg(commands, swatch, move |rx| {
        let [r, g, b] = rx.resource::<Editor>().primary().and_then(get).unwrap_or_default();
        Color::srgb_u8(r, g, b)
    });
    let f = field(commands, fonts, name, swatch);
    let picker = hsv_picker(commands, 0.0, 0.0, 1.0);
    commands.entity(picker).entry::<Node>().and_modify(|mut n| n.display = Display::None);
    commands.entity(swatch).insert(Opens(picker));
    bind_hsv_picker(
        commands,
        picker,
        move |rx| rx.resource::<Editor>().primary().and_then(get).unwrap_or_default().map(|v| v as f32 / 255.0),
        move |world, v| {
            let c = v.map(|v| (v * 255.0).round() as u8);
            let mut e = world.resource_mut::<Editor>();
            if e.primary().and_then(get).is_some_and(|now| now != c) {
                e.edit_clip(name, key(name), |clip| set(clip, c));
            }
        },
    );
    commands.entity(col).add_children(&[f, picker]);
    col
}

#[derive(Component)]
pub struct Swatch;

#[derive(Component)]
pub struct Opens(Entity);

/// Opens and closes the colour pickers.
pub fn swatches(q: Query<(&Opens, &UiInteraction), (With<Swatch>, Changed<UiInteraction>)>, mut nodes: Query<&mut Node>) {
    for (o, i) in &q {
        if *i != UiInteraction::Pressed {
            continue;
        }
        if let Ok(mut n) = nodes.get_mut(o.0) {
            n.display = if n.display == Display::None { Display::Flex } else { Display::None };
        }
    }
}

fn percent(max: f32) -> Num {
    Num { min: 0.0, max, step: 1.0 }
}

/// -100 to 100.
const EVEN: Num = Num { min: -100.0, max: 100.0, step: 1.0 };

// ── The sections ───────────────────────────────────────────────────────────

fn edit_title(c: &mut Clip, f: impl FnOnce(&mut Title)) {
    if let Content::Title(t) = &mut c.content {
        f(t);
    }
}

fn of_title(c: &Clip) -> Option<&Title> {
    match &c.content {
        Content::Title(t) => Some(t),
        _ => None,
    }
}

fn title_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "text-t", "Title", |e| title(e).is_some());
    let text = textarea(commands, &fonts.ui, "The words", "");
    commands.entity(text).entry::<Node>().and_modify(|mut n| n.width = Val::Percent(100.0));
    bind_text_input(commands, text, |rx| title(rx.resource::<Editor>()).map(|t| t.text.clone()).unwrap_or_default(), |world, v| {
        let mut e = world.resource_mut::<Editor>();
        // Also called with the new clip's text on a change of selection.
        if title(&e).is_some_and(|t| t.text != v) {
            e.edit_clip("title text", key("title text"), |c| edit_title(c, |t| t.text = v));
        }
    });

    // The font list is only known once the folders have been read, so this
    // dropdown is remade when it changes. Nothing else is in the list with it.
    let holder = commands.spawn(Node::default()).id();
    renzora::ui::reactive::tracked::keyed_list(commands, holder, |rx| {
        let names: Vec<String> = rx.resource::<Editor>().fonts.list.iter().map(|f| f.0.clone()).collect();
        renzora::ui::reactive::KeyedSnapshot {
            items: vec![(0, hash(&names))],
            build: Box::new(move |cmds, fonts, _| {
                let names: Vec<&str> = std::iter::once("Default").chain(names.iter().map(String::as_str)).collect();
                let dd = dropdown(cmds, fonts, &names, 0);
                // 0 is the default, so everything else is one along.
                let get = |e: &Editor| match title(e) {
                    Some(t) if !t.font.is_empty() => e.fonts.index(&t.font) + 1,
                    _ => 0,
                };
                bind_2way(cmds, dd, move |rx| get(rx.resource::<Editor>()), move |world, v: &usize| {
                    let mut e = world.resource_mut::<Editor>();
                    if title(&e).is_none() || get(&e) == *v {
                        return;
                    }
                    let name = v.checked_sub(1).and_then(|i| e.fonts.list.get(i)).map(|f| f.0.clone()).unwrap_or_default();
                    e.edit_clip("font", key("font"), |c| edit_title(c, |t| t.font = name));
                });
                dd
            }),
        }
    });
    let kids = [
        text,
        field(commands, fonts, "Font", holder),
        value(commands, fonts, "Size", Num { min: 4.0, max: 1000.0, step: 1.0 }, 1.0, |c| of_title(c).map_or(0.0, |t| t.size), |c, v| edit_title(c, |t| t.size = v)),
        clip_choice(commands, fonts, "Align", &Align::names(), |c| of_title(c).map_or(0, |t| t.align.index()), |c, v| edit_title(c, |t| t.align = Align::from_index(v))),
        value(commands, fonts, "Line spacing", percent(400.0), 100.0, |c| of_title(c).map_or(1.0, |t| t.line_spacing), |c, v| edit_title(c, |t| t.line_spacing = v)),
        colour(commands, fonts, "Colour", |c| of_title(c).map(|t| t.color), |c, v| edit_title(c, |t| t.color = v)),
        value(commands, fonts, "Outline", Num { min: 0.0, max: 60.0, step: 0.5 }, 1.0, |c| of_title(c).map_or(0.0, |t| t.outline), |c, v| edit_title(c, |t| t.outline = v)),
        colour(commands, fonts, "Outline colour", |c| of_title(c).map(|t| t.outline_color), |c, v| edit_title(c, |t| t.outline_color = v)),
        value(commands, fonts, "Shadow", percent(100.0), 100.0, |c| of_title(c).map_or(0.0, |t| t.shadow), |c, v| edit_title(c, |t| t.shadow = v)),
        value(commands, fonts, "Box", percent(100.0), 100.0, |c| of_title(c).map_or(0.0, |t| t.box_opacity), |c, v| edit_title(c, |t| t.box_opacity = v)),
        colour(commands, fonts, "Box colour", |c| of_title(c).map(|t| t.box_color), |c, v| edit_title(c, |t| t.box_color = v)),
    ];
    commands.entity(b).add_children(&kids);
    root
}

fn solid_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "paint-bucket", "Solid", |e| matches!(e.primary().map(|c| &c.content), Some(Content::Solid(_))));
    let c = colour(
        commands,
        fonts,
        "Fill",
        |c| match c.content {
            Content::Solid(v) => Some(v),
            _ => None,
        },
        |c, v| c.content = Content::Solid(v),
    );
    commands.entity(b).add_child(c);
    root
}

fn transform_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "arrows-out", "Transform", is_placed);
    let px = Num { min: -10000.0, max: 10000.0, step: 1.0 };
    let crop = |commands: &mut Commands, name: &'static str, get: fn(&Clip) -> f32, set: fn(&mut Clip, f32)| value(commands, fonts, name, percent(95.0), 100.0, get, set);
    let kids = [
        animated(commands, fonts, "Across", Prop::X, px, 1.0),
        animated(commands, fonts, "Down", Prop::Y, px, 1.0),
        animated(commands, fonts, "Scale", Prop::Scale, Num { min: 1.0, max: 2000.0, step: 1.0 }, 100.0),
        animated(commands, fonts, "Rotation", Prop::Rotation, Num { min: -3600.0, max: 3600.0, step: 0.5 }, 1.0),
        animated(commands, fonts, "Opacity", Prop::Opacity, percent(100.0), 100.0),
        clip_choice(commands, fonts, "Fit", &Fit::names(), |c| c.fit.index(), |c, v| c.fit = Fit::from_index(v)),
        clip_choice(commands, fonts, "Blend", &Blend::names(), |c| c.blend.index(), |c, v| c.blend = Blend::from_index(v)),
        clip_check(commands, fonts, "Flip left to right", |c| c.flip_h, |c, v| c.flip_h = v),
        clip_check(commands, fonts, "Flip upside down", |c| c.flip_v, |c, v| c.flip_v = v),
        crop(commands, "Crop left", |c| c.crop[0], |c, v| c.crop[0] = v),
        crop(commands, "Crop right", |c| c.crop[2], |c, v| c.crop[2] = v),
        crop(commands, "Crop top", |c| c.crop[1], |c, v| c.crop[1] = v),
        crop(commands, "Crop bottom", |c| c.crop[3], |c, v| c.crop[3] = v),
        button_grid(commands, fonts, &[("Reset", Act::ResetTransform), ("Change easing", Act::EaseNext)]),
    ];
    commands.entity(b).add_children(&kids);
    root
}

fn timing_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "clock", "Timing", |e| e.primary().is_some());
    let speed = number(
        commands,
        fonts,
        Num { min: 10.0, max: 1600.0, step: 1.0 },
        |rx| rx.resource::<Editor>().primary().map_or(100.0, |c| c.speed as f32 * 100.0),
        |world, v| {
            // The picture and its sound together, or they drift apart.
            let mut e = world.resource_mut::<Editor>();
            let Some(id) = e.primary().map(|c| c.id) else { return };
            let ids = if e.linked { e.doc.with_linked(&[id]) } else { vec![id] };
            if ids.iter().any(|i| e.doc.locked(*i)) {
                e.status = "That track is locked".into();
                return;
            }
            e.edit_merging("speed", Some(key("speed") ^ id << 16), |d| {
                for id in ids {
                    d.set_speed(id, v as f64 / 100.0);
                }
            });
        },
    );
    let speed = field(commands, fonts, "Speed", speed);
    shown(commands, speed, is_moving);
    let back = check(
        commands,
        fonts,
        "Backwards",
        |e| e.primary().is_some_and(|c| c.reverse),
        |e, v| {
            let Some(id) = e.primary().map(|c| c.id) else { return };
            let ids: Vec<Id> = if e.linked { e.doc.with_linked(&[id]) } else { vec![id] };
            let ids: Vec<Id> = ids.into_iter().filter(|i| !e.doc.locked(*i)).collect();
            e.edit("backwards", |d| {
                for id in ids {
                    if let Some(c) = d.clip_mut(id) {
                        c.reverse = v;
                    }
                }
            });
        },
    );
    shown(commands, back, is_moving);
    let kids = [speed, back, fade(commands, fonts, "Fade in", false), fade(commands, fonts, "Fade out", true)];
    commands.entity(b).add_children(&kids);
    root
}

/// A fade's length, in seconds, though it is kept in frames.
fn fade(commands: &mut Commands, fonts: &EmberFonts, name: &'static str, out: bool) -> Entity {
    let v = number(
        commands,
        fonts,
        Num { min: 0.0, max: 30.0, step: 0.05 },
        move |rx| {
            let e = rx.resource::<Editor>();
            e.primary().map_or(0.0, |c| e.doc.seconds(if out { c.fade_out } else { c.fade_in }) as f32)
        },
        move |world, v| {
            let mut e = world.resource_mut::<Editor>();
            let f = e.doc.frames(v as f64);
            e.edit_clip(name, key(name), |c| {
                if out {
                    c.fade_out = f.clamp(0, c.len - c.fade_in);
                } else {
                    c.fade_in = f.clamp(0, c.len - c.fade_out);
                }
            });
        },
    );
    field(commands, fonts, name, v)
}

fn transition_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "intersect", "Transition", |e| e.primary().is_some_and(|c| c.transition.is_some()));
    let kind = clip_choice(
        commands,
        fonts,
        "Kind",
        &TransitionKind::names(),
        |c| c.transition.map_or(0, |t| t.kind.index()),
        |c, v| {
            if let Some(t) = &mut c.transition {
                t.kind = TransitionKind::from_index(v);
            }
        },
    );
    let len = number(
        commands,
        fonts,
        Num { min: 0.05, max: 10.0, step: 0.05 },
        |rx| {
            let e = rx.resource::<Editor>();
            e.primary().and_then(|c| c.transition).map_or(0.5, |t| e.doc.seconds(t.len) as f32)
        },
        |world, v| {
            let mut e = world.resource_mut::<Editor>();
            let f = e.doc.frames(v as f64);
            e.edit_clip("transition length", key("transition length"), |c| {
                let most = c.len;
                if let Some(t) = &mut c.transition {
                    t.len = f.clamp(1, most);
                }
            });
        },
    );
    let kids = [kind, field(commands, fonts, "Seconds", len), button_grid(commands, fonts, &[("Remove", Act::ClearTransition)])];
    commands.entity(b).add_children(&kids);
    root
}

fn colour_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "palette", "Colour", is_picture);
    let v = |commands: &mut Commands, name: &'static str, get: fn(&Clip) -> f32, set: fn(&mut Clip, f32)| value(commands, fonts, name, EVEN, 100.0, get, set);
    let kids = [
        v(commands, "Brightness", |c| c.grade.brightness, |c, v| c.grade.brightness = v),
        v(commands, "Contrast", |c| c.grade.contrast, |c, v| c.grade.contrast = v),
        v(commands, "Saturation", |c| c.grade.saturation, |c, v| c.grade.saturation = v),
        v(commands, "Temperature", |c| c.grade.temperature, |c, v| c.grade.temperature = v),
        v(commands, "Tint", |c| c.grade.tint, |c, v| c.grade.tint = v),
        v(commands, "Shadows", |c| c.grade.shadows, |c, v| c.grade.shadows = v),
        v(commands, "Highlights", |c| c.grade.highlights, |c, v| c.grade.highlights = v),
        value(commands, fonts, "Exposure", Num { min: -5.0, max: 5.0, step: 0.05 }, 1.0, |c| c.grade.exposure, |c, v| c.grade.exposure = v),
        value(commands, fonts, "Hue", Num { min: -180.0, max: 180.0, step: 1.0 }, 1.0, |c| c.grade.hue, |c, v| c.grade.hue = v),
    ];
    commands.entity(b).add_children(&kids);
    let lut = live(commands, fonts, SMALL, text_muted(), |rx| {
        match rx.resource::<Editor>().primary().map(|c| c.grade.lut.as_str()) {
            Some("") | None => "To use a LUT, right-click a .cube file in the Assets panel.".into(),
            Some(p) => format!("LUT: {p}"),
        }
    });
    let clear = button_grid(commands, fonts, &[("Remove LUT", Act::ClearLut)]);
    shown(commands, clear, |e| e.primary().is_some_and(|c| !c.grade.lut.is_empty()));
    let reset = button_grid(commands, fonts, &[("Reset", Act::ResetGrade)]);
    commands.entity(b).add_children(&[lut, clear, reset]);
    root
}

fn effects_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "sparkle", "Blur and vignette", is_picture);
    let kids = [
        animated(commands, fonts, "Blur", Prop::Blur, Num { min: 0.0, max: 200.0, step: 0.5 }, 1.0),
        value(commands, fonts, "Vignette", percent(100.0), 100.0, |c| c.vignette, |c, v| c.vignette = v),
    ];
    commands.entity(b).add_children(&kids);
    root
}

fn chroma_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "drop", "Green screen", |e| is_picture(e) && e.primary().is_some_and(|c| c.media().is_some()));
    let on = clip_check(commands, fonts, "Make a colour see-through", |c| c.chroma.is_some(), |c, v| c.chroma = v.then(ChromaKey::default));
    let more = commands.spawn(Node { flex_direction: FlexDirection::Column, row_gap: Val::Px(6.0), ..default() }).id();
    let kids = [
        colour(commands, fonts, "Screen colour", |c| c.chroma.map(|k| k.color), |c, v| c.chroma = c.chroma.map(|k| ChromaKey { color: v, ..k })),
        value(commands, fonts, "Reach", percent(100.0), 100.0, |c| c.chroma.map_or(0.0, |k| k.tolerance), |c, v| c.chroma = c.chroma.map(|k| ChromaKey { tolerance: v, ..k })),
        value(commands, fonts, "Softness", percent(100.0), 100.0, |c| c.chroma.map_or(0.0, |k| k.softness), |c, v| c.chroma = c.chroma.map(|k| ChromaKey { softness: v, ..k })),
    ];
    commands.entity(more).add_children(&kids);
    shown(commands, more, |e| e.primary().is_some_and(|c| c.chroma.is_some()));
    commands.entity(b).add_children(&[on, more]);
    root
}

fn sound_section(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let (root, b) = part(commands, fonts, "speaker-high", "Sound", is_sound);
    let kids = [
        animated(commands, fonts, "Volume", Prop::Volume, percent(800.0), 100.0),
        value(commands, fonts, "Balance", EVEN, 100.0, |c| c.pan, |c, v| c.pan = v),
        button_grid(commands, fonts, &[("Normalise", Act::Normalize)]),
        note(commands, fonts, "Normalise sets the volume so its loudest moment is just under full."),
    ];
    commands.entity(b).add_children(&kids);
    root
}
