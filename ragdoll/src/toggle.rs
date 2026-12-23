//! Ragdoll activation. The script calls land here as `renzora::ScriptAction`s
//! (the same indirection the engine's physics script functions use for
//! `apply_force` etc.) and only edit the `Ragdoll` component;
//! `apply_ragdoll_state` is the single place that reacts to it changing, so a
//! script call and an Inspector edit behave identically.
//!
//! Which bones simulate is `Ragdoll.bone`'s subtree (all of them when empty),
//! and how they hand the pose over depends on `Ragdoll.blend`; see
//! [`crate::blend`] for the blended and get-up paths.

use crate::blend::{BoneBlend, RagdollBlendState};
use crate::{Ragdoll, RagdollBone};
use bevy::animation::AnimatedBy;
use bevy::prelude::*;
use renzora::physics::{PhysicsBodyData, PhysicsBodyType};
use renzora::{AnimationCommand, AnimationCommandQueue, ScriptAction, ScriptActionValue};

/// A `blend` at or above this is a full ragdoll, which takes the bones away
/// from the animation player entirely instead of blending.
pub(crate) const FULL_BLEND: f32 = 0.999;

/// Holds a bone's `AnimatedBy` link while it is ragdolling, so deactivation can
/// reconnect the bone to the exact `AnimationPlayer` that drove it.
///
/// Pausing the player is **not** enough to free a bone for physics: Bevy's
/// `animate_targets` keeps writing the (now frozen) clip pose onto every bone
/// it drives each frame, stamping the pose back over the solver and pinning the
/// skeleton in place. Severing `AnimatedBy` is what actually stops that write;
/// the `renzora_animation` skeleton tagger notes "missing `AnimatedBy` means
/// clips silently do nothing". We deliberately leave `AnimationTargetId` on the
/// bone: it's the flag `ensure_animation_targets` keys off, so removing it would
/// make that system re-add `AnimatedBy` and undo the handoff.
///
/// Only a *full* ragdoll severs the link. A blended or partial one needs the
/// animation still playing, for the blend and for the bones that are not
/// ragdolling.
#[derive(Component, Clone, Copy)]
pub(crate) struct StashedAnimatedBy(Entity);

fn arg_f32(action: &ScriptAction, key: &str) -> Option<f32> {
    match action.args.get(key)? {
        ScriptActionValue::Float(f) => Some(*f),
        ScriptActionValue::Int(i) => Some(*i as f32),
        _ => None,
    }
}

pub fn handle_ragdoll_script_actions(
    trigger: On<ScriptAction>,
    mut ragdolls: Query<&mut Ragdoll>,
) {
    let action = trigger.event();
    let Ok(mut ragdoll) = ragdolls.get_mut(action.entity) else {
        return;
    };
    match action.name.as_str() {
        "enable_ragdoll" => {
            // The classic call means the whole skeleton, fully simulated, even
            // if a partial ragdoll was set up earlier.
            ragdoll.active = true;
            ragdoll.bone.clear();
            ragdoll.blend = 1.0;
        }
        "disable_ragdoll" => ragdoll.active = false,
        "enable_partial_ragdoll" => {
            ragdoll.active = true;
            ragdoll.bone = match action.args.get("bone") {
                Some(ScriptActionValue::String(s)) => s.clone(),
                _ => String::new(),
            };
            if let Some(b) = arg_f32(action, "blend") {
                ragdoll.blend = b.clamp(0.0, 1.0);
            }
        }
        "set_ragdoll_blend" => {
            if let Some(b) = arg_f32(action, "blend") {
                let b = b.clamp(0.0, 1.0);
                // Only touch the component when it changes: every write marks it
                // changed, and a change re-walks the skeleton.
                if (ragdoll.blend - b).abs() > f32::EPSILON {
                    ragdoll.blend = b;
                }
            }
        }
        "set_ragdoll_get_up_time" => {
            if let Some(s) = arg_f32(action, "seconds") {
                ragdoll.get_up_time = s.max(0.0);
            }
        }
        _ => {}
    }
}

/// The per-skeleton settings [`apply_ragdoll_state`] walks one skeleton with.
struct Walk<'a> {
    root: Entity,
    active: bool,
    full: bool,
    bone_name: &'a str,
}

/// The queries the walk reads, grouped so the recursion carries one argument.
#[derive(bevy::ecs::system::SystemParam)]
pub struct WalkQueries<'w, 's> {
    children: Query<'w, 's, &'static Children>,
    names: Query<'w, 's, &'static Name>,
    animated_by: Query<'w, 's, &'static AnimatedBy>,
    stashed: Query<'w, 's, &'static StashedAnimatedBy>,
}

/// Re-applies the ragdoll's state to its bones whenever `Ragdoll` changes,
/// including the frame it is added. That first run is a harmless no-op: no
/// `RagdollBone`s exist yet (`generate::build_ragdolls`'s inserts haven't been
/// applied), and the default `active: false` matches the `Kinematic` state
/// bones are generated in.
///
/// For each bone: inside the chosen subtree and active, it becomes `Dynamic`;
/// otherwise `Kinematic`. A full ragdoll severs the bones' animation links
/// (see [`StashedAnimatedBy`]) and pauses the animator; anything less keeps
/// both, and [`crate::blend`] mixes the two poses.
pub fn apply_ragdoll_state(
    mut changed: Query<(Entity, &Ragdoll, Option<&mut RagdollBlendState>), Changed<Ragdoll>>,
    q: WalkQueries,
    mut bones: Query<(&mut PhysicsBodyData, &Transform, Option<&mut BoneBlend>), With<RagdollBone>>,
    mut commands: Commands,
    mut anim_queue: Option<ResMut<AnimationCommandQueue>>,
) {
    for (root, ragdoll, state) in &mut changed {
        let full = ragdoll.blend >= FULL_BLEND;
        let walk = Walk { root, active: ragdoll.active, full, bone_name: &ragdoll.bone };
        // A partial ragdoll whose bone is not found simulates nothing rather
        // than everything: a typo should not drop the whole character.
        let whole = ragdoll.bone.is_empty();
        if !whole && ragdoll.active && !subtree_exists(root, &ragdoll.bone, &q.children, &q.names) {
            warn!("Ragdoll on {root:?}: no bone named '{}' under it", ragdoll.bone);
        }
        set_bones_recursive(&walk, &q, root, whole, &mut bones, &mut commands);

        let pause = ragdoll.active && full && whole;
        let was_active;
        match state {
            Some(mut state) => {
                was_active = state.was_active;
                state.was_active = ragdoll.active;
                if was_active && !ragdoll.active {
                    state.fade = if ragdoll.get_up_time > 0.0 { 1.0 / ragdoll.get_up_time } else { f32::INFINITY };
                    // A whole-body ragdoll gets up where it fell, not where
                    // it started. A partial one never left its root.
                    if whole && full {
                        commands.entity(root).try_insert(GetUpHere);
                    }
                }
                if pause != state.paused {
                    state.paused = pause;
                    push_pause(&mut anim_queue, root, pause);
                }
            }
            None => {
                commands.entity(root).try_insert(RagdollBlendState {
                    was_active: ragdoll.active,
                    paused: pause,
                    ..default()
                });
                if pause {
                    push_pause(&mut anim_queue, root, true);
                }
            }
        }
    }
}

/// On a ragdoll root that just switched off: move it to where the body lies
/// before the get-up blend starts. See [`get_up_where_fallen`].
#[derive(Component)]
pub(crate) struct GetUpHere;

/// Furthest below the hips the ground is looked for, in metres.
const GROUND_SEARCH: f32 = 20.0;

/// Move each ragdoll that just switched off to where its body lies: the root
/// under the hips, on the ground found below them.
///
/// The ragdoll moves the bones and never the root, so a character that fell
/// off a ledge and got up did it back on the ledge, its body sliding up out
/// of the fall. The top bones are given the opposite offset, so on this frame
/// the body does not move at all; it is the pose the get-up blends toward
/// (the animation, or the pose from before the fall) that now stands where
/// the body lies.
///
/// The query is a parameter, not `world.query_filtered`: this runs every
/// frame and almost always finds nothing, and a query built inside it is
/// matched against every archetype each time.
pub fn get_up_where_fallen(world: &mut World, getting_up: &mut QueryState<Entity, With<GetUpHere>>) {
    let roots: Vec<Entity> = getting_up.iter(world).collect();
    for root in roots {
        world.entity_mut(root).remove::<GetUpHere>();

        // The ragdoll's bones, and the top ones: those not hanging off
        // another bone, which the root's move would carry along.
        let mut bones = Vec::new();
        let mut stack = vec![root];
        while let Some(e) = stack.pop() {
            if world.get::<RagdollBone>(e).is_some() {
                bones.push(e);
            }
            if let Some(kids) = world.get::<Children>(e) {
                stack.extend(kids.iter());
            }
        }
        let tops: Vec<Entity> = bones
            .iter()
            .copied()
            .filter(|&b| {
                world.get::<ChildOf>(b).is_none_or(|p| world.get::<RagdollBone>(p.parent()).is_none())
            })
            .collect();
        if tops.is_empty() {
            continue;
        }
        // The hips: down from each top bone to the first one the skeleton
        // branches at (spine one way, legs the other). Not the top bone
        // itself: many rigs put a `root` bone at the feet above the pelvis,
        // and lying down that sits a leg's length away from the body, so the
        // character got up where its feet had been.
        let branch = |mut bone: Entity| -> Entity {
            loop {
                let kids: Vec<Entity> = world
                    .get::<Children>(bone)
                    .map(|c| c.iter().filter(|&k| world.get::<RagdollBone>(k).is_some()).collect())
                    .unwrap_or_default();
                match kids.as_slice() {
                    [only] => bone = *only,
                    _ => return bone,
                }
            }
        };
        let hips = tops
            .iter()
            .filter_map(|&t| world.get::<GlobalTransform>(branch(t)).map(|g| g.translation()))
            .sum::<Vec3>()
            / tops.len() as f32;
        let Some(root_at) = world.get::<GlobalTransform>(root).map(|g| g.translation()) else {
            continue;
        };

        let ground = {
            use renzora::physics::{Cast, PhysicsBackends, PhysicsDim};
            let cast = Cast::ray(PhysicsDim::D3, hips + Vec3::Y * 0.25, Vec3::NEG_Y, GROUND_SEARCH)
                .excluding(bones.iter().copied().chain([root]))
                .colliding_with(!crate::generate::RAGDOLL_LAYER);
            PhysicsBackends::cast_one(world, cast).map(|hit| hit.point.y)
        };
        let mut target = Vec3::new(hips.x, ground.unwrap_or(root_at.y), hips.z);
        if let Some(body) = world.get::<crate::generate::RagdollBody>(root).copied() {
            let scale = world.get::<GlobalTransform>(root).map_or(1.0, |g| g.scale().max_element());
            let exclude: Vec<Entity> = bones.iter().copied().chain([root]).collect();
            target = clear_of_walls(world, target, body.radius * scale, &exclude);
        }
        let delta = target - root_at;
        if delta.length_squared() < 1e-6 {
            continue;
        }

        // Each top bone's parent, as it is now (before the move), turns the
        // world offset into that bone's own space.
        let undo: Vec<(Entity, Vec3)> = tops
            .iter()
            .filter_map(|&t| {
                let parent = world.get::<ChildOf>(t)?.parent();
                let to_local = world.get::<GlobalTransform>(parent)?.affine().inverse();
                Some((t, to_local.transform_vector3(delta)))
            })
            .collect();

        let root_delta = match world.get::<ChildOf>(root).and_then(|p| world.get::<GlobalTransform>(p.parent())) {
            Some(parent) => parent.affine().inverse().transform_vector3(delta),
            None => delta,
        };
        if let Some(mut t) = world.get_mut::<Transform>(root) {
            t.translation += root_delta;
        }
        for (bone, local) in undo {
            if let Some(mut t) = world.get_mut::<Transform>(bone) {
                t.translation -= local;
            }
            if let Some(mut b) = world.get_mut::<BoneBlend>(bone) {
                b.physics.translation -= local;
            }
        }
    }
}

/// Rays out from where the body will stand, at knee, waist and chest height.
const WALL_PROBE_HEIGHTS: [f32; 3] = [0.3, 0.55, 0.75];
/// Directions around the body the rays go in.
const WALL_PROBE_DIRECTIONS: usize = 12;
/// Rounds of pushing: a body pressed into a corner moves off one wall, then
/// the other.
const WALL_PROBE_ROUNDS: usize = 3;

/// `feet` moved out of the walls around it, so a body standing there with
/// `radius` is clear of them.
///
/// A body that fell against a wall lies with its hips beside it, and standing
/// up on that spot put its back and shoulders into the wall. Rays from where
/// it will stand find anything closer than its width and push away from it;
/// the floor and anything below the knees is left alone, so a body that fell
/// onto a step does not walk off it.
fn clear_of_walls(world: &World, feet: Vec3, radius: f32, exclude: &[Entity]) -> Vec3 {
    use renzora::physics::{Cast, PhysicsBackends, PhysicsDim};
    if radius <= 0.0 {
        return feet;
    }
    let height = radius / crate::generate::BODY_RADIUS_SHARE;
    let mut at = feet;
    for _ in 0..WALL_PROBE_ROUNDS {
        let mut push = Vec3::ZERO;
        for share in WALL_PROBE_HEIGHTS {
            let origin = at + Vec3::Y * height * share;
            // The furthest push each way along x and z, not the sum over every
            // ray that sees the same wall, which would push several times too
            // far. Walls on opposite sides cancel to the middle between them.
            let (mut lo, mut hi) = (Vec3::ZERO, Vec3::ZERO);
            for i in 0..WALL_PROBE_DIRECTIONS {
                let angle = i as f32 / WALL_PROBE_DIRECTIONS as f32 * std::f32::consts::TAU;
                let dir = Vec3::new(angle.cos(), 0.0, angle.sin());
                let cast = Cast::ray(PhysicsDim::D3, origin, dir, radius)
                    .excluding(exclude.iter().copied())
                    .colliding_with(!crate::generate::RAGDOLL_LAYER);
                let Some(hit) = PhysicsBackends::cast_one(world, cast) else { continue };
                // Push along the wall's own normal, flattened: a ray grazing a
                // wall at an angle still moves the body straight off it.
                let away = Vec3::new(hit.normal.x, 0.0, hit.normal.z).normalize_or(-dir);
                let depth = (radius - hit.distance) * away.dot(-dir).max(0.0);
                let step = away * depth;
                lo = lo.min(step);
                hi = hi.max(step);
            }
            let deepest = lo + hi;
            if deepest.length_squared() > push.length_squared() {
                push = deepest;
            }
        }
        if push.length_squared() < 1e-6 {
            break;
        }
        at += push;
    }
    at
}

fn push_pause(queue: &mut Option<ResMut<AnimationCommandQueue>>, entity: Entity, pause: bool) {
    if let Some(queue) = queue {
        queue.commands.push(if pause {
            AnimationCommand::Pause { entity }
        } else {
            AnimationCommand::Resume { entity }
        });
    }
}

fn subtree_exists(root: Entity, bone: &str, children: &Query<&Children>, names: &Query<&Name>) -> bool {
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if names.get(e).is_ok_and(|n| n.as_str() == bone) {
            return true;
        }
        if let Ok(kids) = children.get(e) {
            stack.extend(kids.iter());
        }
    }
    false
}

fn set_bones_recursive(
    walk: &Walk,
    q: &WalkQueries,
    entity: Entity,
    in_set: bool,
    bones: &mut Query<(&mut PhysicsBodyData, &Transform, Option<&mut BoneBlend>), With<RagdollBone>>,
    commands: &mut Commands,
) {
    let in_set = in_set
        || (!walk.bone_name.is_empty() && q.names.get(entity).is_ok_and(|n| n.as_str() == walk.bone_name));
    if let Ok((mut body, transform, blend)) = bones.get_mut(entity) {
        let simulate = walk.active && in_set;
        let sever = simulate && walk.full;
        let wanted = if simulate { PhysicsBodyType::RigidBody } else { PhysicsBodyType::KinematicBody };
        if body.body_type != wanted {
            body.body_type = wanted;
        }
        if sever {
            // Hand the bone to physics: stash and sever its player link so
            // `animate_targets` stops overwriting the solver every frame. The
            // `if let` makes re-activation idempotent (nothing to stash once the
            // link is already gone).
            if let Ok(by) = q.animated_by.get(entity) {
                commands
                    .entity(entity)
                    .insert(StashedAnimatedBy(by.0))
                    .remove::<AnimatedBy>();
            }
        } else if let Ok(saved) = q.stashed.get(entity) {
            // Give the bone back to the animator: reconnect the exact player it
            // was detached from, then drop the stash.
            commands
                .entity(entity)
                .insert(AnimatedBy(saved.0))
                .remove::<StashedAnimatedBy>();
        }
        match blend {
            Some(mut b) => {
                if simulate && !b.simulated {
                    b.before = *transform;
                }
                // A bone that was simulating when the ragdoll switched off stays
                // in the get-up blend; a re-activation starts the set afresh.
                b.involved = simulate || (!walk.active && (b.simulated || b.involved));
                b.simulated = simulate;
                b.linked = !sever;
                b.root = walk.root;
            }
            None => {
                commands.entity(entity).try_insert(BoneBlend {
                    root: walk.root,
                    physics: *transform,
                    before: *transform,
                    simulated: simulate,
                    linked: !sever,
                    involved: simulate,
                });
            }
        }
    }
    if let Ok(kids) = q.children.get(entity) {
        for kid in kids.iter() {
            set_bones_recursive(walk, q, kid, in_set, bones, commands);
        }
    }
}
