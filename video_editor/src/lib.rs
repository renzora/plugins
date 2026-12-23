//! Video Editor: a multi-track video editor inside the editor.
//!
//! Cut, layer, grade, animate and title footage on a timeline, then export it.
//! FFmpeg reads and writes the files; everything between is here.
//!
//! One compositor (`render`) draws the preview and the export both, on the
//! processor, so what is exported is what was seen. It and everything it needs
//! (`model`, `compose`, `titles`, `ffmpeg`, `audio`, `export`) know nothing of
//! Bevy, which is what lets them be tested outside the engine against real
//! files; see `tests/harness`. The rest is the panels around them:
//!
//! - `state`: the open edit, its history, the playhead;
//! - `work`: the threads that draw and read, and playback;
//! - `io`: opening, saving, recovery;
//! - `panel`: the dock panels and what their buttons do.
//!
//! How to get to it: the "Video" workspace, Add Panel under Video Editor, or a
//! right-click on a video, sound, picture or saved edit in the Assets panel.

use std::path::Path;

use bevy::prelude::*;
use renzora::{AssetAction, AssetActionScope, CreateMenuItem, RegisterAssetAction, RegisterCreateMenuItem};

pub mod audio;
pub mod compose;
pub mod export;
pub mod ffmpeg;
pub mod io;
pub mod model;
pub mod panel;
pub mod render;
pub mod state;
pub mod titles;
pub mod work;

use state::{Editor, Pending, Transport};

/// Everything "Add to video edit" is offered on: `ffmpeg`'s three lists.
const MEDIA: [&str; 26] = [
    "mp4", "mov", "m4v", "mkv", "webm", "avi", "wmv", "mpg", "mpeg", "ts", "gif", "wav", "mp3", "ogg", "flac", "m4a", "aac", "opus", "png",
    "jpg", "jpeg", "webp", "bmp", "tga", "tif", "tiff",
];

#[derive(Default)]
pub struct VideoEditorPlugin;

impl Plugin for VideoEditorPlugin {
    fn build(&self, app: &mut App) {
        info!("[editor] VideoEditorPlugin");
        app.init_resource::<Editor>()
            .init_resource::<Transport>()
            .init_resource::<state::Clock>()
            .init_resource::<state::View>()
            .init_resource::<state::MediaArt>()
            .init_resource::<state::Exporting>()
            .init_resource::<state::Meter>()
            .init_resource::<panel::media::BinDrag>()
            .init_resource::<panel::timeline::Hints>();
        work::start(app.world_mut());
        panel::register(app);

        app.register_asset_action(
            AssetAction::new("video_editor.open", AssetActionScope::File, &[io::EXTENSION], open)
                .label("video_editor.open", "Open in Video Editor")
                .icon("film-strip"),
        );
        app.register_asset_action(
            AssetAction::new("video_editor.add", AssetActionScope::File, &MEDIA, add)
                .label("video_editor.add", "Add to video edit")
                .icon("film-strip"),
        );
        app.register_asset_action(
            AssetAction::new("video_editor.lut", AssetActionScope::File, &["cube"], use_lut)
                .label("video_editor.lut", "Use as LUT on the selected video clips")
                .icon("palette"),
        );
        app.register_create_menu_item(
            CreateMenuItem::new("video_editor.new", "video", io::EXTENSION, |_| String::new())
                .label("video_editor.new", "Video Edit")
                .subtitle("video_editor.new_sub", "Cut and export footage in Video Editor")
                .icon("film-strip")
                .opens(new),
        );
    }
}

fn open(world: &mut World, path: &Path) {
    panel::show(world);
    io::request(world, Pending::Open(path.to_path_buf()));
}

fn new(world: &mut World) {
    panel::show(world);
    io::request(world, Pending::New);
}

fn add(world: &mut World, path: &Path) {
    panel::show(world);
    let paths = vec![path.to_path_buf()];
    world.resource_scope(|world, mut e: Mut<Editor>| {
        world.resource::<work::Jobs>().import(&mut e, paths, work::Then::Bin);
    });
}

fn use_lut(world: &mut World, path: &Path) {
    let mut e = world.resource_mut::<Editor>();
    let ids = e.editable();
    if ids.is_empty() {
        e.status = "Select a clip in the video timeline first, then use the LUT".into();
        return;
    }
    let lut = render::relative(e.root.as_deref(), path);
    e.edit("LUT", |d| {
        for id in ids {
            if let Some(c) = d.clip_mut(id) {
                c.grade.lut = lut.clone();
            }
        }
    });
}

renzora::plugin!(VideoEditorPlugin, Editor);
