//! Keyboard shortcuts while one of our panels has focus.
//!
//! Read straight from the key state rather than registered with the editor's
//! shortcut registry: the panels hold the editor's shortcuts off while they
//! are focused (see `claim_keyboard`), which would hold these off too.

use bevy::prelude::*;
use renzora::ui::widgets::{AnyDragValueEditing, EmberTextInput};

use super::{run, Act};
use crate::state::*;

pub fn keyboard(world: &mut World, inputs: &mut QueryState<&EmberTextInput>) {
    let editor = world.resource::<Editor>();
    if !editor.focused || editor.pending.is_some() {
        return;
    }
    // Typing a title or a number owns the keys. Number fields are their own
    // widget, not a text input, and have their own flag.
    if world.get_resource::<AnyDragValueEditing>().is_some_and(|e| e.0) || inputs.iter(world).any(|i| i.focused) {
        return;
    }
    let keys = world.resource::<ButtonInput<KeyCode>>();
    let pressed: Vec<KeyCode> = keys.get_just_pressed().copied().collect();
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight, KeyCode::SuperLeft, KeyCode::SuperRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    // Alt is the editor's and the system's.
    if keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]) {
        return;
    }
    for k in pressed {
        if ctrl {
            with_ctrl(world, k, shift);
        } else {
            plain(world, k, shift);
        }
    }
}

fn with_ctrl(world: &mut World, k: KeyCode, shift: bool) {
    let act = match k {
        KeyCode::KeyZ if shift => Act::Redo,
        KeyCode::KeyZ => Act::Undo,
        KeyCode::KeyY => Act::Redo,
        KeyCode::KeyS => Act::Save,
        KeyCode::KeyK => Act::Split,
        KeyCode::KeyI => Act::Import,
        KeyCode::KeyC | KeyCode::KeyX => {
            let mut e = world.resource_mut::<Editor>();
            e.copy();
            if k == KeyCode::KeyX {
                e.delete(false);
            }
            return;
        }
        KeyCode::KeyV => {
            super::with_playhead(world, |e, t, c| {
                if let Some(end) = e.paste(t.frame) {
                    t.seek(c, &e.doc, end);
                }
            });
            return;
        }
        KeyCode::KeyD => return world.resource_mut::<Editor>().duplicate(),
        KeyCode::KeyA => {
            let mut e = world.resource_mut::<Editor>();
            let doc = e.doc.clone();
            e.selection = doc.tracks.iter().filter(|t| !t.locked).flat_map(|t| t.clips.iter().map(|c| c.id)).collect();
            return;
        }
        _ => return,
    };
    run(world, act);
}

fn plain(world: &mut World, k: KeyCode, shift: bool) {
    let act = match k {
        KeyCode::Space => Act::Play,
        KeyCode::KeyS => Act::Split,
        KeyCode::Delete | KeyCode::Backspace => {
            if shift {
                Act::RippleDelete
            } else {
                Act::Delete
            }
        }
        KeyCode::KeyQ | KeyCode::KeyW => {
            super::with_playhead(world, |e, t, c| {
                // Trimming the start closes up to where the clip began, so the
                // playhead follows it there.
                let from = e.primary().filter(|c| c.contains(t.frame)).map(|c| c.start);
                let from = from.or_else(|| {
                    let under = e.doc.tracks.iter().filter(|t| !t.locked).filter_map(|tr| tr.clip_at(t.frame).map(|i| tr.clips[i].start));
                    under.max()
                });
                e.trim_to(t.frame, k == KeyCode::KeyQ);
                if let (KeyCode::KeyQ, Some(f)) = (k, from) {
                    t.seek(c, &e.doc, f);
                }
            });
            return;
        }
        KeyCode::KeyJ | KeyCode::KeyL => {
            // Again to go faster, as on an edit deck.
            super::with_playhead(world, |e, t, c| {
                let way = if k == KeyCode::KeyL { 1.0 } else { -1.0 };
                let rate = if t.playing && t.rate * way > 0.0 { (t.rate * 2.0).clamp(-8.0, 8.0) } else { way };
                t.play(c, &e.doc, rate);
            });
            return;
        }
        KeyCode::KeyK => {
            world.resource_mut::<Transport>().playing = false;
            return;
        }
        KeyCode::ArrowLeft => Act::Step(if shift { -10 } else { -1 }),
        KeyCode::ArrowRight => Act::Step(if shift { 10 } else { 1 }),
        KeyCode::ArrowUp => Act::Cut(false),
        KeyCode::ArrowDown => Act::Cut(true),
        KeyCode::Home => Act::ToStart,
        KeyCode::End => Act::ToEnd,
        KeyCode::KeyI => Act::MarkIn,
        KeyCode::KeyO => Act::MarkOut,
        KeyCode::KeyX => Act::ClearRange,
        KeyCode::KeyM => Act::Marker,
        KeyCode::KeyV => Act::Tool(Tool::Select),
        KeyCode::KeyC => Act::Tool(Tool::Razor),
        KeyCode::KeyY => Act::Tool(Tool::Slip),
        KeyCode::KeyN => Act::Snap,
        KeyCode::KeyZ if shift => Act::Fit,
        KeyCode::Equal | KeyCode::NumpadAdd => Act::ZoomIn,
        KeyCode::Minus | KeyCode::NumpadSubtract => Act::ZoomOut,
        KeyCode::Escape => {
            let mut e = world.resource_mut::<Editor>();
            if e.tool != Tool::Select {
                e.tool = Tool::Select;
            } else if !e.selection.is_empty() {
                e.selection.clear();
            }
            return;
        }
        _ => return,
    };
    run(world, act);
}
