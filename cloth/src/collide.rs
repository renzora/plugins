//! Keeping cloth out of the scene's colliders.
//!
//! Once per frame per cloth, one overlap query through the physics API finds
//! the colliders around the sheet; their resolved shapes are placed in world
//! space, and every free point inside one is pushed to its surface. Points are
//! pushed out rather than swept: a cloth point moves a few millimetres a step,
//! far less than any collider is thick, so a point never passes through
//! between two checks.

use std::sync::Arc;

use bevy::math::Affine3A;
use bevy::prelude::*;
use renzora::physics::{
    HeightfieldData, Overlap, OverlapBatch, PhysicsBackends, PhysicsDim, ResolvedCollider,
    ResolvedShape,
};

use crate::Cloth;

/// A collider placed in world space.
pub(crate) enum Collider {
    Sphere { centre: Vec3, radius: f32 },
    /// A segment `a`..`b` swept by `radius`.
    Capsule { a: Vec3, b: Vec3, radius: f32 },
    Box { centre: Vec3, rotation: Quat, half: Vec3 },
    /// Axis along local Y.
    Cylinder { centre: Vec3, rotation: Quat, radius: f32, half_height: f32 },
    /// Heights over local X/Z; `to_local` takes a world point into the grid's
    /// space, `to_world` back.
    Heightfield { to_local: Affine3A, to_world: Affine3A, data: Arc<HeightfieldData> },
}

/// How far beyond the cloth's bounds to look for colliders: a step's worth of
/// movement and then some, so a falling sheet finds the floor before it
/// reaches it.
const SEARCH_MARGIN: f32 = 0.5;

/// The colliders near a cloth spanning `lo`..`hi`, placed in world space.
///
/// Trimesh colliders are left out: pushing a point out of a triangle soup
/// needs a closest-triangle search per point, and the scene's floors and walls
/// are boxes and heightfields. A sensor is left out because it never blocks.
pub(crate) fn near(world: &World, cloth_entity: Entity, cloth: &Cloth, lo: Vec3, hi: Vec3) -> Vec<Collider> {
    let half = (hi - lo) * 0.5 + Vec3::splat(SEARCH_MARGIN);
    let mut query = Overlap::new(
        PhysicsDim::D3,
        ResolvedShape::Cuboid { half_extents: half },
        (lo + hi) * 0.5,
    );
    query.exclude.push(cloth_entity);
    query.collides_with = cloth.collides_with;
    let mut batch = OverlapBatch { queries: vec![query], hits: Vec::new() };
    PhysicsBackends::overlap(world, &mut batch);

    let mut out = Vec::new();
    for entity in batch.hits.into_iter().flatten() {
        let (Some(collider), Some(transform)) =
            (world.get::<ResolvedCollider>(entity), world.get::<GlobalTransform>(entity))
        else {
            continue;
        };
        if collider.sensor || collider.layers.memberships & cloth.collides_with == 0 {
            continue;
        }
        if let Some(placed) = place(collider, transform) {
            out.push(placed);
        }
    }
    out
}

/// `collider` on an entity at `transform`, in world space. Scale stretches the
/// shape the way the physics backend does: a box per axis, round shapes by
/// their widest axis so they never shrink inside what is drawn.
fn place(collider: &ResolvedCollider, transform: &GlobalTransform) -> Option<Collider> {
    let (scale, rotation, _) = transform.to_scale_rotation_translation();
    let centre = transform.transform_point(collider.offset);
    let rotation = rotation * collider.rotation;
    let across = scale.x.abs().max(scale.z.abs());
    Some(match &collider.shape {
        ResolvedShape::Sphere { radius } => {
            Collider::Sphere { centre, radius: radius * scale.abs().max_element() }
        }
        ResolvedShape::Capsule { radius, half_height } => {
            let axis = rotation * Vec3::Y * (half_height * scale.y.abs());
            Collider::Capsule { a: centre - axis, b: centre + axis, radius: radius * across }
        }
        ResolvedShape::Cuboid { half_extents } => {
            Collider::Box { centre, rotation, half: *half_extents * scale.abs() }
        }
        ResolvedShape::Cylinder { radius, half_height } => Collider::Cylinder {
            centre,
            rotation,
            radius: radius * across,
            half_height: half_height * scale.y.abs(),
        },
        ResolvedShape::Heightfield(data) => {
            let to_world = transform.affine()
                * Affine3A::from_rotation_translation(collider.rotation, collider.offset);
            Collider::Heightfield { to_local: to_world.inverse(), to_world, data: data.clone() }
        }
        _ => return None,
    })
}

/// Where `p` must move to sit `margin` outside every collider it is inside,
/// or `None` when it is inside none.
pub(crate) fn push_out(colliders: &[Collider], p: Vec3, margin: f32) -> Option<Vec3> {
    let mut point = p;
    let mut moved = false;
    for c in colliders {
        if let Some(out) = out_of(c, point, margin) {
            point = out;
            moved = true;
        }
    }
    moved.then_some(point)
}

fn out_of(c: &Collider, p: Vec3, margin: f32) -> Option<Vec3> {
    match c {
        Collider::Sphere { centre, radius } => out_of_ball(*centre, radius + margin, p),
        Collider::Capsule { a, b, radius } => {
            let ab = *b - *a;
            let t = ((p - *a).dot(ab) / ab.length_squared().max(1e-12)).clamp(0.0, 1.0);
            out_of_ball(*a + ab * t, radius + margin, p)
        }
        Collider::Box { centre, rotation, half } => {
            // The box grown by `margin` with rounded edges and corners, so a
            // point near an edge is pushed away from the edge itself. Pushing
            // out through the nearest face instead flipped a point between the
            // top and a side as it crossed the edge, and the cloth snagged and
            // tore through the corner.
            let local = rotation.inverse() * (p - *centre);
            let closest = local.clamp(-*half, *half);
            let out = if closest == local {
                // Inside the box itself: out through the nearest face.
                let depth = *half - local.abs();
                let mut out = local;
                if depth.x <= depth.y && depth.x <= depth.z {
                    out.x = (half.x + margin).copysign(local.x);
                } else if depth.y <= depth.z {
                    out.y = (half.y + margin).copysign(local.y);
                } else {
                    out.z = (half.z + margin).copysign(local.z);
                }
                out
            } else {
                let away = local - closest;
                let distance = away.length();
                if distance >= margin {
                    return None;
                }
                closest + away / distance.max(1e-6) * margin
            };
            Some(*centre + *rotation * out)
        }
        Collider::Cylinder { centre, rotation, radius, half_height } => {
            let local = rotation.inverse() * (p - *centre);
            let radial = Vec2::new(local.x, local.z);
            let (r, h) = (radius + margin, half_height + margin);
            let side = r - radial.length();
            let cap = h - local.y.abs();
            if side <= 0.0 || cap <= 0.0 {
                return None;
            }
            let mut out = local;
            if side < cap {
                let dir = radial.try_normalize().unwrap_or(Vec2::X) * r;
                out.x = dir.x;
                out.z = dir.y;
            } else {
                out.y = h.copysign(local.y);
            }
            Some(*centre + *rotation * out)
        }
        Collider::Heightfield { to_local, to_world, data } => {
            let local = to_local.transform_point3(p);
            let ground = height_at(data, local.x, local.z)?;
            // The margin is in world units and the grid may be scaled; the
            // grid's vertical scale converts it.
            let up = to_world.transform_vector3(Vec3::Y).length().max(1e-6);
            let floor = ground + margin / up;
            (local.y < floor).then(|| to_world.transform_point3(Vec3::new(local.x, floor, local.z)))
        }
    }
}

fn out_of_ball(centre: Vec3, reach: f32, p: Vec3) -> Option<Vec3> {
    let d = p - centre;
    let distance = d.length();
    if distance >= reach {
        return None;
    }
    let dir = if distance > 1e-6 { d / distance } else { Vec3::Y };
    Some(centre + dir * reach)
}

/// The ground height under local `(x, z)`, between the grid's samples, or
/// `None` off the grid.
fn height_at(data: &HeightfieldData, x: f32, z: f32) -> Option<f32> {
    let (cols, rows) = (data.columns.max(2), data.rows.max(2));
    let fx = x / data.size.x.max(1e-6) * (cols - 1) as f32;
    let fz = z / data.size.y.max(1e-6) * (rows - 1) as f32;
    if !(0.0..=(cols - 1) as f32).contains(&fx) || !(0.0..=(rows - 1) as f32).contains(&fz) {
        return None;
    }
    let (x0, z0) = (fx.floor() as usize, fz.floor() as usize);
    let (x1, z1) = ((x0 + 1).min(cols - 1), (z0 + 1).min(rows - 1));
    let (tx, tz) = (fx - x0 as f32, fz - z0 as f32);
    let h = |x: usize, z: usize| data.heights.get(z * data.columns + x).copied().unwrap_or(0.0);
    let top = h(x0, z0) + (h(x1, z0) - h(x0, z0)) * tx;
    let bottom = h(x0, z1) + (h(x1, z1) - h(x0, z1)) * tx;
    Some(top + (bottom - top) * tz)
}
