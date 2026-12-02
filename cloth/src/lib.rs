//! Cloth physics: a CPU verlet cloth on any indexed mesh.
//!
//! The simulation is [bevy_silk](https://github.com/ManevilleF/bevy_silk)
//! (MIT), carried here as source rather than as a dependency. A native plugin
//! cannot depend on a crate built on Bevy, since cargo would resolve it a
//! second Bevy and the two `World`s would disagree; compiled as part of this
//! crate, it builds against the engine's Bevy like the rest of the plugin. The
//! modules keep their upstream layout so a later upstream change can be
//! compared file by file. Upstream's avian collision support was removed with
//! avian.
//!
//! Add a [`ClothBuilder`](prelude::ClothBuilder) to an entity with a mesh to
//! turn it into cloth. Pin some vertices (by id, colour or position) or it
//! falls away: an unpinned cloth has nothing holding it up.
//!
//! Two things are Renzora's rather than upstream's:
//!
//! - **The world wind.** Cloth follows `renzora::WindState`, so a flag and the
//!   grass under it move together. Silk's `Winds` resource had no writer
//!   before this, which is why cloth used to hang still in a scene full of
//!   moving foliage.
//! - **Pausing while editing.** The simulation step sits in
//!   [`ClothSimulationSet`], which only runs while the game does, so cloth
//!   holds its shape in the editor the way physics does.
#![forbid(unsafe_code)]

/// Cloth components: the builder, the simulated points, the mesh write-back.
pub mod components;
/// Global and per-entity simulation settings.
pub mod config;
/// What can be wrong with a mesh handed to the cloth.
pub mod error;
/// Plane mesh generation for flags and capes.
pub mod mesh;
/// The constraints between cloth points.
pub mod stick;
mod systems;
/// Pinning cloth vertices to entities.
pub mod vertex_anchor;
/// Wind forces.
pub mod wind;

use crate::prelude::*;
use bevy::prelude::*;

/// Every public type of the plugin.
pub mod prelude {
    pub use crate::{
        components::{cloth_builder::ClothBuilder, cloth_rendering::NormalComputing},
        config::{AccelerationSmoothing, ClothConfig},
        error::Error,
        mesh::rectangle_mesh,
        stick::{StickGeneration, StickLen, StickMode},
        vertex_anchor::VertexAnchor,
        wind::{Wind, Winds},
        ClothPlugin, ClothSimulationSet,
    };
}

/// The step that advances cloth points.
///
/// Only this step is gated on the game running: initialising a new cloth and
/// writing its points back to the mesh stay outside it, so a cloth added while
/// editing still appears, just at rest.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClothSimulationSet;

/// Index in [`Winds::wind_forces`] that the world wind owns.
///
/// Slot 0 rather than "the whole list", so a scene can still push extra
/// hand-authored forces (a scripted downdraft, a fan) and have them add on top
/// instead of being clobbered every frame.
const WORLD_WIND_SLOT: usize = 0;

/// Mirror the world wind into the cloth's wind resource.
///
/// A `ConstantWind` refreshed per frame, not a `SinWave`: the gust envelope is
/// already evaluated in `WindState`, and letting the cloth apply its own sine
/// on top would beat against it at some unrelated frequency, so cloth would
/// gust when the grass beside it did not.
fn sync_cloth_wind(wind: Option<Res<renzora::WindState>>, mut winds: ResMut<Winds>) {
    let velocity = wind.as_deref().copied().unwrap_or_default().velocity();
    let world = Wind::ConstantWind { velocity };
    match winds.wind_forces.get_mut(WORLD_WIND_SLOT) {
        Some(slot) => *slot = world,
        None => winds.wind_forces.push(world),
    }
}

/// Cloth simulation, in the editor viewport and the shipped game.
#[derive(Copy, Clone, Default)]
pub struct ClothPlugin;

impl Plugin for ClothPlugin {
    fn build(&self, app: &mut App) {
        info!("[runtime] ClothPlugin (verlet cloth)");
        app.init_resource::<ClothConfig>()
            .init_resource::<Winds>()
            .register_type::<ClothConfig>()
            .register_type::<Wind>()
            .register_type::<Winds>()
            .register_type::<ClothBuilder>()
            .configure_sets(Update, ClothSimulationSet.run_if(renzora::game_running))
            .add_systems(
                Update,
                (
                    sync_cloth_wind.before(ClothSimulationSet),
                    systems::cloth::init,
                    (
                        systems::cloth::update.in_set(ClothSimulationSet),
                        systems::cloth::render,
                    )
                        .chain(),
                ),
            );
    }
}

renzora::plugin!(ClothPlugin, Runtime);
