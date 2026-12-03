//! The Parkour Recorder panel: pick a recorded run, scrub its timeline, and
//! see the character's path, a ghost of it on the playhead's frame, and what
//! the controller saw and decided there.
//!
//! Recordings are the files [`crate::debug`] writes, one per character per
//! run, in `recordings/parkour/` under the project. They are read from disk
//! rather than captured here because the run worth studying is usually a Play
//! session, and Play is its own game process.
//!
//! The replay is drawn, not acted out: a ghost capsule and gizmos in the
//! viewport, so nothing in the scene moves, nothing is saved and nothing
//! goes on the undo stack. It works with the editor in any mode.
//!
//! The lanes graph the run, so the frame to look at is a click away: a spike
//! in vertical speed is a launch, a step in height a climb or a fall, a gap in
//! speed a stop against something, and the state lane shows every change.

use std::path::{Path, PathBuf};

use bevy::gizmos::config::{GizmoConfig, GizmoConfigGroup, GizmoLineConfig};
use bevy::prelude::*;
use renzora::serde_json::Value;
use renzora::ui::font::{ui_font, EmberFonts};
use renzora::ui::reactive::tracked::{bind_2way, bind_text};
use renzora::ui::reactive::Rx;
use renzora::ui::theme::{rgb, text_muted, text_primary};
use renzora::ui::widgets::{
    checkbox, icon_button, line_chart_live, timeline_view, ChartStyle, HoverTooltip, TimelineView,
    LANE_INSET,
};
use renzora::ui::UiInteraction;

use crate::debug::{recordings_dir, state_color, STATES};

pub const PANEL: &str = "parkour_recorder";

/// Lane height.
const TRACK: f32 = 56.0;
/// Most points a lane's graph is drawn with; a long run is thinned to this.
/// 32 because the shared chart widget draws only its 32 most recent values
/// (it was made for rolling live graphs): handed more, it showed just the
/// last second of the run, stretched across the whole lane.
const POINTS: usize = 32;

/// One recorded frame.
pub struct Frame {
    pub t: f32,
    pub p: Vec3,
    pub yaw: f32,
    pub state: String,
    pub v: Vec3,
    pub input: Vec3,
    pub sprint: bool,
    pub grounded: bool,
    pub ground_normal: Option<Vec3>,
    /// Height above the feet, top point, and whether it is a rail.
    pub ledge: Option<(f32, Vec3, bool)>,
    /// Walls left, right, ahead.
    pub walls: [bool; 3],
    pub traversal: Option<(String, f32)>,
    pub event: Option<String>,
    /// Why a ledge in reach was not grabbed this frame, if one was.
    pub no_grab: Option<String>,
}

/// The loaded run and the playhead.
#[derive(Resource)]
pub struct Replay {
    pub files: Vec<PathBuf>,
    pub index: usize,
    pub scanned: bool,
    pub name: String,
    pub radius: f32,
    pub height: f32,
    pub frames: Vec<Frame>,
    pub error: Option<String>,
    pub time: f32,
    pub playing: bool,
    pub ghost: bool,
    pub path: bool,
    pub probes: bool,
    /// Bumped whenever `frames` is replaced, so the path, which is built
    /// once per run rather than drawn every frame, knows to build again.
    pub revision: u64,
}

impl Default for Replay {
    fn default() -> Self {
        Self {
            files: Vec::new(),
            index: 0,
            scanned: false,
            name: String::new(),
            radius: 0.35,
            height: 1.8,
            frames: Vec::new(),
            error: None,
            time: 0.0,
            playing: false,
            ghost: true,
            path: true,
            probes: true,
            revision: 0,
        }
    }
}

impl Replay {
    pub fn duration(&self) -> f32 {
        self.frames.last().map_or(0.0, |f| f.t)
    }

    /// The last frame at or before `time`.
    pub fn frame_at(&self, time: f32) -> usize {
        self.frames.partition_point(|f| f.t <= time).saturating_sub(1)
    }

    pub fn current(&self) -> Option<&Frame> {
        self.frames.get(self.frame_at(self.time))
    }

    /// List the project's recordings, newest first.
    fn refresh(&mut self, project: &Path) {
        let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(recordings_dir(project))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
            .map(|e| {
                let modified = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                (modified, e.path())
            })
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        self.files = files.into_iter().map(|(_, p)| p).collect();
        self.scanned = true;
    }

    fn load(&mut self, index: usize) {
        self.index = index;
        self.frames.clear();
        self.revision += 1;
        self.error = None;
        self.time = 0.0;
        self.playing = false;
        self.name.clear();
        let Some(path) = self.files.get(index) else { return };
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) => {
                self.error = Some(format!("could not read {}: {e}", path.display()));
                return;
            }
        };
        self.name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        for line in text.lines() {
            // A run cut off mid-write (the game process ended) leaves at most
            // one partial last line; it and anything unreadable is skipped.
            let Ok(v) = renzora::serde_json::from_str::<Value>(line) else { continue };
            if v.get("parkour_recording").is_some() {
                self.radius = num(&v, "radius").unwrap_or(0.35);
                self.height = num(&v, "height").unwrap_or(1.8);
                continue;
            }
            if let Some(f) = parse_frame(&v) {
                self.frames.push(f);
            }
        }
        if self.frames.is_empty() {
            self.error = Some("the recording has no frames".into());
        }
    }
}

fn num(v: &Value, key: &str) -> Option<f32> {
    v.get(key)?.as_f64().map(|x| x as f32)
}

fn vec3(v: &Value, key: &str) -> Option<Vec3> {
    let a = v.get(key)?.as_array()?;
    Some(Vec3::new(
        a.first()?.as_f64()? as f32,
        a.get(1)?.as_f64()? as f32,
        a.get(2)?.as_f64()? as f32,
    ))
}

fn parse_frame(v: &Value) -> Option<Frame> {
    let ledge = v.get("ledge").and_then(|l| {
        Some((num(l, "h")?, vec3(l, "top")?, l.get("thin")?.as_bool().unwrap_or(false)))
    });
    let walls = v
        .get("walls")
        .and_then(|w| w.as_array())
        .map(|w| [0, 1, 2].map(|i| w.get(i).and_then(|b| b.as_bool()).unwrap_or(false)))
        .unwrap_or([false; 3]);
    Some(Frame {
        t: num(v, "t")?,
        p: vec3(v, "p")?,
        yaw: num(v, "yaw").unwrap_or(0.0),
        state: v.get("s")?.as_str()?.to_string(),
        v: vec3(v, "v").unwrap_or(Vec3::ZERO),
        input: vec3(v, "in").unwrap_or(Vec3::ZERO),
        sprint: v.get("spr").and_then(|b| b.as_bool()).unwrap_or(false),
        grounded: v.get("g").and_then(|b| b.as_bool()).unwrap_or(false),
        ground_normal: vec3(v, "gn"),
        ledge,
        walls,
        traversal: v
            .get("tk")
            .and_then(|k| k.as_str())
            .map(|k| (k.to_string(), num(v, "tp").unwrap_or(0.0))),
        event: v.get("ev").and_then(|e| e.as_str()).map(str::to_string),
        no_grab: v.get("nograb").and_then(|e| e.as_str()).map(str::to_string),
    })
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    Refresh,
    PrevFile,
    NextFile,
    Start,
    Back,
    Play,
    Forward,
    End,
}

/// On the timeline's root; `clips` is its lane layer.
#[derive(Component)]
pub(crate) struct RecorderTimeline {
    clips: Entity,
}

#[derive(Component)]
pub(crate) struct Lane;

struct LaneDef {
    title: &'static str,
    color: (u8, u8, u8),
    value: fn(&Frame) -> f32,
    label: fn(&Frame) -> String,
}

const LANES: [LaneDef; 4] = [
    LaneDef {
        title: "Speed",
        color: (120, 220, 140),
        value: |f| f.v.with_y(0.0).length(),
        label: |f| format!("{:.2} m/s{}", f.v.with_y(0.0).length(), if f.sprint { " (sprint)" } else { "" }),
    },
    LaneDef {
        title: "Height",
        color: (90, 170, 255),
        value: |f| f.p.y,
        label: |f| format!("{:.2} m", f.p.y),
    },
    LaneDef {
        title: "Vertical speed",
        color: (240, 180, 60),
        // Its size, not its sign: lanes are thinned by keeping each chunk's
        // largest value, which would drop every fall. The label keeps the
        // sign.
        value: |f| f.v.y.abs(),
        label: |f| format!("{:+.2} m/s", f.v.y),
    },
    LaneDef {
        title: "State",
        color: (190, 140, 255),
        value: |f| STATES.iter().position(|s| *s == f.state).unwrap_or(0) as f32 + 1.0,
        label: |f| f.state.clone(),
    },
];

pub fn build(commands: &mut Commands, fonts: &EmberFonts) -> Entity {
    let root = commands
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            width: Val::Percent(100.0),
            height: Val::Percent(100.0),
            padding: UiRect::all(Val::Px(6.0)),
            row_gap: Val::Px(6.0),
            ..default()
        })
        .id();

    // Which recording.
    let files = row(commands);
    let mut kids = Vec::new();
    for (icon, act, tip) in [
        ("arrows-clockwise", Act::Refresh, "Look for new recordings and open the newest"),
        ("caret-left", Act::PrevFile, "Newer recording"),
        ("caret-right", Act::NextFile, "Older recording"),
    ] {
        let b = icon_button(commands, fonts, icon);
        commands.entity(b).insert((act, HoverTooltip::new(tip)));
        kids.push(b);
    }
    let file = text(commands, fonts, "", text_primary());
    bind_text(commands, file, |rx: &Rx| file_line(rx.resource::<Replay>()));
    kids.push(spacer(commands, 8.0));
    kids.push(file);
    commands.entity(files).add_children(&kids);

    // Transport and what is drawn.
    let bar = row(commands);
    let mut kids = Vec::new();
    for (icon, act, tip) in [
        ("skip-back", Act::Start, "To the start"),
        ("caret-left", Act::Back, "One frame back"),
        ("play", Act::Play, "Play or pause"),
        ("caret-right", Act::Forward, "One frame on"),
        ("skip-forward", Act::End, "To the end"),
    ] {
        let b = icon_button(commands, fonts, icon);
        commands.entity(b).insert((act, HoverTooltip::new(tip)));
        kids.push(b);
    }
    let clock = text(commands, fonts, "", text_primary());
    bind_text(commands, clock, |rx: &Rx| {
        let r = rx.resource::<Replay>();
        format!("{:.2} / {:.2} s   frame {}", r.time, r.duration(), r.frame_at(r.time))
    });
    kids.push(spacer(commands, 10.0));
    kids.push(clock);
    kids.push(spacer(commands, 16.0));
    for (label, get, set) in [
        ("Ghost", (|r: &Replay| r.ghost) as fn(&Replay) -> bool, (|r: &mut Replay, v| r.ghost = v) as fn(&mut Replay, bool)),
        ("Path", |r: &Replay| r.path, |r: &mut Replay, v| r.path = v),
        ("Probes", |r: &Replay| r.probes, |r: &mut Replay, v| r.probes = v),
    ] {
        let c = checkbox(commands, get(&Replay::default()));
        bind_2way(commands, c, move |rx: &Rx| get(rx.resource::<Replay>()), move |w: &mut World, v: &bool| {
            set(&mut w.resource_mut::<Replay>(), *v);
        });
        kids.push(c);
        kids.push(text(commands, fonts, label, text_primary()));
        kids.push(spacer(commands, 6.0));
    }
    commands.entity(bar).add_children(&kids);

    // The lanes.
    let tl = timeline_view(commands, fonts);
    commands.entity(tl.root).insert(RecorderTimeline { clips: tl.clips });
    commands.entity(tl.root).entry::<Node>().and_modify(|mut n| {
        n.flex_grow = 1.0;
        n.min_height = Val::Px(TRACK * LANES.len() as f32 + 40.0);
    });
    for (i, lane) in LANES.iter().enumerate() {
        let header = commands
            .spawn(Node {
                height: Val::Px(TRACK),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                padding: UiRect::horizontal(Val::Px(8.0)),
                flex_shrink: 0.0,
                ..default()
            })
            .id();
        let title = text(commands, fonts, lane.title, lane.color);
        let value = text(commands, fonts, "", text_muted());
        let label = lane.label;
        bind_text(commands, value, move |rx: &Rx| rx.resource::<Replay>().current().map_or(String::new(), label));
        commands.entity(header).add_children(&[title, value]);
        commands.entity(tl.header_list).add_child(header);

        let value_of = lane.value;
        let chart = line_chart_live(
            commands,
            ChartStyle { color: rgb(lane.color), height: TRACK - 6.0, ..default() },
            move |rx: &Rx| thin(rx.resource::<Replay>(), value_of),
        );
        commands.entity(chart).insert(Lane);
        commands.entity(chart).entry::<Node>().and_modify(move |mut n| {
            n.position_type = PositionType::Absolute;
            n.top = Val::Px(i as f32 * TRACK + 3.0);
        });
        commands.entity(tl.clips).add_child(chart);
    }

    // The playhead's frame, in words.
    let details = text(commands, fonts, "", text_muted());
    bind_text(commands, details, |rx: &Rx| details_line(rx.resource::<Replay>()));
    commands.entity(root).add_children(&[files, bar, tl.root, details]);
    root
}

fn row(commands: &mut Commands) -> Entity {
    commands
        .spawn(Node {
            flex_direction: FlexDirection::Row,
            align_items: AlignItems::Center,
            flex_wrap: FlexWrap::Wrap,
            column_gap: Val::Px(4.0),
            row_gap: Val::Px(4.0),
            flex_shrink: 0.0,
            ..default()
        })
        .id()
}

fn spacer(commands: &mut Commands, px: f32) -> Entity {
    commands.spawn(Node { width: Val::Px(px), ..default() }).id()
}

fn text(commands: &mut Commands, fonts: &EmberFonts, s: &str, color: (u8, u8, u8)) -> Entity {
    commands.spawn((Text::new(s), ui_font(&fonts.ui, 12.0), TextColor(rgb(color)))).id()
}

fn file_line(r: &Replay) -> String {
    if r.files.is_empty() {
        return if r.scanned {
            "No recordings yet. Add Parkour Debug (Record on) to a character and press Play or Simulate.".into()
        } else {
            String::new()
        };
    }
    let mut s = format!("{} ({} of {}, newest first)", r.name, r.index + 1, r.files.len());
    if let Some(e) = &r.error {
        s.push_str(&format!(": {e}"));
    }
    s
}

fn details_line(r: &Replay) -> String {
    let Some(f) = r.current() else { return String::new() };
    let mut s = format!(
        "{} at ({:.2}, {:.2}, {:.2})  speed {:.2}  vy {:+.2}  {}",
        f.state,
        f.p.x,
        f.p.y,
        f.p.z,
        f.v.with_y(0.0).length(),
        f.v.y,
        if f.grounded { "grounded" } else { "not grounded" },
    );
    if f.input.length_squared() > 1e-4 {
        s.push_str(&format!("  input {:.2}", f.input.with_y(0.0).length()));
    }
    if let Some((h, _, thin)) = f.ledge {
        s.push_str(&format!("  ledge {h:.2} m{}", if thin { " (rail)" } else { "" }));
    }
    let walls: Vec<&str> = ["left", "right", "ahead"]
        .iter()
        .zip(f.walls)
        .filter(|(_, w)| *w)
        .map(|(n, _)| *n)
        .collect();
    if !walls.is_empty() {
        s.push_str(&format!("  wall {}", walls.join("+")));
    }
    if let Some((kind, p)) = &f.traversal {
        s.push_str(&format!("  {kind} {:.0}%", p * 100.0));
    }
    if let Some(e) = &f.event {
        s.push_str(&format!("  EVENT {e}"));
    }
    if let Some(why) = &f.no_grab {
        s.push_str(&format!("  no grab: {why}"));
    }
    s
}

/// A lane's values over the whole run, at most [`POINTS`] of them.
fn thin(r: &Replay, value: fn(&Frame) -> f32) -> Vec<f32> {
    let n = r.frames.len();
    if n == 0 {
        return Vec::new();
    }
    let step = n.div_ceil(POINTS).max(1);
    r.frames.chunks(step).map(|c| c.iter().map(value).fold(f32::MIN, f32::max)).collect()
}

/// Open the newest recording once a project is loaded, the first time the
/// panel's systems run.
pub(crate) fn first_scan(mut replay: ResMut<Replay>, project: Option<Res<renzora::CurrentProject>>) {
    if replay.scanned {
        return;
    }
    if let Some(project) = project {
        replay.refresh(&project.path);
        if !replay.files.is_empty() {
            replay.load(0);
        }
    }
}

pub(crate) fn clicks(
    acts: Query<(&Act, &UiInteraction), Changed<UiInteraction>>,
    mut replay: ResMut<Replay>,
    project: Option<Res<renzora::CurrentProject>>,
) {
    for (act, interaction) in &acts {
        if *interaction != UiInteraction::Pressed {
            continue;
        }
        let frame = replay.frame_at(replay.time);
        let at = |r: &Replay, i: usize| r.frames.get(i).map_or(0.0, |f| f.t);
        match act {
            Act::Refresh => {
                if let Some(project) = project.as_deref() {
                    replay.refresh(&project.path);
                    // Loaded even when the folder is now empty: that clears
                    // the old run, whose file may have just been deleted,
                    // instead of leaving its path drawn with nothing listed.
                    replay.load(0);
                }
            }
            Act::PrevFile => {
                if replay.index > 0 {
                    let i = replay.index - 1;
                    replay.load(i);
                }
            }
            Act::NextFile => {
                if replay.index + 1 < replay.files.len() {
                    let i = replay.index + 1;
                    replay.load(i);
                }
            }
            Act::Start => replay.time = 0.0,
            Act::End => replay.time = replay.duration(),
            Act::Back => {
                replay.playing = false;
                replay.time = at(&replay, frame.saturating_sub(1));
            }
            Act::Forward => {
                replay.playing = false;
                let last = replay.frames.len().saturating_sub(1);
                replay.time = at(&replay, (frame + 1).min(last));
            }
            Act::Play => {
                if replay.frames.is_empty() {
                    continue;
                }
                if !replay.playing && replay.time >= replay.duration() {
                    replay.time = 0.0;
                }
                replay.playing = !replay.playing;
            }
        }
    }
}

/// Keep the timeline and its lane graphs on one time axis, fitted to the
/// panel, and apply scrubbing.
pub(crate) fn sync_timeline(
    mut views: Query<(&mut TimelineView, &RecorderTimeline)>,
    sizes: Query<&ComputedNode>,
    mut lanes: Query<&mut Node, With<Lane>>,
    mut replay: ResMut<Replay>,
) {
    let duration = replay.duration().max(1.0);
    for (mut view, tl) in &mut views {
        let width = sizes.get(tl.clips).map_or(400.0, |c| c.size().x * c.inverse_scale_factor());
        let zoom = ((width - LANE_INSET - 8.0) / duration).max(1.0);
        view.set_geom(zoom, 0.0, replay.time, duration, TRACK, LANES.len());
        if let Some(t) = view.take_scrub() {
            replay.time = t.clamp(0.0, replay.duration());
            replay.playing = false;
        }
        let span = replay.duration() * zoom;
        for mut node in &mut lanes {
            let (left, w) = (Val::Px(LANE_INSET), Val::Px(span.max(1.0)));
            if node.left != left || node.width != w {
                node.left = left;
                node.width = w;
            }
        }
    }
}

/// Move the playhead while playing, in real time.
pub(crate) fn advance(mut replay: ResMut<Replay>, time: Res<Time<Real>>) {
    let end = replay.duration();
    if replay.playing && end > 0.0 {
        replay.time += time.delta_secs();
        if replay.time > end {
            replay.time = end;
            replay.playing = false;
        }
    }
}

/// The replay's own gizmo group, over everything like the editor's overlays.
#[derive(Default, Reflect, GizmoConfigGroup)]
#[reflect(Default)]
pub struct ReplayGizmos;

pub fn gizmo_config() -> GizmoConfig {
    GizmoConfig {
        depth_bias: -1.0,
        line: GizmoLineConfig { width: 2.5, ..default() },
        render_layers: bevy::camera::visibility::RenderLayers::layer(1),
        ..default()
    }
}

/// The entity drawing the path, and the run and Path toggle it was built for.
#[derive(Default)]
pub(crate) struct PathGizmo {
    entity: Option<Entity>,
    built: Option<(u64, bool)>,
}

/// The path, coloured by state, with a marker at each event.
///
/// Built once per loaded run as a retained gizmo rather than drawn each frame:
/// the path never changes while a run is loaded, and a long run is thousands
/// of segments. Drawn immediately, it cost 4.5 ms a frame in an idle editor,
/// 3 ms to add the lines and 1.5 ms more for Bevy to upload them again.
///
/// The entity is unnamed so a scene save, which writes only named entities,
/// never picks it up.
pub(crate) fn build_path(
    mut commands: Commands,
    replay: Res<Replay>,
    mut assets: ResMut<Assets<GizmoAsset>>,
    mut state: Local<PathGizmo>,
) {
    let want = (replay.revision, replay.path);
    if state.built == Some(want) {
        return;
    }
    state.built = Some(want);
    if let Some(old) = state.entity.take() {
        commands.entity(old).try_despawn();
    }
    if !replay.path || replay.frames.is_empty() {
        return;
    }
    let mut path = GizmoAsset::new();
    let lift = Vec3::Y * 0.03;
    for pair in replay.frames.windows(2) {
        path.line(pair[0].p + lift, pair[1].p + lift, state_color(&pair[1].state));
    }
    for f in replay.frames.iter().filter(|f| f.event.is_some()) {
        path.line(f.p, f.p + Vec3::Y * 0.4, Color::WHITE);
        path.sphere(Isometry3d::from_translation(f.p + Vec3::Y * 0.4), 0.05, Color::WHITE);
    }
    let config = gizmo_config();
    let entity = commands
        .spawn((
            Gizmo { handle: assets.add(path), line_config: config.line.clone(), depth_bias: config.depth_bias },
            config.render_layers.clone(),
        ))
        .id();
    state.entity = Some(entity);
}

/// The ghost on the playhead's frame and what the controller saw there. Small
/// and moving with the playhead, so drawn each frame; the path is
/// [`build_path`]'s.
pub(crate) fn draw(mut gizmos: Gizmos<ReplayGizmos>, replay: Res<Replay>) {
    let Some(f) = replay.current() else { return };
    if replay.ghost {
        let color = state_color(&f.state);
        let half = (replay.height * 0.5 - replay.radius).max(0.01);
        let center = f.p + Vec3::Y * (replay.height * 0.5);
        let flat = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
        for y in [center.y + half, center.y - half] {
            gizmos.circle(Isometry3d::new(center.with_y(y), flat), replay.radius, color);
        }
        for d in [Vec3::X, -Vec3::X, Vec3::Z, -Vec3::Z] {
            let r = d * replay.radius;
            gizmos.line(center + Vec3::Y * half + r, center - Vec3::Y * half + r, color);
        }
        // Facing, as a short line from the chest.
        let facing = Vec3::new(-f.yaw.sin(), 0.0, -f.yaw.cos());
        let chest = f.p + Vec3::Y * (replay.height * 0.6);
        gizmos.line(chest, chest + facing * 0.5, color);
        gizmos.arrow(chest, chest + f.v * 0.25, Color::srgb(0.3, 1.0, 0.3));
        if f.input.length_squared() > 1e-4 {
            gizmos.arrow(chest + Vec3::Y * 0.1, chest + Vec3::Y * 0.1 + f.input.with_y(0.0), Color::srgb(0.35, 0.55, 1.0));
        }
    }
    if replay.probes {
        if let Some(n) = f.ground_normal {
            gizmos.line(f.p, f.p + n * 0.4, Color::srgb(0.3, 0.85, 0.4));
        }
        if let Some((_, top, thin)) = f.ledge {
            let c = if thin { Color::srgb(0.4, 1.0, 0.5) } else { Color::srgb(1.0, 0.7, 0.25) };
            gizmos.line(Vec3::new(top.x, f.p.y, top.z), top, c);
            gizmos.sphere(Isometry3d::from_translation(top), 0.06, c);
        }
    }
}
