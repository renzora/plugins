//! The parkour Inspector sections and the controller's diagnostic gizmo.
//!
//! `renzora::plugin!` declares this module itself and compiles it only beside
//! the editor, so a lean game build carries none of it. The Inspector sections
//! are written out rather than derived with `Inspectable`, which needs the
//! editor contract wherever the struct itself compiles. Each `type_id` is the
//! one the derive produced, so layouts and Add Component history saved against
//! the engine-built parkour still find it.
//!
//! # The gizmo
//!
//! The controller does not move the collider you authored: it sweeps a capsule
//! of its own, built from `ParkourController`'s `radius` / `height` /
//! `foot_offset`, and that capsule is what decides where the character can go.
//! A character whose capsule did not match its model (floating, sunk through
//! the floor, too fat to fit a gap) looked exactly like one that did. This
//! draws it.
//!
//! It also draws what the probe saw: whether the character is grounded, the
//! ledge in front and how the controller classified it, the walls beside it,
//! and the arc of a traversal while one is playing. Those come from the values
//! the controller recorded on `ParkourMotion` last frame rather than from fresh
//! casts, so what you see is what the state machine actually decided from.
//!
//! Visibility rides the existing **Gizmos → Physics** dropdown
//! ([`CollisionGizmoVisibility`]), so it appears and hides with collider
//! wireframes instead of adding a switch of its own.

mod recorder;

use bevy::camera::visibility::RenderLayers;
use bevy::gizmos::config::{GizmoConfig, GizmoConfigGroup, GizmoLineConfig};
use bevy::prelude::*;
use renzora::core::RenzoraShellExt;
use renzora::ui::panel::RegisterPanelContent;
use renzora::viewport_types::{CollisionGizmoVisibility, ViewportSettings};
use renzora::{AppEditorExt, EditorSelection, InspectorEntry};

use crate::debug::ParkourDebug;
use crate::state::{ParkourMotion, ParkourState};
use crate::{
    ParkourAnimations, ParkourBlocker, ParkourController, ParkourLadder, ParkourSwingAnchor,
};

pub(crate) fn register(app: &mut App) {
    app.register_inspector(controller_entry());
    app.register_inspector(animations_entry());
    app.register_inspector(ladder_entry());
    app.register_inspector(swing_anchor_entry());
    app.register_inspector(blocker_entry());

    // The same settings as the editor's own overlay group (render layer 1,
    // drawn over geometry), so the capsule reads like a collider wireframe.
    // A group of our own because the editor's lives in a crate plugins do not
    // link.
    app.insert_gizmo_config(
        ParkourGizmos,
        GizmoConfig {
            depth_bias: -1.0,
            line: GizmoLineConfig {
                width: 3.0,
                ..default()
            },
            render_layers: RenderLayers::layer(1),
            ..default()
        },
    );
    app.add_systems(Update, draw_parkour_gizmos);

    // The Parkour Recorder panel, under the editor's Debug panels.
    app.register_inspector(debug_entry());
    app.init_resource::<recorder::Replay>()
        .insert_gizmo_config(recorder::ReplayGizmos, recorder::gizmo_config());
    app.add_systems(
        Update,
        (
            recorder::first_scan,
            recorder::advance,
            // The run changes only when one is loaded or Path is toggled, both
            // writes to `Replay`; it also changes every frame a replay plays,
            // which the system's own check turns away.
            recorder::build_path.run_if(resource_changed::<recorder::Replay>),
            recorder::draw,
        )
            .chain(),
    );
    app.register_shell_panel(recorder::PANEL, "Parkour Recorder", "person-simple-run", "Debug");
    app.register_panel_content(recorder::PANEL, false, recorder::build)
        .systems(Update, (recorder::clicks, recorder::sync_timeline).chain());
}

// ── Inspector ────────────────────────────────────────────────────────────

fn debug_entry() -> InspectorEntry {
    InspectorEntry {
        type_id: "parkour_debug",
        display_name: "Parkour Debug",
        icon: "bug",
        category: "physics",
        has_fn: |w, e| w.get::<ParkourDebug>(e).is_some(),
        add_fn: Some(|w, e| {
            w.entity_mut(e).insert(ParkourDebug::default());
        }),
        remove_fn: Some(|w, e| {
            w.entity_mut(e).remove::<ParkourDebug>();
        }),
        is_enabled_fn: None,
        set_enabled_fn: None,
        fields: vec![
            renzora::bool_field!("Draw", ParkourDebug, draw),
            renzora::bool_field!("Record", ParkourDebug, record),
            renzora::float_field!("Trail Seconds", ParkourDebug, trail_seconds, 0.1, 0.5, 30.0),
            renzora::bool_field!("Paint Edges", ParkourDebug, paint_edges),
        ],
    }
}

fn controller_entry() -> InspectorEntry {
    InspectorEntry {
        type_id: "parkour_controller",
        display_name: "Parkour Controller",
        icon: "person-simple-run",
        category: "physics",
        has_fn: |w, e| w.get::<ParkourController>(e).is_some(),
        add_fn: Some(|w, e| {
            w.entity_mut(e).insert(ParkourController::default());
        }),
        remove_fn: Some(|w, e| {
            w.entity_mut(e).remove::<ParkourController>();
        }),
        is_enabled_fn: None,
        set_enabled_fn: None,
        fields: vec![
            renzora::float_field!("Radius", ParkourController, radius, 0.01, 0.05, 5.0),
            renzora::float_field!("Height", ParkourController, height, 0.01, 0.1, 10.0),
            renzora::float_field!("Foot Offset", ParkourController, foot_offset, 0.01, -10.0, 10.0),
            renzora::float_field!("Walk Speed", ParkourController, walk_speed, 0.1, 0.0, 100.0),
            renzora::float_field!("Run Speed", ParkourController, run_speed, 0.1, 0.0, 100.0),
            renzora::float_field!("Balance Width", ParkourController, balance_width, 0.05, 0.0, 5.0),
            renzora::float_field!("Balance Speed", ParkourController, balance_speed, 0.05, 0.0, 20.0),
            renzora::float_field!("Acceleration", ParkourController, acceleration, 0.5, 0.0, 1000.0),
            renzora::float_field!("Air Control", ParkourController, air_control, 0.01, 0.0, 1.0),
            renzora::float_field!("Gravity", ParkourController, gravity, 0.1, -200.0, 0.0),
            renzora::float_field!("Terminal Velocity", ParkourController, terminal_velocity, 0.5, -500.0, 0.0),
            renzora::float_field!("Jump Height", ParkourController, jump_height, 0.01, 0.0, 20.0),
            renzora::float_field!("Max Slope", ParkourController, max_slope, 0.5, 0.0, 89.0),
            renzora::float_field!("Step Height", ParkourController, step_height, 0.01, 0.0, 5.0),
            renzora::float_field!("Coyote Time", ParkourController, coyote_time, 0.01, 0.0, 2.0),
            renzora::float_field!("Jump Buffer Time", ParkourController, jump_buffer_time, 0.01, 0.0, 2.0),
            renzora::bool_field!("Face Movement", ParkourController, face_movement),
            renzora::float_field!("Turn Speed", ParkourController, turn_speed, 0.1, 0.0, 100.0),
            renzora::float_field!("Facing Offset", ParkourController, facing_offset, 1.0, -360.0, 360.0),
            renzora::bool_field!("Auto Traverse", ParkourController, auto_traverse),
            renzora::float_field!("Forward Reach", ParkourController, forward_reach, 0.01, 0.0, 10.0),
            renzora::float_field!("Vault Max Height", ParkourController, vault_max_height, 0.01, 0.0, 10.0),
            renzora::float_field!("Vault Max Depth", ParkourController, vault_max_depth, 0.01, 0.0, 10.0),
            renzora::float_field!("Mantle Max Height", ParkourController, mantle_max_height, 0.01, 0.0, 20.0),
            renzora::float_field!("Mantle Duration", ParkourController, mantle_duration, 0.01, 0.01, 10.0),
            renzora::bool_field!("Ledge Grab", ParkourController, ledge_grab),
            renzora::float_field!("Hang Shimmy Speed", ParkourController, hang_shimmy_speed, 0.01, 0.0, 20.0),
            renzora::bool_field!("Climb Down", ParkourController, climb_down),
            renzora::float_field!("Climb Down Max Speed", ParkourController, climb_down_max_speed, 0.05, 0.0, 20.0),
            renzora::float_field!("Climb Down Min Drop", ParkourController, climb_down_min_drop, 0.05, 0.2, 20.0),
            renzora::float_field!("Climb Down Duration", ParkourController, climb_down_duration, 0.01, 0.1, 5.0),
            renzora::bool_field!("Edge Stop", ParkourController, edge_stop),
            renzora::float_field!("Edge Stop Max Speed", ParkourController, edge_stop_max_speed, 0.05, 0.0, 20.0),
            renzora::float_field!("Climb Down Delay", ParkourController, climb_down_delay, 0.01, 0.0, 5.0),
            renzora::float_field!("Climb Speed", ParkourController, climb_speed, 0.01, 0.0, 20.0),
            renzora::bool_field!("Wall Run", ParkourController, wall_run),
            renzora::float_field!("Wall Run Speed", ParkourController, wall_run_speed, 0.1, 0.0, 100.0),
            renzora::float_field!("Wall Run Duration", ParkourController, wall_run_duration, 0.01, 0.0, 20.0),
            renzora::float_field!("Wall Run Gravity", ParkourController, wall_run_gravity, 0.1, -200.0, 0.0),
            renzora::float_field!("Wall Jump Up", ParkourController, wall_jump_up, 0.1, 0.0, 100.0),
            renzora::float_field!("Wall Jump Away", ParkourController, wall_jump_away, 0.1, 0.0, 100.0),
            renzora::bool_field!("Wall Climb", ParkourController, wall_climb),
            renzora::float_field!("Wall Climb Speed", ParkourController, wall_climb_speed, 0.1, 0.0, 30.0),
            renzora::float_field!("Wall Climb Duration", ParkourController, wall_climb_duration, 0.01, 0.05, 3.0),
            renzora::bool_field!("Swing", ParkourController, swing),
            renzora::float_field!("Swing Release Boost", ParkourController, swing_release_boost, 0.1, 0.0, 100.0),
        ],
    }
}

fn animations_entry() -> InspectorEntry {
    InspectorEntry {
        type_id: "parkour_animations",
        display_name: "Parkour Animations",
        icon: "person-simple-walk",
        category: "animation",
        has_fn: |w, e| w.get::<ParkourAnimations>(e).is_some(),
        add_fn: Some(|w, e| {
            w.entity_mut(e).insert(ParkourAnimations::default());
        }),
        remove_fn: Some(|w, e| {
            w.entity_mut(e).remove::<ParkourAnimations>();
        }),
        is_enabled_fn: None,
        set_enabled_fn: None,
        fields: vec![
            renzora::string_field!("Idle", ParkourAnimations, idle),
            renzora::string_field!("Walk", ParkourAnimations, walk),
            renzora::string_field!("Run", ParkourAnimations, run),
            renzora::string_field!("Jump", ParkourAnimations, jump),
            renzora::string_field!("Fall", ParkourAnimations, fall),
            renzora::string_field!("Vault", ParkourAnimations, vault),
            renzora::string_field!("Vault Mirror", ParkourAnimations, vault_mirror),
            renzora::string_field!("Step Up", ParkourAnimations, step_up),
            renzora::string_field!("Climb Low", ParkourAnimations, climb_low),
            renzora::string_field!("Climb High", ParkourAnimations, climb_high),
            renzora::string_field!("Mantle", ParkourAnimations, mantle),
            renzora::string_field!("Climb Down", ParkourAnimations, climb_down),
            renzora::float_field!("Climb Down From", ParkourAnimations, climb_down_from, 0.01, 0.0, 30.0),
            renzora::float_field!("Climb Down To", ParkourAnimations, climb_down_to, 0.01, 0.0, 30.0),
            renzora::string_field!("Hang", ParkourAnimations, hang),
            renzora::string_field!("Shimmy", ParkourAnimations, shimmy),
            renzora::string_field!("Climb", ParkourAnimations, climb),
            renzora::string_field!("Wall Run", ParkourAnimations, wall_run),
            renzora::string_field!("Wall Climb", ParkourAnimations, wall_climb),
            renzora::string_field!("Swing", ParkourAnimations, swing),
            renzora::string_field!("Left Hand Bone", ParkourAnimations, left_hand),
            renzora::string_field!("Right Hand Bone", ParkourAnimations, right_hand),
            renzora::string_field!("Left Foot Bone", ParkourAnimations, left_foot),
            renzora::string_field!("Right Foot Bone", ParkourAnimations, right_foot),
            renzora::float_field!("Blend", ParkourAnimations, blend, 0.01, 0.0, 5.0),
        ],
    }
}

fn ladder_entry() -> InspectorEntry {
    InspectorEntry {
        type_id: "parkour_ladder",
        display_name: "Parkour Ladder",
        icon: "ladder-simple",
        category: "physics",
        has_fn: |w, e| w.get::<ParkourLadder>(e).is_some(),
        add_fn: Some(|w, e| {
            w.entity_mut(e).insert(ParkourLadder::default());
        }),
        remove_fn: Some(|w, e| {
            w.entity_mut(e).remove::<ParkourLadder>();
        }),
        is_enabled_fn: None,
        set_enabled_fn: None,
        fields: vec![
            renzora::float_field!("Climb Speed Scale", ParkourLadder, climb_speed_scale, 0.01, 0.0, 10.0),
            renzora::bool_field!("Auto Attach", ParkourLadder, auto_attach),
            renzora::bool_field!("Exit At Top", ParkourLadder, exit_at_top),
        ],
    }
}

fn swing_anchor_entry() -> InspectorEntry {
    InspectorEntry {
        type_id: "parkour_swing_anchor",
        display_name: "Parkour Swing Anchor",
        icon: "anchor",
        category: "physics",
        has_fn: |w, e| w.get::<ParkourSwingAnchor>(e).is_some(),
        add_fn: Some(|w, e| {
            w.entity_mut(e).insert(ParkourSwingAnchor::default());
        }),
        remove_fn: Some(|w, e| {
            w.entity_mut(e).remove::<ParkourSwingAnchor>();
        }),
        is_enabled_fn: None,
        set_enabled_fn: None,
        fields: vec![
            renzora::float_field!("Rope Length", ParkourSwingAnchor, rope_length, 0.01, 0.0, 100.0),
            renzora::float_field!("Max Grab Distance", ParkourSwingAnchor, max_grab_distance, 0.01, 0.0, 100.0),
            renzora::float_field!("Damping", ParkourSwingAnchor, damping, 0.01, 0.0, 10.0),
        ],
    }
}

fn blocker_entry() -> InspectorEntry {
    InspectorEntry {
        type_id: "parkour_blocker",
        display_name: "Parkour Blocker",
        icon: "prohibit",
        category: "physics",
        has_fn: |w, e| w.get::<ParkourBlocker>(e).is_some(),
        add_fn: Some(|w, e| {
            w.entity_mut(e).insert(ParkourBlocker::default());
        }),
        remove_fn: Some(|w, e| {
            w.entity_mut(e).remove::<ParkourBlocker>();
        }),
        is_enabled_fn: None,
        set_enabled_fn: None,
        fields: vec![],
    }
}

// ── Gizmo ────────────────────────────────────────────────────────────────

/// The parkour overlay, configured in [`register`] like the editor's own.
#[derive(Default, Reflect, GizmoConfigGroup)]
#[reflect(Default)]
pub struct ParkourGizmos;

/// Standing on walkable ground.
const COLOR_GROUNDED: Color = Color::srgb(0.30, 0.85, 0.40);
/// In the air: the state where a wrong `foot_offset` shows up as a character
/// that never lands.
const COLOR_AIRBORNE: Color = Color::srgb(1.0, 0.75, 0.20);
/// Playing an authored move, where gravity and collision are switched off.
const COLOR_TRAVERSAL: Color = Color::srgb(0.75, 0.45, 1.0);
/// Holding onto something: a ledge, a ladder, a rope.
const COLOR_HELD: Color = Color::srgb(0.30, 0.80, 1.0);
/// Riding a wall.
const COLOR_WALL: Color = Color::srgb(1.0, 0.40, 0.70);

/// A ledge the controller would vault.
const COLOR_VAULT: Color = Color::srgb(0.40, 1.0, 0.50);
/// A ledge it would mantle onto.
const COLOR_MANTLE: Color = Color::srgb(1.0, 0.70, 0.25);
/// A ledge too high to reach from the ground, but grabbable in mid-air.
const COLOR_GRAB: Color = Color::srgb(0.40, 0.85, 1.0);
/// A ledge the controller found but will not act on.
const COLOR_INERT: Color = Color::srgb(0.55, 0.55, 0.60);
/// A rope anchor close enough to catch.
const COLOR_ROPE: Color = Color::srgb(1.0, 0.85, 0.35);

/// How solid a highlighted face is drawn. Gizmos have no fill, so a "face" is a
/// hatched outline; too dense and it hides the geometry it is marking.
const HATCH_LINES: usize = 5;

/// Outline a rectangle in space and hatch it, so a *surface* reads as a surface
/// rather than as four lines that happen to meet.
///
/// `right` and `up` are half-extents along the face, so the patch is
/// `2·right × 2·up` centred on `centre`. Both are already oriented to the face
/// by the caller: the caller knows which way is "along the wall" and this
/// cannot.
fn draw_face(gizmos: &mut Gizmos<ParkourGizmos>, centre: Vec3, right: Vec3, up: Vec3, color: Color) {
    let corners = [
        centre - right - up,
        centre + right - up,
        centre + right + up,
        centre - right + up,
    ];
    for i in 0..4 {
        gizmos.line(corners[i], corners[(i + 1) % 4], color);
    }
    // Hatching, at a lower alpha so the outline stays the dominant edge.
    let faint = color.with_alpha(0.35);
    for i in 1..HATCH_LINES {
        let f = i as f32 / HATCH_LINES as f32;
        let y = up * (f * 2.0 - 1.0);
        gizmos.line(centre - right + y, centre + right + y, faint);
    }
}

/// An upright capsule wireframe: the two cap-join circles, four seams, two
/// arcs per cap and a cross on each side panel. The same shape the editor
/// draws for a capsule collider, so the two read alike side by side.
fn draw_capsule(gizmos: &mut Gizmos<ParkourGizmos>, center: Vec3, radius: f32, half_height: f32, color: Color) {
    let top = center + Vec3::Y * half_height;
    let bot = center - Vec3::Y * half_height;
    let flat = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    gizmos.circle(Isometry3d::new(top, flat), radius, color);
    gizmos.circle(Isometry3d::new(bot, flat), radius, color);

    let seams = [Vec3::X, Vec3::Z, -Vec3::X, -Vec3::Z];
    for (i, seam) in seams.iter().enumerate() {
        gizmos.line(top + *seam * radius, bot + *seam * radius, color);
        let next = seams[(i + 1) % 4];
        gizmos.line(top + *seam * radius, bot + next * radius, color);
        gizmos.line(top + next * radius, bot + *seam * radius, color);
    }

    for (cap, up) in [(top, Vec3::Y), (bot, -Vec3::Y)] {
        for side in [Vec3::X, Vec3::Z] {
            const SEGS: usize = 16;
            let mut prev = cap - side * radius;
            for i in 1..=SEGS {
                let angle = std::f32::consts::PI * i as f32 / SEGS as f32;
                let p = cap + (-side * angle.cos() + up * angle.sin()) * radius;
                gizmos.line(prev, p, color);
                prev = p;
            }
        }
    }
}

/// Draw the capsule and, once the simulation is running, the probes.
///
/// `ParkourMotion` only exists while the controller has run at least once, so
/// in edit mode this draws the capsule alone, which is the half that matters
/// when the complaint is that the character sits wrong.
fn draw_parkour_gizmos(
    mut gizmos: Gizmos<ParkourGizmos>,
    // Optional: the Play game process loads this half too (it is a library
    // beside the editor), and has no editor selection or viewport settings.
    selection: Option<Res<EditorSelection>>,
    settings: Option<Res<ViewportSettings>>,
    characters: Query<(
        Entity,
        &ParkourController,
        &GlobalTransform,
        Option<&ParkourMotion>,
    )>,
    // Swing anchors are found by proximity rather than by the forward probe,
    // so they never appear in `ParkourProbe` and have to be looked up here.
    anchors: Query<(&GlobalTransform, &ParkourSwingAnchor)>,
    // The ladder the probe found, resolved to something drawable.
    ladders: Query<&GlobalTransform, With<ParkourLadder>>,
) {
    let (Some(selection), Some(settings)) = (selection, settings) else {
        return;
    };
    let visibility = settings.collision_gizmo_visibility;
    if visibility == CollisionGizmoVisibility::Off {
        return;
    }
    let selected_only = visibility == CollisionGizmoVisibility::SelectedOnly;

    for (entity, controller, gt, motion) in &characters {
        if selected_only && !selection.is_selected(entity) {
            continue;
        }

        let state = motion.map(|m| m.state).unwrap_or_default();
        let color = match state {
            ParkourState::Grounded => COLOR_GROUNDED,
            ParkourState::Airborne => COLOR_AIRBORNE,
            ParkourState::Vaulting | ParkourState::Mantling => COLOR_TRAVERSAL,
            ParkourState::Hanging | ParkourState::ClimbingLadder | ParkourState::Swinging => {
                COLOR_HELD
            }
            ParkourState::WallRunning | ParkourState::WallClimbing => COLOR_WALL,
        };

        // Deliberately upright and unscaled, matching the sweep: the controller
        // casts an axis-aligned capsule, so drawing the entity's own rotation
        // here would show a shape it never uses, and would hide exactly the bug
        // where something else is tipping the character over.
        let origin = gt.translation();
        let foot = origin - Vec3::Y * controller.foot_offset;
        let radius = controller.radius;
        let half_height = (controller.height * 0.5 - radius).max(0.01);
        let center = foot + Vec3::Y * (controller.height * 0.5);
        draw_capsule(&mut gizmos, center, radius, half_height, color);

        // Where the controller believes the soles are. `foot_offset` is the
        // single most commonly wrong field, and it is invisible without this.
        let tick = radius * 0.6;
        gizmos.line(foot - Vec3::X * tick, foot + Vec3::X * tick, color);
        gizmos.line(foot - Vec3::Z * tick, foot + Vec3::Z * tick, color);

        // A plumb line from the entity origin down to the soles, so an origin
        // that is not where `foot_offset` claims is obvious at a glance.
        if controller.foot_offset.abs() > 0.001 {
            gizmos.line(origin, foot, color.with_alpha(0.4));
        }

        let Some(motion) = motion else {
            continue;
        };
        let probe = &motion.last_probe;

        // Ground contact and its normal. A normal leaning away from vertical on
        // flat floor means the probe is catching something it should not.
        if probe.grounded {
            gizmos.line(foot, foot + probe.ground_normal * 0.5, COLOR_GROUNDED);
            gizmos.circle(
                Isometry3d::new(
                    foot + Vec3::Y * 0.01,
                    Quat::from_rotation_x(std::f32::consts::FRAC_PI_2),
                ),
                radius,
                COLOR_GROUNDED,
            );
        }

        // The direction everything ahead is probed along, at the height the
        // low obstacle ray is actually cast from.
        let knee = foot + Vec3::Y * (controller.step_height * 0.75);
        let reach = controller.radius + controller.forward_reach;
        gizmos.line(
            knee,
            knee + motion.last_forward * reach,
            Color::srgb(0.8, 0.8, 0.85),
        );

        // The ledge, coloured by what the controller would do with it. This is
        // the answer to "why did it vault instead of climbing".
        if let Some(ledge) = probe.ledge {
            let ledge_color = if ledge.thin && ledge.height <= controller.vault_max_height {
                COLOR_VAULT
            } else if ledge.clear && ledge.height <= controller.mantle_max_height {
                COLOR_MANTLE
            } else if ledge.height >= controller.height * 0.55
                && ledge.height <= controller.height * 1.15
            {
                COLOR_GRAB
            } else {
                COLOR_INERT
            };
            let lip = ledge.top;

            // The surface the action would actually use, highlighted.
            // `face_normal` points back at the character, so its horizontal
            // part is the outward direction of the face and the cross product
            // with up runs along it.
            let outward = Vec3::new(ledge.face_normal.x, 0.0, ledge.face_normal.z);
            if outward.length_squared() > 1e-4 {
                let outward = outward.normalize();
                let along = outward.cross(Vec3::Y).normalize() * (controller.radius * 2.0);
                if ledge.thin {
                    // A rail: mark the top edge you clear, a narrow strip.
                    draw_face(
                        &mut gizmos,
                        lip + Vec3::Y * 0.01,
                        along,
                        -outward * 0.12,
                        ledge_color,
                    );
                } else {
                    // A platform: mark the top face you land on, running back
                    // away from the character.
                    draw_face(
                        &mut gizmos,
                        lip + Vec3::Y * 0.01 - outward * (controller.radius * 1.2),
                        along,
                        -outward * (controller.radius * 1.2),
                        ledge_color,
                    );
                }
            }

            gizmos.line(lip - Vec3::X * 0.15, lip + Vec3::X * 0.15, ledge_color);
            gizmos.line(lip - Vec3::Z * 0.15, lip + Vec3::Z * 0.15, ledge_color);
            // Its height above the feet, which is the number the whole
            // vault/mantle/grab decision turns on.
            gizmos.line(Vec3::new(lip.x, foot.y, lip.z), lip, ledge_color);
            // Outward face normal, short.
            gizmos.line(lip, lip + ledge.face_normal * 0.25, ledge_color);
            if ledge.thin {
                // Where a vault would put the character down.
                gizmos.line(
                    ledge.landing - Vec3::X * 0.12,
                    ledge.landing + Vec3::X * 0.12,
                    COLOR_VAULT,
                );
                gizmos.line(
                    ledge.landing - Vec3::Z * 0.12,
                    ledge.landing + Vec3::Z * 0.12,
                    COLOR_VAULT,
                );
            }
        }

        // Walls in reach, drawn from chest height where they are sensed, plus
        // the patch of wall a run would actually use: the line answers "is a
        // wall sensed", the patch answers "which surface".
        let chest = foot + Vec3::Y * (controller.height * 0.6);
        for (wall, runnable) in [
            (probe.wall_left, controller.wall_run),
            (probe.wall_right, controller.wall_run),
            // A wall ahead is never run along (it is what a wall *jump* comes
            // off), so it is marked as contact rather than as an opportunity.
            (probe.wall_front, false),
        ] {
            let Some(wall) = wall else { continue };
            gizmos.line(chest, chest - wall.normal * wall.distance, COLOR_WALL);

            let contact = chest - wall.normal * wall.distance;
            let along = wall.normal.cross(Vec3::Y);
            if along.length_squared() < 1e-4 {
                continue;
            }
            let color = if runnable { COLOR_WALL } else { COLOR_INERT };
            draw_face(
                &mut gizmos,
                // Lifted a hair off the surface, or the coplanar lines fight
                // the wall's own faces in the depth buffer.
                contact + wall.normal * 0.02,
                along.normalize() * (controller.height * 0.5),
                Vec3::Y * (controller.height * 0.4),
                color,
            );
        }

        // The ladder in front, marked along its full climbable height. The
        // probe only reports *that* one was found; without this a
        // `ParkourLadder` on the wrong ancestor looks identical to none at all.
        if let Some(entity) = probe.ladder {
            if let Ok(ladder) = ladders.get(entity) {
                let base = ladder.translation();
                let facing = (origin - base).with_y(0.0);
                if facing.length_squared() > 1e-4 {
                    let outward = facing.normalize();
                    draw_face(
                        &mut gizmos,
                        base + outward * 0.05,
                        outward.cross(Vec3::Y).normalize() * 0.4,
                        Vec3::Y * (controller.height * 0.75),
                        COLOR_HELD,
                    );
                }
            }
        }

        // Rope anchors within grabbing range, with the arc the character would
        // hang on, so a rope that will not catch looks different from one that
        // will.
        for (anchor_gt, anchor) in &anchors {
            let point = anchor_gt.translation();
            let reach = origin.distance(point);
            if reach > anchor.max_grab_distance {
                continue;
            }
            let color = if state == ParkourState::Swinging {
                COLOR_HELD
            } else {
                COLOR_ROPE
            };
            let tick = 0.2;
            gizmos.line(point - Vec3::X * tick, point + Vec3::X * tick, color);
            gizmos.line(point - Vec3::Y * tick, point + Vec3::Y * tick, color);
            gizmos.line(point - Vec3::Z * tick, point + Vec3::Z * tick, color);
            let rope = if anchor.rope_length > 0.0 {
                anchor.rope_length
            } else {
                reach
            };
            gizmos.line(point, origin, color.with_alpha(0.5));
            gizmos.circle(
                Isometry3d::new(point, Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
                rope,
                color.with_alpha(0.35),
            );
        }

        // The arc a traversal is following, sampled along its curve: the only
        // way to tell a mantle aiming short from one aiming through the wall.
        if let Some(t) = motion.traversal {
            // Sampled through the traversal itself, so a clip path and the
            // fallback arc are both drawn as what the character will follow.
            const STEPS: usize = 16;
            let mut previous = t.position_at(0.0);
            for i in 1..=STEPS {
                let point = t.position_at(i as f32 / STEPS as f32);
                gizmos.line(previous, point, COLOR_TRAVERSAL);
                previous = point;
            }
            gizmos.line(t.end - Vec3::X * 0.15, t.end + Vec3::X * 0.15, COLOR_TRAVERSAL);
            gizmos.line(t.end - Vec3::Z * 0.15, t.end + Vec3::Z * 0.15, COLOR_TRAVERSAL);
        }
    }
}
