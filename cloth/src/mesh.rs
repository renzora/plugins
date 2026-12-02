//! The cloth's mesh: a grid with a front and a back.
//!
//! Both sides are real triangles, the back a copy of the front wound the other
//! way with its normals flipped, rather than one side drawn double-sided by
//! the material. Any material then works on cloth, including a graph material
//! that culls back faces, and each side is lit as itself instead of the back
//! borrowing the front's normals.

use bevy::asset::RenderAssetUsages;
use bevy::camera::primitives::Aabb;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::sim::ClothState;

/// The mesh for `state` at rest: positions, normals and UVs for both sides,
/// and the triangles. Kept in the main world as well as on the GPU, because
/// [`write`] rewrites its positions every frame.
pub(crate) fn build(state: &ClothState) -> Mesh {
    let (nx, ny) = (state.nx, state.ny);
    let n = nx * ny;
    let mut uvs = Vec::with_capacity(n * 2);
    for _side in 0..2 {
        for y in 0..ny {
            for x in 0..nx {
                uvs.push([x as f32 / (nx - 1) as f32, y as f32 / (ny - 1) as f32]);
            }
        }
    }
    let mut indices = Vec::with_capacity((nx - 1) * (ny - 1) * 12);
    for y in 0..ny - 1 {
        for x in 0..nx - 1 {
            let tl = (y * nx + x) as u32;
            let (tr, bl) = (tl + 1, tl + nx as u32);
            let br = bl + 1;
            // Front, facing local +Z.
            indices.extend_from_slice(&[tl, bl, tr, tr, bl, br]);
            // Back: the same points, wound the other way.
            let o = n as u32;
            indices.extend_from_slice(&[tl + o, tr + o, bl + o, tr + o, br + o, bl + o]);
        }
    }
    let positions: Vec<[f32; 3]> = state.rest.iter().chain(&state.rest).map(|p| p.to_array()).collect();
    let normals: Vec<[f32; 3]> = (0..n * 2).map(|i| if i < n { [0.0, 0.0, 1.0] } else { [0.0, 0.0, -1.0] }).collect();
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::MAIN_WORLD | RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// Copy each cloth's points into its mesh, in the entity's local space, with
/// smooth normals, and refit its bounds so it is culled by where the cloth is
/// now rather than where it started.
pub(crate) fn write(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut query: Query<(Entity, &mut ClothState, &GlobalTransform, Option<&Aabb>)>,
) {
    for (entity, mut state, transform, aabb) in &mut query {
        if !state.dirty {
            continue;
        }
        state.dirty = false;
        let Some(mut mesh) = meshes.get_mut(&state.mesh) else { continue };
        let to_local = transform.affine().inverse();
        let local: Vec<Vec3> = state.pos.iter().map(|p| to_local.transform_point3(*p)).collect();
        let (nx, ny) = (state.nx, state.ny);
        let at = |x: usize, y: usize| local[y * nx + x];
        let mut normals = Vec::with_capacity(local.len() * 2);
        for y in 0..ny {
            for x in 0..nx {
                let across = at((x + 1).min(nx - 1), y) - at(x.saturating_sub(1), y);
                let up = at(x, y.saturating_sub(1)) - at(x, (y + 1).min(ny - 1));
                normals.push(across.cross(up).normalize_or(Vec3::Z).to_array());
            }
        }
        let back: Vec<[f32; 3]> = normals.iter().map(|n| [-n[0], -n[1], -n[2]]).collect();
        normals.extend(back);
        let positions: Vec<[f32; 3]> = local.iter().chain(&local).map(|p| p.to_array()).collect();
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);

        let (lo, hi) = local.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| {
            (lo.min(*p), hi.max(*p))
        });
        let fitted = Aabb::from_min_max(lo, hi);
        if aabb.is_none_or(|a| *a != fitted) {
            commands.entity(entity).insert(fitted);
        }
    }
}
