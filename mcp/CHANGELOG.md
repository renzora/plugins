# Changelog

## 1.9.0

- feat: `profiler_frame` lays out how one frame ran: each thread's work, scheduling and idle time, and each schedule's sync points, exclusive systems and critical path. Needs an r1-alpha8 nightly whose companion answers `profiler.frame`.
- perf: the input player no longer rebuilds its window query every frame.
- fix: `editor_state` lists the first 20 selected ids and counts the rest, so a Select All in a big scene no longer makes the reply too large to read.
- fix: `memory_report` measures the breakdown when it is asked for. Needs an r1-alpha8 nightly that has `AssetMemory::report_in`.
- docs: `add_ui` says the template becomes scene entities, so editing the .html file afterwards does not change the canvas.
- fix: `editor_state` reports `playing` while a game started with Play is running, and `inspect_entity` says its values are the editor's, not the game's.
- docs: `game_screenshot` no longer claims the editor mirrors the running game.
- fix: `spawn_entity` with `collider: false` spawns the shape without physics. Needs an r1-alpha8 nightly that has `renzora::physics::NoDefaultCollider`.

## 1.8.0

- fix: builds again on engines without the Getting Started tutorial; the `tutorial` editor request is gone with it.
- feat: `ime_compose` types through an input method, sending preedit and commit events as the OS IME does, to test Korean, Japanese and Chinese input.
- feat: `game_input` moves and clicks the mouse, types text and sends IME composition in the running game (`pointer`, `mouse_button`, `text`, `ime_preedit`, `ime_commit`). Needs an r1-alpha8 nightly whose live link carries them.
- feat: `create_project` creates a new project in a folder and opens it, with no folder picker. Needs an r1-alpha8 nightly that has `renzora::create_project`.
- feat: `set_material` takes a hand-written `.wesl` or `.wgsl` shader as well as a `.material`, and puts materials on sprites as well as meshes.

## 1.7.0

- feat: `list_files` and `read_file` show any project folder and read any text file, every file type included.
- feat: `write_file` writes a text file into the project, and a `.rs` script written this way compiles as if saved.
- feat: `edit_file` changes part of a project file by exact find and replace.
- feat: `create_folder` makes a project folder without a dialog.
- feat: `delete_file` deletes a project file or folder by moving it into `.renzora/deleted/`, so it can be got back.
- feat: `create_scene` creates a new empty scene and opens it in a tab without a Save As dialog.
- feat: `copy_into_project` copies a file or a whole folder into the project without a dialog, keeping file types the importer drops.
- fix: the handshake reports the plugin's real version.
- fix: a shape from `spawn_entity` looks the same after its scene is saved and reopened, or streamed back from a world partition cell.
- fix: `set_material` works on a shape straight after `spawn_entity`, before its mesh has been built.
- fix: `add_component` sets the fields it is given wherever `set_component_field` could, such as a particle system's effect path.
- fix: `set_component_field` takes a string written with its quotes (`"\"world\""`) as the string inside them.

## 1.6.0

- feat: `project_load` reports how long the last project load took, stage by stage, and with `reload` reopens the project and times a fresh load. With `wait` it times the next load however it starts, such as a project opened from the launcher.
- feat: `editor_state` says whether the editor is on the launcher, the loading screen or the editor.
- feat: `memory_report` says how much memory the editor holds and which kinds of asset account for it.
- fix: a submenu opened with `move_mouse` stays open when the pointer moves into it, so its items can be clicked.
- fix: the person's own mouse is no longer held where the MCP cursor last clicked.
- fix: a click still lands on its target when the person moves their mouse while it runs.
- fix: a double click opens files and folders in the Assets panel instead of only selecting them.

These need the r1-alpha8 nightly that added `renzora::load_timeline`.

## 1.5.0

- feat: `terrain_layers` lists the paintable layers of a terrain's landscape material.
- feat: `paint_terrain` paints, erases, smooths or fills a landscape layer along a path, kept to slope and height ranges.
- feat: `set_terrain_material` gives a terrain a landscape material (Alpine Landscape by default).
- feat: `build_terrain_graph` builds a terrain generator graph into a terrain.

These need the r1-alpha8 nightly that added landscape materials and terrain graphs.

## 1.4.0

- feat: `terrain_height` gives the ground height and slope at world points.
- feat: `place_on_ground` drops entities onto the terrain, optionally tilted to its slope.
- feat: `sculpt_terrain` drags any terrain brush along a path of world points, in metres.
- feat: `generate_terrain` and `erode_terrain` run the terrain generator and hydraulic and thermal erosion.
- feat: `scatter` places copies of an entity across an area by slope and height rules, as one undo step.
- fix: `set_component_field` accepts a list index written with a dot (`layers.1.tint`) as well as brackets.
- fix: `sculpt_terrain` with `passes` reports what the passes did, not only whether the last one changed anything.
- fix: `list_assets` no longer offers the `.rvg` files the engine bakes beside a `.glb` or for a terrain, which are not models and spawned nothing.

These need the r1-alpha8 nightly that added `renzora::terrain_tools`.

## 1.3.0

- feat: `profiler_record`, `profiler_status`, `profiler_summary` and `profiler_spikes` record the editor or a running game in the companion and report where the time goes (needs the r1-alpha8 nightly with the companion profiler).
- fix: `list_assets` lists `.rvg` models, the format imports are stored in.

## 1.2.0

- feat: `spawn_model` places `.rvg` models, the format the importer now writes.
- feat: `import_model` opens the editor's import window loaded with files from outside the project, instead of converting them silently, so animation-only FBX clips import and the user sees the preview.
- feat: `import_model` takes `paths` to import several files in one window.
- feat: `game_screenshot` and `game_input` see and play the game Play is running, over the engine's live link (needs the r1-alpha8 nightly that added `renzora::GameLink`).

## 1.1.0

- feat: `key_pose` keys bones' current pose at the timeline's playhead, as K over the viewport does. Keying into bone tracks needs the r1-alpha8 nightly from 2026-10-23 or later; an older engine keys a property track on the bone instead.

## 1.0.1

- Builds on Bevy 0.20 (needs the r1-alpha8 nightly from 2026-10-19 or later).
- feat: a component's enum field can be set by its variant name.

## 1.0.0

- Initial release.
