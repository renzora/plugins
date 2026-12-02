//! The cloth's points and the solver that moves them.

use bevy::prelude::*;

use crate::collide::{self, Collider};
use crate::{Cloth, ClothPin, MAX_POINTS_PER_EDGE, MAX_STEPS_PER_FRAME, STEP};

/// A distance kept between two points.
#[derive(Clone, Copy)]
pub(crate) struct Link {
    pub a: u32,
    pub b: u32,
    pub rest: f32,
}

/// The simulated sheet. Built from [`Cloth`] by [`build`]; not saved with the
/// scene, since it is rebuilt from the component on load.
#[derive(Component)]
pub struct ClothState {
    /// Points across and down.
    pub nx: usize,
    pub ny: usize,
    /// The shape this was built for: rebuilt when it changes.
    pub(crate) shape: ShapeKey,
    /// Distance between neighbouring points at rest, the shorter way.
    pub(crate) spacing: f32,
    /// Rest positions, in the entity's local space.
    pub(crate) rest: Vec<Vec3>,
    /// Current and previous positions, in world space.
    pub(crate) pos: Vec<Vec3>,
    pub(crate) prev: Vec<Vec3>,
    pub(crate) pinned: Vec<bool>,
    /// Stretch: neighbours across and down.
    pub(crate) links: Vec<Link>,
    /// Shear: neighbours diagonally. Kept apart from stretch because woven
    /// cloth shears far more easily than it stretches, and holding the
    /// diagonals as hard as the threads made the sheet a plate that could not
    /// fold: a flag stood out from its pole like a board.
    pub(crate) shears: Vec<Link>,
    /// Bend: points two apart across and down.
    pub(crate) bends: Vec<Link>,
    pub(crate) mesh: Handle<Mesh>,
    accumulator: f32,
    time: f32,
    /// Moved by the simulation since it was last at rest, so stopping a
    /// Simulate in the editor puts it back.
    simulated: bool,
    /// The points moved since the mesh was last written. A cloth at rest in
    /// the editor writes nothing, rather than re-uploading the same mesh
    /// every frame.
    pub(crate) dirty: bool,
}

/// The fields that change the sheet's layout. The rest (stiffness, wind,
/// damping...) are read live every step, so changing them in the Inspector
/// never resets a cloth mid-flap.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct ShapeKey {
    width: f32,
    height: f32,
    detail: f32,
    pin: ClothPin,
}

impl ShapeKey {
    fn of(cloth: &Cloth) -> Self {
        Self { width: cloth.width, height: cloth.height, detail: cloth.detail, pin: cloth.pin }
    }
}

/// Points along an edge of `length` metres at `detail` per metre: at least two
/// (a sheet needs both ends), at most [`MAX_POINTS_PER_EDGE`].
fn points_along(length: f32, detail: f32) -> usize {
    ((length.max(0.01) * detail.max(0.5)).round() as usize + 1).clamp(2, MAX_POINTS_PER_EDGE)
}

impl ClothState {
    fn new(cloth: &Cloth, transform: &GlobalTransform, mesh: Handle<Mesh>) -> Self {
        let nx = points_along(cloth.width, cloth.detail);
        let ny = points_along(cloth.height, cloth.detail);
        let (w, h) = (cloth.width.max(0.01), cloth.height.max(0.01));
        let mut rest = Vec::with_capacity(nx * ny);
        for y in 0..ny {
            for x in 0..nx {
                let u = x as f32 / (nx - 1) as f32;
                let v = y as f32 / (ny - 1) as f32;
                rest.push(Vec3::new((u - 0.5) * w, -v * h, 0.0));
            }
        }
        let pinned = (0..nx * ny)
            .map(|i| {
                let (x, y) = (i % nx, i / nx);
                let (left, right, top, bottom) = (x == 0, x == nx - 1, y == 0, y == ny - 1);
                match cloth.pin {
                    ClothPin::TopEdge => top,
                    ClothPin::LeftEdge => left,
                    ClothPin::TopCorners => top && (left || right),
                    ClothPin::Corners => (top || bottom) && (left || right),
                    ClothPin::None => false,
                }
            })
            .collect();

        let id = |x: usize, y: usize| (y * nx + x) as u32;
        let link = |a: u32, b: u32| Link { a, b, rest: rest[a as usize].distance(rest[b as usize]) };
        let mut links = Vec::new();
        let mut shears = Vec::new();
        let mut bends = Vec::new();
        for y in 0..ny {
            for x in 0..nx {
                if x + 1 < nx {
                    links.push(link(id(x, y), id(x + 1, y)));
                }
                if y + 1 < ny {
                    links.push(link(id(x, y), id(x, y + 1)));
                }
                // Both diagonals, so shear is resisted the same either way
                // and the sheet does not lean in one direction as it falls.
                if x + 1 < nx && y + 1 < ny {
                    shears.push(link(id(x, y), id(x + 1, y + 1)));
                    shears.push(link(id(x + 1, y), id(x, y + 1)));
                }
                if x + 2 < nx {
                    bends.push(link(id(x, y), id(x + 2, y)));
                }
                if y + 2 < ny {
                    bends.push(link(id(x, y), id(x, y + 2)));
                }
            }
        }

        let pos: Vec<Vec3> = rest.iter().map(|p| transform.transform_point(*p)).collect();
        Self {
            nx,
            ny,
            shape: ShapeKey::of(cloth),
            spacing: (w / (nx - 1) as f32).min(h / (ny - 1) as f32),
            prev: pos.clone(),
            pos,
            rest,
            pinned,
            links,
            shears,
            bends,
            mesh,
            accumulator: 0.0,
            time: 0.0,
            simulated: false,
            dirty: true,
        }
    }

    /// Put every point back at rest, where the entity holds it now.
    fn reset_to(&mut self, transform: &GlobalTransform) {
        for (i, r) in self.rest.iter().enumerate() {
            let p = transform.transform_point(*r);
            self.pos[i] = p;
            self.prev[i] = p;
        }
        self.dirty = true;
    }

    /// The point's surface normal, from its neighbours. Unnormalised length is
    /// fine for the wind, which only needs the direction.
    fn normal(&self, i: usize) -> Vec3 {
        let (x, y) = (i % self.nx, i / self.nx);
        let at = |x: usize, y: usize| self.pos[y * self.nx + x];
        let across = at((x + 1).min(self.nx - 1), y) - at(x.saturating_sub(1), y);
        let up = at(x, y.saturating_sub(1)) - at(x, (y + 1).min(self.ny - 1));
        across.cross(up).normalize_or_zero()
    }

    /// World-space bounds of the points.
    pub(crate) fn bounds(&self) -> (Vec3, Vec3) {
        self.pos.iter().fold((Vec3::splat(f32::MAX), Vec3::splat(f32::MIN)), |(lo, hi), p| {
            (lo.min(*p), hi.max(*p))
        })
    }

    /// One fixed step.
    fn step(
        &mut self,
        cloth: &Cloth,
        transform: &GlobalTransform,
        wind: Vec3,
        colliders: &[Collider],
    ) {
        self.time += STEP;
        self.dirty = true;
        let dt2 = STEP * STEP;
        let gravity = Vec3::new(0.0, -9.81, 0.0) * cloth.weight;
        let keep = 1.0 - cloth.damping.clamp(0.0, 1.0);

        // Wind pressure on each point: along its normal, by how squarely the
        // surface meets the air moving past it, so cloth edge-on to the wind
        // hardly moves and cloth facing it billows. The moving part of the
        // wind is relative to the point's own velocity, which is what makes a
        // flag settle into a flutter instead of being blown flat.
        let normals: Vec<Vec3> = (0..self.pos.len()).map(|i| self.normal(i)).collect();
        for i in 0..self.pos.len() {
            if self.pinned[i] {
                self.pos[i] = transform.transform_point(self.rest[i]);
                self.prev[i] = self.pos[i];
                continue;
            }
            let velocity = (self.pos[i] - self.prev[i]) / STEP;
            let mut accel = gravity;
            if cloth.wind != 0.0 && wind != Vec3::ZERO {
                // Ripples that travel across the sheet with the wind: the
                // gust strength varies with position and time, so neighbouring
                // points are pushed out of step and the cloth ripples.
                let (x, y) = ((i % self.nx) as f32, (i / self.nx) as f32);
                let ripple = 1.0 + 0.35 * (self.time * 4.3 + x * 0.55 - y * 0.35).sin()
                    + 0.15 * (self.time * 9.1 + y * 0.9).sin();
                let air = wind * ripple - velocity;
                let n = normals[i];
                let facing = n.dot(air);
                accel += n * facing * air.length() * WIND_DRAG * cloth.wind;
            }
            let next = self.pos[i] + (self.pos[i] - self.prev[i]) * keep + accel * dt2;
            self.prev[i] = self.pos[i];
            self.pos[i] = next;
        }

        // Each strength is what a whole step achieves, split across the
        // passes, so more iterations make the cloth converge better without
        // also making it stiffer. Applied as given every pass, a bend of 0.25
        // over eight passes held a fold to within a tenth of its rest shape:
        // effectively rigid.
        let passes = cloth.iterations.clamp(1, 32);
        let per_pass = |strength: f32| 1.0 - (1.0 - strength.clamp(0.0, 1.0)).powf(1.0 / passes as f32);
        let stretch = per_pass(cloth.stiffness);
        let shear = per_pass(cloth.stiffness * SHEAR_SHARE);
        let bend = per_pass(cloth.bend * BEND_SHARE);
        // Points are what collide, and the cloth between two of them is a
        // straight edge: over a box's corner that edge cuts through the box
        // unless the points keep far enough out. Half the point spacing keeps
        // it clear of a right-angled edge.
        let margin = cloth.thickness.max(self.spacing * 0.5);
        let mut touching = vec![false; if colliders.is_empty() { 0 } else { self.pos.len() }];
        for _ in 0..passes {
            satisfy(&mut self.pos, &self.pinned, &self.links, stretch);
            satisfy(&mut self.pos, &self.pinned, &self.shears, shear);
            if bend > 0.0 {
                satisfy(&mut self.pos, &self.pinned, &self.bends, bend);
            }
            // Every pass, not once after them all: the constraints pull points
            // toward their neighbours, and a neighbour hanging over an edge
            // pulled the points on top back into the box after they had been
            // pushed out.
            if colliders.is_empty() {
                continue;
            }
            for i in 0..self.pos.len() {
                if self.pinned[i] {
                    continue;
                }
                if let Some(out) = collide::push_out(colliders, self.pos[i], margin) {
                    self.pos[i] = out;
                    touching[i] = true;
                }
            }
        }
        // Friction: a point that touched loses most of its motion along the
        // surface, so cloth lying on something stays put instead of sliding
        // off it like ice. Once per step, however many passes touched it.
        for (i, touched) in touching.into_iter().enumerate() {
            if touched {
                self.prev[i] = self.prev[i].lerp(self.pos[i], CONTACT_FRICTION);
            }
        }
    }
}

/// Air drag on the cloth: acceleration per (m/s)^2 of wind meeting it
/// squarely. A 5 m/s breeze head-on pushes about as hard as gravity pulls.
const WIND_DRAG: f32 = 0.35;

/// How much of the stretch stiffness the diagonals get: cloth shears easily.
const SHEAR_SHARE: f32 = 0.3;

/// The Bend setting at 1 means this much folding resistance per step. Canvas
/// at 1, silk near 0, and even 1 still lets a sheet fold under its own weight.
const BEND_SHARE: f32 = 0.15;

/// Share of a touching point's motion lost to friction each step.
const CONTACT_FRICTION: f32 = 0.6;

/// One pass over `links`, moving each pair toward its rest distance by
/// `strength`. A pinned point does not move: its partner takes the whole
/// correction.
fn satisfy(pos: &mut [Vec3], pinned: &[bool], links: &[Link], strength: f32) {
    for l in links {
        let (a, b) = (l.a as usize, l.b as usize);
        let delta = pos[b] - pos[a];
        let length = delta.length();
        if length < 1e-6 {
            continue;
        }
        let error = (length - l.rest) / length * strength;
        let (wa, wb) = match (pinned[a], pinned[b]) {
            (true, true) => continue,
            (true, false) => (0.0, 1.0),
            (false, true) => (1.0, 0.0),
            (false, false) => (0.5, 0.5),
        };
        pos[a] += delta * error * wa;
        pos[b] -= delta * error * wb;
    }
}

/// Build a sheet for each new [`Cloth`], and rebuild it when its size, detail
/// or pinning changes.
pub(crate) fn build(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    query: Query<
        (
            Entity,
            &Cloth,
            &GlobalTransform,
            Option<&ClothState>,
            Has<MeshMaterial3d<StandardMaterial>>,
            Has<renzora::MaterialRef>,
            Has<renzora::MeshPrimitive>,
        ),
        Or<(Changed<Cloth>, Without<ClothState>)>,
    >,
) {
    for (entity, cloth, transform, state, has_material, has_material_ref, has_primitive) in &query {
        if state.is_some_and(|s| s.shape == ShapeKey::of(cloth)) {
            continue;
        }
        let state = ClothState::new(cloth, transform, Handle::default());
        let mesh = meshes.add(crate::mesh::build(&state));
        let state = ClothState { mesh: mesh.clone(), ..state };
        let mut e = commands.entity(entity);
        // The cloth owns this entity's mesh. A shape left on it would have the
        // engine rebuild that shape's mesh over the cloth's.
        if has_primitive {
            e.remove::<renzora::MeshPrimitive>();
        }
        e.insert((Mesh3d(mesh), state));
        if !has_material && !has_material_ref {
            e.insert(MeshMaterial3d(materials.add(StandardMaterial {
                base_color: Color::srgb(0.78, 0.74, 0.66),
                perceptual_roughness: 0.92,
                ..default()
            })));
        }
    }
}

/// While editing, the cloth stays at rest wherever its entity is, so moving or
/// turning it in the viewport carries the cloth along instead of leaving the
/// sheet hanging where it was.
pub(crate) fn hold_at_rest(mut query: Query<(&mut ClothState, Ref<GlobalTransform>)>) {
    for (mut state, transform) in &mut query {
        if transform.is_changed() || state.simulated {
            state.reset_to(&transform);
            state.accumulator = 0.0;
            state.simulated = false;
        }
    }
}

/// Advance every cloth while the game runs.
///
/// Exclusive, because finding the colliders near a cloth asks the physics
/// backend, which reads the whole world.
pub(crate) fn simulate(world: &mut World) {
    let dt = world.resource::<Time>().delta_secs();
    let wind = world
        .get_resource::<renzora::WindState>()
        .map(|w| w.velocity())
        .unwrap_or_default();

    let mut cloths = world.query::<(Entity, &Cloth, &GlobalTransform, &ClothState)>();
    let jobs: Vec<(Entity, Cloth, GlobalTransform, (Vec3, Vec3))> = cloths
        .iter(world)
        .map(|(e, c, t, s)| (e, c.clone(), *t, s.bounds()))
        .collect();

    for (entity, cloth, transform, (lo, hi)) in jobs {
        let colliders = if cloth.collide {
            collide::near(world, entity, &cloth, lo, hi)
        } else {
            Vec::new()
        };
        let Some(mut state) = world.get_mut::<ClothState>(entity) else { continue };
        state.simulated = true;
        state.accumulator += dt;
        let mut steps = 0;
        while state.accumulator >= STEP && steps < MAX_STEPS_PER_FRAME {
            state.step(&cloth, &transform, wind, &colliders);
            state.accumulator -= STEP;
            steps += 1;
        }
        // Time a hitch could not catch up on is dropped, not owed.
        state.accumulator = state.accumulator.min(STEP);
    }
}
