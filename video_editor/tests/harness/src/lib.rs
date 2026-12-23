#![allow(dead_code)]
#[path = "../../../src/audio.rs"]
mod audio;
#[path = "../../../src/compose.rs"]
mod compose;
#[path = "../../../src/export.rs"]
mod export;
#[path = "../../../src/ffmpeg.rs"]
mod ffmpeg;
#[path = "../../../src/model.rs"]
mod model;
#[path = "../../../src/render.rs"]
mod render;
#[path = "../../../src/titles.rs"]
mod titles;

#[cfg(test)]
mod real_files;
