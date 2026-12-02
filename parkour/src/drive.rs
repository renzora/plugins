//! The state machine: one system, one pass per character, per frame.
//!
//! Order inside the pass is fixed and matters:
//!
//! 1. **Probe** the surroundings from where the character *is*.
//! 2. **Decide** — run the state machine, which may switch state, start a
//!    traversal, or just set a velocity.
//! 3. **Move** — either warp (states that own the exact position: traversals,
//!    hangs, ladders, swings) or collide-and-slide (states that are subject to
//!    gravity and geometry: ground, air, wall runs).
//!
//! Steps 2 and 3 are separate because most of the interesting states do not
//! move by integrating a velocity at all. A mantle follows a curve, a hang is
//! pinned to a lip, a swing is pinned to a sphere around its anchor. Trying to
//! express those as forces produces a controller that is always *nearly* right
//! and never exactly right, which in a traversal system reads as the character
//! clipping the ledge they were supposed to catch.
//!
//! Everything runs on `Transform`, not on a physics engine's own pose, matching
//! what the engine's own `kinematic_slide` does: the character is
//! kinematic and the solver is not asked to move it.
//!
//! ## Why an exclusive system
//!
//! Every probe and sweep is a cast through `renzora::physics`, which reads the
//! selected backend's state out of the world. A cast takes `&World`, and an
//! ordinary system cannot hold one beside the `&mut` it needs for the
//! character. So the frame runs in three steps: each character's working state
//! is taken out of the world, the whole pass runs against a read-only world,
//! and the results go back in. Nothing between the take and the put-back reads
//! another character's motion, which is what makes taking it safe.

use bevy::ecs::system::SystemState;
use bevy::prelude::*;
use renzora::physics::ResolvedCollider;
use renzora::slide::{collide_and_slide, SweepHit};

use crate::clips;
use crate::probe::{probe, ProbeWorld, Spatial};
use crate::read_state::ParkourReadState;
use crate::state::{
    HangGrip, ParkourInput, ParkourMotion, ParkourState, PathFit, SwingLink, Traversal,
    TraversalExit, TraversalKind,
};
use crate::{
    ParkourController, ParkourEvent, ParkourEventKind, ParkourLadder, ParkourSweep,
    ParkourSwingAnchor,
};

/// How far above the ground the capsule is parked. Small enough that no
/// grounded test can miss it, large enough that a horizontal sweep never
/// starts flush against the floor.
const GROUND_SKIN: f32 = 0.01;

/// How far past the capsule's centre the ground has to drop away for a walk
/// to stop at the edge: about where the toes are, so the character stands
/// right at the lip to jump from it.
const EDGE_STOP_TOES: f32 = 0.12;
/// Seconds of travel `ParkourReadState.drop_ahead` looks ahead.
const DROP_LOOKAHEAD: f32 = 0.15;

/// Seconds after taking hold of a ledge before the stick can climb on from
/// it or let go of it.
const HANG_SETTLE_TIME: f32 = 0.3;

/// How far the feet pass above the lip, and anything climbed over beyond it,
/// on a pull-up, in metres. See `start_mantle`.
const FEET_CLEARANCE: f32 = 0.15;

/// Most upward speed a wall run starts with, in m/s.
const WALL_RUN_LIFT: f32 = 3.5;

/// Least stick (as a fraction of top speed) that counts as pushing while
/// hanging. Small: what matters on a ledge is which way, not how fast.
const HANG_STICK_DEADZONE: f32 = 0.05;

/// How far either side of the hold the lip's slope is measured, in metres:
/// about where the hands are.
const HANG_SLOPE_SPAN: f32 = 0.24;

/// The one-hand climb's length as a fraction of the clip's own.
const CLIMB_LOW_PACE: f32 = 0.75;

/// A swing anchor that passed the reach and line-of-sight tests.
struct AnchorCandidate {
    entity: Entity,
    point: Vec3,
    /// The anchor's authored rope length; `0` means "however far away it is".
    rope: f32,
}

/// The read-only world one frame of driving needs.
type DriveParams = (
    Res<'static, Time>,
    ProbeWorld<'static, 'static>,
    Query<'static, 'static, (Entity, &'static GlobalTransform, &'static ParkourSwingAnchor)>,
    Query<'static, 'static, &'static ParkourLadder>,
    // How tall a ladder is. Read from the collider rather than from a field on
    // `ParkourLadder`, so a ladder is bounded by the shape the level already
    // has and there is nothing extra to author or keep in sync.
    Query<'static, 'static, (&'static ResolvedCollider, &'static GlobalTransform)>,
    Query<
        'static,
        'static,
        (
            Entity,
            &'static ParkourController,
            &'static ParkourSweep,
            Option<&'static ChildOf>,
            Option<&'static crate::debug::ParkourDebug>,
        ),
        (With<ParkourMotion>, With<ParkourInput>, With<ParkourReadState>, With<Transform>),
    >,
    // Every character's parent, for the local/world conversion. A separate
    // query because the entity it needs is the *parent*.
    Query<'static, 'static, &'static GlobalTransform>,
);

/// Scratch reused across frames rather than reallocated.
#[derive(Default)]
pub struct DriveScratch {
    /// The per-character exclusion list.
    excluded: Vec<Entity>,
    /// The ladder subtree walk. Separate because it is filled while `excluded`
    /// still holds this character's own subtree.
    span: Vec<Entity>,
}

/// One character's working state, out of the world for the pass.
struct Taken {
    entity: Entity,
    local: Transform,
    motion: ParkourMotion,
    input: ParkourInput,
    read: ParkourReadState,
    events: Vec<ParkourEventKind>,
}

/// Everything shared by every character in one pass.
struct Frame<'a, 'w, 's> {
    dt: f32,
    /// Elapsed time, for the edge painting's mark ages.
    now: f32,
    world: &'a World,
    probe: &'a ProbeWorld<'w, 's>,
    anchors: &'a Query<'w, 's, (Entity, &'static GlobalTransform, &'static ParkourSwingAnchor)>,
    ladder_cfg: &'a Query<'w, 's, &'static ParkourLadder>,
    colliders: &'a Query<'w, 's, (&'static ResolvedCollider, &'static GlobalTransform)>,
    parents: &'a Query<'w, 's, &'static GlobalTransform>,
}

/// Advance every parkour character by one frame.
pub fn drive_parkour(
    world: &mut World,
    params: &mut SystemState<DriveParams>,
    mut scratch: Local<DriveScratch>,
) {
    // Take each character's working state out of the world.
    let ids: Vec<Entity> = match params.get(world) {
        Ok((.., characters, _)) => characters.iter().map(|c| c.0).collect(),
        Err(_) => return,
    };
    let mut taken: Vec<Taken> = Vec::with_capacity(ids.len());
    for entity in ids {
        let mut e = world.entity_mut(entity);
        let (Some(local), Some(motion), Some(input), Some(read)) = (
            e.get::<Transform>().copied(),
            e.get_mut::<ParkourMotion>().map(|mut m| std::mem::take(&mut *m)),
            e.get_mut::<ParkourInput>().map(|mut i| std::mem::take(&mut *i)),
            e.get_mut::<ParkourReadState>().map(|mut r| std::mem::take(&mut *r)),
        ) else {
            continue;
        };
        taken.push(Taken { entity, local, motion, input, read, events: Vec::new() });
    }

    // Drive them against a read-only world.
    {
        let world: &World = world;
        let Ok((time, probe_world, anchors, ladder_cfg, colliders, characters, parents)) = params.get(world)
        else {
            return;
        };
        // A long frame (asset load, editor hitch) must not be integrated in one
        // step: at 200 ms a running character would move a metre and a half
        // between sweeps, straight through a wall.
        let dt = time.delta_secs().min(0.05);
        let frame = Frame {
            dt,
            now: time.elapsed_secs(),
            world,
            probe: &probe_world,
            anchors: &anchors,
            ladder_cfg: &ladder_cfg,
            colliders: &colliders,
            parents: &parents,
        };
        let DriveScratch { excluded, span } = &mut *scratch;
        for t in &mut taken {
            if dt <= 0.0 {
                break;
            }
            let Ok((entity, controller, sweep, child_of, debug)) = characters.get(t.entity) else {
                continue;
            };
            let paint = debug.is_some_and(|d| d.draw && d.paint_edges);
            drive_one(
                &frame,
                entity,
                controller,
                sweep,
                child_of,
                paint,
                &mut t.local,
                &mut t.motion,
                &mut t.input,
                &mut t.read,
                &mut t.events,
                excluded,
                span,
            );
        }
    }

    // And put them back.
    for t in taken {
        let Ok(mut e) = world.get_entity_mut(t.entity) else { continue };
        if let Some(mut local) = e.get_mut::<Transform>() {
            local.set_if_neq(t.local);
        }
        if let Some(mut motion) = e.get_mut::<ParkourMotion>() {
            *motion = t.motion;
        }
        if let Some(mut input) = e.get_mut::<ParkourInput>() {
            *input = t.input;
        }
        if let Some(mut read) = e.get_mut::<ParkourReadState>() {
            *read = t.read;
        }
        for kind in t.events {
            world.trigger(ParkourEvent { entity: t.entity, kind });
        }
    }
}

/// One character's frame: probe, decide, move.
#[allow(clippy::too_many_arguments)]
fn drive_one(
    frame: &Frame,
    entity: Entity,
    controller: &ParkourController,
    sweep: &ParkourSweep,
    child_of: Option<&ChildOf>,
    paint: bool,
    local: &mut Transform,
    motion: &mut ParkourMotion,
    input: &mut ParkourInput,
    read: &mut ParkourReadState,
    events_out: &mut Vec<ParkourEventKind>,
    excluded: &mut Vec<Entity>,
    span_scratch: &mut Vec<Entity>,
) {
    let dt = frame.dt;
    let world = frame.probe;
    let (anchors, ladder_cfg, parents) = (frame.anchors, frame.ladder_cfg, frame.parents);
    {
        // ── Local vs world ───────────────────────────────────────────────
        //
        // Everything below is world space: the sweeps, the ray casts, the
        // ledge probes and the swing anchors are all spatial queries against a
        // physics world that knows nothing about hierarchies. But `Transform`
        // is *local* to the parent, and those two are only the same thing
        // while the character is a scene root.
        //
        // They stopped being the same the moment a character came from a scene
        // instance, which parents its contents under an instance root carrying
        // the placement. The controller then probed at the character's offset
        // from that root — for a prefab dropped at (18, 0, 6), a character
        // standing at the origin probed 18 m away — so it read the wrong
        // ground, found the wrong ledges, and drove a position that rendered
        // somewhere else entirely.
        //
        // So the loop works on a world-space scratch copy and converts back on
        // the way out. Nothing between here and the write-back needs to know.
        let to_world = child_of
            .and_then(|c| parents.get(c.parent()).ok())
            .map(|parent| parent.affine());
        let mut transform = match &to_world {
            Some(parent) => {
                let (scale, rotation, translation) =
                    (*parent * local.compute_affine()).to_scale_rotation_translation();
                Transform { translation, rotation, scale }
            }
            None => *local,
        };

        // The character must not sweep against its own body — including any
        // collider hanging off a child, which is where an imported model
        // normally keeps it.
        world.subtree_into(entity, excluded);
        let spatial = Spatial { world: frame.world, exclude: excluded.as_slice() };
        let max_slope = controller.max_slope;
        let half = controller.height * 0.5;
        let foot = transform.translation - Vec3::Y * controller.foot_offset;

        // ── Input ────────────────────────────────────────────────────────
        // One-shots become short-lived buffers; the raw flags are cleared so a
        // press that lands after this system ran survives to the next frame
        // rather than firing twice.
        if input.jump_pressed {
            motion.jump_buffer = controller.jump_buffer_time;
            input.jump_pressed = false;
        }
        if input.action_pressed {
            motion.action_buffer = controller.jump_buffer_time;
            input.action_pressed = false;
        }
        let released = std::mem::take(&mut input.release_pressed);
        // `move_dir` is consumed, not latched: the script re-states its intent
        // every frame (same contract as `move_controller`), so letting go of
        // the stick stops the character instead of running forever.
        let move_dir = std::mem::take(&mut input.move_dir);
        let sprinting = input.sprint;
        motion.last_input = move_dir;
        motion.last_sprint = sprinting;
        motion.grab_block = "";
        // Measured only on the ground, below; anywhere else it is off.
        motion.balancing = false;
        motion.drop_ahead = false;

        let move_h = Vec3::new(move_dir.x, 0.0, move_dir.z);
        let move_len = move_h.length().min(1.0);
        let wish = move_h.normalize_or_zero();
        // Derived from the controller's own facing rather than read off the
        // transform: with a `facing_offset` the transform is deliberately
        // rotated away from the direction the character is logically facing,
        // and probing along the model's nose would then look backwards.
        let facing_dir = Vec3::new(-motion.facing.sin(), 0.0, -motion.facing.cos());
        let forward = if move_len > 0.05 { wish } else { facing_dir };

        motion.state_time += dt;
        motion.jump_buffer = (motion.jump_buffer - dt).max(0.0);
        motion.action_buffer = (motion.action_buffer - dt).max(0.0);
        motion.coyote = (motion.coyote - dt).max(0.0);
        motion.wall_cooldown = (motion.wall_cooldown - dt).max(0.0);
        motion.grab_cooldown = (motion.grab_cooldown - dt).max(0.0);
        motion.climb_cooldown = (motion.climb_cooldown - dt).max(0.0);
        // Free to start a move: not just up from a hang.
        let can_move = motion.climb_cooldown <= 0.0;

        motion.room_trace.clear();
        let p = probe(&spatial, world, controller, &sweep.0, foot, forward, &mut motion.room_trace);
        motion.last_probe = p.clone();
        motion.last_forward = forward;
        if paint {
            motion.paint.scan(&spatial, controller, foot, frame.now);
        } else {
            motion.paint.marks.clear();
        }
        let jump_speed = (2.0 * controller.gravity.abs() * controller.jump_height).sqrt();
        let target_speed = if sprinting {
            controller.run_speed
        } else {
            controller.walk_speed
        } * move_len;

        // Set by the states that place the character exactly; when it stays
        // `None` the move goes through collide-and-slide instead.
        let mut warp: Option<Vec3> = None;
        // Direction to turn toward this frame, if the state has an opinion.
        let mut face: Option<Vec3> = None;
        // Wall normal + measured distance a wall run wants held after the move.
        let mut wall_hold: Option<(Vec3, f32)> = None;
        let mut events: Vec<ParkourEventKind> = Vec::new();

        match motion.state {
            // ── On the ground ────────────────────────────────────────────
            ParkourState::Grounded => {
                // Touching down re-arms the wall run and the run up a wall.
                motion.wall_used = false;
                motion.climb_used = false;
                // Narrow footing (a beam, a post top, a small block) slows
                // the character to a careful pace, running or not, so the
                // stick held forward walks along a plank instead of off it.
                motion.balancing = controller.balance_width > 0.0
                    && move_len > 0.05
                    && crate::probe::footing_width(&spatial, foot, wish) < controller.balance_width;
                let target_speed = if motion.balancing {
                    target_speed.min(controller.balance_speed)
                } else {
                    target_speed
                };
                let want = wish * target_speed;
                let flat = Vec3::new(motion.velocity.x, 0.0, motion.velocity.z);
                let moved = approach(flat, want, controller.acceleration * dt);
                motion.velocity.x = moved.x;
                motion.velocity.z = moved.z;
                // No vertical motion at all while grounded — the ground snap
                // after the slide is what keeps the soles on the surface.
                //
                // Pressing down with a constant bias instead (the obvious
                // alternative) breaks in two ways at once: the slide preserves
                // the *magnitude* of a clipped move, so the downward part is
                // converted into forward speed and the character walks ~12%
                // too fast; and the capsule sinks a skin-width per frame until
                // it is embedded far enough that the contact normal comes back
                // sideways, at which point the slide projects out all forward
                // motion and the character stops dead in open ground.
                motion.velocity.y = 0.0;
                if move_len > 0.05 {
                    face = Some(wish);
                }

                let want_traverse = can_move && (controller.auto_traverse || motion.action_buffer > 0.0);
                if let Some(ledge) = p.ledge.filter(|_| want_traverse && move_len > 0.1) {
                    // A vault goes only where it can land: a floor with room
                    // to stand and nothing in the way over the top. Failing
                    // that, the same obstacle may still be climbed onto.
                    let vault = (ledge.thin && ledge.height <= controller.vault_max_height)
                        .then(|| plan_vault(controller, &spatial, &transform, &ledge, forward, &mut motion.room_trace))
                        .flatten();
                    if let Some(plan) = vault {
                        start_vault(motion, controller, &transform, &ledge, forward, plan);
                        motion.action_buffer = 0.0;
                        events.push(ParkourEventKind::VaultStart);
                    } else if ledge.height <= controller.mantle_max_height && ledge.clear {
                        start_mantle(
                            motion,
                            controller,
                            &spatial,
                            &transform,
                            &ledge,
                            TraversalExit::Free,
                            true,
                        );
                        motion.action_buffer = 0.0;
                        events.push(ParkourEventKind::MantleStart);
                    }
                }

                // Walking toward a drop stops at the edge instead of stepping
                // off it; a jump from there carries on at the walk's speed.
                // Running off is left alone: it jumps clear, which is what a
                // runner at speed means.
                //
                // Judged by what the stick asks for, not the speed the body
                // still has: coming out of a roll at a run with the stick at a
                // walk (or let go) stops at the edge too, where a roll used to
                // carry the character off a small landing. The way checked is
                // the way the body is moving, so a slide with the stick let go
                // is caught as well as a walk.
                let flat_v = Vec3::new(motion.velocity.x, 0.0, motion.velocity.z);
                let ground_speed = flat_v.length();
                let walking = !sprinting && target_speed <= controller.edge_stop_max_speed;
                let heading = if ground_speed > 0.3 { flat_v / ground_speed } else { wish };
                let at_edge = motion.state == ParkourState::Grounded
                    && controller.edge_stop
                    && walking
                    && heading != Vec3::ZERO
                    && crate::probe::drop_ahead(
                        &spatial,
                        controller,
                        foot,
                        heading,
                        EDGE_STOP_TOES + ground_speed * dt,
                    );
                // Told to the script whatever the gait, looking further at
                // speed, so a roll can be cut short before it carries off.
                motion.drop_ahead = heading != Vec3::ZERO
                    && crate::probe::drop_ahead(
                        &spatial,
                        controller,
                        foot,
                        heading,
                        EDGE_STOP_TOES + ground_speed * DROP_LOOKAHEAD,
                    );
                if at_edge {
                    let into = motion.velocity.dot(heading).max(0.0);
                    motion.velocity -= heading * into;
                    motion.edge_hold += dt;
                } else {
                    motion.edge_hold = 0.0;
                }

                // Holding the stick toward the drop for a moment at the edge,
                // or pressing action at one, climbs down into a hang from it.
                // Climbing down the moment a walk reached the edge took the
                // character over every edge the player meant to jump from.
                if motion.state == ParkourState::Grounded
                    && controller.climb_down
                    && move_len > 0.1
                    && motion.grab_cooldown <= 0.0
                    && motion.jump_buffer <= 0.0
                    && can_move
                {
                    let deliberate = motion.action_buffer > 0.0
                        || if controller.edge_stop {
                            at_edge && motion.edge_hold >= controller.climb_down_delay
                        } else {
                            !sprinting && ground_speed <= controller.climb_down_max_speed
                        };
                    let edge = deliberate
                        .then(|| {
                            crate::probe::edge_ahead(
                                &spatial,
                                controller,
                                foot,
                                wish,
                                controller.climb_down_min_drop,
                            )
                        })
                        .flatten();
                    if let Some(edge) = edge {
                        start_climb_down(motion, controller, &transform, edge);
                        motion.action_buffer = 0.0;
                        events.push(ParkourEventKind::ClimbDown);
                    }
                }

                if motion.state == ParkourState::Grounded && motion.grab_cooldown <= 0.0 && can_move {
                    if let Some(ladder) = p.ladder {
                        let cfg = ladder_cfg.get(ladder).copied().unwrap_or_default();
                        let wants =
                            motion.action_buffer > 0.0 || (cfg.auto_attach && move_len > 0.1);
                        if wants {
                            mount_ladder(motion, ladder, &p, foot);
                            motion.action_buffer = 0.0;
                            events.push(ParkourEventKind::LadderMount);
                        }
                    }
                }

                // Jump pressed right at a wall while moving into it: run up it
                // instead of hopping against it.
                let climb_wall = (motion.state == ParkourState::Grounded
                    && motion.jump_buffer > 0.0
                    && can_move)
                    .then(|| climbable_wall(controller, motion, &p, wish, move_len))
                    .flatten();
                if let Some(n) = climb_wall {
                    start_wall_climb(controller, motion, n);
                    events.push(ParkourEventKind::WallClimbStart);
                } else if motion.state == ParkourState::Grounded && motion.jump_buffer > 0.0 && can_move {
                    // Held at an edge, the walk's speed was taken away; give
                    // it back so the jump goes out over the gap.
                    if at_edge {
                        let out = wish * target_speed;
                        motion.velocity.x = out.x;
                        motion.velocity.z = out.z;
                    }
                    motion.velocity.y = jump_speed;
                    motion.jump_buffer = 0.0;
                    motion.coyote = 0.0;
                    motion.enter(ParkourState::Airborne);
                    events.push(ParkourEventKind::Jump);
                } else if motion.state == ParkourState::Grounded && !p.grounded {
                    motion.coyote = controller.coyote_time;
                    motion.enter(ParkourState::Airborne);
                }
            }

            // ── In the air ───────────────────────────────────────────────
            ParkourState::Airborne => {
                motion.velocity.y =
                    (motion.velocity.y + controller.gravity * dt).max(controller.terminal_velocity);
                let want = wish * target_speed;
                let flat = Vec3::new(motion.velocity.x, 0.0, motion.velocity.z);
                let moved = approach(
                    flat,
                    want,
                    controller.acceleration * controller.air_control * dt,
                );
                motion.velocity.x = moved.x;
                motion.velocity.z = moved.z;
                if move_len > 0.05 {
                    face = Some(wish);
                }

                // A wall jump beats every other use of the button: it is the
                // one the player pressed *at* a wall, and falling back to a
                // coyote jump there would silently do nothing.
                let wall = p
                    .wall_front
                    .or(p.wall_left)
                    .or(p.wall_right)
                    .map(|w| w.normal)
                    .filter(|_| controller.wall_run && motion.wall_cooldown <= 0.0);
                // Moving *into* the wall ahead, a jump runs up it (once per
                // ground touch); any other wall contact is a wall jump.
                let climb_wall = (motion.jump_buffer > 0.0 && !p.grounded)
                    .then(|| climbable_wall(controller, motion, &p, wish, move_len))
                    .flatten();
                if let Some(n) = climb_wall {
                    start_wall_climb(controller, motion, n);
                    events.push(ParkourEventKind::WallClimbStart);
                } else if let (Some(n), true) = (wall, motion.jump_buffer > 0.0 && !p.grounded) {
                    motion.velocity =
                        n * controller.wall_jump_away + Vec3::Y * controller.wall_jump_up;
                    motion.jump_buffer = 0.0;
                    motion.wall_cooldown = 0.25;
                    motion.state_time = 0.0;
                    face = Some(-n);
                    events.push(ParkourEventKind::WallJump);
                } else if motion.jump_buffer > 0.0 && motion.coyote > 0.0 {
                    motion.velocity.y = jump_speed;
                    motion.jump_buffer = 0.0;
                    motion.coyote = 0.0;
                    events.push(ParkourEventKind::Jump);
                }

                // Grabbing a swing anchor, then a ledge, then a wall run:
                // most specific opportunity first, so a bar hanging in front
                // of a wall is grabbed rather than run past.
                if controller.swing && motion.action_buffer > 0.0 && motion.grab_cooldown <= 0.0 {
                    let head = foot + Vec3::Y * (controller.height * 0.9);
                    if let Some(a) = nearest_anchor(anchors, &spatial, head, forward) {
                        let rope = if a.rope > 0.0 {
                            a.rope
                        } else {
                            (head - a.point).length().max(0.5)
                        };
                        motion.swing = Some(SwingLink {
                            anchor: a.entity,
                            length: rope,
                        });
                        motion.action_buffer = 0.0;
                        motion.enter(ParkourState::Swinging);
                        events.push(ParkourEventKind::SwingGrab);
                    }
                }

                if motion.state == ParkourState::Airborne {
                    if let Some(ledge) = p.ledge {
                        let hand_low = controller.height * 0.55;
                        let hand_high = controller.height * 1.15;
                        let in_reach = ledge.height >= hand_low && ledge.height <= hand_high;
                        // Reaching for it: steering, pressing action, or
                        // simply jumping at a wall right in front. Without
                        // the last, a jump straight up beside a tall block
                        // with the stick at rest went past the lip.
                        let reaching = move_len > 0.1
                            || motion.action_buffer > 0.0
                            || p.wall_front.is_some();
                        let grabbing = controller.ledge_grab
                            && motion.grab_cooldown <= 0.0
                            && motion.velocity.y < 1.0
                            && reaching
                            && ledge.grip;
                        // Why a ledge in reach was not grabbed, for the
                        // recorder: the question "why didn't it grab" is
                        // otherwise answered by reading this code.
                        motion.grab_block = if !in_reach {
                            if ledge.height < hand_low { "below_hands" } else { "above_reach" }
                        } else if !controller.ledge_grab {
                            "grab_off"
                        } else if motion.grab_cooldown > 0.0 {
                            "cooldown"
                        } else if motion.velocity.y >= 1.0 {
                            "rising"
                        } else if !reaching {
                            "not_reaching"
                        } else if !ledge.grip {
                            "no_hold"
                        } else {
                            ""
                        };
                        // Too low to hang from (the feet would be on the
                        // floor): climb straight on if there is somewhere to
                        // land, otherwise leave it.
                        let low = in_reach
                            && grabbing
                            && crate::probe::hang_touches_floor(&spatial, controller, ledge.top, ledge.face_normal);
                        if low {
                            if ledge.clear && ledge.height <= controller.mantle_max_height {
                                start_mantle(motion, controller, &spatial, &transform, &ledge, TraversalExit::Free, false);
                                motion.action_buffer = 0.0;
                                events.push(ParkourEventKind::MantleStart);
                            } else {
                                motion.grab_block = "feet_on_floor";
                            }
                        } else if in_reach && grabbing {
                            motion.hang = Some(HangGrip::new(ledge.top, ledge.face_normal));
                            motion.velocity = Vec3::ZERO;
                            motion.action_buffer = 0.0;
                            motion.enter(ParkourState::Hanging);
                            events.push(ParkourEventKind::Grab);
                        } else if motion.action_buffer > 0.0
                            && ledge.height <= controller.mantle_max_height
                            && ledge.clear
                        {
                            start_mantle(
                                motion,
                                controller,
                                &spatial,
                                &transform,
                                &ledge,
                                TraversalExit::Free,
                                false,
                            );
                            motion.action_buffer = 0.0;
                            events.push(ParkourEventKind::MantleStart);
                        }
                    }
                }

                if motion.state == ParkourState::Airborne && motion.grab_cooldown <= 0.0 {
                    if let Some(ladder) = p.ladder {
                        let cfg = ladder_cfg.get(ladder).copied().unwrap_or_default();
                        if motion.action_buffer > 0.0 || cfg.auto_attach {
                            mount_ladder(motion, ladder, &p, foot);
                            motion.action_buffer = 0.0;
                            events.push(ParkourEventKind::LadderMount);
                        }
                    }
                }

                if motion.state == ParkourState::Airborne {
                    let side = p.wall_left.or(p.wall_right);
                    let fast_enough = Vec3::new(motion.velocity.x, 0.0, motion.velocity.z).length()
                        > controller.walk_speed * 0.8;
                    if controller.wall_run
                        && motion.wall_cooldown <= 0.0
                        && !p.grounded
                        && fast_enough
                        && move_len > 0.1
                    {
                        if let Some(w) = side {
                            // One run per wall per ground touch — but a wall
                            // facing a different way is a fresh opportunity, so
                            // a corridor can still be zig-zagged up.
                            let same_wall =
                                motion.wall_used && w.normal.dot(motion.wall_normal) > 0.7;
                            if !same_wall {
                                motion.wall_normal = w.normal;
                                motion.wall_used = true;
                                // Shed most of the jump's climb. Carrying it in
                                // makes the run gain ~8 m over its lifetime,
                                // which both reads wrong and takes the
                                // character clean off the top of any ordinary
                                // wall a second in.
                                // Some of it, though: capped at 1.5 m/s, a
                                // run started at take-off skimmed the street
                                // half a metre up. This carries it about 2 m
                                // up the wall over the run.
                                motion.velocity.y = motion.velocity.y.min(WALL_RUN_LIFT);
                                motion.enter(ParkourState::WallRunning);
                                events.push(ParkourEventKind::WallRunStart);
                            }
                        }
                    }
                }

                if motion.state == ParkourState::Airborne && p.grounded && motion.velocity.y <= 0.0 {
                    motion.velocity.y = 0.0;
                    motion.enter(ParkourState::Grounded);
                    events.push(ParkourEventKind::Land);
                }
            }

            // ── Vault / mantle ───────────────────────────────────────────
            ParkourState::Vaulting | ParkourState::Mantling => {
                let corner = motion.corner;
                if let Some(t) = motion.traversal.as_mut() {
                    t.elapsed += dt;
                    warp = Some(t.sample());
                    let kind = t.kind;
                    let progress = t.progress();
                    // Climbing down, the character turns round to face the
                    // wall it is lowering itself against.
                    let onto_hang = matches!(
                        kind,
                        TraversalKind::ClimbDown
                            | TraversalKind::HopUp
                            | TraversalKind::HopDown
                            | TraversalKind::Corner
                            | TraversalKind::Leap
                    );
                    if onto_hang {
                        if let Some(grip) = motion.hang {
                            face = Some(-grip.wall_normal);
                        }
                    }
                    // Round a corner the body turns with the swing, from
                    // facing the old wall to facing the new one.
                    if let (TraversalKind::Corner, Some(c)) = (kind, corner) {
                        let s = progress * progress * (3.0 - 2.0 * progress);
                        // Round the end of a thin wall the two walls face
                        // opposite ways: the body faces the end it swings
                        // round instead.
                        let dir = if c.from_normal.dot(c.to_normal) < -0.5 {
                            warp.map_or(Vec3::ZERO, |at| (c.pivot - at).with_y(0.0))
                        } else {
                            (-c.from_normal).lerp(-c.to_normal, s).with_y(0.0)
                        };
                        if dir.length_squared() > 1e-4 {
                            face = Some(dir.normalize());
                        }
                    }
                    if t.finished() {
                        let (exit, exit_velocity) = (t.exit, t.exit_velocity);
                        let ending = motion.state;
                        motion.traversal = None;
                        motion.velocity = exit_velocity;
                        // Forget the traversal clip, so the next vault plays
                        // its clip again even when no locomotion clip has
                        // played in between to change it.
                        motion.last_clip.clear();
                        events.push(if onto_hang {
                            ParkourEventKind::Grab
                        } else if ending == ParkourState::Vaulting {
                            ParkourEventKind::VaultEnd
                        } else {
                            ParkourEventKind::MantleEnd
                        });
                        match exit {
                            TraversalExit::Free => motion.enter(ParkourState::Airborne),
                            TraversalExit::Hang => motion.enter(ParkourState::Hanging),
                        }
                        // A hop's stick is held on purpose, so holding it
                        // carries on down (or up) the wall, ledge to ledge.
                        // After a climb down it is the walk that led there,
                        // and still has to come back to centre first.
                        if matches!(
                            kind,
                            TraversalKind::HopUp | TraversalKind::HopDown | TraversalKind::Corner | TraversalKind::Leap
                        ) {
                            motion.hang_armed = true;
                        }
                        // Onto a new wall, the stick still points the way it
                        // did on the old one. See `ParkourMotion::stick_latched`.
                        if matches!(kind, TraversalKind::Corner | TraversalKind::Leap) {
                            motion.stick_latched = true;
                        }
                        // The hands are where the corner left them.
                        if let Some(c) = motion.corner.take() {
                            motion.hang_hands =
                                Some(crate::state::HangHands { hold: c.to_hands, reaching: None });
                        }
                    }
                } else {
                    // Nothing to play (the traversal was cleared out from
                    // under us, e.g. by a script resetting the component).
                    motion.enter(ParkourState::Airborne);
                }
            }

            // ── Hanging from a lip ───────────────────────────────────────
            ParkourState::Hanging => 'hang: {
                let Some(mut grip) = motion.hang else {
                    motion.enter(ParkourState::Airborne);
                    return;
                };
                motion.velocity = Vec3::ZERO;
                face = Some(-grip.wall_normal);

                // Shimmy, but only onto lip that is actually there: the two
                // probes below are what stop the character sliding off the end
                // of a balcony into thin air, still in the hang pose.
                let tangent = grip.wall_normal.cross(Vec3::Y).normalize_or_zero();
                // The lip's slope under the hands, from its height a hand's
                // spread either side. Where one side has no lip (the end of
                // a ledge) the last slope is kept.
                let lip_at = |at: Vec3| {
                    spatial
                        .ray(at + Vec3::Y * 0.4, Dir3::NEG_Y, 0.8)
                        .filter(|h| h.distance > 1e-3 && h.normal.y >= 0.5)
                        .map(|h| at.y + 0.4 - h.distance)
                };
                if let (Some(a), Some(b)) = (
                    lip_at(grip.point + tangent * HANG_SLOPE_SPAN),
                    lip_at(grip.point - tangent * HANG_SLOPE_SPAN),
                ) {
                    grip.slope = ((a - b) / (2.0 * HANG_SLOPE_SPAN)).clamp(-1.5, 1.5);
                    motion.hang = Some(grip);
                }
                // By direction, like the climb and drop below.
                let lateral = if move_len > HANG_STICK_DEADZONE {
                    move_h.normalize_or_zero().dot(tangent)
                } else {
                    0.0
                };
                if lateral.abs() <= 0.4 {
                    motion.edge_push = 0.0;
                }
                // Action with the stick to one side: jump to a hold that way,
                // on this wall or another (across an alley, round a gap),
                // rather than go round a corner or climb.
                if motion.action_buffer > 0.0 && lateral.abs() > 0.5 && tangent != Vec3::ZERO {
                    let target = crate::probe::leap_to_hold(
                        &spatial,
                        controller,
                        grip.point,
                        grip.wall_normal,
                        tangent * lateral.signum(),
                    );
                    if let Some((hold, new_normal)) = target {
                        motion.action_buffer = 0.0;
                        motion.jump_buffer = 0.0;
                        motion.edge_push = 0.0;
                        start_leap(motion, controller, &transform, HangGrip::new(hold, new_normal));
                        events.push(ParkourEventKind::Leap);
                        break 'hang;
                    }
                }
                if lateral.abs() > 0.4 && tangent != Vec3::ZERO {
                    let step = tangent * lateral.signum() * controller.hang_shimmy_speed * dt;
                    let mut probe_at = grip.point + step;
                    // The lip's height where the hands move to. Followed, not
                    // held: along a sloped edge (the side of an awning, a
                    // stepped coping) the hands go up or down with it, where
                    // keeping the grab's height ran them off it within a
                    // hand's width.
                    let lip = spatial
                        .ray(probe_at + Vec3::Y * 0.4, Dir3::NEG_Y, 0.8)
                        .filter(|h| h.distance > 1e-3 && h.normal.y >= 0.5)
                        .map(|h| probe_at.y + 0.4 - h.distance);
                    let lip_ok = lip.is_some();
                    if let Some(y) = lip {
                        probe_at.y = y;
                    }
                    // The wall below, re-read there, so a hang follows a
                    // curved or angled wall round instead of drifting off it.
                    let wall = Dir3::new(-grip.wall_normal).ok().and_then(|d| {
                        spatial.ray(probe_at + grip.wall_normal * 0.5 - Vec3::Y * 0.3, d, 0.9)
                    });
                    let wall_ok = wall.is_some();
                    let normal = wall
                        .map(|w| w.normal.with_y(0.0).normalize_or_zero())
                        .filter(|n| n.dot(grip.wall_normal) > 0.7)
                        .unwrap_or(grip.wall_normal);
                    // And room for the body there, so a shimmy stops at a
                    // drainpipe or a balcony instead of sliding into it.
                    let body_ok = lip_ok
                        && wall_ok
                        && crate::probe::room_to_hang(&spatial, controller, probe_at, normal);
                    if body_ok {
                        // A hang moves by warping, so this velocity drives
                        // nothing — it exists so the read-state mirror and the
                        // animation driver can tell a shimmy from a still hang.
                        motion.velocity = (probe_at - grip.point) / dt;
                        grip.point = probe_at;
                        grip.wall_normal = normal;
                        motion.hang = Some(grip);
                        motion.edge_push = 0.0;
                    } else if let Some((hold, new_normal, pivot)) = crate::probe::corner_ahead(
                        &spatial,
                        controller,
                        grip.point,
                        grip.wall_normal,
                        tangent * lateral.signum(),
                    ) {
                        // The ledge carries on round a corner: go round with it.
                        start_corner(
                            motion,
                            controller,
                            &transform,
                            grip,
                            HangGrip::new(hold, new_normal),
                            tangent * lateral.signum(),
                            pivot,
                        );
                        events.push(ParkourEventKind::Corner);
                        break 'hang;
                    } else {
                        // The end of the ledge. Still pushing that way a
                        // moment later, with another ledge across the gap:
                        // leap to it. The moment is so sliding up to the end
                        // stops there first rather than flying off it.
                        motion.edge_push += dt;
                        let ready = motion.edge_push >= LEAP_PUSH_TIME && motion.state_time > HANG_SETTLE_TIME;
                        let target = ready
                            .then(|| {
                                crate::probe::leap_target(
                                    &spatial,
                                    controller,
                                    grip.point,
                                    grip.wall_normal,
                                    tangent * lateral.signum(),
                                )
                            })
                            .flatten();
                        if let Some((hold, new_normal)) = target {
                            motion.edge_push = 0.0;
                            start_leap(motion, controller, &transform, HangGrip::new(hold, new_normal));
                            events.push(ParkourEventKind::Leap);
                            break 'hang;
                        }
                    }
                }

                // How much lip there is either side of the hands, for where
                // each hand can go (see `ParkourMotion::lip_room`).
                let side_room = |dir: Vec3| {
                    let mut r = 0.0;
                    while r < LIP_ROOM_MAX {
                        let next = r + LIP_ROOM_STEP;
                        match lip_at(grip.point + dir * next) {
                            Some(y) if (y - grip.point.y).abs() < 0.25 => r = next,
                            _ => break,
                        }
                    }
                    r
                };
                motion.lip_room = [side_room(tangent), side_room(-tangent)];

                // Pinned pose: hands on the lip, body hanging below it and set
                // back from the wall (see `probe::hang_foot`).
                let hang_foot = crate::probe::hang_foot(controller, grip.point, grip.wall_normal);
                warp = Some(hang_foot + Vec3::Y * controller.foot_offset);
                // Feet on the wall, if there is wall under the hang.
                motion.brace = crate::probe::brace_points(&spatial, controller, grip.point, grip.wall_normal);

                // Up only onto a top with room to stand: hanging from a
                // window sill or under a balcony, pulling up would put the
                // character inside the wall above. The hang holds instead,
                // and the recorder says which part had no room.
                let room = crate::probe::find_landing(
                    &spatial,
                    controller,
                    grip.point,
                    grip.wall_normal,
                    &mut motion.room_trace,
                );
                let room_on_top = room.is_ok();
                // The stick pushed at the wall climbs and pulled away from it
                // drops, judged against the wall itself. Judged against the
                // way the character faced, it read backwards for the moment
                // after a grab while the body was still turning to the wall,
                // and let go of holds it had only just caught. A script's
                // explicit up/down (`move_dir.y`) still counts.
                // By the stick's direction, not how far it is pushed: a
                // script that scales its input to a walking pace (full stick
                // as a third of top speed) could otherwise never climb on or
                // let go with the stick at all.
                let pushed = move_len > HANG_STICK_DEADZONE;
                let into_wall = if pushed {
                    move_h.normalize_or_zero().dot(-grip.wall_normal.with_y(0.0).normalize_or_zero())
                } else {
                    0.0
                };
                let up = move_dir.y.max(into_wall);
                let down = (-move_dir.y).max(-into_wall);
                // The push that carried the character into the grab is not a
                // request to climb on or let go: the stick only counts once
                // the hang has settled.
                let settled = motion.state_time > HANG_SETTLE_TIME;
                // Letting go with the stick needs the stick to have come back
                // to centre since the hang began. Climbing down, the stick is
                // still held the way the character walked, which is away from
                // the wall, and it dropped them the moment the hang settled.
                if !pushed {
                    motion.hang_armed = true;
                    motion.stick_latched = false;
                }
                let stick = settled && !motion.stick_latched;
                let wants_up = motion.action_buffer > 0.0 || motion.jump_buffer > 0.0 || (stick && up > 0.5);
                let climb = room_on_top && wants_up;
                if let (true, Err(why)) = (wants_up, room) {
                    motion.grab_block = why;
                }
                let wants_down = stick && motion.hang_armed && down > 0.6;
                // Nowhere to climb onto, but another hold above: reach up to
                // it. Pulling away with one below: lower to it rather than
                // letting go. This is what climbs a wall of ledges.
                let hop = if climb || released {
                    None
                } else if wants_up || wants_down {
                    // Straight up (or down) first, then diagonally to either
                    // side: a window sill off to one side is still within an
                    // arm's reach, and looking only straight up left the
                    // character stuck on a ledge with a sill half a metre over.
                    let (up_hop, reach) = if wants_up { (true, HOP_REACH_UP) } else { (false, HOP_REACH_DOWN) };
                    let along = grip.wall_normal.cross(Vec3::Y).normalize_or_zero();
                    // The reach is a straight-line distance from the hand, so
                    // a hold off to the side has to be that much nearer in
                    // height: sideways and up never both reach their limit.
                    HOP_SIDE_OFFSETS.iter().find_map(|off| {
                        let from = grip.point + along * *off;
                        let reach = (reach * reach - off * off).max(0.0).sqrt();
                        crate::probe::next_hold(&spatial, controller, from, grip.wall_normal, up_hop, reach)
                    })
                } else {
                    None
                };
                // Nothing above to reach for and no floor beyond: stand on
                // the ledge itself, back to the wall.
                let stand = (wants_up && !climb && hop.is_none() && !released)
                    .then(|| crate::probe::ledge_stand(&spatial, controller, grip.point, grip.wall_normal))
                    .flatten();
                let climb = climb || stand.is_some();
                let drop = hop.is_none() && (released || wants_down);
                if let Some(hold) = hop {
                    start_hop(motion, controller, &transform, HangGrip::new(hold, grip.wall_normal));
                    motion.action_buffer = 0.0;
                    motion.jump_buffer = 0.0;
                    events.push(ParkourEventKind::Hop);
                } else if climb {
                    let ledge = crate::probe::Ledge {
                        top: grip.point,
                        height: grip.point.y - transform.translation.y + controller.foot_offset,
                        face_normal: grip.wall_normal,
                        clear: true,
                        climb_to: room.ok().or(stand),
                        room: "",
                        grip: true,
                        thin: false,
                        landing: grip.point,
                    };
                    start_mantle(
                        motion,
                        controller,
                        &spatial,
                        &transform,
                        &ledge,
                        TraversalExit::Free,
                        false,
                    );
                    motion.action_buffer = 0.0;
                    motion.jump_buffer = 0.0;
                    motion.hang = None;
                    // No new move until the climb is over and the character
                    // has stood a moment.
                    motion.climb_cooldown =
                        motion.traversal.map_or(0.0, |t| t.duration) + CLIMB_UP_COOLDOWN;
                    events.push(ParkourEventKind::MantleStart);
                } else if drop {
                    motion.hang = None;
                    motion.grab_cooldown = 0.35;
                    motion.enter(ParkourState::Airborne);
                    events.push(ParkourEventKind::Release);
                }
            }

            // ── Ladder ───────────────────────────────────────────────────
            ParkourState::ClimbingLadder => {
                let (Some(ladder), Some(grip)) = (motion.ladder, motion.ladder_grip) else {
                    motion.ladder = None;
                    motion.ladder_grip = None;
                    motion.enter(ParkourState::Airborne);
                    return;
                };
                let cfg = ladder_cfg.get(ladder).copied().unwrap_or_default();
                motion.velocity = Vec3::ZERO;
                face = Some(-grip.wall_normal);

                let up = move_dir.y.clamp(-1.0, 1.0);
                let mut climbed_y = transform.translation.y
                    + up * controller.climb_speed * cfg.climb_speed_scale * dt;

                // A ladder is a finite object, so the climb is bounded by the
                // ladder's own collider and by nothing else. The obvious
                // alternative — ride the axis and let the ground probe catch
                // the bottom — is what this used to do, and it dropped the
                // character clean through the world: a warp does no collision
                // at all (see the `match warp` below), the probe's grounded
                // shape cast sets `ignore_origin_penetration`, and one 0.037 m
                // climb step is enough to put the capsule from *above* a thin
                // floor slab to *penetrating* it. From that frame on the probe
                // reports no ground, the guard never fires again, and the
                // descent is unbounded. Measured: 63 m below a 12 mm ground
                // plane, still in `ClimbingLadder`, still holding the stick.
                //
                // Bounding by the ladder removes the dependency on finding a
                // floor at all, which is also the right answer for a ladder
                // over a gap, a hatch, or water.
                let span = ladder_span(ladder, world, frame.colliders, span_scratch);
                let mut ran_out_below = false;
                if let Some((bottom, top)) = span {
                    // Bounds are on the *foot*, which is where the AABB's
                    // bottom face and the character's soles have to meet.
                    let lowest = bottom + controller.foot_offset;
                    let highest = top + controller.foot_offset;
                    if climbed_y <= lowest {
                        climbed_y = lowest;
                        ran_out_below = true;
                    }
                    climbed_y = climbed_y.min(highest);
                }

                // XZ is held at the grip: a ladder is a rail, and letting the
                // stick push the character sideways off it mid-climb is the
                // single most common way ladder controllers feel broken.
                warp = Some(Vec3::new(grip.point.x, climbed_y, grip.point.z));

                let leaving = released || motion.jump_buffer > 0.0;
                let top_out = p.ledge.filter(|l| {
                    cfg.exit_at_top && up > 0.3 && l.clear && l.height <= controller.mantle_max_height
                });
                if let Some(ledge) = top_out {
                    start_mantle(
                        motion,
                        controller,
                        &spatial,
                        &transform,
                        &ledge,
                        TraversalExit::Free,
                        false,
                    );
                    motion.ladder = None;
                    motion.ladder_grip = None;
                    events.push(ParkourEventKind::LadderDismount);
                    events.push(ParkourEventKind::MantleStart);
                } else if leaving {
                    // Stepping off pushes away from the ladder; jumping off
                    // adds height on top of that.
                    let lift = if motion.jump_buffer > 0.0 {
                        jump_speed * 0.5
                    } else {
                        0.0
                    };
                    motion.velocity = grip.wall_normal * 2.5 + Vec3::Y * lift;
                    motion.jump_buffer = 0.0;
                    motion.ladder = None;
                    motion.ladder_grip = None;
                    motion.grab_cooldown = 0.3;
                    motion.enter(ParkourState::Airborne);
                    events.push(ParkourEventKind::LadderDismount);
                } else if (p.grounded || ran_out_below) && up < -0.05 {
                    motion.ladder = None;
                    motion.ladder_grip = None;
                    // Without this the step off the bottom rung is undone on
                    // the very next frame: `auto_attach` re-grabs the ladder
                    // the character is still standing against while the stick
                    // is still pushed down. The cooldown was already written
                    // by the jump-off branch above and simply never read.
                    motion.grab_cooldown = 0.3;
                    motion.enter(if p.grounded {
                        ParkourState::Grounded
                    } else {
                        ParkourState::Airborne
                    });
                    events.push(ParkourEventKind::LadderDismount);
                }
            }

            // ── Wall run ─────────────────────────────────────────────────
            ParkourState::WallRunning => {
                // Confirm the wall is still beside us, and re-read its normal
                // so the run follows a curved wall instead of drifting off it.
                let still = [p.wall_left, p.wall_right]
                    .into_iter()
                    .flatten()
                    .find(|w| w.normal.dot(motion.wall_normal) > 0.6);
                let expired = motion.state_time > controller.wall_run_duration;
                if let (Some(w), false, false) = (still, expired, p.grounded) {
                    let n = w.normal;
                    motion.wall_normal = n;
                    let tangent = n.cross(Vec3::Y).normalize_or_zero();
                    let along = if motion.velocity.dot(tangent) >= 0.0 {
                        tangent
                    } else {
                        -tangent
                    };
                    let rise = motion.velocity.y + controller.wall_run_gravity * dt;
                    motion.velocity = along * controller.wall_run_speed + Vec3::Y * rise;
                    face = Some(along);
                    // Contact is held by correcting the *position* after the
                    // move, not by adding inward velocity. An inward push has
                    // nowhere to go: the slide stops it a skin-width short of
                    // the surface every frame, so the capsule creeps deeper
                    // into the wall until the contact normal comes back
                    // sideways. After that the wall jump, which is a velocity
                    // straight out of that wall, gets projected to nothing and
                    // the character just slides down it.
                    wall_hold = Some((n, w.distance));

                    if motion.jump_buffer > 0.0 {
                        motion.velocity =
                            n * controller.wall_jump_away + Vec3::Y * controller.wall_jump_up;
                        motion.jump_buffer = 0.0;
                        motion.wall_cooldown = 0.25;
                        wall_hold = None;
                        motion.enter(ParkourState::Airborne);
                        events.push(ParkourEventKind::WallJump);
                        events.push(ParkourEventKind::WallRunEnd);
                    }
                } else {
                    motion.wall_cooldown = 0.2;
                    motion.enter(if p.grounded {
                        ParkourState::Grounded
                    } else {
                        ParkourState::Airborne
                    });
                    events.push(ParkourEventKind::WallRunEnd);
                }
            }

            // ── Running up the wall ahead ────────────────────────────────
            ParkourState::WallClimbing => {
                let wall = p.wall_front.filter(|w| w.normal.dot(motion.wall_normal) > 0.6);
                let t = motion.state_time / controller.wall_climb_duration.max(0.01);
                // A ledge in hand reach ends the run in a hang: that is what
                // the run was for. Checked before anything else, so the
                // character never runs past the lip it was reaching for.
                let reach = p.ledge.filter(|l| {
                    l.grip && l.height >= controller.height * 0.55 && l.height <= controller.height * 1.15
                });
                let low = reach.is_some_and(|l| {
                    crate::probe::hang_touches_floor(&spatial, controller, l.top, l.face_normal)
                });
                if let (Some(ledge), true, true) = (reach, controller.ledge_grab, low) {
                    // Too low to hang from: up and over instead, if it can be.
                    if ledge.clear && ledge.height <= controller.mantle_max_height {
                        start_mantle(motion, controller, &spatial, &transform, &ledge, TraversalExit::Free, false);
                        events.push(ParkourEventKind::MantleStart);
                    }
                } else if let (Some(ledge), true) = (reach, controller.ledge_grab) {
                    motion.hang = Some(HangGrip::new(ledge.top, ledge.face_normal));
                    motion.velocity = Vec3::ZERO;
                    motion.enter(ParkourState::Hanging);
                    events.push(ParkourEventKind::Grab);
                } else if let (Some(w), true) = (wall, t < 1.0) {
                    // Straight up, slowing to nothing: a run up a wall is a
                    // couple of steps of momentum, not a climb that goes on.
                    motion.velocity = Vec3::Y * (controller.wall_climb_speed * (1.0 - t));
                    face = Some(-w.normal);
                    wall_hold = Some((w.normal, w.distance));
                    if motion.jump_buffer > 0.0 {
                        motion.velocity =
                            w.normal * controller.wall_jump_away + Vec3::Y * controller.wall_jump_up;
                        motion.jump_buffer = 0.0;
                        motion.wall_cooldown = 0.25;
                        wall_hold = None;
                        motion.enter(ParkourState::Airborne);
                        events.push(ParkourEventKind::WallJump);
                    }
                } else {
                    // Spent, or the wall ran out: drop away from it a little,
                    // so the fall does not scrape down the face.
                    motion.velocity = motion.wall_normal * 1.0 + Vec3::Y * motion.velocity.y.min(0.0);
                    motion.enter(ParkourState::Airborne);
                    events.push(ParkourEventKind::WallClimbEnd);
                }
            }

            // ── Swing ────────────────────────────────────────────────────
            ParkourState::Swinging => {
                let Some(link) = motion.swing else {
                    motion.enter(ParkourState::Airborne);
                    return;
                };
                let Ok((_, anchor_tf, anchor_cfg)) = anchors.get(link.anchor) else {
                    // The anchor was despawned mid-swing.
                    motion.swing = None;
                    motion.enter(ParkourState::Airborne);
                    return;
                };
                let pivot = anchor_tf.translation();
                let hand_off = Vec3::Y * (controller.height * 0.9);
                let hand = transform.translation + hand_off;

                motion.velocity.y += controller.gravity * dt;
                // Rider input pumps the swing along its travel direction. It
                // is deliberately weak: a swing the player can drive like a
                // walk stops reading as a rope.
                if move_len > 0.05 {
                    motion.velocity += wish * controller.acceleration * 0.08 * dt * move_len;
                }

                let mut next = hand + motion.velocity * dt;
                let mut rel = next - pivot;
                let dist = rel.length();
                if dist > 1e-4 {
                    rel = rel / dist * link.length;
                    next = pivot + rel;
                    // Drop the radial component: a rope pulls, it does not
                    // push, and leaving it in makes the pendulum gain energy.
                    let radial = rel / link.length;
                    let along_rope = motion.velocity.dot(radial);
                    motion.velocity -= radial * along_rope;
                }
                let damp = (1.0 - anchor_cfg.damping * dt).clamp(0.0, 1.0);
                motion.velocity *= damp;

                // A swing is a warp, so it would happily pass through a wall.
                // Sweep the step and let go on contact rather than clipping.
                let step = next - hand;
                let hit = Dir3::new(step).ok().and_then(|dir| {
                    spatial.sweep(&sweep.0, transform.translation + Vec3::Y * half, dir, step.length())
                });
                if hit.is_some() {
                    motion.swing = None;
                    motion.grab_cooldown = 0.4;
                    motion.enter(ParkourState::Airborne);
                    events.push(ParkourEventKind::SwingRelease);
                } else {
                    warp = Some(next - hand_off);
                    face = Some(motion.velocity.with_y(0.0));

                    if released || motion.jump_buffer > 0.0 {
                        let boost = if motion.jump_buffer > 0.0 {
                            controller.swing_release_boost + jump_speed * 0.5
                        } else {
                            controller.swing_release_boost
                        };
                        motion.velocity += Vec3::Y * boost;
                        motion.jump_buffer = 0.0;
                        motion.swing = None;
                        motion.grab_cooldown = 0.4;
                        motion.enter(ParkourState::Airborne);
                        events.push(ParkourEventKind::SwingRelease);
                    }
                }
            }
        }

        // The feet stay braced while hanging and through the first part of a
        // pull-up from the hang, where they push the body up the wall; any
        // other move lets them go.
        let keep_brace = motion.state == ParkourState::Hanging
            || motion
                .traversal
                .is_some_and(|t| t.kind == TraversalKind::Mantle && t.progress() < crate::anim::BRACE_RELEASE_END);
        if !keep_brace {
            motion.brace = None;
        }

        // ── Move ─────────────────────────────────────────────────────────
        let mut grounded = p.grounded;
        match warp {
            Some(pos) => transform.translation = pos,
            None => {
                let centre = transform.translation - Vec3::Y * controller.foot_offset
                    + Vec3::Y * half;
                // While walking, a surface too steep to stand on is a wall: its
                // normal is handed to the slide flattened to horizontal. With
                // its real normal the slide turned a push into a steep ramp
                // into motion along it, which there means *up* (the character
                // climbed a 60 degree ramp), and dropping just the rise from
                // that left a sideways push *into* the ramp, which sank the
                // character inside it. Flattened, the push slides along the
                // ramp's foot like along any wall.
                let walking = motion.state == ParkourState::Grounded;
                let steep = max_slope.to_radians();
                let slide = collide_and_slide(
                    |origin, direction, max_distance| {
                        spatial.sweep(&sweep.0, origin, direction, max_distance).map(|h| {
                            let flat = h.normal.with_y(0.0);
                            let normal = if walking
                                && h.normal.angle_between(Vec3::Y) > steep
                                && flat.length_squared() > 1e-6
                            {
                                flat.normalize()
                            } else {
                                h.normal
                            };
                            SweepHit { distance: h.distance, normal }
                        })
                    },
                    centre,
                    motion.velocity * dt,
                    max_slope,
                );
                transform.translation += slide.actual_delta;
                grounded = slide.grounded;

                // Re-read velocity from what actually happened. Running into a
                // wall must not keep accumulating speed into it, or the
                // character shoots sideways the moment the wall ends.
                let realized = slide.actual_delta / dt;
                motion.velocity.x = realized.x;
                motion.velocity.z = realized.z;
                if grounded && motion.velocity.y <= 0.0 {
                    motion.velocity.y = 0.0;
                } else {
                    motion.velocity.y = realized.y;
                }

                // Ground snap: put the soles exactly on the surface under the
                // capsule, up to `step_height` in either direction. This is
                // what makes the character follow stairs and slopes — down,
                // without leaving the surface on every crest and falling the
                // whole descent in small steps, and up, since collide-and-slide
                // on its own stops flat against a kerb rather than stepping
                // onto it.
                //
                // A ray from the capsule's centre line, not a shape cast: it
                // has to be able to move the character *up* onto a step, and it
                // has to give an exact surface height rather than a sweep
                // distance that is zero whenever the capsule is already
                // touching. Walking off an edge is then simply the ray missing,
                // which leaves `grounded` false and drops the character into
                // the air state next frame.
                if motion.state == ParkourState::Grounded {
                    let probe_top =
                        transform.translation - Vec3::Y * controller.foot_offset
                            + Vec3::Y * controller.step_height;
                    if let Some(h) = spatial.ray(probe_top, Dir3::NEG_Y, controller.step_height * 2.0) {
                        // A hit at zero distance means the ray started inside
                        // something (the probe point is a step height up, and
                        // at the foot of a steep ramp that is inside the
                        // ramp), with a normal that means nothing. Snapping to
                        // it lifted the feet a whole step height in one frame
                        // and walked the character up a 60 degree ramp in hops.
                        if h.distance > 1e-3 && h.normal.angle_between(Vec3::Y) <= max_slope.to_radians() {
                            // Held a hair ABOVE the surface, not exactly on it.
                            // Resting precisely at the contact plane puts the
                            // capsule on a knife edge: the next horizontal
                            // sweep intermittently reports a zero-distance hit
                            // against the floor and eats part of the step, and
                            // the character walks at roughly three quarters of
                            // the speed it was asked for. The gap is far below
                            // the grounded probes, so nothing else notices.
                            //
                            // On a slope the capsule does not rest on the point
                            // under its centre line: its rounded bottom touches
                            // the slope uphill of it, so the centre has to sit
                            // `radius / cos(angle)` above that point, not just
                            // `radius`. Snapping the centre line onto the slope
                            // sank the capsule into it (5 cm at 30 degrees, 10
                            // at 45), every sweep after that started inside the
                            // ramp and ignored it, and the character walked
                            // straight through a ramp it should have walked up.
                            let cos = h.normal.y.clamp(0.2, 1.0);
                            let rest = controller.radius * (1.0 / cos - 1.0);
                            transform.translation.y = probe_top.y - h.distance
                                + rest
                                + controller.foot_offset
                                + GROUND_SKIN;
                            grounded = true;
                        }
                    }
                }
            }
        }

        // Hold the wall run a constant distance off the surface. Clamped, so a
        // probe that suddenly reads a far-away wall (rounding a corner) cannot
        // teleport the character sideways.
        if let Some((n, distance)) = wall_hold {
            let want = controller.radius + 0.05;
            transform.translation -= n * (distance - want).clamp(-0.15, 0.15);
        }

        // ── Facing ───────────────────────────────────────────────────────
        if controller.face_movement {
            if let Some(dir) = face.map(|d| d.with_y(0.0)).filter(|d| d.length() > 1e-3) {
                motion.facing = lerp_angle(
                    motion.facing,
                    yaw_of(dir),
                    (controller.turn_speed * dt).clamp(0.0, 1.0),
                );
            }
            // The offset is applied here and nowhere else, so it stays purely
            // a matter of which way the mesh points.
            transform.rotation =
                Quat::from_rotation_y(motion.facing + controller.facing_offset.to_radians());
        }

        // ── Mirror + events ──────────────────────────────────────────────
        if read.state != motion.state.as_str() {
            read.state = motion.state.as_str().to_string();
        }
        read.grounded = grounded;
        read.velocity = motion.velocity;
        read.speed = motion.velocity.length();
        read.traversing = motion.state.is_traversal();
        read.hanging = motion.state == ParkourState::Hanging;
        read.hang_braced = read.hanging && motion.brace.is_some();
        read.balancing = motion.balancing;
        read.drop_ahead = motion.drop_ahead;
        read.at_edge = motion.edge_hold > 0.0 && motion.state == ParkourState::Grounded;
        read.climbing = motion.state == ParkourState::ClimbingLadder;
        read.wall_running = motion.state == ParkourState::WallRunning;
        read.swinging = motion.state == ParkourState::Swinging;
        read.can_vault = p
            .ledge
            .is_some_and(|l| l.thin && l.height <= controller.vault_max_height);
        read.can_mantle = p
            .ledge
            .is_some_and(|l| l.clear && l.height <= controller.mantle_max_height);
        read.can_grab = p.ledge.is_some_and(|l| {
            l.height >= controller.height * 0.55 && l.height <= controller.height * 1.15
        });
        read.near_ladder = p.ladder.is_some();
        read.ledge_height = p.ledge.map(|l| l.height).unwrap_or(0.0);
        match &motion.traversal {
            Some(t) => {
                read.traversal_kind = t.kind.as_str().to_string();
                read.traversal_progress = t.progress();
                read.traversal_duration = t.duration;
                read.traversal_clip_rate = t.clip_rate();
            }
            None => {
                read.traversal_kind.clear();
                read.traversal_progress = 0.0;
                read.traversal_duration = 0.0;
                read.traversal_clip_rate = 1.0;
            }
        }
        // A one-frame pulse: scripts poll once per frame in `on_update`, so a
        // sticky value would fire the same footstep sound until the next event.
        read.event = events.first().map(|e| e.as_str().to_string()).unwrap_or_default();

        // Triggered once the character is back in the world, so an observer
        // sees the state this frame settled on.
        *events_out = events;

        // Back into the parent's space. Written unconditionally rather than
        // only when it changed: the controller settles a grounded character
        // onto the surface every frame, so "unchanged" is rare enough that
        // testing for it would cost more than it saves.
        *local = match &to_world {
            Some(parent) => {
                let (scale, rotation, translation) = (parent.inverse()
                    * transform.compute_affine())
                .to_scale_rotation_translation();
                Transform { translation, rotation, scale }
            }
            None => transform,
        };
    }
}

/// The wall to run up, if a jump now should run up one: run-ups enabled and
/// not yet spent since the last ground touch, a wall close ahead, and the
/// character moving into it rather than along it. Returns its normal.
fn climbable_wall(
    controller: &ParkourController,
    motion: &ParkourMotion,
    p: &crate::probe::ParkourProbe,
    wish: Vec3,
    move_len: f32,
) -> Option<Vec3> {
    if !controller.wall_climb || motion.climb_used || move_len < 0.3 {
        return None;
    }
    let wall = p.wall_front?;
    let into = wish.dot(-wall.normal);
    (into > 0.7 && wall.distance < controller.radius + 0.4).then_some(wall.normal)
}

fn start_wall_climb(controller: &ParkourController, motion: &mut ParkourMotion, normal: Vec3) {
    motion.velocity = Vec3::Y * controller.wall_climb_speed;
    motion.wall_normal = normal;
    motion.climb_used = true;
    motion.jump_buffer = 0.0;
    motion.coyote = 0.0;
    motion.facing = yaw_of(-normal);
    motion.enter(ParkourState::WallClimbing);
}

/// A vault that has somewhere to land: how far the clip is stretched, and
/// the floor it ends on.
#[derive(Clone, Copy)]
struct VaultPlan {
    scale_forward: f32,
    floor: Vec3,
}

/// Where a vault over `ledge` would land, if anywhere: at the stretch that
/// puts the hand on the rail, or failing that at the shortest stretch the
/// clip allows (a chair just past a table may leave room nearer in).
fn plan_vault(
    controller: &ParkourController,
    spatial: &Spatial,
    transform: &Transform,
    ledge: &crate::probe::Ledge,
    forward: Vec3,
    trace: &mut Vec<crate::probe::RoomSpot>,
) -> Option<VaultPlan> {
    let clip = &clips::SAFETY_VAULT;
    let start = transform.translation;
    let foot = start - Vec3::Y * controller.foot_offset;
    // Stretched so the planted hand lands on this rail: the clip's lip was
    // `clip.lip` ahead, this one is `lip` ahead. Clamped, because a stretch
    // far from 1 turns the step-over into a skate.
    let lip = (ledge.top - start).with_y(0.0).dot(forward).max(0.1);
    let fitted = (lip / clip.lip).clamp(VAULT_MIN_STRETCH, 1.35);
    [fitted, VAULT_MIN_STRETCH].into_iter().find_map(|scale_forward| {
        crate::probe::vault_landing(spatial, controller, ledge, foot, forward, clip.reach * scale_forward, trace)
            .ok()
            .map(|floor| VaultPlan { scale_forward, floor })
    })
}

/// The least a vault's path is stretched (shortened), as a fraction of the
/// clip's own reach.
const VAULT_MIN_STRETCH: f32 = 0.75;

/// Begin a vault: over the lip and down onto the far side.
fn start_vault(
    motion: &mut ParkourMotion,
    controller: &ParkourController,
    transform: &Transform,
    ledge: &crate::probe::Ledge,
    forward: Vec3,
    plan: VaultPlan,
) {
    let start = transform.translation;
    let entry_speed = motion.velocity.with_y(0.0).length();
    // Hands alternate, vault to vault, when there is a mirrored clip.
    let clip = if motion.vault_mirror && motion.vault_left {
        &clips::SAFETY_VAULT_MIRROR
    } else {
        &clips::SAFETY_VAULT
    };
    if motion.vault_mirror {
        motion.vault_left = !motion.vault_left;
    }
    let scale_forward = plan.scale_forward;
    let path = PathFit { clip, forward, scale_forward, scale_up: 0.0 };

    // The landing is the clip's end on the floor found there, a skin up:
    // ending exactly on the surface starts the next frame's downward sweep
    // touching it, and a backend that ignores what a sweep starts inside then
    // finds no ground.
    let mut end = start + forward * (clip.reach * scale_forward);
    end.y = plan.floor.y + controller.foot_offset + GROUND_SKIN;

    // The clip's own pace is about 4 m/s, and it never plays slower than
    // that: letting a walk slow it to 0.55x made a 1.3 s clamber over a
    // waist-high table. Entered at a sprint it plays a little faster.
    let natural = clip.reach / clip.duration;
    let rate = (entry_speed / natural).clamp(1.0, 1.35);

    motion.traversal = Some(Traversal {
        start,
        apex: start,
        apex2: end,
        end,
        duration: clip.duration / rate,
        elapsed: 0.0,
        exit: TraversalExit::Free,
        // Keep going at the speed the vault was entered with, so a run doesn't
        // stop dead on the far side. It used to be a fixed share of the run
        // speed, which launched a character that walked into a rail out of
        // the far side at a run.
        exit_velocity: forward * entry_speed,
        kind: TraversalKind::Vault,
        path: Some(path),
        surface_y: ledge.top.y,
    });
    motion.facing = yaw_of(forward);
    motion.enter(ParkourState::Vaulting);
}

/// Begin a hop from the current hang to `to`, another hold on the same wall.
///
/// Hang pose to hang pose, the body swinging a little out from the wall on
/// the way so it does not scrape the ledges between. Up takes longer than
/// down: it is a pull and a reach, down is a controlled drop.
fn start_hop(motion: &mut ParkourMotion, controller: &ParkourController, transform: &Transform, to: HangGrip) {
    let start = transform.translation;
    let end = crate::probe::hang_foot(controller, to.point, to.wall_normal) + Vec3::Y * controller.foot_offset;
    let out = to.wall_normal.with_y(0.0).normalize_or_zero() * HOP_SWING_OUT;
    let rise = end.y - start.y;
    let kind = if rise >= 0.0 { TraversalKind::HopUp } else { TraversalKind::HopDown };
    let per_metre = if rise >= 0.0 { 0.16 } else { 0.1 };
    motion.hang = Some(to);
    motion.traversal = Some(Traversal {
        start,
        apex: start + (end - start) * 0.33 + out,
        apex2: start + (end - start) * 0.66 + out,
        end,
        duration: 0.28 + rise.abs() * per_metre,
        elapsed: 0.0,
        exit: TraversalExit::Hang,
        exit_velocity: Vec3::ZERO,
        kind,
        path: None,
        surface_y: to.point.y,
    });
    motion.velocity = Vec3::ZERO;
    motion.enter(ParkourState::Mantling);
}

/// Begin a leap from the end of a ledge across a gap to `to`, on the next
/// ledge along.
///
/// Hang pose to hang pose like a hop, but thrown sideways: the body swings
/// further out from the wall and arcs up over the gap.
fn start_leap(motion: &mut ParkourMotion, controller: &ParkourController, transform: &Transform, to: HangGrip) {
    let start = transform.translation;
    let end = crate::probe::hang_foot(controller, to.point, to.wall_normal) + Vec3::Y * controller.foot_offset;
    let out = to.wall_normal.with_y(0.0).normalize_or_zero() * LEAP_SWING_OUT;
    let span = (end - start).with_y(0.0).length();
    let lift = Vec3::Y * (LEAP_ARC + span * 0.1);
    motion.hang = Some(to);
    motion.traversal = Some(Traversal {
        start,
        apex: start + (end - start) * 0.33 + out + lift,
        apex2: start + (end - start) * 0.66 + out + lift,
        end,
        duration: 0.3 + span * 0.12,
        elapsed: 0.0,
        exit: TraversalExit::Hang,
        exit_velocity: Vec3::ZERO,
        kind: TraversalKind::Leap,
        path: None,
        surface_y: to.point.y,
    });
    motion.velocity = Vec3::ZERO;
    motion.enter(ParkourState::Mantling);
}

/// Seconds the stick pushes against the end of a ledge before the character
/// leaps across the gap to the next one.
const LEAP_PUSH_TIME: f32 = 0.12;
/// How far out from the wall the body swings on a leap, and how high its
/// path arcs above the straight line.
const LEAP_SWING_OUT: f32 = 0.25;
const LEAP_ARC: f32 = 0.2;

/// Seconds after a climb up from a hang ends before another move can start.
const CLIMB_UP_COOLDOWN: f32 = 0.35;

/// How far from the current hold a hop up reaches, in metres: a lunge from
/// the hang, pulling up and throwing a hand over the head. A trained climber
/// makes about 1.5 m; 2.9 m (one storey) had the character flying up a wall
/// between holds no one could reach. Ledges a full floor apart need
/// something in between (a sill, a pipe) or a wall run.
const HOP_REACH_UP: f32 = 1.6;
/// How far below it a hop down lowers to: hanging at full stretch and
/// catching the next hold about a body length down.
const HOP_REACH_DOWN: f32 = 2.0;
/// Begin going round a corner from the hang on `from` to the hang on `to`.
///
/// Hang pose to hang pose, the body swinging out round the corner rather than
/// cutting across it, and turning to face the new wall on the way (the
/// traversal faces the grip's wall, which is already the new one).
fn start_corner(
    motion: &mut ParkourMotion,
    controller: &ParkourController,
    transform: &Transform,
    from: HangGrip,
    to: HangGrip,
    along: Vec3,
    pivot: Option<Vec3>,
) {
    let start = transform.translation;
    let end = crate::probe::hang_foot(controller, to.point, to.wall_normal) + Vec3::Y * controller.foot_offset;
    // Where the two lips meet: the body swings round it, at the hang's own
    // distance, instead of cutting across. Round the end of a thin wall the
    // lips are parallel and the corner search gives the wall's end instead.
    let pivot = pivot.unwrap_or_else(|| lip_meeting(from, to));
    let along_flat = along.with_y(0.0).normalize_or_zero();
    let (r0, r1) = ((start - pivot).with_y(0.0), (end - pivot).with_y(0.0));
    let (apex, apex2) = match (r0.try_normalize(), r1.try_normalize()) {
        (Some(u0), Some(u1)) if u0.dot(u1) < 0.999 => {
            // A cubic through the arc: each end leaves along the circle,
            // its handle 4/3 tan(angle / 4) of the radius long.
            let angle = u0.angle_between(u1);
            let radius = (r0.length() + r1.length()) * 0.5;
            let handle = 4.0 / 3.0 * (angle / 4.0).tan() * radius;
            // Half way round (a thin wall's end) the two ends point opposite
            // ways and the circle could go either way: out past the end.
            let (t0, t1) = if u0.dot(u1) < -0.95 {
                (along_flat, -along_flat)
            } else {
                ((u1 - u0 * u0.dot(u1)).normalize_or_zero(), -(u0 - u1 * u1.dot(u0)).normalize_or_zero())
            };
            (
                (start + t0 * handle).with_y(start.y.lerp(end.y, 1.0 / 3.0)),
                (end - t1 * handle).with_y(start.y.lerp(end.y, 2.0 / 3.0)),
            )
        }
        _ => {
            let out = (from.wall_normal + to.wall_normal).with_y(0.0).normalize_or_zero() * CORNER_SWING_OUT;
            (start + (end - start) * 0.33 + out, start + (end - start) * 0.66 + out)
        }
    };
    let facing = -from.wall_normal.with_y(0.0).normalize_or_zero();
    let left = Vec3::Y.cross(facing);
    let from_hands = motion
        .hang_hands
        .map(|h| h.hold)
        .unwrap_or_else(|| crate::anim::rest_hands(&from, motion.lip_room));
    motion.corner = Some(crate::state::CornerMove {
        pivot,
        from_normal: from.wall_normal.with_y(0.0).normalize_or_zero(),
        to_normal: to.wall_normal.with_y(0.0).normalize_or_zero(),
        from_hands,
        to_hands: crate::anim::rest_hands(&to, [1.0, 1.0]),
        lead: if along.dot(left) > 0.0 { 0 } else { 1 },
    });
    motion.hang = Some(to);
    motion.traversal = Some(Traversal {
        start,
        apex,
        apex2,
        end,
        duration: CORNER_TIME,
        elapsed: 0.0,
        exit: TraversalExit::Hang,
        exit_velocity: Vec3::ZERO,
        kind: TraversalKind::Corner,
        path: None,
        surface_y: to.point.y,
    });
    motion.velocity = Vec3::ZERO;
    motion.enter(ParkourState::Mantling);
}

/// How far either side of the hands the lip is measured, and in what steps.
const LIP_ROOM_MAX: f32 = 0.4;
const LIP_ROOM_STEP: f32 = 0.04;

/// Where the lips of two holds on either side of a corner meet, at the
/// height between them. Each lip runs along its wall (`wall_normal x Y`).
fn lip_meeting(a: HangGrip, b: HangGrip) -> Vec3 {
    let ta = a.wall_normal.cross(Vec3::Y).normalize_or_zero();
    let tb = b.wall_normal.cross(Vec3::Y).normalize_or_zero();
    // a.point + s ta = b.point + u tb, in the ground plane.
    let det = ta.x * (-tb.z) - ta.z * (-tb.x);
    let y = (a.point.y + b.point.y) * 0.5;
    if det.abs() < 1e-4 {
        return a.point.lerp(b.point, 0.5).with_y(y);
    }
    let (dx, dz) = (b.point.x - a.point.x, b.point.z - a.point.z);
    let s = (dx * (-tb.z) - dz * (-tb.x)) / det;
    (a.point + ta * s).with_y(y)
}

/// How long going round a corner on a ledge takes, in seconds: hand over
/// hand, one crossing after the other.
const CORNER_TIME: f32 = 0.75;
/// How far out the body swings going round it.
const CORNER_SWING_OUT: f32 = 0.3;

/// Where along the lip a hop looks for the next hold, nearest first, in
/// metres to the side of the hands.
const HOP_SIDE_OFFSETS: [f32; 5] = [0.0, -0.4, 0.4, -0.8, 0.8];
/// How far out from the wall the body swings on a hop.
const HOP_SWING_OUT: f32 = 0.15;

/// Begin lowering off `edge` into a hang from it.
///
/// From where the character stands, out over the rim and down into the hang
/// pose under it, eased at both ends. The grip is set now, so the hang that
/// follows holds this rim and the turn toward the wall has a direction.
fn start_climb_down(
    motion: &mut ParkourMotion,
    controller: &ParkourController,
    transform: &Transform,
    edge: crate::probe::Edge,
) {
    let start = transform.translation;
    let end = crate::probe::hang_foot(controller, edge.lip, edge.wall_normal)
        + Vec3::Y * controller.foot_offset;
    motion.hang = Some(HangGrip::new(edge.lip, edge.wall_normal));
    // Out over the edge first, then down: the curve is pulled toward a point
    // out past the hang and a little above the top, so the body leaves the
    // top moving outward and only drops once it is clear of the rim. A
    // straight line cut diagonally through the corner of the ledge. (The
    // single pull point written as the two of a cubic, same curve.)
    let pull = Vec3::new(end.x, start.y + 0.3, end.z) + edge.wall_normal * 0.1;
    motion.traversal = Some(Traversal {
        start,
        apex: start + (pull - start) * (2.0 / 3.0),
        apex2: end + (pull - end) * (2.0 / 3.0),
        end,
        duration: controller.climb_down_duration.max(0.1),
        elapsed: 0.0,
        exit: TraversalExit::Hang,
        exit_velocity: Vec3::ZERO,
        kind: TraversalKind::ClimbDown,
        path: None,
        surface_y: edge.lip.y,
    });
    motion.velocity = Vec3::ZERO;
    motion.enter(ParkourState::Mantling);
}

/// Begin a mantle: up the face and onto the top.
///
/// `standing` is true when the character starts on its feet in front of the
/// ledge, which is how the climb clips begin; then the move follows the clip
/// that fits the height. A climb up from a hang, off a ladder or caught in
/// mid-air starts somewhere no clip does, and keeps the generic arc.
fn start_mantle(
    motion: &mut ParkourMotion,
    controller: &ParkourController,
    spatial: &Spatial,
    transform: &Transform,
    ledge: &crate::probe::Ledge,
    exit: TraversalExit,
    standing: bool,
) {
    let start = transform.translation;
    if standing {
        let inward = -ledge.face_normal.with_y(0.0).normalize_or_zero();
        let top = ledge.top.y + controller.foot_offset + GROUND_SKIN;
        let rise = top - start.y;
        let clip = clips::climb_for(rise);
        let lip = (ledge.top - start).with_y(0.0).dot(inward).max(0.1);
        let scale_forward = (lip / clip.lip).clamp(0.7, 1.4);
        let mut end = start + inward * (clip.reach * scale_forward) + Vec3::Y * rise;
        // The clip carries the character a metre or more past the lip in a
        // straight line. It plays only when that is a clear walk-on: nothing
        // to climb over past the lip, and a floor at the top's height to
        // stand on where it ends. On a ledge running along a facade the end
        // is inside the building, and behind a balcony's edge the railing is
        // in the way; then the pull-up below goes over to the landing found.
        let end_foot = end - Vec3::Y * controller.foot_offset;
        let end_floor = spatial
            .ray(end_foot.with_y(ledge.top.y + 0.5), Dir3::NEG_Y, 0.8)
            .filter(|h| h.distance > 1e-3)
            .filter(|h| {
                let floor = end_foot.with_y(ledge.top.y + 0.5 - h.distance);
                (floor.y - ledge.top.y).abs() < 0.2
                    && crate::probe::stand_verdict(spatial, controller, floor, h.normal, inward).is_ok()
            })
            .map(|h| ledge.top.y + 0.5 - h.distance);
        let walk_on = ledge.climb_to.is_some_and(|l| l.over <= ledge.top.y + 0.15);
        if let Some(y) = end_floor {
            end.y = y + controller.foot_offset + GROUND_SKIN;
        }
        if inward != Vec3::ZERO && rise > 0.05 && walk_on && end_floor.is_some() {
            let scale_up = rise / clip.rise;
            let path = PathFit { clip, forward: inward, scale_forward, scale_up };
            let kind = match clip.name {
                "StepUp" => TraversalKind::StepUp,
                "ClimbUp_1m" => TraversalKind::ClimbLow,
                _ => TraversalKind::ClimbHigh,
            };
            // How much of the run carries on over the top. A step up is a
            // stride, so all of it; a waist-high climb ends crouched, so some;
            // a pull-up over a head-high ledge starts from a standstill on
            // top. Ending every climb at rest made a runner stop dead on a
            // kerb-sized step and start again.
            let carry = match kind {
                TraversalKind::StepUp => 1.0,
                TraversalKind::ClimbLow => 0.5,
                _ => 0.0,
            };
            let exit_velocity = inward * motion.velocity.with_y(0.0).length() * carry;
            motion.traversal = Some(Traversal {
                start,
                apex: start,
                apex2: end,
                end,
                // At the clip's own pace, a little longer for a ledge taller
                // than the clip was made for, so the pull does not speed up.
                // The one-hand climb onto a waist-high top plays quicker than
                // authored: at its own 0.67 s it read as slow from a walk.
                duration: clip.duration
                    * scale_up.clamp(0.85, 1.25)
                    * if kind == TraversalKind::ClimbLow { CLIMB_LOW_PACE } else { 1.0 },
                elapsed: 0.0,
                exit,
                exit_velocity,
                kind,
                path: Some(path),
                surface_y: ledge.top.y,
            });
            motion.facing = yaw_of(inward);
            motion.enter(ParkourState::Mantling);
            return;
        }
    }
    // Far enough in from the lip that the capsule ends up standing on the
    // surface rather than balanced on its edge.
    let inward = -ledge.face_normal.with_y(0.0).normalize_or_zero();
    // A skin above the top, for the same reason as a vault's landing: ending
    // flush on it made the character fall through the platform it had just
    // climbed on every backend that ignores what a sweep starts inside.
    // Down on the landing the search found (see `probe::find_landing`), or,
    // if there was no search, just in from the lip.
    let landing = ledge.climb_to.unwrap_or(crate::probe::Landing {
        foot: ledge.top + inward * (controller.radius + 0.15),
        over: ledge.top.y,
    });
    let end = landing.foot + Vec3::Y * (controller.foot_offset + GROUND_SKIN);

    // Scale the move to how far there actually is to climb.
    //
    // Both the duration and the arc used to be constants, so stepping onto a
    // kerb took exactly as long as hauling over a 2.3 m wall and lifted the
    // character the same 0.35 m above the destination on the way. On a low lip
    // that reads as a slow, floaty hop over something you should have simply
    // stepped onto — the overshoot alone can be most of the height being
    // climbed.
    //
    // Floored rather than proportional all the way down: a mantle that shrinks
    // to nothing becomes a teleport, and the arc still has to clear the lip
    // itself however shallow the climb.
    let rise = (end.y - start.y).max(0.0);
    let reach = (rise / controller.mantle_max_height.max(0.01)).clamp(0.3, 1.0);

    // Up the wall first, over at height, then down onto the landing: the two
    // control points sit at one height `lift`, the first straight above the
    // start and the second straight above the end. The curve then leaves
    // going up and only moves in once it is high, so from a hang the legs
    // stay out of the wall below the lip, and it comes down onto the far
    // side of a railing instead of through it.
    //
    // `lift` is solved so the feet clear the lip, and everything between it
    // and the landing, by `FEET_CLEARANCE` wherever they pass over them.
    let foot_start = start - Vec3::Y * controller.foot_offset;
    let across = (landing.foot - foot_start).with_y(0.0).dot(inward).max(0.05);
    let wall_line = ledge.top - inward * crate::probe::HOLD_INSET;
    let edge_s = ((wall_line - foot_start).with_y(0.0).dot(inward) / across).clamp(0.02, 0.98);
    let far_s = (((landing.foot - foot_start).with_y(0.0).dot(inward) - 0.15) / across).clamp(edge_s, 0.98);
    let need = landing.over.max(ledge.top.y) + FEET_CLEARANCE;
    let mut lift = landing.foot.y.max(ledge.top.y) + 0.1;
    for i in 0..=6 {
        let s = edge_s + (far_s - edge_s) * (i as f32 / 6.0);
        // The curve's horizontal progress is 3t^2 - 2t^3 (both control
        // points sit above an end), so this is the `t` it passes `s` at.
        let t = 0.5 - ((1.0 - 2.0 * s).asin() / 3.0).sin();
        let (a, b) = ((1.0 - t).powi(3), t.powi(3));
        let k = 3.0 * (1.0 - t) * t;
        if k > 1e-3 {
            lift = lift.max((need - a * foot_start.y - b * landing.foot.y) / k);
        }
    }
    let lift_root = lift + controller.foot_offset;
    let over_top = (lift - landing.foot.y.max(foot_start.y)).max(0.0);

    motion.traversal = Some(Traversal {
        start,
        apex: start.with_y(lift_root),
        apex2: end.with_y(lift_root),
        end,
        // Floored well above the arc's own scaling: this path is a pull-up
        // from a hang (or off a ladder, or out of the air), the whole body
        // hauled over the lip, and at the scaled length it took 0.3 s. A
        // railing to go over on top of that takes longer again.
        duration: controller.mantle_duration * reach.max(0.9) + over_top * 0.35,
        elapsed: 0.0,
        exit,
        exit_velocity: Vec3::ZERO,
        kind: TraversalKind::Mantle,
        path: None,
        surface_y: ledge.top.y,
    });
    motion.facing = yaw_of(inward);
    motion.enter(ParkourState::Mantling);
}

/// The vertical extent of a ladder, in world space, as `(bottom, top)`.
///
/// The whole subtree is unioned, not just the marked entity: an imported
/// ladder model carries its collider on a child mesh, and reading only the
/// entity that holds [`ParkourLadder`] would find nothing there and leave the
/// climb unbounded — the exact failure this exists to prevent.
///
/// `None` when nothing in the subtree has a collider, which leaves the climb
/// unbounded and falls back to the ground probe. That is a ladder with no
/// physical presence at all, and there is nothing to measure.
fn ladder_span(
    ladder: Entity,
    world: &ProbeWorld,
    colliders: &Query<(&ResolvedCollider, &GlobalTransform)>,
    scratch: &mut Vec<Entity>,
) -> Option<(f32, f32)> {
    world.subtree_into(ladder, scratch);
    let mut span: Option<(f32, f32)> = None;
    for entity in scratch.iter() {
        let Ok((collider, at)) = colliders.get(*entity) else {
            continue;
        };
        // The collider's local box, corner by corner into world space, so a
        // leaning or scaled ladder is measured by what it actually spans.
        let (min, max) = collider.local_aabb();
        for corner in 0..8 {
            let local = Vec3::new(
                if corner & 1 == 0 { min.x } else { max.x },
                if corner & 2 == 0 { min.y } else { max.y },
                if corner & 4 == 0 { min.z } else { max.z },
            );
            let y = at.transform_point(local).y;
            // An empty mesh collider has no extent to merge.
            if !y.is_finite() {
                continue;
            }
            span = Some(match span {
                Some((lo, hi)) => (lo.min(y), hi.max(y)),
                None => (y, y),
            });
        }
    }
    span
}

/// Latch onto a ladder at the current height.
fn mount_ladder(
    motion: &mut ParkourMotion,
    ladder: Entity,
    p: &crate::probe::ParkourProbe,
    foot: Vec3,
) {
    // The face normal from the probe is the climbable side; hugging it keeps
    // the character on the front of the ladder rather than inside it.
    let normal = p
        .ledge
        .map(|l| l.face_normal)
        .or(p.wall_front.map(|w| w.normal))
        .unwrap_or(Vec3::Z);
    motion.ladder = Some(ladder);
    motion.ladder_grip = Some(HangGrip::new(foot, normal.with_y(0.0).normalize_or_zero()));
    motion.velocity = Vec3::ZERO;
    motion.enter(ParkourState::ClimbingLadder);
}

/// Nearest swing anchor that is in reach, roughly ahead, and not behind a wall.
fn nearest_anchor(
    anchors: &Query<(Entity, &GlobalTransform, &ParkourSwingAnchor)>,
    spatial: &Spatial,
    head: Vec3,
    forward: Vec3,
) -> Option<AnchorCandidate> {
    let mut best: Option<(f32, AnchorCandidate)> = None;
    for (entity, gt, cfg) in anchors.iter() {
        let point = gt.translation();
        let to = point - head;
        let dist = to.length();
        if dist > cfg.max_grab_distance || dist < 1e-3 {
            continue;
        }
        // Anchors behind the character are ignored; ones above are not, since
        // a bar overhead is the normal case.
        if to.with_y(0.0).normalize_or_zero().dot(forward) < -0.2 {
            continue;
        }
        let Ok(dir) = Dir3::new(to) else { continue };
        if spatial.ray(head, dir, (dist - 0.2).max(0.0)).is_some() {
            continue;
        }
        if best.as_ref().is_none_or(|(d, _)| dist < *d) {
            best = Some((
                dist,
                AnchorCandidate {
                    entity,
                    point,
                    rope: cfg.rope_length,
                },
            ));
        }
    }
    best.map(|(_, a)| a)
}

/// Move `cur` toward `target` by at most `max_delta`.
fn approach(cur: Vec3, target: Vec3, max_delta: f32) -> Vec3 {
    let delta = target - cur;
    let len = delta.length();
    if len <= max_delta || len < 1e-6 {
        target
    } else {
        cur + delta / len * max_delta
    }
}

/// Yaw that points a Bevy-forward (`-Z`) entity along `dir`.
pub(crate) fn yaw_of(dir: Vec3) -> f32 {
    (-dir.x).atan2(-dir.z)
}

/// Interpolate between two yaws the short way around.
fn lerp_angle(from: f32, to: f32, t: f32) -> f32 {
    let mut diff = (to - from) % std::f32::consts::TAU;
    if diff > std::f32::consts::PI {
        diff -= std::f32::consts::TAU;
    } else if diff < -std::f32::consts::PI {
        diff += std::f32::consts::TAU;
    }
    from + diff * t
}
