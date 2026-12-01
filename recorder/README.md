# Recorder

Records the editor window or the scene viewport to an MP4 video or a PNG sequence.

- **Window** records the whole editor as you see it: panels, menus, and the Key Display overlay if you have it. Use it for tutorials.
- **Viewport** records only what the scene camera renders, at the viewport's render resolution, with no editor chrome. Use it for trailers and bug reports.

**Start and stop:** F9, the record button in the top bar, or click the red `REC` timer in the status bar. When the file is written the status bar shows **Saved recording-001.mp4**; click it to open the folder.

**Where recordings go:** the open project's `recordings/` folder, or `Videos/Renzora` when no project is open. Files are numbered `recording-001`, `recording-002`, and so on.

**Settings** (**Settings ▸ Plugins ▸ Recorder**):

- **Source:** Window or Viewport.
- **Frame rate:** 24, 30 or 60.
- **Format:** MP4 or PNG sequence.

**MP4 needs ffmpeg** on your PATH (on Windows: `winget install Gyan.FFmpeg`). Without it, a recording is saved as numbered PNG frames instead, and the Console says so.

A recording always runs in real time: if the editor or the encoder falls behind, frames are repeated rather than dropped, so a 30 second recording plays for 30 seconds. Resizing the window mid-recording scales the new frames to the size the recording started at.

**Scope:** Editor.
