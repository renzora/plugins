//! Seeing what the controller did: live debug drawing, and a recorder that
//! writes every frame of a run to disk for the editor's Parkour Recorder.
//!
//! Both hang off [`ParkourDebug`], a component on the character, and both run
//! wherever the controller runs: in Simulate, in Play (which is its own game
//! process) and in a shipped game. That is the point of keeping them in the
//! runtime half: the run worth looking at is usually the one just played, and
//! Play is a separate process the editor cannot reach into.
//!
//! # Drawing
//!
//! On the default render layer, so the game's own camera shows it as well as
//! the editor viewport: the capsule coloured by state, a fading trail of the
//! last few seconds coloured by the state the character was in at each
//! point, the velocity (green) and the input asked for (blue), the ground
//! contact, the ledge and walls the probe found, the traversal path and where
//! the hands are pinned, and a marker wherever an event fired.
//!
//! # Recording
//!
//! One file per character per run, `recordings/parkour/<started>_<name>.jsonl`
//! in the project: a header line, then one JSON object per frame. Lines, not
//! one document, because Stop ends a Play session by ending the game process:
//! whatever was written is complete up to the last flush, and the file is
//! flushed every quarter second.

use std::collections::{HashMap, VecDeque};
use std::io::{BufWriter, Write as _};
use std::path::PathBuf;

use bevy::gizmos::config::{GizmoConfig, GizmoConfigGroup, GizmoLineConfig};
use bevy::prelude::*;
use renzora::serde_json::{json, Value};

use crate::read_state::ParkourReadState;
use crate::state::ParkourMotion;
use crate::ParkourController;

/// Turns the debug drawing and the recorder on for one character.
#[derive(Component, Reflect, Clone, Debug)]
#[reflect(Component, Default)]
pub struct ParkourDebug {
    /// Draw the live gizmos.
    pub draw: bool,
    /// Write every frame to `recordings/parkour/` in the project.
    pub record: bool,
    /// How much of the path behind the character the trail keeps, in seconds.
    pub trail_seconds: f32,
    /// Mark every edge in reach by what the controller would do with it:
    /// green to climb onto, yellow to hang from only, red neither. Drawn
    /// while `draw` is on. See [`crate::paint`].
    pub paint_edges: bool,
}

impl Default for ParkourDebug {
    fn default() -> Self {
        Self { draw: true, record: true, trail_seconds: 4.0, paint_edges: true }
    }
}

/// The debug drawing's own gizmo group: the default render layer (so the game
/// camera draws it) and a slight pull toward the camera, so a trail on the
/// floor does not fight the floor.
#[derive(Default, Reflect, GizmoConfigGroup)]
#[reflect(Default)]
pub struct ParkourDebugGizmos;

/// The edge painting's gizmo group: the same layer as the rest, with lines
/// thick enough to read an edge's colour from across a street.
#[derive(Default, Reflect, GizmoConfigGroup)]
#[reflect(Default)]
pub struct ParkourEdgeGizmos;

pub fn edge_gizmo_config() -> GizmoConfig {
    GizmoConfig {
        depth_bias: -0.3,
        line: GizmoLineConfig { width: 7.0, ..default() },
        ..default()
    }
}

pub fn gizmo_config() -> GizmoConfig {
    GizmoConfig {
        depth_bias: -0.2,
        line: GizmoLineConfig { width: 2.5, ..default() },
        ..default()
    }
}

/// The colour a state is drawn in, here and in the editor's recorder.
pub fn state_color(state: &str) -> Color {
    match state {
        "grounded" => Color::srgb(0.30, 0.85, 0.40),
        "airborne" => Color::srgb(1.0, 0.75, 0.20),
        "vaulting" | "mantling" => Color::srgb(0.75, 0.45, 1.0),
        "hanging" | "climbing" | "swinging" => Color::srgb(0.30, 0.80, 1.0),
        "wall_running" | "wall_climbing" => Color::srgb(1.0, 0.40, 0.70),
        _ => Color::srgb(0.7, 0.7, 0.7),
    }
}

/// The colour a landing search draws a spot in, by what it found there.
pub fn room_color(verdict: &str) -> Color {
    match verdict {
        "ok" => Color::srgb(0.2, 1.0, 0.3),
        // Solid: a wall, no headroom, too tall to climb over.
        "wall" | "no_headroom" | "too_high" | "path_blocked" => Color::srgb(1.0, 0.15, 0.15),
        // Something there, but not somewhere to stand.
        "no_room" => Color::srgb(1.0, 0.3, 1.0),
        "narrow" => Color::srgb(1.0, 0.9, 0.2),
        "too_steep" => Color::srgb(1.0, 0.55, 0.1),
        // Nothing there at all.
        _ => Color::srgb(0.55, 0.55, 0.6),
    }
}

/// Every state, in a fixed order: the recorder's state lane graphs a state as
/// its index here.
pub const STATES: [&str; 9] = [
    "grounded",
    "airborne",
    "vaulting",
    "mantling",
    "hanging",
    "climbing",
    "wall_running",
    "wall_climbing",
    "swinging",
];

struct TrailPoint {
    pos: Vec3,
    state: &'static str,
    time: f32,
}

/// Runtime scratch for the drawing: the trail, and recent events to mark.
#[derive(Component, Default)]
pub struct ParkourTrail {
    points: VecDeque<TrailPoint>,
    events: VecDeque<(Vec3, f32)>,
}

/// Open recording files, one per character.
#[derive(Resource, Default)]
pub struct ParkourRecordings {
    files: HashMap<Entity, Recording>,
}

struct Recording {
    out: BufWriter<std::fs::File>,
    started: f32,
    last_flush: f32,
}

pub fn add_trails(
    mut commands: Commands,
    fresh: Query<Entity, (With<ParkourDebug>, Without<ParkourTrail>)>,
) {
    for e in &fresh {
        commands.entity(e).try_insert(ParkourTrail::default());
    }
}

/// The live drawing.
#[allow(clippy::type_complexity)]
pub fn draw_debug(
    time: Res<Time>,
    mut gizmos: Gizmos<ParkourDebugGizmos>,
    mut edges: Gizmos<ParkourEdgeGizmos>,
    mut characters: Query<(
        &ParkourDebug,
        &ParkourController,
        &ParkourMotion,
        &ParkourReadState,
        &GlobalTransform,
        &mut ParkourTrail,
    )>,
) {
    let now = time.elapsed_secs();
    for (debug, controller, motion, read, gt, mut trail) in &mut characters {
        let foot = gt.translation() - Vec3::Y * controller.foot_offset;
        let state = motion.state.as_str();
        let color = state_color(state);

        // Trail and events are kept even with drawing off, so turning it on
        // mid-run shows the path that led there.
        trail.points.push_back(TrailPoint { pos: foot, state, time: now });
        while trail.points.front().is_some_and(|p| now - p.time > debug.trail_seconds) {
            trail.points.pop_front();
        }
        if !read.event.is_empty() {
            trail.events.push_back((foot, now));
        }
        while trail.events.front().is_some_and(|(_, t)| now - *t > debug.trail_seconds) {
            trail.events.pop_front();
        }
        if !debug.draw {
            continue;
        }

        // The edges in reach, painted by what the controller would do with
        // them: a thick line along the edge, and the top just behind it
        // hatched in the same colour.
        if debug.paint_edges {
            for mark in &motion.paint.marks {
                let c = match mark.kind {
                    crate::paint::EdgeKind::Climb => Color::srgb(0.15, 1.0, 0.3),
                    crate::paint::EdgeKind::Hang => Color::srgb(1.0, 0.85, 0.1),
                    crate::paint::EdgeKind::No => Color::srgb(1.0, 0.15, 0.15),
                };
                let along = mark.normal.cross(Vec3::Y).normalize_or_zero() * 0.16;
                let lift = Vec3::Y * 0.01;
                edges.line(mark.edge - along + lift, mark.edge + along + lift, c);
                // Down the top's own slope, so the hatching lies on it.
                let n = mark.top_normal;
                for depth in [0.1, 0.2, 0.3] {
                    let flat = -mark.normal * depth;
                    let rise = -(n.x * flat.x + n.z * flat.z) / n.y.max(0.3);
                    let at = mark.edge + flat + Vec3::Y * rise + lift;
                    gizmos.line(at - along, at + along, c.with_alpha(0.7));
                }
            }
        }

        // Trail, fading with age.
        let lift = Vec3::Y * 0.03;
        for pair in trail.points.iter().collect::<Vec<_>>().windows(2) {
            let age = (now - pair[1].time) / debug.trail_seconds.max(0.01);
            let c = state_color(pair[1].state).with_alpha(1.0 - age.clamp(0.0, 0.9));
            gizmos.line(pair[0].pos + lift, pair[1].pos + lift, c);
        }
        for (pos, t) in &trail.events {
            let fade = 1.0 - ((now - t) / debug.trail_seconds.max(0.01)).clamp(0.0, 0.9);
            let c = Color::WHITE.with_alpha(fade);
            gizmos.line(*pos + Vec3::new(-0.15, 0.05, 0.0), *pos + Vec3::new(0.15, 0.05, 0.0), c);
            gizmos.line(*pos + Vec3::new(0.0, 0.05, -0.15), *pos + Vec3::new(0.0, 0.05, 0.15), c);
            gizmos.line(*pos, *pos + Vec3::Y * 0.5, c);
        }

        // The capsule the controller sweeps, upright.
        let half = (controller.height * 0.5 - controller.radius).max(0.01);
        let center = foot + Vec3::Y * (controller.height * 0.5);
        let flat = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        for y in [center.y + half, center.y - half] {
            gizmos.circle(Isometry3d::new(center.with_y(y), flat), controller.radius, color);
        }
        for d in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
            let r = d * controller.radius;
            gizmos.line(center + Vec3::Y * half + r, center - Vec3::Y * half + r, color);
        }

        // Velocity (green) and the input asked for (blue), from the chest.
        let chest = foot + Vec3::Y * (controller.height * 0.6);
        gizmos.arrow(chest, chest + motion.velocity * 0.25, Color::srgb(0.3, 1.0, 0.3));
        let input = motion.last_input.with_y(0.0);
        if input.length_squared() > 1e-4 {
            gizmos.arrow(chest + Vec3::Y * 0.1, chest + Vec3::Y * 0.1 + input, Color::srgb(0.35, 0.55, 1.0));
        }

        // Ground contact and normal.
        let probe = &motion.last_probe;
        if probe.grounded {
            gizmos.line(foot, foot + probe.ground_normal * 0.4, Color::srgb(0.3, 0.85, 0.4));
        }
        // The ledge ahead and the walls in reach.
        if let Some(ledge) = probe.ledge {
            let c = if ledge.thin { Color::srgb(0.4, 1.0, 0.5) } else { Color::srgb(1.0, 0.7, 0.25) };
            gizmos.line(Vec3::new(ledge.top.x, foot.y, ledge.top.z), ledge.top, c);
            gizmos.sphere(Isometry3d::from_translation(ledge.top), 0.06, c);
        }
        for wall in [probe.wall_left, probe.wall_right, probe.wall_front].into_iter().flatten() {
            gizmos.line(chest, chest - wall.normal * wall.distance, Color::srgb(1.0, 0.4, 0.7));
        }

        // Where a climb or a vault would land, and why every other spot it
        // tried was refused: the chosen spot as the standing capsule in green,
        // the rest as a cross coloured by the reason.
        for spot in &motion.room_trace {
            let c = room_color(spot.verdict);
            if spot.verdict == "ok" {
                let centre = spot.at + Vec3::Y * (controller.height * 0.5);
                for y in [centre.y + half, centre.y - half] {
                    gizmos.circle(Isometry3d::new(centre.with_y(y), flat), controller.radius, c);
                }
                for d in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
                    let r = d * controller.radius;
                    gizmos.line(centre + Vec3::Y * half + r, centre - Vec3::Y * half + r, c);
                }
            } else {
                let s = 0.06;
                gizmos.line(spot.at + Vec3::new(-s, 0.0, -s), spot.at + Vec3::new(s, 0.0, s), c);
                gizmos.line(spot.at + Vec3::new(-s, 0.0, s), spot.at + Vec3::new(s, 0.0, -s), c);
                gizmos.line(spot.at, spot.at + Vec3::Y * 0.15, c);
            }
        }

        // The hands' holds while hanging: left yellow, right cyan, and the
        // hold point on the lip in white.
        if let (Some(hands), Some(grip)) = (motion.hang_hands, motion.hang) {
            gizmos.sphere(Isometry3d::from_translation(hands.hold[0]), 0.04, Color::srgb(1.0, 1.0, 0.2));
            gizmos.sphere(Isometry3d::from_translation(hands.hold[1]), 0.04, Color::srgb(0.2, 1.0, 1.0));
            gizmos.sphere(Isometry3d::from_translation(grip.point), 0.025, Color::WHITE);
        }

        // The traversal path, and where planted hands are pinned.
        if let Some(t) = motion.traversal {
            const STEPS: usize = 20;
            let mut prev = t.position_at(0.0) - Vec3::Y * controller.foot_offset;
            for i in 1..=STEPS {
                let p = t.position_at(i as f32 / STEPS as f32) - Vec3::Y * controller.foot_offset;
                gizmos.line(prev, p, state_color("vaulting"));
                prev = p;
            }
            if let Some(path) = t.path {
                for plant in path.clip.plants {
                    if let Some(target) = t.hand_target(plant) {
                        let w = plant.weight(t.progress() * path.clip.duration);
                        let c = Color::srgb(1.0, 1.0, 0.2).with_alpha(0.25 + 0.75 * w);
                        gizmos.sphere(Isometry3d::from_translation(target), 0.05, c);
                    }
                }
            }
        }
    }
}

/// Write this frame of every recording character.
#[allow(clippy::type_complexity)]
pub fn record_frames(
    time: Res<Time>,
    project: Option<Res<renzora::CurrentProject>>,
    mut recordings: ResMut<ParkourRecordings>,
    characters: Query<(
        Entity,
        &ParkourDebug,
        &ParkourController,
        &ParkourMotion,
        &ParkourReadState,
        &GlobalTransform,
        Option<&Name>,
    )>,
) {
    let now = time.elapsed_secs();
    let Some(project) = project else { return };
    for (entity, debug, controller, motion, read, gt, name) in &characters {
        if !debug.record {
            recordings.files.remove(&entity);
            continue;
        }
        if !recordings.files.contains_key(&entity) {
            let name = name.map(|n| n.as_str().to_string()).unwrap_or_else(|| "character".into());
            match open_recording(&project.path, &name) {
                Some(mut out) => {
                    let header = json!({
                        "parkour_recording": 1,
                        "name": name,
                        "radius": controller.radius,
                        "height": controller.height,
                    });
                    let _ = writeln!(out, "{header}");
                    // On disk at once: a run that never reaches the first
                    // timed flush otherwise leaves an empty file, which is
                    // indistinguishable from a recorder that never ran.
                    let _ = out.flush();
                    recordings
                        .files
                        .insert(entity, Recording { out, started: now, last_flush: now });
                }
                None => continue,
            }
        }
        let rec = recordings.files.get_mut(&entity).unwrap();
        let foot = gt.translation() - Vec3::Y * controller.foot_offset;
        let v3 = |v: Vec3| [round(v.x), round(v.y), round(v.z)];
        let probe = &motion.last_probe;
        let mut frame = json!({
            "t": round(now - rec.started),
            "p": v3(foot),
            "yaw": round(motion.facing),
            "s": motion.state.as_str(),
            "v": v3(motion.velocity),
            "in": v3(motion.last_input),
            "spr": motion.last_sprint,
            "g": probe.grounded,
        });
        let obj = frame.as_object_mut().unwrap();
        if probe.grounded {
            obj.insert("gn".into(), json!(v3(probe.ground_normal)));
        }
        if let Some(l) = probe.ledge {
            obj.insert(
                "ledge".into(),
                json!({
                    "h": round(l.height),
                    "top": v3(l.top),
                    "thin": l.thin,
                    "clear": l.clear,
                    "grip": l.grip,
                    "room": l.room,
                    "land": l.climb_to.map(|c| v3(c.foot)),
                }),
            );
        }
        // Every spot a landing search tried, as `[x, y, z, verdict]`.
        if !motion.room_trace.is_empty() {
            let spots: Vec<Value> = motion
                .room_trace
                .iter()
                .map(|s| json!([round(s.at.x), round(s.at.y), round(s.at.z), s.verdict]))
                .collect();
            obj.insert("spots".into(), Value::Array(spots));
        }
        if let Some(h) = motion.hang_hands {
            obj.insert("hands".into(), json!([v3(h.hold[0]), v3(h.hold[1])]));
        }
        let walls = [probe.wall_left, probe.wall_right, probe.wall_front].map(|w| w.is_some());
        if walls.iter().any(|w| *w) {
            obj.insert("walls".into(), json!(walls));
        }
        if let Some(t) = motion.traversal {
            obj.insert("tk".into(), json!(t.kind.as_str()));
            obj.insert("tp".into(), json!(round(t.progress())));
        }
        if !read.event.is_empty() {
            obj.insert("ev".into(), Value::String(read.event.clone()));
        }
        if !motion.grab_block.is_empty() {
            obj.insert("nograb".into(), json!(motion.grab_block));
        }
        let _ = writeln!(rec.out, "{frame}");
        if now - rec.last_flush > 0.25 {
            let _ = rec.out.flush();
            rec.last_flush = now;
        }
    }
}

/// To the millimetre (or millisecond), as a double: rounding in `f32` and
/// then printing as `f64` wrote `0.01` as `0.009999999776482582`.
fn round(x: f32) -> f64 {
    (x as f64 * 1000.0).round() / 1000.0
}

/// The folder recordings go in, under the project.
pub fn recordings_dir(project: &std::path::Path) -> PathBuf {
    project.join("recordings").join("parkour")
}

fn open_recording(project: &std::path::Path, name: &str) -> Option<BufWriter<std::fs::File>> {
    let dir = recordings_dir(project);
    std::fs::create_dir_all(&dir).ok()?;
    let started = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let safe: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let path = dir.join(format!("{started}_{safe}.jsonl"));
    match std::fs::File::create(&path) {
        Ok(f) => {
            // A warning, so the console shows which file this run went to
            // even when it is filtered to warnings.
            warn!("[parkour] recording {} to {}", safe, path.display());
            Some(BufWriter::new(f))
        }
        Err(e) => {
            warn!("[parkour] could not start a recording at {}: {e}", path.display());
            None
        }
    }
}

/// Close a character's recording when the run ends (Stop in Simulate, the
/// character despawned), so the file is complete on disk.
pub fn close_finished(
    mut recordings: ResMut<ParkourRecordings>,
    alive: Query<(), With<ParkourDebug>>,
) {
    recordings.files.retain(|e, rec| {
        let keep = alive.contains(*e);
        if !keep {
            let _ = rec.out.flush();
        }
        keep
    });
}
