//! One-time bone -> physics-body generation, triggered when a `Ragdoll`
//! marker is added to a skeleton root.
//!
//! The skeleton's bone set comes from the nearest descendant `SkinnedMesh`'s
//! `joints` list (the same source of truth the editor's model flattener uses
//! to protect joint entities from collapsing) rather than
//! walking `Name`d entities, since not every named child of the root is a
//! bone.

use crate::{Ragdoll, RagdollBone};
use bevy::mesh::skinning::SkinnedMesh;
use bevy::prelude::*;
use renzora::physics::{
    CollisionShapeData, JointKind, PhysicsBodyData, PhysicsJoint, RuntimeOnlyPhysics,
};
use std::collections::{HashMap, HashSet};
use std::f32::consts::PI;

/// Bone sizes for a body whose joints span [`REFERENCE_HEIGHT`] from top to
/// bottom; every size below scales with the skeleton's own height, so a
/// child or a giant gets bones to match.
///
/// Sizing every bone from the skeleton's *average* bone length, as this did
/// before, let the many short finger and toe bones set it: on a mannequin
/// with fingers even the pelvis got the 3 cm minimum, and the body sank into
/// the floor and folded through itself. Height rather than the longest chain
/// of bones, because rigs disagree on where a chain starts: one with a root
/// bone at the feet and its arms out in a T-pose measured a 2.5 m reach and
/// got a 100 kg pelvis.
const REFERENCE_HEIGHT: f32 = 1.7;
/// Radius of a torso bone (one with much of the skeleton below it).
const TORSO_RADIUS: f32 = 0.11;
/// A bone with at least this many bones below it is torso.
const TORSO_DESCENDANTS: usize = 8;
/// Radius of the head.
const HEAD_RADIUS: f32 = 0.1;
/// A limb's radius as a share of its length, and its bounds.
const LIMB_RADIUS_SHARE: f32 = 0.22;
const LIMB_RADIUS_MIN: f32 = 0.02;
const LIMB_RADIUS_MAX: f32 = 0.075;
/// A leaf bone's (fingertip, toe) sphere as a share of its offset from its
/// parent, and its bounds.
const LEAF_RADIUS_SHARE: f32 = 0.5;
const LEAF_RADIUS_MIN: f32 = 0.012;
const LEAF_RADIUS_MAX: f32 = 0.05;
/// Bone mass per cubic metre of collider: a body is about as dense as water,
/// which makes a grown mannequin weigh around 70 kg.
const BONE_DENSITY: f32 = 1000.0;
/// Compliance at `Ragdoll::stiffness == 0.0`; `1.0` maps to `0.0` (rigid).
/// Compliance is weighed against the bodies' inverse masses, so it scales down
/// with the density: this is the 0.001 the joints were tuned with when bones
/// weighed a thousandth as much, and they hold together the same.
const MAX_JOINT_COMPLIANCE: f32 = 0.001 / BONE_DENSITY;
/// The collision layer ragdoll bones are on. The top layer, out of the way of
/// the low layers a project assigns first.
pub const RAGDOLL_LAYER: u32 = 1 << 31;
/// How many frames to keep polling for the skinned mesh before giving up. A
/// `Ragdoll` loaded from a scene races the async GLB instantiation that spawns
/// the skeleton, so the mesh usually isn't present for the first few frames;
/// 600 (~10s @ 60 Hz) is far more than any load needs, and only a genuinely
/// unskinned target ever reaches it.
const SKELETON_WAIT_FRAMES: u32 = 600;

/// Marker inserted on a `Ragdoll` root once its bone bodies have been generated,
/// so [`build_ragdolls`] builds exactly once even though it polls every frame.
#[derive(Component)]
pub struct RagdollBuilt;

pub fn build_ragdolls(
    mut commands: Commands,
    // Poll every frame (not just on `Added`): the skeleton is instantiated a few
    // frames after the `Ragdoll` component loads, so bailing on frame one would
    // permanently skip a scene-loaded ragdoll. `RagdollBuilt` stops the poll once
    // bodies exist.
    pending: Query<(Entity, &Ragdoll), Without<RagdollBuilt>>,
    skinned: Query<&SkinnedMesh>,
    children: Query<&Children>,
    transforms: Query<&Transform>,
    globals: Query<&GlobalTransform>,
    names: Query<&Name>,
    mut waited: Local<HashMap<Entity, u32>>,
) {
    for (root, ragdoll) in &pending {
        let Some(joints) = find_skinned_joints(root, &skinned, &children) else {
            // Skeleton not spawned yet — retry next frame, but bound the wait so a
            // truly unskinned target warns once instead of polling forever.
            let n = waited.entry(root).or_insert(0);
            *n += 1;
            if *n >= SKELETON_WAIT_FRAMES {
                warn!("Ragdoll on {root:?}: no SkinnedMesh found in its subtree after {SKELETON_WAIT_FRAMES} frames, giving up");
                commands.entity(root).insert(RagdollBuilt);
                waited.remove(&root);
            }
            continue;
        };
        if joints.is_empty() {
            continue;
        }
        let joint_set: HashSet<Entity> = joints.iter().copied().collect();

        // Bone -> its in-skeleton children (a bone authored as a glTF node
        // can have non-bone children too, e.g. attachment sockets; those are
        // filtered out by the `joint_set` membership check).
        let mut children_of: HashMap<Entity, Vec<Entity>> = HashMap::new();
        for &bone in &joints {
            let Ok(kids) = children.get(bone) else {
                continue;
            };
            for kid in kids.iter() {
                if joint_set.contains(&kid) {
                    children_of.entry(bone).or_default().push(kid);
                }
            }
        }

        let sizes = Sizing::of(root, &joints, &children_of, &globals);

        for &bone in &joints {
            let kids = children_of.get(&bone);
            let is_head = names.get(bone).is_ok_and(|n| n.as_str().to_ascii_lowercase().contains("head"));
            let (mut shape, volume) = bone_collider(bone, kids, &transforms, &sizes, is_head);
            // A ragdoll's bones collide with the world, not with each other:
            // sized to the body, neighbouring torso bones overlap at rest,
            // and bones that are not joined directly (spine and chest, the
            // chest and a shoulder) would push apart every step and shake
            // the body to pieces.
            shape.collision_layers = RAGDOLL_LAYER;
            shape.collides_with = !RAGDOLL_LAYER;

            commands.entity(bone).insert((
                RagdollBone,
                // Generated, so a scene save leaves the bone's body and collider
                // out and the next load builds them again.
                RuntimeOnlyPhysics,
                PhysicsBodyData {
                    mass: (volume * BONE_DENSITY).max(1e-4),
                    linear_damping: ragdoll.linear_damping,
                    angular_damping: ragdoll.angular_damping,
                    gravity_scale: ragdoll.gravity_scale,
                    ..PhysicsBodyData::kinematic_body()
                },
                shape,
            ));
        }

        // Only swing/twist resist bending — point compliance stays rigid so
        // limbs never visibly pull apart at the joint regardless of `stiffness`.
        let compliance = (1.0 - ragdoll.stiffness.clamp(0.0, 1.0)) * MAX_JOINT_COMPLIANCE;
        let swing = ragdoll.swing_limit_degrees.to_radians();
        let twist = ragdoll.twist_limit_degrees.to_radians();

        for (&parent, kids) in &children_of {
            for &kid in kids {
                let Ok(kid_transform) = transforms.get(kid) else {
                    continue;
                };
                // The bind-pose offset of the child bone, in the parent's
                // local space, is exactly where the two bones should stay
                // pinned together — using it as both anchors keeps the
                // ragdoll in its animated pose the instant it activates.
                commands.spawn(
                    PhysicsJoint::new(
                        parent,
                        kid,
                        JointKind::Spherical {
                            twist_axis: Vec3::Y,
                            swing_limit: Some(swing),
                            twist_limit: Some(twist),
                        },
                    )
                    .with_anchors(kid_transform.translation, Vec3::ZERO)
                    .with_compliance(compliance),
                );
            }
        }

        // Built once — stop polling this root. (Activation of an already-`active`
        // ragdoll is left to `toggle::apply_ragdoll_state`, which fires when the
        // flag is next set/toggled, by which point the skeleton is animation-ready.)
        waited.remove(&root);
        let radius = if sizes.root_height > 1e-3 { sizes.root_height * BODY_RADIUS_SHARE } else { 0.25 };
        commands.entity(root).insert((RagdollBuilt, RagdollBody { radius }));
        info!("Ragdoll on {root:?}: generated {} bone bodies", joints.len());
    }
}

/// Depth-first search from `root` for the first `SkinnedMesh`, returning its
/// joint entities. `None` if no skinned mesh exists under `root`.
fn find_skinned_joints(
    root: Entity,
    skinned: &Query<&SkinnedMesh>,
    children: &Query<&Children>,
) -> Option<Vec<Entity>> {
    let mut stack = vec![root];
    while let Some(entity) = stack.pop() {
        if let Ok(mesh) = skinned.get(entity) {
            return Some(mesh.joints.clone());
        }
        if let Ok(kids) = children.get(entity) {
            stack.extend(kids.iter());
        }
    }
    None
}

/// What a skeleton's bones are sized from: how big the body is overall, and
/// how much of the skeleton hangs off each bone.
struct Sizing {
    /// The skeleton's height over [`REFERENCE_HEIGHT`]: 1 for a grown human.
    scale: f32,
    /// Bones below each bone.
    descendants: HashMap<Entity, usize>,
    /// The joints' height in the root's space.
    root_height: f32,
}

/// Half a standing body's width over its height: 25 cm for a 1.7 m humanoid,
/// the shoulders and the arms hanging beside them.
pub(crate) const BODY_RADIUS_SHARE: f32 = 0.25 / REFERENCE_HEIGHT;

/// On a built ragdoll's root: how wide the body stands, in the root's space,
/// so the get-up can keep it out of walls.
#[derive(Component, Clone, Copy, Debug)]
pub struct RagdollBody {
    pub radius: f32,
}

impl Sizing {
    fn of(
        root: Entity,
        joints: &[Entity],
        children_of: &HashMap<Entity, Vec<Entity>>,
        globals: &Query<&GlobalTransform>,
    ) -> Self {
        let has_parent: HashSet<Entity> = children_of.values().flatten().copied().collect();
        let tops: Vec<Entity> = joints.iter().copied().filter(|j| !has_parent.contains(j)).collect();

        // The joints' spread along the character's own up axis, so a model
        // placed lying down or turned still measures its height. In bone
        // units: the colliders are in the bones' space, which is what the
        // physics scales by the bones' transforms.
        let to_root = globals.get(root).map(|g| g.affine().inverse()).unwrap_or_default();
        let (lo, hi) = joints
            .iter()
            .filter_map(|&j| globals.get(j).ok())
            .map(|g| to_root.transform_point3(g.translation()).y)
            .fold((f32::MAX, f32::MIN), |(lo, hi), y| (lo.min(y), hi.max(y)));
        let height = if hi > lo { hi - lo } else { 0.0 };
        let root_height = height;
        // Into the bones' own units: a rig whose armature is scaled (a glTF
        // authored in centimetres under a 0.01 armature) measures metres here
        // and sizes its colliders in centimetres.
        let bone_scale = tops
            .first()
            .and_then(|&t| globals.get(t).ok())
            .map(|g| (to_root.transform_vector3(g.affine().transform_vector3(Vec3::Y))).length())
            .filter(|s| *s > 1e-6)
            .unwrap_or(1.0);
        let height = height / bone_scale;

        let mut descendants = HashMap::new();
        fn count(bone: Entity, children_of: &HashMap<Entity, Vec<Entity>>, out: &mut HashMap<Entity, usize>) -> usize {
            let n = children_of
                .get(&bone)
                .into_iter()
                .flatten()
                .map(|&kid| 1 + count(kid, children_of, out))
                .sum();
            out.insert(bone, n);
            n
        }
        for &top in &tops {
            count(top, children_of, &mut descendants);
        }

        let scale = if height > 1e-3 { (height / REFERENCE_HEIGHT).clamp(0.05, 50.0) } else { 1.0 };
        Self { scale, descendants, root_height }
    }
}

/// The collider for one bone, with its volume: a capsule from the bone's
/// origin to its (averaged) children, or a sphere for a leaf bone and the
/// head.
///
/// The capsule is the contract's upright one, laid along the bone by turning
/// it and moving its centre to the bone's midpoint.
fn bone_collider(
    bone: Entity,
    kids: Option<&Vec<Entity>>,
    transforms: &Query<&Transform>,
    sizes: &Sizing,
    is_head: bool,
) -> (CollisionShapeData, f32) {
    let s = sizes.scale;
    let sphere = |r: f32| (CollisionShapeData::sphere(r), 4.0 / 3.0 * PI * r.powi(3));
    if is_head {
        // Centred above the neck joint, where the skull is.
        let r = HEAD_RADIUS * s;
        let (mut shape, volume) = sphere(r);
        shape.offset = Vec3::Y * r * 0.8;
        return (shape, volume);
    }

    let torso = sizes.descendants.get(&bone).copied().unwrap_or(0) >= TORSO_DESCENDANTS;
    let Some(kids) = kids.filter(|k| !k.is_empty()) else {
        let own = transforms.get(bone).map(|t| t.translation.length()).unwrap_or(0.0);
        return sphere((own * LEAF_RADIUS_SHARE).clamp(LEAF_RADIUS_MIN * s, LEAF_RADIUS_MAX * s));
    };

    let mut sum = Vec3::ZERO;
    let mut count = 0u32;
    for &kid in kids {
        if let Ok(t) = transforms.get(kid) {
            sum += t.translation;
            count += 1;
        }
    }
    let tip = sum / count.max(1) as f32;
    let length = tip.length();
    let radius = if torso {
        TORSO_RADIUS * s
    } else {
        (length * LIMB_RADIUS_SHARE).clamp(LIMB_RADIUS_MIN * s, LIMB_RADIUS_MAX * s)
    };
    if count == 0 || length < radius * 2.0 {
        // Too short for a capsule of this width (a hip bone, a short spine
        // segment): a ball, still at the bone's full width.
        return sphere(radius);
    }
    let half_height = length * 0.5;
    let shape = CollisionShapeData {
        offset: tip * 0.5,
        rotation: Quat::from_rotation_arc(Vec3::Y, tip / length),
        ..CollisionShapeData::capsule(radius, half_height)
    };
    let volume = PI * radius * radius * length + 4.0 / 3.0 * PI * radius.powi(3);
    (shape, volume)
}
