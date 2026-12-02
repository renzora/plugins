//! Cloth: flags, banners, curtains and capes.
//!
//! Add a [`Cloth`] to an entity and it becomes a sheet of cloth hanging from
//! the entity's origin: the plugin builds its mesh, pins one edge (or its
//! corners) to the entity, and in a running game simulates the rest. Move or
//! parent the entity (to a flagpole, a character's back bone) and the pinned
//! edge goes with it.
//!
//! # What it is built on
//!
//! - **Collision** goes through the physics API, not a physics engine of its
//!   own: one overlap query finds the colliders near the cloth, and each free
//!   point is pushed out of their resolved shapes (sphere, capsule, box,
//!   cylinder, heightfield). So a cape lies on the character's capsule, a
//!   banner drapes over a wall and a dropped cloth settles on the terrain, on
//!   whichever physics backend the project runs.
//! - **Wind** is `renzora::WindState`, the same wind the grass, trees and
//!   clouds follow. It pushes each point along its surface normal by how
//!   squarely the cloth faces it, so a flag edge-on to the wind barely moves
//!   and one facing it billows, and it carries some noise so the cloth ripples
//!   instead of leaning.
//!
//! # The solver
//!
//! Position-based: verlet integration, then distance constraints between
//! neighbours (stretch and shear) and between points two apart (bend), solved
//! a few times per step, then collisions. A fixed step, so the cloth behaves
//! the same at any frame rate.
//!
//! # Editing
//!
//! While editing, the cloth holds its rest shape and follows its entity; it
//! only simulates while the game runs, the way physics bodies hold still in
//! the editor.
#![forbid(unsafe_code)]

mod collide;
mod mesh;
mod sim;

use bevy::prelude::*;

pub use sim::ClothState;

/// Which points of the sheet hold still, following the entity.
#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ClothPin {
    /// The whole top edge: a banner, a curtain, a cape.
    #[default]
    TopEdge,
    /// The whole left edge: a flag on a pole.
    LeftEdge,
    /// The two top corners: a sheet on a line, sagging between them.
    TopCorners,
    /// All four corners: an awning, a hammock.
    Corners,
    /// Nothing: the cloth falls and settles on whatever is below.
    None,
}

impl ClothPin {
    pub const LABELS: &'static [&'static str] =
        &["Top Edge", "Left Edge", "Top Corners", "Corners", "None"];

    pub fn label(self) -> &'static str {
        Self::LABELS[self as usize]
    }

    pub fn from_label(label: &str) -> Option<Self> {
        Some(match label {
            "Top Edge" => Self::TopEdge,
            "Left Edge" => Self::LeftEdge,
            "Top Corners" => Self::TopCorners,
            "Corners" => Self::Corners,
            "None" => Self::None,
            _ => return None,
        })
    }
}

/// A sheet of cloth hanging from this entity.
///
/// The sheet lies in the entity's local XY plane, its top edge along X through
/// the origin (centred on it) and hanging down -Y. Turn the entity to face the
/// cloth another way.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default)]
#[require(Transform, Visibility)]
pub struct Cloth {
    /// Across, in metres.
    pub width: f32,
    /// Top to bottom, in metres.
    pub height: f32,
    /// Points per metre. More is smoother and folds finer, and costs more.
    pub detail: f32,
    pub pin: ClothPin,
    /// 0..1. How hard the cloth resists stretching: 1 is woven cloth, lower
    /// is rubbery.
    pub stiffness: f32,
    /// 0..1. How hard it resists folding: low is silk, high is canvas.
    pub bend: f32,
    /// Multiplies gravity. Heavy wet cloth above 1, light fabric below.
    pub weight: f32,
    /// 0..1. How quickly motion dies away.
    pub damping: f32,
    /// How strongly the world wind pushes it.
    pub wind: f32,
    /// Collide with the scene's colliders.
    pub collide: bool,
    /// How far the cloth keeps from a surface, in metres. Stops it z-fighting
    /// with what it rests on.
    pub thickness: f32,
    /// Collision layers the cloth collides with, as a bit mask.
    pub collides_with: u32,
    /// Constraint passes per step. More holds the shape better, at more cost.
    pub iterations: u32,
}

impl Default for Cloth {
    fn default() -> Self {
        Self {
            width: 2.0,
            height: 1.4,
            detail: 12.0,
            pin: ClothPin::TopEdge,
            stiffness: 1.0,
            bend: 0.25,
            weight: 1.0,
            damping: 0.02,
            wind: 1.0,
            collide: true,
            thickness: 0.03,
            collides_with: u32::MAX,
            iterations: 8,
        }
    }
}

/// Points along an edge are capped so one cloth cannot stall a frame: at the
/// default detail this is a 10 m sheet.
pub const MAX_POINTS_PER_EDGE: usize = 128;

/// The simulation step, in seconds. Fixed, so a cloth behaves the same at
/// every frame rate.
pub const STEP: f32 = 1.0 / 60.0;

/// The steps one frame may take to catch up. A long hitch drops time rather
/// than freezing the frame after it with a burst of steps.
pub const MAX_STEPS_PER_FRAME: u32 = 4;

/// The systems, in order: build or rebuild sheets, simulate (only while the
/// game runs), write the mesh.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum ClothSystems {
    Build,
    Simulate,
    Write,
}

/// Cloth, in the editor viewport and the shipped game.
#[derive(Default)]
pub struct ClothPlugin;

impl Plugin for ClothPlugin {
    fn build(&self, app: &mut App) {
        info!("[runtime] ClothPlugin");
        app.register_type::<Cloth>()
            .register_type::<ClothPin>()
            .configure_sets(
                PostUpdate,
                // After transforms, so pins read this frame's placement; before
                // visibility, so culling sees this frame's bounds.
                (ClothSystems::Build, ClothSystems::Simulate, ClothSystems::Write)
                    .chain()
                    .after(TransformSystems::Propagate)
                    .before(bevy::camera::visibility::VisibilitySystems::CheckVisibility),
            )
            .add_systems(
                PostUpdate,
                (
                    sim::build.in_set(ClothSystems::Build),
                    sim::hold_at_rest
                        .in_set(ClothSystems::Simulate)
                        .run_if(not(renzora::game_running)),
                    sim::simulate
                        .in_set(ClothSystems::Simulate)
                        .run_if(renzora::game_running),
                    mesh::write.in_set(ClothSystems::Write),
                ),
            );
    }
}

renzora::plugin!(ClothPlugin, Runtime);
