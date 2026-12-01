//! The overlay itself: a column of pills pinned to a corner of the window.
//!
//! A root-level UI node rather than panel content, so it floats over the whole
//! editor and survives any dock layout. It is ignored by picking, so a click
//! that lands on a pill reaches whatever is underneath, and it sits at the very
//! top of the global stacking order so a menu or modal cannot cover the keys
//! that opened it.
//!
//! The pills are rebuilt only when the list changes shape. Fading is a colour
//! write per frame on the entities that already exist.

use bevy::picking::Pickable;
use bevy::prelude::*;
use bevy::ui::GlobalZIndex;
use renzora::ui::font::{ui_font, EmberFonts};

use crate::KeyDisplay;

/// Above menus (700), modals (8000) and drag ghosts, below the cursor-follow
/// layers at `i32::MAX`.
const Z: i32 = i32::MAX - 16;
const SIDE_MARGIN: f32 = 20.0;
/// Clear of the top bar and the status bar.
const EDGE_MARGIN: f32 = 44.0;

/// Pill fill: near-black, nearly opaque, so the keys read over a white
/// viewport and a dark panel alike, whatever the editor theme.
const PILL_BG: Srgba = Srgba::new(0.07, 0.07, 0.08, 0.94);
const PILL_BORDER: Srgba = Srgba::new(1.0, 1.0, 1.0, 0.10);
const CAP_BG: Srgba = Srgba::new(1.0, 1.0, 1.0, 0.12);
const TEXT: Srgba = Srgba::new(0.97, 0.97, 0.98, 1.0);
const PLUS: Srgba = Srgba::new(1.0, 1.0, 1.0, 0.45);
const COUNT: Srgba = Srgba::new(1.0, 0.78, 0.30, 1.0);

#[derive(Resource, Default)]
pub(crate) struct OverlayRoot(Option<Entity>);

/// Which pill a coloured entity belongs to, and the colours it has when fully
/// visible. Each colour is `Some` only on an entity that carries it.
#[derive(Component, Default)]
pub(crate) struct Fade {
    id: u64,
    bg: Option<Srgba>,
    border: Option<Srgba>,
    text: Option<Srgba>,
}

fn faded(base: Srgba, alpha: f32) -> Color {
    Color::from(base.with_alpha(base.alpha * alpha))
}

fn font_size(size: usize) -> f32 {
    [13.0, 17.0, 23.0][size.min(2)]
}

fn place(node: &mut Node, corner: usize) {
    let side = Val::Px(SIDE_MARGIN);
    let edge = Val::Px(EDGE_MARGIN);
    let (top, left) = (corner < 2, corner % 2 == 0);
    node.top = if top { edge } else { Val::Auto };
    node.bottom = if top { Val::Auto } else { edge };
    node.left = if left { side } else { Val::Auto };
    node.right = if left { Val::Auto } else { side };
    node.align_items = if left { AlignItems::FlexStart } else { AlignItems::FlexEnd };
}

pub(crate) fn sync(
    mut commands: Commands,
    mut state: ResMut<KeyDisplay>,
    mut root: ResMut<OverlayRoot>,
    fonts: Option<Res<EmberFonts>>,
    mut nodes: Query<&mut Node>,
    mut fades: Query<(&Fade, Option<&mut BackgroundColor>, Option<&mut BorderColor>, Option<&mut TextColor>)>,
    time: Res<Time<Real>>,
) {
    // A project load clears the world around us, so the root can vanish
    // without our say. Check it is still there rather than trusting the id.
    let alive = root.0.filter(|e| nodes.contains(*e));

    if !state.config.enabled {
        if let Some(e) = alive {
            commands.entity(e).try_despawn();
        }
        root.0 = None;
        return;
    }
    let Some(fonts) = fonts else { return };

    let root_e = match alive {
        Some(e) => e,
        None => {
            let mut node = Node {
                position_type: PositionType::Absolute,
                flex_direction: FlexDirection::Column,
                row_gap: Val::Px(6.0),
                ..default()
            };
            place(&mut node, state.config.corner);
            let e = commands
                .spawn((node, GlobalZIndex(Z), Pickable::IGNORE, renzora::HideInHierarchy))
                .id();
            root.0 = Some(e);
            state.dirty = true;
            e
        }
    };

    let now = time.elapsed_secs();

    if state.dirty {
        state.dirty = false;
        if let Ok(mut node) = nodes.get_mut(root_e) {
            place(&mut node, state.config.corner);
        }
        commands.entity(root_e).despawn_related::<Children>();

        let size = font_size(state.config.size);
        let top = state.config.corner < 2;
        // Newest nearest the corner: at the bottom of a bottom corner's column,
        // at the top of a top corner's.
        let order: Vec<_> = if top {
            state.entries.iter().rev().cloned().collect()
        } else {
            state.entries.iter().cloned().collect()
        };
        for entry in order {
            let pill = spawn_pill(&mut commands, &fonts, &entry, size, entry.alpha(now));
            commands.entity(root_e).add_child(pill);
        }
        return;
    }

    // Compared before written, so a pill at full strength (held, or not yet
    // fading) costs no change detection and no re-render.
    for (fade, bg, border, text) in &mut fades {
        let Some(entry) = state.entries.iter().find(|e| e.id == fade.id) else { continue };
        let a = entry.alpha(now);
        if let (Some(base), Some(mut bg)) = (fade.bg, bg) {
            let c = faded(base, a);
            if bg.0 != c {
                bg.0 = c;
            }
        }
        if let (Some(base), Some(mut b)) = (fade.border, border) {
            let c = faded(base, a);
            if b.top != c {
                *b = BorderColor::all(c);
            }
        }
        if let (Some(base), Some(mut t)) = (fade.text, text) {
            let c = faded(base, a);
            if t.0 != c {
                t.0 = c;
            }
        }
    }
}

fn spawn_pill(commands: &mut Commands, fonts: &EmberFonts, entry: &crate::Entry, size: f32, alpha: f32) -> Entity {
    let id = entry.id;
    let tint = |c: Srgba| faded(c, alpha);
    let text_fade = |c: Srgba| Fade { id, text: Some(c), ..default() };
    let pad = size * 0.45;

    let pill = commands
        .spawn((
            Node {
                flex_direction: FlexDirection::Row,
                align_items: AlignItems::Center,
                column_gap: Val::Px(size * 0.3),
                padding: UiRect::axes(Val::Px(pad), Val::Px(pad * 0.75)),
                border: UiRect::all(Val::Px(1.0)),
                border_radius: BorderRadius::all(Val::Px(size * 0.65)),
                ..default()
            },
            BackgroundColor(tint(PILL_BG)),
            BorderColor::all(tint(PILL_BORDER)),
            Pickable::IGNORE,
            Fade { id, bg: Some(PILL_BG), border: Some(PILL_BORDER), text: None },
        ))
        .id();

    for (i, part) in entry.parts.iter().enumerate() {
        if i > 0 {
            let plus = commands
                .spawn((
                    Text::new("+"),
                    ui_font(&fonts.ui, size * 0.8),
                    TextColor(tint(PLUS)),
                    Pickable::IGNORE,
                    text_fade(PLUS),
                ))
                .id();
            commands.entity(pill).add_child(plus);
        }
        let cap = commands
            .spawn((
                Node {
                    padding: UiRect::axes(Val::Px(size * 0.45), Val::Px(size * 0.15)),
                    border_radius: BorderRadius::all(Val::Px(size * 0.3)),
                    min_width: Val::Px(size * 1.4),
                    justify_content: JustifyContent::Center,
                    ..default()
                },
                BackgroundColor(tint(CAP_BG)),
                Pickable::IGNORE,
                Fade { id, bg: Some(CAP_BG), ..default() },
            ))
            .id();
        let label = commands
            .spawn((
                Text::new(part.clone()),
                ui_font(&fonts.ui, size),
                TextColor(tint(TEXT)),
                Pickable::IGNORE,
                text_fade(TEXT),
            ))
            .id();
        commands.entity(cap).add_child(label);
        commands.entity(pill).add_child(cap);
    }

    if entry.count > 1 {
        let count = commands
            .spawn((
                Text::new(format!("\u{00D7}{}", entry.count)),
                ui_font(&fonts.ui, size * 0.85),
                TextColor(tint(COUNT)),
                Pickable::IGNORE,
                text_fade(COUNT),
            ))
            .id();
        commands.entity(pill).add_child(count);
    }
    pill
}
