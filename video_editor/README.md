# Video Editor

A multi-track video editor inside the Renzora editor. Cut trailers, devlogs and
cutscenes from footage, titles and music without leaving your project, and
export them ready to upload or to play in your game.

## Needs FFmpeg

Reading and writing video is done by [FFmpeg](https://ffmpeg.org), which is not
included. If it is missing, the Video Media panel says so and how to get it:

- Windows: `winget install ffmpeg`
- macOS: `brew install ffmpeg`
- Linux: install the `ffmpeg` package

Then press **Check again**. If it lives somewhere unusual, set
`RENZORA_FFMPEG_DIR` to its folder.

## Getting started

1. Open the **Video** workspace, or right-click a video in the Assets panel and
   choose **Add to video edit**.
2. Drag media onto the timeline, from Video Media or straight from Assets. The
   first video sets the project's size and frame rate.
3. Cut, arrange and style it. Everything can be undone.
4. Press **Export** in Video Export.

Edits are saved as `.rvideo` files in the project's `videos` folder. They point
at your media and never change it. Unsaved work is backed up every 20 seconds
and offered back after a crash.

## Features

- **Timeline:** as many video and sound tracks as you like, with thumbnails and
  waveforms; move, trim, slip, razor, ripple delete, close gaps; snapping;
  markers; picture and sound linked or edited apart; hide, mute, solo and lock.
- **Monitor:** drag clips on the picture to move them and by a corner to scale
  them. Save any frame as a PNG.
- **Keyframes** on position, scale, rotation, opacity, blur and volume, with
  smooth, even or stepped easing.
- **Titles:** plain, lower third, subtitle, pop in, rolling credits, in any font
  in your project or on your machine, with outline, shadow and box.
- **16 transitions:** dissolve, dips, wipes, iris, clock, slides, pushes, zoom.
- **Colour:** exposure, contrast, saturation, temperature, tint, shadows,
  highlights and hue, nine looks, and `.cube` LUTs (right-click one in Assets).
- **Effects:** blur, vignette, green screen, nine blend modes, crop, flip,
  solids, and adjustment clips that affect everything beneath them.
- **Speed** from 10% to 1600%, and backwards.
- **Sound:** volume, balance, fades, normalise, a limiter on the mix.
- **Export:** MP4 (H.264 or H.265, on the graphics card where it can), WebM,
  ProRes, GIF, WAV, MP3; any height; all of it or only between the in and out
  points.

## Shortcuts

They work after clicking in any of the video panels.

| Key | Does |
|---|---|
| Space | Play or pause |
| J, K, L | Play backwards, stop, forwards; again for faster |
| Left, Right | One frame; ten with Shift |
| Up, Down | Previous and next cut |
| Home, End | Start and end |
| S, Ctrl+K | Cut at the playhead |
| Q, W | Trim the start or end to the playhead, closing the gap |
| Delete, Shift+Delete | Delete; delete and close the gap |
| Double-click a gap | Close it |
| V, C, Y | Select, razor and slip tools |
| N | Snapping. Hold Alt while dragging to skip it |
| I, O, X | In point, out point, clear both |
| M | Marker |
| Ctrl+Z, Ctrl+Shift+Z | Undo, redo |
| Ctrl+C, X, V, D, A | Copy, cut, paste, duplicate, select all |
| Ctrl+S | Save |
| +, -, Shift+Z | Zoom in, out, fit |
| Wheel | Scroll along; Ctrl zooms, Shift moves through the tracks |
| Ctrl while dropping media | Insert, pushing what follows along |

## Limits

- The preview is drawn on the processor. Several layers with heavy blur at full
  size may drop frames while playing; lower the quality beside the picture. The
  export always draws every frame.
- Clips playing faster or slower change pitch.

## Working on it

The modules that do the work (`model`, `compose`, `titles`, `ffmpeg`, `render`,
`audio`, `export`) know nothing of Bevy and are tested outside the engine,
against real files made with FFmpeg:

```sh
cargo test --release --manifest-path tests/harness/Cargo.toml
```

Never run `cargo build` in this folder itself: the editor compiles the plugin,
against its own engine.
