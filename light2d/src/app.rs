//! Module containing core plugins and logic to be added to a bevy app.
//!
//! Upstream's `FireflyGizmosPlugin` (debug outlines for every light and
//! occluder) is not carried. It sat behind a cargo feature, and a native
//! plugin is compiled with none, so it could never be switched on here; the
//! editor's selection outlines in `editor.rs` cover what it was used for.

use bevy::{
    core_pipeline::{Core2d, core_2d::main_transparent_pass_2d, tonemapping::tonemapping},
    prelude::*,
    render::RenderApp,
};

use crate::{
    buffers::BuffersPlugin,
    change::ChangePlugin,
    extract::ExtractPlugin,
    lights::LightPlugin,
    nodes::{apply_lightmap, create_lightmap, sprite},
    occluders::OccluderPlugin,
    pipelines::PipelinePlugin,
    prepare::PreparePlugin,
    sprites::SpritesPlugin,
    visibility::VisibilityPlugin,
};

/// The lighting pipeline itself.
///
/// You will also need to add [`FireflyConfig`](crate::prelude::FireflyConfig)
/// to your camera.
pub struct FireflyPlugin;

impl Plugin for FireflyPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            PipelinePlugin,
            PreparePlugin,
            ExtractPlugin,
            BuffersPlugin,
            VisibilityPlugin,
            ChangePlugin,
        ));
        app.add_plugins((LightPlugin, OccluderPlugin, SpritesPlugin));

        let Some(render_app) = app.get_sub_app_mut(RenderApp) else {
            return;
        };

        render_app
            .add_systems(Core2d, sprite.after(main_transparent_pass_2d))
            .add_systems(Core2d, create_lightmap.after(sprite))
            .add_systems(
                Core2d,
                apply_lightmap.after(create_lightmap).before(tonemapping),
            );
    }
}
