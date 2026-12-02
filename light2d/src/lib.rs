//! 2D lighting: point lights, occluders, soft shadows, occlusion z-sorting,
//! light banding and normal maps, rendered into a lightmap over the 2D pass.
//!
//! The renderer is [Firefly](https://github.com/PVDoriginal/firefly) (MIT OR
//! Apache-2.0), carried here as source rather than as a dependency. A native
//! plugin cannot depend on a crate built on Bevy, since cargo would resolve it
//! a second Bevy and the two `World`s would disagree; compiled as part of this
//! crate, it builds against the engine's Bevy like the rest of the plugin. The
//! modules keep their upstream layout so a later upstream change can be
//! compared file by file. What differs from upstream:
//!
//! - `bytemuck` and `indexmap` come from `renzora::` (Bevy's own copies), since
//!   Bevy's buffer and render-phase types are bounded on them and a private copy
//!   is a different crate.
//! - The debug gizmo plugin is gone (see `app`); the editor draws its own
//!   selection outlines.
//! - The components carry `#[reflect(Component, Default)]`, so they save with
//!   the scene.
//!
//! Lighting is authored as scene data: a [`FireflyConfig`] on the game's
//! `Camera2d`, plus [`PointLight2d`] and [`Occluder2d`] entities. Runtime scope,
//! so the same plugin lights the editor's 2D viewport, Play, and the shipped
//! game. The inspectors, Add Entity presets, selection outlines and the editor
//! camera's lightmap preview live in `src/editor.rs`.
//!
//! [`FireflyConfig`]: prelude::FireflyConfig
//! [`PointLight2d`]: prelude::PointLight2d
//! [`Occluder2d`]: prelude::Occluder2d

use bevy::{prelude::*, render::texture::CachedTexture};

pub mod app;
pub mod buffers;
pub mod change;
pub mod data;
pub mod lights;
pub mod occluders;
pub mod visibility;

pub mod extract;
pub mod nodes;
pub mod phases;
pub mod pipelines;
pub mod prepare;
pub mod sprites;

mod texture_slice;
mod utils;

pub(crate) use phases::*;

pub mod prelude {
    pub use crate::app::FireflyPlugin;
    pub use crate::data::{
        CombinationMode, CombineLightmapTo, CombinedLightmaps, FireflyConfig, LightmapSize,
        NormalMode,
    };
    pub use crate::lights::{Falloff, LightAngle, LightCore, LightHeight, PointLight2d};
    pub use crate::occluders::{Occluder2d, Occluder2dEnabled};
    pub use crate::sprites::{NormalMap, SpriteHeight};
    pub use crate::Light2dPlugin;
}

/// Camera component that stores the texture of the lightmap.
#[derive(Component)]
pub struct LightMapTexture(pub CachedTexture);

/// Camera component that stores an array of lightmaps that will be combined.
#[derive(Component)]
pub struct CombinedLightMapTextures(pub CachedTexture);

/// Camera component that stores the sprite stencil.
#[derive(Component)]
pub struct SpriteStencilTexture(pub CachedTexture);

/// Camera component that stores the normal map texture.
#[derive(Component)]
pub struct NormalMapTexture(pub CachedTexture);

/// 2D lighting, in the editor viewport and the shipped game.
#[derive(Default)]
pub struct Light2dPlugin;

impl Plugin for Light2dPlugin {
    fn build(&self, app: &mut App) {
        use prelude::*;

        info!("[runtime] Light2dPlugin (2D lighting)");
        app.add_plugins(FireflyPlugin);

        // Scene persistence + script reflection access. Registering the
        // components pulls their field types (Falloff, LightCore, NormalMode,
        // Occluder2dShape, ...) into the registry with them.
        app.register_type::<FireflyConfig>()
            .register_type::<PointLight2d>()
            .register_type::<Occluder2d>()
            .register_type::<Occluder2dEnabled>()
            .register_type::<LightHeight>()
            .register_type::<SpriteHeight>();
    }
}

renzora::plugin!(Light2dPlugin, Runtime);
