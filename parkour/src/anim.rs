//! Driving the skeleton from the controller's state.
//!
//! One clip per state, crossfaded when the state changes. The commands go
//! through the engine's animation queue rather than at `AnimationPlayer`
//! directly, so a parkour crossfade and a script's own `crossfade_animation()`
//! are the same kind of request and resolve in the same order — reaching past
//! the queue is how you get two systems writing the pose and neither winning.
//!
//! Every clip name is optional. An empty name means "this crate doesn't drive
//! that state", which is the right default for a project whose characters are
//! animated by a state machine of its own: leave [`ParkourAnimations`] off the
//! entity entirely and nothing here runs.

use bevy::ecs::reflect::ReflectComponent;
use bevy::prelude::*;
use bevy::reflect::{ReflectMut, std_traits::ReflectDefault};
use renzora::{AnimationCommand, AnimationCommandQueue, ScriptAction};

use crate::clips::Hand;
use crate::state::{ParkourMotion, ParkourState, TraversalKind};
use crate::{ParkourAnimations, ParkourController};

/// Pin a hand on the obstacle while a vault or climb has it planted.
///
/// Sent as the IK crate's own script actions (`ik_set_target`,
/// `ik_set_weight`) rather than by naming its components, so this plugin
/// links no IK crate: a character without a Two Bone Ik on the hand simply
/// ignores them and keeps the animated hand.
pub fn pin_planted_hands(
    mut commands: Commands,
    time: Res<Time>,
    mut characters: Query<(Entity, &ParkourAnimations, &mut ParkourMotion)>,
    names: Query<&Name>,
    children: Query<&Children>,
) {
    for (entity, clips, mut motion) in &mut characters {
        let mirror = !clips.vault_mirror.is_empty();
        if motion.vault_mirror != mirror {
            motion.vault_mirror = mirror;
        }
        brace_feet(&mut commands, entity, clips, &mut motion, &names, &children, time.delta_secs());
        let hanging = motion.state == ParkourState::Hanging && motion.hang.is_some();
        // Going round a corner the hands stay on the ledge, crossing over
        // one at a time.
        let cornering = motion
            .traversal
            .filter(|t| t.kind == TraversalKind::Corner)
            .zip(motion.corner);
        if !hanging && cornering.is_none() {
            motion.hang_hands = None;
        }
        let traversal = motion.traversal.filter(|t| t.path.is_some());
        if traversal.is_none() && !hanging && cornering.is_none() {
            // Let go once, when the move ends, instead of every frame.
            if motion.hands_pinned {
                let bones = motion.hand_bones.clone();
                for bone in &bones {
                    set_weight(&mut commands, entity, bone, 0.0);
                }
                motion.hands_pinned = false;
            }
            continue;
        }
        if !motion.hands_pinned {
            // Looked up once per move, not per frame.
            let mut resolved = [String::new(), String::new()];
            for (slot, wanted) in [&clips.left_hand, &clips.right_hand].into_iter().enumerate() {
                if let Some((bone, name)) = resolve_bone(entity, wanted, &names, &children) {
                    ensure_hand_ik(&mut commands, bone);
                    resolved[slot] = name;
                }
            }
            motion.hand_bones = resolved;
        }
        let bones = motion.hand_bones.clone();
        if let Some((t, corner)) = cornering {
            hands_round_corner(&mut commands, entity, &corner, t.progress(), &bones);
            motion.hands_pinned = true;
            continue;
        }
        if hanging {
            hold_the_lip(&mut commands, entity, &mut motion, &bones, time.delta_secs());
            motion.hands_pinned = true;
            continue;
        }
        let Some(t) = traversal else { continue };
        let clip = t.path.unwrap().clip;
        let clip_time = t.progress() * clip.duration;
        let mut weights = [0.0f32; 2];
        for plant in clip.plants {
            let bone = &bones[plant.hand as usize];
            let w = plant.weight(clip_time);
            if w <= 0.0 || bone.is_empty() {
                continue;
            }
            if let Some(target) = t.hand_target(plant) {
                commands.trigger(
                    ScriptAction::new("ik_set_target", entity)
                        .arg("bone", bone.as_str())
                        .arg("target", target),
                );
            }
            weights[plant.hand as usize] = w;
        }
        for hand in [Hand::Left, Hand::Right] {
            set_weight(&mut commands, entity, &bones[hand as usize], weights[hand as usize]);
        }
        motion.hands_pinned = true;
    }
}

/// Through a pull-up from a hang, the feet push on the wall until this far
/// through the move, then let go by this point (fractions of the move).
pub const BRACE_RELEASE_START: f32 = 0.3;
pub const BRACE_RELEASE_END: f32 = 0.55;

/// Feet planted on the wall under a hang, and pushing through the first part
/// of the pull-up from it (see `ParkourMotion::brace`). Dangling legs while
/// climbing read as being hauled up by the arms alone.
fn brace_feet(
    commands: &mut Commands,
    entity: Entity,
    clips: &ParkourAnimations,
    motion: &mut ParkourMotion,
    names: &Query<&Name>,
    children: &Query<&Children>,
    dt: f32,
) {
    let weight = match motion.brace {
        None => 0.0,
        Some(_) if motion.state == ParkourState::Hanging => 1.0,
        Some(_) => motion.traversal.map_or(0.0, |t| {
            let x = ((t.progress() - BRACE_RELEASE_START) / (BRACE_RELEASE_END - BRACE_RELEASE_START)).clamp(0.0, 1.0);
            1.0 - x * x * (3.0 - 2.0 * x)
        }),
    };
    if weight <= 0.0 {
        motion.feet_hold = None;
        if motion.feet_pinned {
            let bones = motion.foot_bones.clone();
            for bone in &bones {
                set_weight(commands, entity, bone, 0.0);
            }
            motion.feet_pinned = false;
        }
        return;
    }
    if !motion.feet_pinned {
        let mut resolved = [String::new(), String::new()];
        for (slot, wanted) in [&clips.left_foot, &clips.right_foot].into_iter().enumerate() {
            if let Some((bone, name)) = resolve_bone(entity, wanted, names, children) {
                ensure_hand_ik(commands, bone);
                resolved[slot] = name;
            }
        }
        motion.foot_bones = resolved;
    }
    let Some(points) = motion.brace else { return };
    // Hanging, the feet step along the wall as the body shimmies; through
    // the pull-up they push from where they last stood.
    let place = if motion.state == ParkourState::Hanging {
        step_feet(motion, points, dt)
    } else {
        motion.feet_hold.map_or(points, |f| f.hold)
    };
    let bones = motion.foot_bones.clone();
    for (i, bone) in bones.iter().enumerate() {
        if bone.is_empty() {
            continue;
        }
        commands.trigger(
            ScriptAction::new("ik_set_target", entity)
                .arg("bone", bone.as_str())
                .arg("target", place[i]),
        );
        set_weight(commands, entity, bone, weight);
    }
    motion.feet_pinned = true;
}

/// Braced feet on the wall while hanging, foot over foot: each keeps its spot
/// until the body has moved far enough from it, then steps to a new one,
/// lifted off the wall, one foot at a time. Pinned to spots that slid with
/// the body, the legs hung still while the arms worked along the ledge.
fn step_feet(motion: &mut ParkourMotion, points: [Vec3; 2], dt: f32) -> [Vec3; 2] {
    let out = motion.hang.map_or(Vec3::ZERO, |g| g.wall_normal.with_y(0.0).normalize_or_zero());
    let feet = motion
        .feet_hold
        .get_or_insert(crate::state::HangHands { hold: points, reaching: None });
    // A new hang somewhere else (a hop, a corner): stand there at once.
    if (0..2).any(|i| feet.hold[i].distance(points[i]) > FOOT_SNAP) {
        *feet = crate::state::HangHands { hold: points, reaching: None };
    }
    let mut place = feet.hold;
    match feet.reaching {
        Some((i, from, to, t)) => {
            let t = (t + dt / FOOT_STEP_TIME).min(1.0);
            let lift = (t * std::f32::consts::PI).sin();
            place[i] = from.lerp(to, t) + out * (lift * FOOT_STEP_OUT) + Vec3::Y * (lift * FOOT_STEP_LIFT);
            if t >= 1.0 {
                feet.hold[i] = to;
                feet.reaching = None;
            } else {
                feet.reaching = Some((i, from, to, t));
            }
        }
        None => {
            let behind = |i: usize| (feet.hold[i] - points[i]).length();
            let i = if behind(0) >= behind(1) { 0 } else { 1 };
            if behind(i) > FOOT_STEP_AFTER {
                let travel = (points[i] - feet.hold[i]).normalize_or_zero();
                let to = points[i] + travel * (FOOT_STEP_AFTER * 0.5);
                feet.reaching = Some((i, feet.hold[i], to, 0.0));
            }
        }
    }
    place
}

/// How far the body moves from a braced foot before it steps, in metres. A
/// little more than the hands' reach, so the feet follow the hands rather
/// than move with them.
const FOOT_STEP_AFTER: f32 = 0.17;
/// How long one step takes, in seconds.
const FOOT_STEP_TIME: f32 = 0.2;
/// How far a stepping foot comes off the wall, and up, at mid-step.
const FOOT_STEP_OUT: f32 = 0.08;
const FOOT_STEP_LIFT: f32 = 0.06;
/// A foot this far from where it belongs has not been stepped away from: the
/// hang moved, and the feet are planted again where it now is.
const FOOT_SNAP: f32 = 0.7;

/// Half the gap between the hands on a lip, in metres.
const HANG_HAND_SPREAD: f32 = 0.24;
/// How far the body moves from a hand before that hand reaches for a new
/// hold, in metres.
const HANG_REACH_AFTER: f32 = 0.14;
/// How long one reach takes, in seconds.
const HANG_REACH_TIME: f32 = 0.16;
/// How high a reaching hand lifts off the lip at the middle of its reach.
const HANG_REACH_LIFT: f32 = 0.07;
/// The wrist's height relative to the lip's top when the hand is hooked
/// over it: below it, so the fingers (about 0.15 m from the wrist, already
/// curled in the hang pose) reach over the edge.
const HANG_WRIST: f32 = -0.07;

/// Hands on the lip while hanging, hand over hand as the body shimmies.
///
/// Both hands are pinned by IK at all times during a hang: the hang pose is
/// one frame of a climb clip, whose hands only roughly meet a lip of the
/// height it was keyed for. Each hand keeps its hold until the body has
/// moved `HANG_REACH_AFTER` from it, then reaches past where it would sit to
/// a new hold, lifted, while the other hand stays put.
fn hold_the_lip(
    commands: &mut Commands,
    entity: Entity,
    motion: &mut ParkourMotion,
    bones: &[String; 2],
    dt: f32,
) {
    let Some(grip) = motion.hang else { return };
    let rest = rest_hands(&grip, motion.lip_room);
    let hands = motion.hang_hands.get_or_insert(crate::state::HangHands { hold: rest, reaching: None });

    let mut place = hands.hold;
    match hands.reaching {
        Some((i, from, to, t)) => {
            let t = (t + dt / HANG_REACH_TIME).min(1.0);
            let lift = (t * std::f32::consts::PI).sin() * HANG_REACH_LIFT;
            place[i] = from.lerp(to, t) + Vec3::Y * lift;
            if t >= 1.0 {
                hands.hold[i] = to;
                hands.reaching = None;
            } else {
                hands.reaching = Some((i, from, to, t));
            }
        }
        None => {
            // The hand furthest from where it belongs reaches, past its
            // resting spot by a little in the direction of travel, so the
            // next reach is not due at once.
            let behind = |i: usize| (hands.hold[i] - rest[i]).with_y(0.0).length();
            let i = if behind(0) >= behind(1) { 0 } else { 1 };
            if behind(i) > HANG_REACH_AFTER {
                let travel = (rest[i] - hands.hold[i]).with_y(0.0).normalize_or_zero();
                let to = rest[i] + travel * (HANG_REACH_AFTER * 0.5);
                hands.reaching = Some((i, hands.hold[i], to, 0.0));
            }
        }
    }

    for (i, bone) in bones.iter().enumerate() {
        if bone.is_empty() {
            continue;
        }
        commands.trigger(
            ScriptAction::new("ik_set_target", entity)
                .arg("bone", bone.as_str())
                .arg("target", place[i] + Vec3::Y * HANG_WRIST),
        );
        set_weight(commands, entity, bone, 1.0);
    }
}

/// Where the hands rest on the lip of `grip`: `[left, right]`, a hand's
/// spread either side of the hold. `room` is how much lip there is each
/// side (see `ParkourMotion::lip_room`): a hand with none under it holds the
/// end of the ledge instead, round on its end face, the way a hand at the
/// end of a ledge wraps its corner.
pub fn rest_hands(grip: &crate::state::HangGrip, room: [f32; 2]) -> [Vec3; 2] {
    // The character faces the wall; its left is up crossed with that.
    let facing = -grip.wall_normal.with_y(0.0).normalize_or_zero();
    let left = Vec3::Y.cross(facing).normalize_or_zero();
    // On the edge itself, not at the grip's point: that is a hold point on
    // the top surface, deep enough to probe, and hands there sat flat on top
    // of the ledge instead of hooked over it.
    let edge = crate::probe::hand_on_lip(grip.point, grip.wall_normal);
    // On a sloped lip the higher hand is higher. `left` is the direction the
    // grip's slope is measured along (`wall_normal x Y`).
    let n = grip.wall_normal.with_y(0.0).normalize_or_zero();
    let mut hands = [Vec3::ZERO; 2];
    for (i, dir) in [left, -left].into_iter().enumerate() {
        let sign = if i == 0 { 1.0 } else { -1.0 };
        if room[i] >= HANG_HAND_SPREAD + HAND_HALF_WIDTH {
            hands[i] = edge + dir * HANG_HAND_SPREAD + Vec3::Y * (sign * grip.slope * HANG_HAND_SPREAD);
        } else {
            // The end face: just out from it, a little back from the front.
            let r = room[i].max(0.0);
            hands[i] = grip.point
                + dir * (r + END_HAND_OUT)
                + n * (crate::probe::HOLD_INSET - END_HAND_BACK)
                + Vec3::Y * (sign * grip.slope * r);
        }
    }
    hands
}

/// Half a hand's width: a hand needs this much lip past where it is placed.
const HAND_HALF_WIDTH: f32 = 0.04;
/// A hand holding the end of a ledge: how far out from the end face the
/// wrist is, and how far back from the front edge.
const END_HAND_OUT: f32 = 0.035;
const END_HAND_BACK: f32 = 0.09;

/// The hands going round a corner, `t` (`0..1`) through it: the leading hand
/// crosses to the new face over the first part, the other follows over the
/// last, each over the corner's edge rather than through it. One hand is on
/// the ledge the whole way, as the body swings round below them.
fn hands_round_corner(
    commands: &mut Commands,
    entity: Entity,
    corner: &crate::state::CornerMove,
    t: f32,
    bones: &[String; 2],
) {
    let ease = |x: f32| {
        let x = x.clamp(0.0, 1.0);
        x * x * (3.0 - 2.0 * x)
    };
    // The corner's edge, out where the hands go: just in front of both faces.
    let out = (corner.from_normal + corner.to_normal).with_y(0.0) * crate::probe::hand_on_lip(Vec3::ZERO, Vec3::X).x;
    for (i, bone) in bones.iter().enumerate() {
        if bone.is_empty() {
            continue;
        }
        let (start, end) = if i == corner.lead { (0.0, 0.45) } else { (0.5, 0.95) };
        let a = ease((t - start) / (end - start));
        let (from, to) = (corner.from_hands[i], corner.to_hands[i]);
        // Round the end of a thin wall the two faces point opposite ways and
        // the hands go over its top instead.
        let edge = (corner.pivot + out).with_y((from.y + to.y) * 0.5 + if out.length_squared() < 1e-4 { 0.08 } else { 0.0 });
        // Over the edge: a curve through the corner, lifted mid-reach.
        let inv = 1.0 - a;
        let place = from * (inv * inv) + edge * (2.0 * inv * a) + to * (a * a)
            + Vec3::Y * ((a * std::f32::consts::PI).sin() * HANG_REACH_LIFT);
        commands.trigger(
            ScriptAction::new("ik_set_target", entity)
                .arg("bone", bone.as_str())
                .arg("target", place + Vec3::Y * HANG_WRIST),
        );
        set_weight(commands, entity, bone, 1.0);
    }
}

/// The real name of the bone called `wanted` under `root`.
///
/// Usually the same name. But entity names are unique across the whole
/// scene, so when the same model is in it twice the second copy's bones are
/// renumbered (`hand_l` becomes `hand_l_1`), and an IK action sent with the
/// authored name would find the *other* character's hand or none. An exact
/// match under this character wins; otherwise the renumbered form of it.
fn resolve_bone(
    root: Entity,
    wanted: &str,
    names: &Query<&Name>,
    children: &Query<&Children>,
) -> Option<(Entity, String)> {
    if wanted.is_empty() {
        return None;
    }
    let renumbered = |n: &str| {
        n.strip_prefix(wanted)
            .and_then(|rest| rest.strip_prefix('_'))
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut fallback = None;
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if let Ok(name) = names.get(e) {
            let n = name.as_str();
            if n == wanted {
                return Some((e, n.to_string()));
            }
            if fallback.is_none() && renumbered(n) {
                fallback = Some((e, n.to_string()));
            }
        }
        if let Ok(kids) = children.get(e) {
            stack.extend(kids.iter());
        }
    }
    fallback
}

/// Give a hand bone a Two Bone Ik at weight 0 if it has none.
///
/// Added here at runtime rather than asked of the user, because it cannot be
/// authored: a model's bones are rebuilt from the model file whenever the
/// scene loads, so a component put on one in the editor is not saved. By
/// reflection, so this plugin still links no IK crate; a build without IK
/// simply has no such type registered and the hands keep their animation.
fn ensure_hand_ik(commands: &mut Commands, bone: Entity) {
    commands.queue(move |world: &mut World| {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let Some(registration) = registry.get_with_short_type_path("TwoBoneIk") else {
            return;
        };
        let (Some(component), Some(default)) = (
            registration.data::<ReflectComponent>(),
            registration.data::<ReflectDefault>(),
        ) else {
            return;
        };
        let Ok(mut entity) = world.get_entity_mut(bone) else {
            return;
        };
        if component.reflect(entity.as_readonly()).is_some() {
            return;
        }
        let mut ik = default.default();
        if let ReflectMut::Struct(s) = ik.reflect_mut() {
            if let Some(w) = s.field_mut("weight") {
                w.apply(&0.0f32);
            }
        }
        component.insert(&mut entity, ik.as_partial_reflect(), &registry);
    });
}

fn set_weight(commands: &mut Commands, entity: Entity, bone: &str, weight: f32) {
    if bone.is_empty() {
        return;
    }
    commands.trigger(
        ScriptAction::new("ik_set_weight", entity)
            .arg("bone", bone)
            .arg("weight", weight),
    );
}

/// Pick the clip for the current state and crossfade to it if it changed.
pub fn drive_parkour_animation(
    mut queue: Option<ResMut<AnimationCommandQueue>>,
    mut characters: Query<(
        Entity,
        &ParkourController,
        &ParkourAnimations,
        &mut ParkourMotion,
    )>,
) {
    let Some(queue) = queue.as_mut() else {
        return;
    };

    for (entity, controller, clips, mut motion) in &mut characters {
        let ground_speed = Vec3::new(motion.velocity.x, 0.0, motion.velocity.z).length();
        let (clip, looping) = match motion.state {
            ParkourState::Grounded => {
                if ground_speed < 0.2 {
                    (&clips.idle, true)
                } else if ground_speed < controller.walk_speed * 1.2 {
                    (&clips.walk, true)
                } else {
                    (&clips.run, true)
                }
            }
            // Rising vs falling, rather than "jumped": a character who walked
            // off a ledge is falling, and should not play the jump clip.
            ParkourState::Airborne => {
                if motion.velocity.y > 0.5 {
                    (&clips.jump, false)
                } else {
                    (&clips.fall, true)
                }
            }
            ParkourState::Vaulting | ParkourState::Mantling => {
                let kind = motion.traversal.map(|t| t.kind).unwrap_or_default();
                let mirrored = motion
                    .traversal
                    .and_then(|t| t.path)
                    .is_some_and(|p| std::ptr::eq(p.clip, &crate::clips::SAFETY_VAULT_MIRROR));
                let clip = match kind {
                    TraversalKind::Vault if mirrored => &clips.vault_mirror,
                    TraversalKind::Vault => &clips.vault,
                    TraversalKind::StepUp => &clips.step_up,
                    TraversalKind::ClimbLow => &clips.climb_low,
                    TraversalKind::ClimbHigh => &clips.climb_high,
                    TraversalKind::Mantle => &clips.mantle,
                    TraversalKind::ClimbDown => &clips.climb_down,
                    // A hop keeps the hang pose: the move is short and both
                    // ends are hangs.
                    TraversalKind::HopUp | TraversalKind::HopDown | TraversalKind::Corner | TraversalKind::Leap => {
                        &clips.hang
                    }
                };
                (clip, false)
            }
            ParkourState::Hanging => {
                // Shimmying keeps a non-zero velocity purely so this (and the
                // read-state mirror) can tell the two apart — a hang never
                // moves by integrating it.
                if ground_speed > 0.05 && !clips.shimmy.is_empty() {
                    (&clips.shimmy, true)
                } else {
                    (&clips.hang, true)
                }
            }
            ParkourState::ClimbingLadder => (&clips.climb, true),
            ParkourState::WallRunning => (&clips.wall_run, true),
            ParkourState::WallClimbing => (&clips.wall_climb, true),
            ParkourState::Swinging => (&clips.swing, true),
        };

        if clip.is_empty() || *clip == motion.last_clip {
            continue;
        }
        // Climbing down plays its clip backwards, from `climb_down_from` to
        // `climb_down_to`, at the rate that lands on the hang pose as the move
        // reaches the hang.
        if let Some(t) = motion.traversal.filter(|t| t.kind == TraversalKind::ClimbDown) {
            let span = (clips.climb_down_from - clips.climb_down_to).max(0.05);
            queue.commands.push(AnimationCommand::Crossfade {
                entity,
                name: clip.clone(),
                duration: clips.blend,
                looping: false,
            });
            queue.commands.push(AnimationCommand::Seek { entity, time: clips.climb_down_from });
            queue.commands.push(AnimationCommand::SetSpeed {
                entity,
                speed: -span / t.duration.max(0.05),
            });
            motion.last_clip = clip.clone();
            continue;
        }
        // A traversal's clip starts with the move and plays at the rate that
        // ends it with the move, so the hands land when the body reaches the
        // obstacle. Anything else plays at the clip's own speed.
        let rate = motion.traversal.map(|t| t.clip_rate()).unwrap_or(1.0);
        queue.commands.push(AnimationCommand::Crossfade {
            entity,
            name: clip.clone(),
            duration: clips.blend,
            looping,
        });
        queue.commands.push(AnimationCommand::SetSpeed { entity, speed: rate });
        motion.last_clip = clip.clone();
    }
}
