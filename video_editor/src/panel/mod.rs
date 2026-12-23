//! The panels, and what their buttons do.
//!
//! Several dock panels rather than one, so each can be placed or closed like
//! any other, and a "Video" workspace that arranges them.
//!
//! Every panel is built once and driven by bindings. Buttons are plain nodes
//! carrying an [`Act`]; one system turns presses into calls on the state, and
//! one paints every button's highlight from it.

pub mod clip;
pub mod effects;
pub mod export;
pub mod keys;
pub mod media;
pub mod monitor;
pub mod timeline;

use bevy::prelude::*;
use renzora::core::RenzoraShellExt;
use renzora::ui::dock::DockTree;
use renzora::ui::font::{icon_item, ui_font, EmberFonts};
use renzora::ui::interaction::BLOCK;
use renzora::ui::panel::RegisterPanelContent;
use renzora::ui::reactive::tracked::{bind_2way, bind_display, bind_text};
use renzora::ui::theme::{border, hover_bg, panel_bg, rgb, selection, text_muted, text_primary};
use renzora::ui::widgets::{checkbox, drag_value, dropdown, DragRange, HoverTooltip};
use renzora::ui::workspace::RegisterWorkspace;
use renzora::ui::UiInteraction;

use crate::model::*;
// Named, since Bevy's prelude has an `Ease` too.
use crate::model::Ease;
use crate::state::*;
use crate::{io, work};

pub const MEDIA: &str = "video_media";
pub const EFFECTS: &str = "video_effects";
pub const MONITOR: &str = "video_monitor";
pub const TIMELINE: &str = "video_timeline";
pub const CLIP: &str = "video_clip";
pub const EXPORT: &str = "video_export";
/// The editor's own asset browser.
const ASSETS: &str = "assets";
pub const WORKSPACE: &str = "Video";

const BTN: f32 = 30.0;
const ICON: f32 = 17.0;
const RADIUS: f32 = 5.0;
const TEXT: f32 = 12.0;
const SMALL: f32 = 11.0;

pub fn register(app: &mut App) {
    let category = "Video Editor";
    app.register_shell_panel(MEDIA, "Video Media", "film-strip", category);
    app.register_shell_panel(EFFECTS, "Video Effects", "sparkle", category);
    app.register_shell_panel(MONITOR, "Video Monitor", "monitor", category);
    app.register_shell_panel(TIMELINE, "Video Timeline", "scissors", category);
    app.register_shell_panel(CLIP, "Video Clip", "sliders-horizontal", category);
    app.register_shell_panel(EXPORT, "Video Export", "export", category);

    app.register_panel_content(MONITOR, false, monitor::build)
        .systems(Update, (monitor::layout, monitor::drag).chain())
        // Shared by every panel: none of them is the one that must be open.
        .always(
            Update,
            (
                work::track_project,
                work::collect,
                focus,
                claim_keyboard,
                clicks,
                keys::keyboard,
                work::playback,
                work::media_art,
                work::preview_request,
                work::preview_show,
                work::export_progress,
                button_visuals,
                io::autosave,
            )
                .chain(),
        );
    app.register_panel_content(MEDIA, false, media::build).systems(Update, media::drag);
    app.register_panel_content(TIMELINE, false, timeline::build).systems(
        Update,
        (timeline::sync, timeline::wheel, timeline::input, timeline::drops, timeline::place, timeline::scroll_to_playhead).chain(),
    );
    app.register_panel_content(CLIP, true, clip::build).systems(Update, clip::swatches);
    app.register_panel_content(EFFECTS, true, effects::build);
    app.register_panel_content(EXPORT, true, export::build);

    app.register_workspace(WORKSPACE, workspace());
}

/// Media, the picture and the clip's settings across the top, the timeline
/// under all of them.
fn workspace() -> DockTree {
    let left = DockTree::tabs(&[MEDIA, EFFECTS, ASSETS]);
    let right = DockTree::tabs(&[CLIP, EXPORT]);
    let top = DockTree::horizontal(left, DockTree::horizontal(DockTree::leaf(MONITOR), right, 0.74), 0.22);
    DockTree::vertical(top, DockTree::leaf(TIMELINE), 0.58)
}

/// Shows the Video workspace if the editor offers it, else just the timeline.
pub fn show(world: &mut World) {
    use renzora::ui::workspace::WorkspaceSwitch;
    let has = world.get_resource::<WorkspaceSwitch>().is_some_and(|s| s.names.iter().any(|n| n == WORKSPACE));
    if has {
        let mut sw = world.resource_mut::<WorkspaceSwitch>();
        if sw.active.as_deref() != Some(WORKSPACE) {
            sw.requested = Some(WORKSPACE.into());
        }
    } else {
        for p in [MONITOR, TIMELINE] {
            renzora::ui::dock::open_or_focus_panel(world, p);
        }
    }
}

/// Marks a panel's root: a click inside any of them gives us the keyboard.
#[derive(Component)]
pub struct PanelRoot;

#[derive(Component, Clone, Copy, PartialEq, Debug)]
pub enum Act {
    // The project
    New,
    Save,
    ConfirmSave,
    ConfirmDiscard,
    ConfirmCancel,
    Recover,
    RecoverDiscard,
    FindTools,
    // Media
    Import,
    MediaPick(Id),
    MediaAdd(Id),
    MediaInsert,
    MediaRemove,
    // Playing
    Play,
    ToStart,
    ToEnd,
    Step(i64),
    Cut(bool),
    Loop,
    SaveFrame,
    // Timeline
    Tool(Tool),
    Snap,
    Linked,
    Split,
    Delete,
    RippleDelete,
    Undo,
    Redo,
    Link,
    Unlink,
    Marker,
    MarkIn,
    MarkOut,
    ClearRange,
    ZoomIn,
    ZoomOut,
    Fit,
    AddTrack(TrackKind),
    TrackOff(Id),
    TrackSolo(Id),
    TrackLock(Id),
    TrackDelete(Id),
    // The clip
    Key(Prop),
    KeyJump(Prop, bool),
    EaseNext,
    ResetTransform,
    ResetGrade,
    ClearLut,
    Normalize,
    ClearTransition,
    // Effects
    AddTitle(usize),
    AddSolid,
    AddAdjustment,
    Transition(TransitionKind),
    Look(usize),
    // Exporting
    Export,
    ExportCancel,
}

impl Act {
    fn active(self, e: &Editor, t: &Transport) -> bool {
        let track = |id: Id| e.doc.tracks.iter().find(|t| t.id == id);
        match self {
            Act::Tool(t) => e.tool == t,
            Act::Snap => e.snap,
            Act::Linked => e.linked,
            Act::Play => t.playing,
            Act::Loop => t.looping,
            Act::TrackSolo(id) => track(id).is_some_and(|t| t.solo),
            Act::TrackLock(id) => track(id).is_some_and(|t| t.locked),
            Act::TrackOff(id) => track(id).is_some_and(|t| t.off),
            Act::Transition(k) => e.primary().and_then(|c| c.transition).is_some_and(|t| t.kind == k),
            Act::MediaPick(id) => e.media == Some(id),
            _ => false,
        }
    }
}

// ── Pieces ─────────────────────────────────────────────────────────────────

fn panel_root(commands: &mut Commands, name: &str) -> Entity {
    commands
        .spawn((
            Node { width: Val::Percent(100.0), height: Val::Percent(100.0), flex_direction: FlexDirection::Column, ..default() },
            BackgroundColor(rgb(panel_bg())),
            PanelRoot,
            UiInteraction::default(),
            // Hover is all that is wanted of it, not a pointing hand.
            renzora::ui::cursor_icon::NoAutoCursor,
            Name::new(name.to_string()),
        ))
        .id()
}

fn label(commands: &mut Commands, fonts: &EmberFonts, text: &str, size: f32, color: (u8, u8, u8)) -> Entity {
    commands.spawn((Text::new(text), ui_font(&fonts.ui, size), TextColor(rgb(color)), Node::default(), Pickable::IGNORE)).id()
}

/// Text that follows the state.
fn live(
    commands: &mut Commands,
    fonts: &EmberFonts,
    size: f32,
    color: (u8, u8, u8),
    get: impl Fn(&renzora::ui::reactive::Rx) -> String + Send + Sync + 'static,
) -> Entity {
    let l = label(commands, fonts, "", size, color);
    bind_text(commands, l, get);
    l
}

fn icon_btn_sized(commands: &mut Commands, icon: &str, act: Act, tip: &str, size: f32, icon_size: f32) -> Entity {
    let b = commands
        .spawn((
            Node {
                width: Val::Px(size),
                height: Val::Px(size),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(Val::Px(RADIUS)),
                flex_shrink: 0.0,
                ..default()
            },
            BackgroundColor(Color::NONE),
            act,
            UiInteraction::default(),
            BLOCK,
            HoverTooltip::new(tip),
        ))
        .id();
    let i = icon_item(commands, icon, text_primary(), icon_size);
    commands.entity(i).insert(Pickable::IGNORE);
    commands.entity(b).add_child(i);
    b
}

fn icon_btn(commands: &mut Commands, icon: &str, act: Act, tip: &str) -> Entity {
    icon_btn_sized(commands, icon, act, tip, BTN, ICON)
}

fn row_btn(commands: &mut Commands, icon: &str, act: Act, tip: &str) -> Entity {
    icon_btn_sized(commands, icon, act, tip, 22.0, 14.0)
}

fn text_btn(commands: &mut Commands, fonts: &EmberFonts, text: &str, act: Act) -> Entity {
    let b = commands
        .spawn((
            Node {
                padding: UiRect::axes(Val::Px(10.0), Val::Px(5.0)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(RADIUS)),
                justify_content: JustifyContent::Center,
                flex_shrink: 0.0,
                ..default()
            },
            BorderColor::all(rgb(border())),
            BackgroundColor(Color::NONE),
            act,
            UiInteraction::default(),
            BLOCK,
        ))
        .id();
    let t = label(commands, fonts, text, TEXT, text_primary());
    commands.entity(b).add_child(t);
    b
}

/// Text buttons, as many to a row as fit.
fn button_grid(commands: &mut Commands, fonts: &EmberFonts, items: &[(&str, Act)]) -> Entity {
    let r = row(commands, 4.0);
    commands.entity(r).entry::<Node>().and_modify(|mut n| n.width = Val::Percent(100.0));
    for (text, act) in items {
        let b = text_btn(commands, fonts, text, *act);
        commands.entity(b).entry::<Node>().and_modify(|mut n| {
            n.flex_grow = 1.0;
            n.min_width = Val::Px(92.0);
        });
        commands.entity(r).add_child(b);
    }
    r
}

fn strip(commands: &mut Commands) -> Entity {
    commands
        .spawn(Node {
            flex_wrap: FlexWrap::Wrap,
            align_items: AlignItems::Center,
            column_gap: Val::Px(3.0),
            row_gap: Val::Px(3.0),
            padding: UiRect::axes(Val::Px(8.0), Val::Px(5.0)),
            flex_shrink: 0.0,
            ..default()
        })
        .id()
}

/// A padded column for a settings panel's body.
fn body(commands: &mut Commands) -> Entity {
    commands
        .spawn(Node { flex_direction: FlexDirection::Column, row_gap: Val::Px(6.0), padding: UiRect::all(Val::Px(10.0)), ..default() })
        .id()
}

fn row(commands: &mut Commands, gap: f32) -> Entity {
    commands
        .spawn(Node { align_items: AlignItems::Center, column_gap: Val::Px(gap), flex_wrap: FlexWrap::Wrap, row_gap: Val::Px(gap), ..default() })
        .id()
}

fn sep(commands: &mut Commands) -> Entity {
    commands
        .spawn((
            Node { width: Val::Px(1.0), height: Val::Px(20.0), margin: UiRect::horizontal(Val::Px(5.0)), ..default() },
            BackgroundColor(rgb(border())),
        ))
        .id()
}

fn spacer(commands: &mut Commands) -> Entity {
    commands.spawn(Node { flex_grow: 1.0, ..default() }).id()
}

/// A label on the left and a control on the right, the labels in one column.
fn field(commands: &mut Commands, fonts: &EmberFonts, text: &str, control: Entity) -> Entity {
    let r = commands
        .spawn(Node { align_items: AlignItems::Center, column_gap: Val::Px(8.0), width: Val::Percent(100.0), min_height: Val::Px(24.0), ..default() })
        .id();
    let l = label(commands, fonts, text, TEXT, text_muted());
    commands.entity(l).entry::<Node>().and_modify(|mut n| {
        n.width = Val::Px(92.0);
        n.flex_shrink = 0.0;
    });
    commands.entity(r).add_children(&[l, control]);
    r
}

/// How a number field shows and stores its value.
#[derive(Clone, Copy)]
struct Num {
    min: f32,
    max: f32,
    step: f32,
}

/// A number field bound to the state. `set` runs only when the user changes
/// it.
fn number(
    commands: &mut Commands,
    fonts: &EmberFonts,
    n: Num,
    get: impl Fn(&renzora::ui::reactive::Rx) -> f32 + Send + Sync + 'static,
    set: impl Fn(&mut World, f32) + Send + Sync + 'static,
) -> Entity {
    let dv = drag_value(commands, &fonts.ui, "", text_muted(), 0.0, n.step);
    commands.entity(dv).insert(DragRange { min: n.min, max: n.max });
    commands.entity(dv).entry::<Node>().and_modify(|mut n| {
        n.width = Val::Px(84.0);
        n.height = Val::Px(24.0);
    });
    // Rounded, or 0.7 stored and shown as a percentage comes back as
    // 69.99999 and reads as somebody else's edit.
    let tidy = |v: f32| (v * 1000.0).round() / 1000.0;
    let get = std::sync::Arc::new(get);
    let g2 = get.clone();
    bind_2way(commands, dv, move |rx| tidy(get(rx)), move |world, v: &f32| {
        let v = tidy(v.clamp(n.min, n.max));
        let now = tidy(g2(&renzora::ui::reactive::Rx::new(world)));
        if (now - v).abs() > 1e-4 {
            set(world, v);
        }
    });
    dv
}

/// A dropdown bound to a choice in the state.
fn choice(
    commands: &mut Commands,
    fonts: &EmberFonts,
    options: &[&str],
    get: fn(&Editor) -> usize,
    set: fn(&mut Editor, usize),
) -> Entity {
    let dd = dropdown(commands, fonts, options, 0);
    bind_2way(commands, dd, move |rx| get(rx.resource::<Editor>()), move |world, v: &usize| {
        let mut e = world.resource_mut::<Editor>();
        if get(&e) != *v {
            set(&mut e, *v);
        }
    });
    dd
}

/// A labelled checkbox bound to a flag in the state.
fn check(commands: &mut Commands, fonts: &EmberFonts, text: &str, get: fn(&Editor) -> bool, set: fn(&mut Editor, bool)) -> Entity {
    let r = commands.spawn(Node { align_items: AlignItems::Center, column_gap: Val::Px(8.0), ..default() }).id();
    let cb = checkbox(commands, false);
    commands.entity(cb).entry::<Node>().and_modify(|mut n| n.flex_shrink = 0.0);
    bind_2way(commands, cb, move |rx| get(rx.resource::<Editor>()), move |world, v: &bool| {
        let mut e = world.resource_mut::<Editor>();
        if get(&e) != *v {
            set(&mut e, *v);
        }
    });
    let l = label(commands, fonts, text, TEXT, text_primary());
    commands.entity(r).add_children(&[cb, l]);
    r
}

/// Shows `e` only while `when` holds.
fn shown(commands: &mut Commands, e: Entity, when: fn(&Editor) -> bool) {
    bind_display(commands, e, move |rx| when(rx.resource::<Editor>()));
}

fn hash<T: std::hash::Hash>(v: &T) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

// ── Systems ────────────────────────────────────────────────────────────────

pub fn button_visuals(editor: Res<Editor>, transport: Res<Transport>, mut q: Query<(&Act, &UiInteraction, &mut BackgroundColor)>) {
    for (act, ui, mut bg) in &mut q {
        let want = if act.active(&editor, &transport) {
            rgb(selection())
        } else if *ui != UiInteraction::None {
            rgb(hover_bg())
        } else {
            Color::NONE
        };
        if bg.0 != want {
            bg.0 = want;
        }
    }
}

pub fn clicks(world: &mut World, q: &mut QueryState<(&Act, &UiInteraction), Changed<UiInteraction>>) {
    let pressed: Vec<Act> = q.iter(world).filter(|(_, i)| **i == UiInteraction::Pressed).map(|(a, _)| *a).collect();
    // A button inside a row presses the row too; both run, the row's being a
    // harmless select.
    for act in pressed {
        run(world, act);
    }
}

/// Runs `f` with the editor, the playhead and its clock together.
fn with_playhead<R>(world: &mut World, f: impl FnOnce(&mut Editor, &mut Transport, &mut Clock) -> R) -> R {
    world.resource_scope(|world, mut e: Mut<Editor>| {
        world.resource_scope(|world, mut t: Mut<Transport>| {
            let mut c = world.resource_mut::<Clock>();
            f(&mut e, &mut t, &mut c)
        })
    })
}

fn edit_track(e: &mut Editor, label: &'static str, id: Id, f: impl FnOnce(&mut Track)) {
    e.edit(label, |d| {
        if let Some(t) = d.tracks.iter_mut().find(|t| t.id == id) {
            f(t);
        }
    });
}

/// The playhead's place within the primary clip, kept inside it.
fn clip_time(e: &Editor, frame: i64) -> i64 {
    e.primary().map_or(0, |c| (frame - c.start).clamp(0, c.len - 1))
}

pub fn run(world: &mut World, act: Act) {
    // The ones that need the whole world.
    match act {
        Act::New => return io::request(world, Pending::New),
        Act::Import => return io::import_dialog(world),
        Act::Recover => return io::restore_recovery(world),
        Act::Export => return io::start_export(world),
        Act::SaveFrame => return io::save_frame(world),
        Act::ExportCancel => {
            if let Some(j) = &world.resource::<Exporting>().0 {
                j.cancel();
            }
            return;
        }
        Act::FindTools => {
            world.resource_mut::<Editor>().tools = None;
            world.resource::<work::Jobs>().look_for_tools();
            return;
        }
        Act::ConfirmSave | Act::ConfirmDiscard => {
            let mut e = world.resource_mut::<Editor>();
            let Some(p) = e.pending.take() else { return };
            if act == Act::ConfirmSave && !io::save(&mut e) {
                e.pending = Some(p);
                return;
            }
            return io::go(world, p);
        }
        Act::ZoomIn | Act::ZoomOut => {
            let frame = world.resource::<Transport>().frame;
            let at = world.resource::<Editor>().doc.seconds(frame) as f32;
            let mut v = world.resource_mut::<View>();
            let k = if act == Act::ZoomIn { 1.4 } else { 1.0 / 1.4 };
            timeline::zoom_about(&mut v, at, k);
            return;
        }
        Act::Fit => {
            world.resource_mut::<View>().fit = true;
            return;
        }
        Act::Normalize => return normalize(world),
        _ => {}
    }
    with_playhead(world, |e, t, c| {
        let frame = t.frame;
        match act {
            Act::Save => {
                io::save(e);
            }
            Act::ConfirmCancel => e.pending = None,
            Act::RecoverDiscard => io::discard_recovery(e),
            Act::MediaPick(id) => e.media = Some(id),
            Act::MediaAdd(id) => {
                let end = e.add_to_timeline(&[id], frame, None, Place::Overwrite);
                t.seek(c, &e.doc, end);
            }
            Act::MediaInsert => match e.media {
                Some(id) => {
                    let end = e.add_to_timeline(&[id], frame, None, Place::Insert);
                    t.seek(c, &e.doc, end);
                }
                None => e.status = "Pick something in the list first".into(),
            },
            Act::MediaRemove => {
                let Some(id) = e.media else {
                    e.status = "Pick something in the list first".into();
                    return;
                };
                let used = e.doc.clips().filter(|c| c.media() == Some(id)).count();
                e.edit("remove media", |d| d.remove_media(id));
                e.status = if used > 0 {
                    format!("Removed it and {} (Ctrl+Z brings them back)", plural(used, "clip"))
                } else {
                    "Removed from the list; the file is untouched".into()
                };
            }
            Act::Play => t.toggle(c, &e.doc),
            Act::ToStart => t.seek(c, &e.doc, 0),
            Act::ToEnd => {
                let end = e.doc.duration();
                t.seek(c, &e.doc, end);
            }
            Act::Step(by) => {
                t.playing = false;
                t.seek(c, &e.doc, frame + by);
            }
            Act::Cut(forward) => {
                let to = e.doc.next_cut(frame, forward);
                t.seek(c, &e.doc, to);
            }
            Act::Loop => {
                t.looping = !t.looping;
                if t.looping && e.doc.range.is_none() {
                    e.status = "Looping everything. Set in and out points (I and O) to loop a part".into();
                }
            }
            Act::Tool(tool) => e.tool = tool,
            Act::Snap => e.snap = !e.snap,
            Act::Linked => {
                e.linked = !e.linked;
                e.status = if e.linked { "Picture and sound move together" } else { "Picture and sound move separately" }.into();
            }
            Act::Split => e.split(frame),
            Act::Delete => e.delete(false),
            Act::RippleDelete => e.delete(true),
            Act::Undo => e.undo(),
            Act::Redo => e.redo(),
            Act::Link => {
                let ids = e.editable();
                e.edit("link", |d| d.link(&ids));
            }
            Act::Unlink => {
                let ids = e.editable();
                e.edit("unlink", |d| d.unlink(&ids));
            }
            Act::Marker => e.edit("marker", |d| match d.markers.iter().position(|m| m.frame == frame) {
                Some(i) => {
                    d.markers.remove(i);
                }
                None => {
                    let name = format!("Marker {}", d.markers.len() + 1);
                    d.markers.push(Marker { frame, name });
                    d.markers.sort_by_key(|m| m.frame);
                }
            }),
            Act::MarkIn => e.edit("in point", |d| {
                let end = d.range.map(|r| r.1).filter(|b| *b > frame).unwrap_or(d.duration().max(frame + 1));
                d.range = Some((frame, end));
            }),
            // The out point is the end of the frame shown.
            Act::MarkOut => e.edit("out point", |d| {
                let start = d.range.map(|r| r.0).filter(|a| *a <= frame).unwrap_or(0);
                d.range = Some((start, frame + 1));
            }),
            Act::ClearRange => e.edit("clear in and out", |d| d.range = None),
            Act::AddTrack(k) => {
                e.edit("add track", |d| d.add_track(k));
            }
            Act::TrackOff(id) => edit_track(e, "show or mute track", id, |t| t.off = !t.off),
            Act::TrackSolo(id) => edit_track(e, "solo track", id, |t| t.solo = !t.solo),
            Act::TrackLock(id) => edit_track(e, "lock track", id, |t| t.locked = !t.locked),
            Act::TrackDelete(id) => {
                let Some(i) = e.doc.tracks.iter().position(|t| t.id == id) else { return };
                if e.doc.tracks[i].locked {
                    e.status = "That track is locked".into();
                } else if !e.edit("delete track", |d| d.remove_track(i)) {
                    e.status = "The last track of its kind has to stay".into();
                }
            }
            Act::Key(p) => {
                let at = clip_time(e, frame);
                e.edit_clip("keyframe", p as u64 | 0x9000, |c| c.param_mut(p).toggle_key(at));
            }
            Act::KeyJump(p, forward) => {
                let Some(clip) = e.primary() else { return };
                let at = frame - clip.start;
                let keys = &clip.param(p).keys;
                let k = if forward { keys.iter().find(|k| k.t > at) } else { keys.iter().rev().find(|k| k.t < at) };
                if let Some(to) = k.map(|k| k.t + clip.start) {
                    t.seek(c, &e.doc, to);
                }
            }
            Act::EaseNext => {
                let at = clip_time(e, frame);
                let mut now = None;
                e.edit_clip("keyframe easing", 0x9100, |c| {
                    for p in Prop::ALL {
                        let keys = &mut c.param_mut(p).keys;
                        // The key at or before the playhead leads the motion
                        // being looked at.
                        if let Some(k) = keys.iter_mut().rev().find(|k| k.t <= at) {
                            let next = now.unwrap_or(match k.ease {
                                Ease::Smooth => Ease::Linear,
                                Ease::Linear => Ease::Hold,
                                Ease::Hold => Ease::Smooth,
                            });
                            k.ease = next;
                            now = Some(next);
                        }
                    }
                });
                e.status = match now {
                    Some(Ease::Smooth) => "Keyframes ease in and out here".into(),
                    Some(Ease::Linear) => "Keyframes move evenly here".into(),
                    Some(Ease::Hold) => "Keyframes jump here".into(),
                    None => "Add a keyframe first, with the diamond beside a value".to_string(),
                };
            }
            Act::ResetTransform => e.edit_clip("reset transform", 0x9200, |c| {
                let d = Clip::default();
                (c.x, c.y, c.scale, c.rotation, c.opacity) = (d.x, d.y, d.scale, d.rotation, d.opacity);
                (c.crop, c.flip_h, c.flip_v, c.fit) = (d.crop, false, false, d.fit);
            }),
            Act::ResetGrade => e.edit_clip("reset colour", 0x9300, |c| c.grade = Grade::default()),
            Act::ClearLut => e.edit_clip("remove LUT", 0x9400, |c| c.grade.lut.clear()),
            Act::ClearTransition => {
                let ids = e.editable();
                e.edit("remove transition", |d| {
                    for id in ids {
                        if let Some(c) = d.clip_mut(id) {
                            c.transition = None;
                        }
                    }
                });
            }
            Act::AddTitle(i) => effects::add_title(e, i, frame),
            Act::AddSolid => {
                let len = e.doc.default_len();
                e.add_made("add solid", Clip { name: "Solid".into(), content: Content::Solid([40, 90, 160]), start: frame, len, ..Clip::default() });
            }
            Act::AddAdjustment => {
                let len = e.doc.default_len();
                e.add_made("add adjustment", Clip { name: "Adjustment".into(), content: Content::Adjustment, start: frame, len, ..Clip::default() });
                e.status = "Its colour and blur apply to everything beneath it".into();
            }
            Act::Transition(k) => e.add_transition(k, frame),
            Act::Look(i) => {
                if let Some((_, g)) = looks().into_iter().nth(i) {
                    e.set_look(g);
                }
            }
            _ => {}
        }
    });
}

/// Raises (or lowers) a clip so its loudest moment is just under full.
fn normalize(world: &mut World) {
    let store = world.resource::<work::Jobs>().store.clone();
    let mut e = world.resource_mut::<Editor>();
    // The sound of whatever is selected, even if the picture was clicked.
    let sound = e.selection.iter().rev().filter_map(|id| e.doc.locate(*id)).find(|(t, _)| e.doc.tracks[*t].kind == TrackKind::Audio);
    let Some(clip) = sound.map(|(t, i)| e.doc.tracks[t].clips[i].clone()) else {
        e.status = "Select a clip with sound".into();
        return;
    };
    let peak = clip
        .media()
        .and_then(|m| e.doc.media(m))
        .and_then(|m| store.get(&crate::render::resolve(e.root.as_deref(), &m.path)))
        .and_then(|pcm| crate::audio::clip_peak(&e.doc, &clip, &pcm));
    match peak {
        Some(p) if p > 0.004 => {
            let v = (0.95 / p).min(8.0);
            e.edit("normalise", |d| {
                if let Some(c) = d.clip_mut(clip.id) {
                    c.volume = Param::new(v);
                }
            });
            e.status = format!("Volume set to {:.0}%", v * 100.0);
        }
        Some(_) => e.status = "That clip is silent".into(),
        None => e.status = "Its sound is still being read".into(),
    }
}

/// Takes the keyboard on a click inside any of our panels, and gives it up on
/// a click anywhere else.
pub fn focus(
    mut editor: ResMut<Editor>,
    mouse: Res<ButtonInput<MouseButton>>,
    roots: Query<&UiInteraction, With<PanelRoot>>,
    floating: Query<(&Name, &UiInteraction)>,
) {
    if !mouse.any_just_pressed([MouseButton::Left, MouseButton::Right, MouseButton::Middle]) {
        return;
    }
    // A dropdown's list hangs outside every panel, and picking from it is not
    // leaving.
    if floating.iter().any(|(n, i)| *i != UiInteraction::None && n.as_str() == "dropdown-option") {
        return;
    }
    let inside = roots.iter().any(|i| *i != UiInteraction::None);
    if editor.focused != inside {
        editor.focused = inside;
    }
}

/// While we have the keyboard, holds the editor's own shortcuts off, so Delete
/// removes a clip and not an entity. Raised every frame: the editor clears it.
pub fn claim_keyboard(editor: Res<Editor>, focus: Option<ResMut<renzora::core::session::InputFocusState>>) {
    if editor.focused {
        if let Some(mut f) = focus {
            f.plugin_wants_keyboard = true;
        }
    }
}
