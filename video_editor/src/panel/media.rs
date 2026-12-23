//! Video Media: the project's name, and the files it uses.

use bevy::prelude::*;
use renzora::ui::font::EmberFonts;
use renzora::ui::interaction::BLOCK;
use renzora::ui::reactive::tracked::{bind_display, keyed_list};
use renzora::ui::reactive::KeyedSnapshot;
use renzora::ui::theme::{accent, card_bg, faint_bg, rgb, text_muted, text_primary, warn_amber};
use renzora::ui::widgets::{bind_text_input, scroll_view, text_input, HoverTooltip};
use renzora::ui::{UiCursor, UiInteraction};
use renzora::AssetDragPayload;

use super::*;
use crate::ffmpeg::{is_media, thumb_width, THUMB_H};
use crate::work::{Jobs, Then};

/// The list, which takes files dropped from the Assets panel.
#[derive(Component)]
pub struct Bin;

/// A file being dragged from the list to the timeline.
#[derive(Resource, Default)]
pub struct BinDrag {
    pub media: Option<Id>,
    from: Vec2,
    /// It has moved far enough to be a drag and not a click.
    pub moving: bool,
}

pub fn build(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let root = panel_root(commands, "video-media-panel");

    let bar = strip(commands);
    let name = text_input(commands, &fonts.ui, "Name", "");
    commands.entity(name).entry::<Node>().and_modify(|mut n| {
        n.flex_grow = 1.0;
        n.min_width = Val::Px(90.0);
    });
    commands.entity(name).insert(HoverTooltip::new("The edit's name. It is saved in the project's videos folder; a new name saves a new copy"));
    bind_text_input(commands, name, |rx| rx.resource::<Editor>().name.clone(), |world, v| {
        let mut e = world.resource_mut::<Editor>();
        if e.name != v {
            e.name = v;
        }
    });
    let kids = [
        name,
        icon_btn(commands, "file-plus", Act::New, "New edit"),
        icon_btn(commands, "floppy-disk", Act::Save, "Save (Ctrl+S)"),
    ];
    commands.entity(bar).add_children(&kids);

    let confirm = notice(commands, fonts, accent(), "This edit has changes that are not saved.", &[
        ("Save", Act::ConfirmSave),
        ("Discard", Act::ConfirmDiscard),
        ("Cancel", Act::ConfirmCancel),
    ]);
    shown(commands, confirm, |e| e.pending.is_some());
    let recover = notice(commands, fonts, accent(), "The last session ended with an unsaved edit.", &[
        ("Restore it", Act::Recover),
        ("Throw away", Act::RecoverDiscard),
    ]);
    shown(commands, recover, |e| e.recovery.is_some() && e.pending.is_none());
    let how = if cfg!(windows) {
        "Reading and writing video needs FFmpeg, which is not installed. In a terminal: winget install ffmpeg"
    } else if cfg!(target_os = "macos") {
        "Reading and writing video needs FFmpeg, which is not installed. In a terminal: brew install ffmpeg"
    } else {
        "Reading and writing video needs FFmpeg, which is not installed. Install the ffmpeg package."
    };
    let missing = notice(commands, fonts, warn_amber(), how, &[("Check again", Act::FindTools)]);
    shown(commands, missing, |e| e.tools == Some(None));

    let tools = strip(commands);
    let kids = [
        text_btn(commands, fonts, "Import", Act::Import),
        icon_btn(commands, "arrow-line-down", Act::MediaInsert, "Insert at the playhead, pushing everything after it along"),
        icon_btn(commands, "trash", Act::MediaRemove, "Remove from the edit. The file itself is untouched"),
        live(commands, fonts, SMALL, text_muted(), |rx| match rx.resource::<Editor>().importing {
            0 => String::new(),
            _ => "Reading...".into(),
        }),
    ];
    commands.entity(tools).add_children(&kids);

    let list = commands
        .spawn(Node {
            flex_wrap: FlexWrap::Wrap,
            align_content: AlignContent::FlexStart,
            column_gap: Val::Px(6.0),
            row_gap: Val::Px(6.0),
            padding: UiRect::all(Val::Px(8.0)),
            width: Val::Percent(100.0),
            ..default()
        })
        .id();
    keyed_list(commands, list, |rx| {
        let media = rx.resource::<Editor>().doc.media.clone();
        let fps = rx.resource::<Editor>().doc.fps();
        let art = rx.resource::<MediaArt>();
        let art: Vec<Art> = media.iter().map(|m| art.items.get(&m.path).cloned().unwrap_or_default()).collect();
        KeyedSnapshot {
            items: media
                .iter()
                .zip(&art)
                .map(|(m, a)| (m.id, hash(&(m.path.as_str(), m.name.as_str(), a.thumbs.is_some(), a.wave.is_some(), a.problem.is_some()))))
                .collect(),
            build: Box::new(move |cmds, fonts, i| card(cmds, fonts, &media[i], &art[i], fps)),
        }
    });
    let empty = commands
        .spawn(Node { flex_grow: 1.0, padding: UiRect::all(Val::Px(16.0)), justify_content: JustifyContent::Center, ..default() })
        .id();
    let t = label(commands, fonts, "Drop videos, sounds and pictures here from the Assets panel, or press Import.", TEXT, text_muted());
    commands.entity(t).insert(TextLayout::justify(Justify::Center));
    commands.entity(empty).add_child(t);
    shown(commands, empty, |e| e.doc.media.is_empty());

    let scroll = scroll_view(commands, list);
    let area = commands
        .spawn((
            Node { flex_direction: FlexDirection::Column, flex_grow: 1.0, min_height: Val::Px(0.0), ..default() },
            Bin,
            UiCursor::default(),
            Outline::new(Val::Px(2.0), Val::Px(-2.0), Color::NONE),
        ))
        .id();
    commands.entity(area).add_children(&[empty, scroll]);
    bind_display(commands, scroll, |rx| !rx.resource::<Editor>().doc.media.is_empty());

    commands.entity(root).add_children(&[bar, confirm, recover, missing, tools, area]);
    root
}

/// A coloured strip saying something, with buttons.
fn notice(commands: &mut Commands, fonts: &EmberFonts, color: (u8, u8, u8), text: &str, buttons: &[(&str, Act)]) -> Entity {
    let n = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                margin: UiRect::axes(Val::Px(8.0), Val::Px(3.0)),
                padding: UiRect::all(Val::Px(8.0)),
                border: UiRect::left(Val::Px(3.0)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(rgb(card_bg())),
            BorderColor::all(rgb(color)),
        ))
        .id();
    let t = label(commands, fonts, text, TEXT, text_primary());
    let r = row(commands, 4.0);
    for (b, a) in buttons {
        let b = text_btn(commands, fonts, b, *a);
        commands.entity(r).add_child(b);
    }
    commands.entity(n).add_children(&[t, r]);
    n
}

fn card(cmds: &mut Commands, fonts: &EmberFonts, m: &Media, a: &Art, fps: f64) -> Entity {
    const W: f32 = 112.0;
    let about = match m.kind {
        MediaKind::Video => format!("{} x {}, {:.2} fps, {}", m.width, m.height, m.fps, if m.has_audio { "with sound" } else { "silent" }),
        MediaKind::Audio => "Sound".into(),
        MediaKind::Image => format!("Picture, {} x {}", m.width, m.height),
    };
    let mut tip = format!("{}\n{about}\n{}\nDrag to the timeline, or press + to add at the playhead", m.name, m.path);
    if let Some(p) = &a.problem {
        tip = format!("{tip}\n{p}");
    }
    let c = cmds
        .spawn((
            Node {
                width: Val::Px(W + 8.0),
                padding: UiRect::all(Val::Px(4.0)),
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(3.0),
                border_radius: BorderRadius::all(Val::Px(RADIUS)),
                ..default()
            },
            BackgroundColor(Color::NONE),
            Act::MediaPick(m.id),
            UiInteraction::default(),
            BLOCK,
            HoverTooltip::new(tip),
        ))
        .id();
    let pic = cmds
        .spawn((
            Node {
                width: Val::Px(W),
                height: Val::Px(63.0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                overflow: Overflow::clip(),
                border_radius: BorderRadius::all(Val::Px(3.0)),
                ..default()
            },
            BackgroundColor(rgb(faint_bg())),
            Pickable::IGNORE,
        ))
        .id();
    let inner = if let Some((image, w, n)) = &a.thumbs {
        // A third of the way in: first frames are so often black.
        let k = n / 3;
        let aspect = thumb_width(m) as f32 / THUMB_H as f32;
        let (iw, ih) = if aspect > W / 63.0 { (W, W / aspect) } else { (63.0 * aspect, 63.0) };
        cmds.spawn((
            Node { width: Val::Px(iw), height: Val::Px(ih), ..default() },
            ImageNode { image: image.clone(), rect: Some(Rect::new((k * w) as f32, 0.0, ((k + 1) * w) as f32, THUMB_H as f32)), ..default() },
            Pickable::IGNORE,
        ))
        .id()
    } else if let Some((image, _)) = &a.wave {
        cmds.spawn((
            Node { width: Val::Percent(100.0), height: Val::Px(44.0), ..default() },
            ImageNode { image: image.clone(), color: rgb(accent()), image_mode: NodeImageMode::Stretch, ..default() },
            Pickable::IGNORE,
        ))
        .id()
    } else {
        let icon = match (&a.problem, m.kind) {
            (Some(_), _) => "warning",
            (_, MediaKind::Audio) => "music-note",
            (_, MediaKind::Image) => "image",
            _ => "film-strip",
        };
        let i = icon_item(cmds, icon, text_muted(), 22.0);
        cmds.entity(i).insert(Pickable::IGNORE);
        i
    };
    cmds.entity(pic).add_child(inner);

    let name = label(cmds, fonts, &m.name, SMALL, text_primary());
    cmds.entity(name).insert(TextLayout::no_wrap());
    let clip = cmds.spawn((Node { overflow: Overflow::clip(), width: Val::Px(W), ..default() }, Pickable::IGNORE)).id();
    cmds.entity(clip).add_child(name);
    let foot = cmds
        .spawn((Node { width: Val::Px(W), align_items: AlignItems::Center, justify_content: JustifyContent::SpaceBetween, ..default() }, Pickable::IGNORE))
        .id();
    let time = if m.kind == MediaKind::Image { "Picture".into() } else { timecode((m.duration * fps) as i64, fps) };
    let t = label(cmds, fonts, &time, 10.0, text_muted());
    let add = row_btn(cmds, "plus", Act::MediaAdd(m.id), "Add at the playhead");
    cmds.entity(foot).add_children(&[t, add]);
    cmds.entity(c).add_children(&[pic, clip, foot]);
    c
}

/// Starts dragging a file off the list, and takes files dropped onto it.
#[allow(clippy::too_many_arguments)]
pub fn drag(
    mut drag: ResMut<BinDrag>,
    mouse: Res<ButtonInput<MouseButton>>,
    windows: Query<&Window>,
    cards: Query<(&Act, &UiInteraction)>,
    payload: Option<Res<AssetDragPayload>>,
    mut bins: Query<(&UiCursor, &mut Outline), With<Bin>>,
    mut editor: ResMut<Editor>,
    jobs: Res<Jobs>,
) {
    let takes = payload.as_ref().is_some_and(|p| p.is_detached && p.paths.iter().any(|p| is_media(p)));
    for (cursor, mut outline) in &mut bins {
        let over = takes && cursor.cursor_over();
        let want = if over { rgb(accent()) } else { Color::NONE };
        if outline.color != want {
            outline.color = want;
        }
        if over && mouse.just_released(MouseButton::Left) {
            if let Some(p) = &payload {
                let paths = p.paths.iter().filter(|p| is_media(p)).cloned().collect();
                jobs.import(&mut editor, paths, Then::Bin);
            }
        }
    }

    let Some(cursor) = windows.iter().find_map(|w| w.cursor_position()) else { return };
    if mouse.pressed(MouseButton::Left) {
        if drag.media.is_none() {
            let pressed = cards.iter().find_map(|(a, i)| match a {
                Act::MediaPick(id) if *i == UiInteraction::Pressed => Some(*id),
                _ => None,
            });
            if let Some(id) = pressed {
                *drag = BinDrag { media: Some(id), from: cursor, moving: false };
            }
        } else if !drag.moving && cursor.distance(drag.from) > 6.0 {
            drag.moving = true;
        }
    } else if drag.media.is_some() && !mouse.just_released(MouseButton::Left) {
        // The frame after the release, so the timeline has seen it.
        *drag = BinDrag::default();
    }
}
