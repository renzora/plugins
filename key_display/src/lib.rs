//! Key Display: the keys you press, shown in a rounded overlay in a corner of
//! the editor window, so a tutorial or a screen recording says what was typed.
//!
//! Each chord becomes one pill (`Ctrl` `+` `S`), newest nearest the corner.
//! Pressing the same chord again within a second bumps a `x3` counter on the
//! pill instead of stacking copies, and a pill stays fully opaque for as long
//! as its key is held, so holding W to fly the camera reads as one held key
//! rather than as a key that was pressed and forgotten.
//!
//! Editor scope: this is for recording the editor. A game launched with Play
//! runs as its own process with its own window, so its keys never reach here.

mod keys;
mod overlay;
mod settings;

use std::collections::VecDeque;

use bevy::input::keyboard::KeyboardInput;
use bevy::input::mouse::MouseButtonInput;
use bevy::input::ButtonState;
use bevy::prelude::*;
use renzora::core::keybindings::KeyBinding;
use renzora::{AppEditorExt, ShortcutEntry, SplashState};

use keys::{key_label, mouse_label, Modifier};

/// How many pills are on screen at once. A sixth chord pushes the oldest out
/// rather than growing a column that would climb up the editor.
const MAX_ENTRIES: usize = 5;
/// Seconds a released pill stays up, fade included.
const LIFETIME: f32 = 2.2;
/// The last part of [`LIFETIME`], over which it fades out.
const FADE: f32 = 0.45;
/// The same chord again within this many seconds counts up instead of adding a
/// pill. Long enough for a deliberate double-tap, short enough that pressing
/// Ctrl+S twice a minute apart reads as two saves.
const REPEAT_WINDOW: f32 = 1.0;

/// What the viewer can change, persisted between sessions.
#[derive(Clone, PartialEq, Debug)]
pub(crate) struct Config {
    pub enabled: bool,
    /// 0 top left, 1 top right, 2 bottom left, 3 bottom right.
    pub corner: usize,
    /// 0 small, 1 medium, 2 large.
    pub size: usize,
    /// Show mouse buttons too. Off by default: a tutorial is mostly clicks, and
    /// a pill per click buries the shortcuts this exists to show. With it on a
    /// click still only shows when it is worth reading, see [`capture`].
    pub mouse: bool,
    /// Hide plain letters while a text field has focus, so typing a name does
    /// not spell itself out key by key. Chords with Ctrl or Alt still show.
    pub hide_while_typing: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { enabled: true, corner: 3, size: 1, mouse: false, hide_while_typing: true }
    }
}

/// Something still held, which keeps its pill from fading.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Held {
    Key(KeyCode),
    Mouse(MouseButton),
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    /// Stable across counter bumps, so the overlay can fade a pill without
    /// rebuilding it.
    pub id: u64,
    pub parts: Vec<String>,
    pub count: u32,
    /// When it was last pressed or released, on the real clock.
    pub last: f32,
    pub held: Option<Held>,
}

impl Entry {
    /// 1 while held or fresh, falling to 0 over the final [`FADE`] seconds.
    pub fn alpha(&self, now: f32) -> f32 {
        if self.held.is_some() {
            return 1.0;
        }
        ((LIFETIME - (now - self.last)) / FADE).clamp(0.0, 1.0)
    }
}

#[derive(Resource)]
pub(crate) struct KeyDisplay {
    pub config: Config,
    pub entries: VecDeque<Entry>,
    next_id: u64,
    /// A modifier pressed with nothing else yet. If it is released before
    /// anything joins it, it was a tap and gets its own pill; otherwise it was
    /// part of a chord, which already showed it.
    tap: Option<Modifier>,
    /// The pill list changed shape (added, removed, counted) and the overlay
    /// must rebuild. Fades alone do not set this.
    pub dirty: bool,
}

impl Default for KeyDisplay {
    fn default() -> Self {
        Self {
            config: settings::load_config(),
            entries: VecDeque::new(),
            next_id: 0,
            tap: None,
            dirty: true,
        }
    }
}

impl KeyDisplay {
    fn push(&mut self, parts: Vec<String>, held: Option<Held>, now: f32) {
        if let Some(last) = self.entries.back_mut() {
            if last.parts == parts && now - last.last < REPEAT_WINDOW {
                last.count += 1;
                last.last = now;
                last.held = held;
                self.dirty = true;
                return;
            }
        }
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push_back(Entry { id, parts, count: 1, last: now, held });
        while self.entries.len() > MAX_ENTRIES {
            self.entries.pop_front();
        }
        self.dirty = true;
    }

    fn release(&mut self, what: Held, now: f32) {
        for e in self.entries.iter_mut().filter(|e| e.held == Some(what)) {
            e.held = None;
            e.last = now;
        }
    }
}

fn held_modifiers(keys: &ButtonInput<KeyCode>) -> Vec<Modifier> {
    Modifier::ORDER
        .into_iter()
        .filter(|m| keys.any_pressed(m.keys()))
        .collect()
}

/// Turn this frame's key and mouse messages into pills.
fn capture(
    mut state: ResMut<KeyDisplay>,
    mut keyboard: MessageReader<KeyboardInput>,
    mut mouse: MessageReader<MouseButtonInput>,
    keys: Res<ButtonInput<KeyCode>>,
    focus: Option<Res<renzora::InputFocusState>>,
    time: Res<Time<Real>>,
) {
    let now = time.elapsed_secs();
    if !state.config.enabled {
        // Drain, so turning it back on does not replay everything typed while
        // it was off.
        keyboard.clear();
        mouse.clear();
        return;
    }
    let typing = focus.is_some_and(|f| f.ui_wants_keyboard);

    for ev in keyboard.read() {
        match ev.state {
            ButtonState::Pressed => {
                // OS auto-repeat is not a second press: holding a key shows one
                // held pill, not a counter racing upward.
                if ev.repeat {
                    continue;
                }
                if let Some(m) = Modifier::of(ev.key_code) {
                    state.tap = Some(m);
                    continue;
                }
                state.tap = None;
                let mods = held_modifiers(&keys);
                let chord = mods.iter().any(|m| matches!(m, Modifier::Ctrl | Modifier::Alt | Modifier::Super));
                if typing && state.config.hide_while_typing && !chord {
                    continue;
                }
                let Some(label) = key_label(ev.key_code) else { continue };
                let mut parts: Vec<String> = mods.iter().map(|m| m.label().to_string()).collect();
                parts.push(label);
                state.push(parts, Some(Held::Key(ev.key_code)), now);
            }
            ButtonState::Released => {
                if let Some(m) = Modifier::of(ev.key_code) {
                    if state.tap == Some(m) {
                        state.tap = None;
                        state.push(vec![m.label().to_string()], None, now);
                    }
                }
                state.release(Held::Key(ev.key_code), now);
            }
        }
    }

    for ev in mouse.read() {
        match ev.state {
            ButtonState::Pressed => {
                state.tap = None;
                if !state.config.mouse {
                    continue;
                }
                let mut parts: Vec<String> =
                    held_modifiers(&keys).iter().map(|m| m.label().to_string()).collect();
                parts.push(mouse_label(ev.button));
                state.push(parts, Some(Held::Mouse(ev.button)), now);
            }
            ButtonState::Released => state.release(Held::Mouse(ev.button), now),
        }
    }

    // A key that came up while another window had focus sends this window no
    // release, and its pill would stay held forever. The input state is
    // cleared on focus loss, so trust it over our own record.
    for e in state.entries.iter_mut() {
        if let Some(Held::Key(k)) = e.held {
            if !keys.pressed(k) {
                e.held = None;
                e.last = now;
            }
        }
    }

    let before = state.entries.len();
    state.entries.retain(|e| e.alpha(now) > 0.0);
    if state.entries.len() != before {
        state.dirty = true;
    }
}

fn toggle(world: &mut World) {
    let Some(mut state) = world.get_resource_mut::<KeyDisplay>() else { return };
    state.config.enabled = !state.config.enabled;
    state.entries.clear();
    state.dirty = true;
    settings::save_config(&state.config);
}

#[derive(Default)]
pub struct KeyDisplayPlugin;

impl Plugin for KeyDisplayPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<KeyDisplay>()
            .init_resource::<overlay::OverlayRoot>()
            .add_systems(
                Update,
                (capture, overlay::sync).chain().run_if(in_state(SplashState::Editor)),
            );
        settings::register(app);
        app.register_shortcut(ShortcutEntry::new(
            "key_display.toggle",
            "Toggle Key Display",
            "Tools",
            KeyBinding::new(KeyCode::F8),
            toggle,
        ));
    }
}

renzora::plugin!(KeyDisplayPlugin, Editor);
