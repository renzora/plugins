//! The controller's own state: what the character is doing right now, and the
//! scratch data each state needs to keep doing it.
//!
//! None of this is authored — it is all runtime scratch, so none of it is
//! `Inspectable` and only [`ParkourState`] is reflected (the read-state mirror
//! surfaces it to scripts as a string instead; see [`crate::read_state`]).

use bevy::prelude::*;

use crate::clips::{ClipPath, HandPlant};

/// What the character is doing. Exactly one of these is true at a time, and
/// each one owns motion completely while it is active — that is the point of
/// the enum. A traversal has to move the capsule along a path that gravity plus
/// collide-and-slide would never produce, so "walking" cannot still be running
/// underneath it.
#[derive(Reflect, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ParkourState {
    /// Standing/running on walkable ground.
    #[default]
    Grounded,
    /// In the air under gravity — falling, jumping, or just walked off a ledge.
    Airborne,
    /// Playing a vault: over a low obstacle and down the far side.
    Vaulting,
    /// Playing a mantle: up and onto the top of a ledge.
    Mantling,
    /// Hanging from a ledge by the hands. Lateral input shimmies.
    Hanging,
    /// On a ladder. Vertical input climbs.
    ClimbingLadder,
    /// Running along a wall, on the clock.
    WallRunning,
    /// Running a few steps straight up the wall ahead, to reach a ledge too
    /// high to jump for. Grabs the ledge the moment it is in hand reach;
    /// otherwise drops off when the run-up's momentum is spent.
    WallClimbing,
    /// Swinging from a [`crate::ParkourSwingAnchor`] on a fixed-length rope.
    Swinging,
}

impl ParkourState {
    /// Stable lowercase name, for `get("ParkourReadState.state")` and the
    /// `ParkourEvent` payload. Scripts compare against these strings, so they
    /// are API — renaming one is a breaking change.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grounded => "grounded",
            Self::Airborne => "airborne",
            Self::Vaulting => "vaulting",
            Self::Mantling => "mantling",
            Self::Hanging => "hanging",
            Self::ClimbingLadder => "climbing",
            Self::WallRunning => "wall_running",
            Self::WallClimbing => "wall_climbing",
            Self::Swinging => "swinging",
        }
    }

    /// The state a freshly spawned controller starts in — see
    /// [`ParkourMotion::default`] for why it is not `Grounded`.
    pub fn default_start() -> Self {
        Self::Airborne
    }

    /// True while an authored traversal owns the capsule. Scripts read the
    /// mirror of this (`ParkourReadState.traversing`) to stop feeding movement
    /// input — not because input would break anything (it is ignored), but so
    /// the game's own camera and aiming can hold still through the move.
    pub fn is_traversal(self) -> bool {
        matches!(self, Self::Vaulting | Self::Mantling)
    }
}

/// Where a traversal hands the character back to when it finishes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TraversalExit {
    /// Drop back into the normal ground/air states (the usual case).
    Free,
    /// Finish hanging from the ledge that was reached — used when a grab is
    /// what triggered the move, so the character ends up on the lip rather
    /// than standing on top of it.
    Hang,
}

/// Which move a traversal is, and so which clip plays it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TraversalKind {
    /// Hands on a rail and over it.
    #[default]
    Vault,
    /// Onto something about knee high, no hands.
    StepUp,
    /// Onto a ledge about waist high.
    ClimbLow,
    /// Onto a ledge about head high.
    ClimbHigh,
    /// A climb with no clip path behind it: up from a hang, off a ladder, or
    /// caught in mid-air, none of which start standing as the clips do.
    Mantle,
    /// Off the edge of where the character stands and down into a hang from
    /// it, turning to face the wall on the way.
    ClimbDown,
    /// From a hang up to the hold above, or down to the one below.
    HopUp,
    HopDown,
    /// Along a ledge and round a corner onto the next face.
    Corner,
    /// Off the end of a ledge, across a gap, onto the next ledge along the
    /// same wall.
    Leap,
}

impl TraversalKind {
    /// The string form scripts see in `ParkourReadState.traversal_kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vault => "vault",
            Self::StepUp => "step_up",
            Self::ClimbLow => "climb_low",
            Self::ClimbHigh => "climb_high",
            Self::Mantle => "mantle",
            Self::ClimbDown => "climb_down",
            Self::HopUp => "hop_up",
            Self::HopDown => "hop_down",
            Self::Corner => "corner",
            Self::Leap => "leap",
        }
    }
}

/// The authored clip a traversal follows, fitted to the obstacle.
#[derive(Clone, Copy, Debug)]
pub struct PathFit {
    pub clip: &'static ClipPath,
    /// Horizontal direction the clip's "forward" points along.
    pub forward: Vec3,
    /// Stretch applied to the clip's forward distance, so its end lands on
    /// the real landing spot.
    pub scale_forward: f32,
    /// Stretch applied to its rise, so a 1 m climb fits a 1.2 m ledge. Zero
    /// for a vault, whose root stays on the ground and whose landing height
    /// is blended in instead.
    pub scale_up: f32,
}

impl std::fmt::Debug for ClipPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name)
    }
}

/// A parametric move along a fixed path, ignoring gravity and collision.
///
/// Vaults and mantles are *authored* motion, not simulated motion: the probe
/// that started one has already proved the whole path is clear, so re-testing
/// it every frame can only introduce popping — a capsule sweep collides with
/// the very obstacle the character is deliberately passing over.
///
/// With a [`PathFit`] the character follows the clip's own root path, so the
/// animation's hands land where the obstacle is. Without one the path is a
/// quadratic Bézier whose control point sits above both ends, which is what
/// makes a climb from a hang arc over the lip instead of shearing through it.
#[derive(Clone, Copy, Debug)]
pub struct Traversal {
    pub start: Vec3,
    /// Bézier control points (cubic: start, `apex`, `apex2`, end), not
    /// positions the character passes through: they pull the curve toward
    /// themselves. Two, so a climb can rise, cross over a railing at height,
    /// and come down onto the far side. Unused when `path` is set.
    pub apex: Vec3,
    pub apex2: Vec3,
    pub end: Vec3,
    pub duration: f32,
    pub elapsed: f32,
    pub exit: TraversalExit,
    /// Velocity handed to whichever state takes over, so a vault keeps the
    /// character's momentum instead of dropping it dead at the far side.
    pub exit_velocity: Vec3,
    pub kind: TraversalKind,
    pub path: Option<PathFit>,
    /// World height of the obstacle's top surface, where planted hands go.
    pub surface_y: f32,
}

impl Traversal {
    /// Where a planted hand rests, in world space: the clip's plant spot
    /// (stretched with the path, so it stays on the obstacle) at the real
    /// surface height plus the wrist's height above a flat palm.
    pub fn hand_target(&self, plant: &HandPlant) -> Option<Vec3> {
        let p = self.path?;
        let left = Vec3::Y.cross(p.forward);
        Some(
            self.start.with_y(0.0)
                + p.forward * (plant.ahead * p.scale_forward)
                + left * plant.side
                + Vec3::Y * (self.surface_y + plant.wrist),
        )
    }
    /// Fraction of the move done, `0..=1`.
    pub fn progress(&self) -> f32 {
        (self.elapsed / self.duration.max(1e-4)).clamp(0.0, 1.0)
    }

    /// Playback rate the clip needs to finish exactly with the move.
    pub fn clip_rate(&self) -> f32 {
        match self.path {
            Some(p) => p.clip.duration / self.duration.max(1e-4),
            None => 1.0,
        }
    }

    /// Position at the current `elapsed`.
    pub fn sample(&self) -> Vec3 {
        self.position_at(self.progress())
    }

    /// Position at fraction `t` (`0..=1`) of the move.
    pub fn position_at(&self, t: f32) -> Vec3 {
        let t = t.clamp(0.0, 1.0);
        if let Some(p) = self.path {
            let (forward, up) = p.clip.at(t * p.clip.duration);
            let vertical = if p.scale_up > 0.0 {
                up * p.scale_up
            } else {
                // A vault's root stays on the ground; a landing lower or
                // higher than the take-off is blended in over the move.
                (self.end.y - self.start.y) * (t * t * (3.0 - 2.0 * t))
            };
            return self.start + p.forward * (forward * p.scale_forward) + Vec3::Y * vertical;
        }
        // Both ends eased so the character neither snaps into motion nor
        // stops dead.
        let t = t * t * (3.0 - 2.0 * t);
        let inv = 1.0 - t;
        self.start * (inv * inv * inv)
            + self.apex * (3.0 * inv * inv * t)
            + self.apex2 * (3.0 * inv * t * t)
            + self.end * (t * t * t)
    }

    pub fn finished(&self) -> bool {
        self.elapsed >= self.duration
    }
}

/// The hands on the lip during a hang: `[left, right]`, and the one moving.
///
/// A shimmy moves the body along the lip smoothly, but hands that slid with
/// it would read as skating. Each hand stays where it took hold until the
/// body has moved far enough from it, then reaches over to a new hold in one
/// quick lifted step, one hand at a time: hand over hand.
#[derive(Clone, Copy, Debug)]
pub struct HangHands {
    pub hold: [Vec3; 2],
    /// The hand reaching to a new hold: which one, where it set off from,
    /// where it is going, and how far through the reach (`0..1`).
    pub reaching: Option<(usize, Vec3, Vec3, f32)>,
}

/// Going round a corner on a ledge: the body swings round `pivot` (where the
/// two lips meet) while the hands cross over one at a time, the leading hand
/// first, so one hand is always on the ledge.
#[derive(Clone, Copy, Debug)]
pub struct CornerMove {
    pub pivot: Vec3,
    /// The walls' outward normals before and after.
    pub from_normal: Vec3,
    pub to_normal: Vec3,
    /// Where the hands held before, and where they take hold after:
    /// `[left, right]`.
    pub from_hands: [Vec3; 2],
    pub to_hands: [Vec3; 2],
    /// The hand that crosses first: the one on the side moved toward.
    pub lead: usize,
}

/// The ledge a hang is anchored to.
#[derive(Clone, Copy, Debug)]
pub struct HangGrip {
    /// World point on the lip the hands are on.
    pub point: Vec3,
    /// Outward normal of the *wall* below the lip — the direction the
    /// character's back faces. Shimmying runs perpendicular to it.
    pub wall_normal: Vec3,
    /// How steeply the lip rises along it, in metres up per metre toward
    /// the character's left (`wall_normal x Y`). Re-measured every frame of
    /// a hang, so each hand can sit at its own height on a sloped edge.
    pub slope: f32,
}

impl HangGrip {
    /// A grip on a lip whose slope is not yet measured.
    pub fn new(point: Vec3, wall_normal: Vec3) -> Self {
        Self { point, wall_normal, slope: 0.0 }
    }
}

/// The anchor a swing is attached to.
#[derive(Clone, Copy, Debug)]
pub struct SwingLink {
    pub anchor: Entity,
    /// Rope length, fixed at grab time. Letting it change mid-swing would pump
    /// energy into the pendulum, so it is captured once.
    pub length: f32,
}

/// Runtime scratch for [`crate::ParkourController`]. Inserted automatically;
/// never authored, never saved.
#[derive(Component, Debug)]
pub struct ParkourMotion {
    pub state: ParkourState,
    /// Seconds spent in the current state. Wall running and traversals are on
    /// the clock, and the animation driver uses it to avoid restarting a clip.
    pub state_time: f32,
    pub velocity: Vec3,
    pub traversal: Option<Traversal>,
    /// Grace period after walking off an edge during which a jump still works.
    pub coyote: f32,
    /// Grace period *before* landing during which a jump press is remembered.
    pub jump_buffer: f32,
    /// Buffered context action, same idea as `jump_buffer`: pressing "vault" a
    /// fraction of a second early should still vault.
    pub action_buffer: f32,
    pub hang: Option<HangGrip>,
    pub ladder: Option<Entity>,
    /// Where the character latched onto the ladder. The climb only moves in Y
    /// from here — a ladder is a rail, and re-deriving the hug position from
    /// the ladder's own transform every frame would need to know which face
    /// of it is climbable, which nothing states.
    pub ladder_grip: Option<HangGrip>,
    pub swing: Option<SwingLink>,
    /// Surface normal of the wall a wall-run is riding.
    pub wall_normal: Vec3,
    /// Blocks re-attaching to a wall immediately after leaving one. Without it
    /// a wall jump puts the character straight back on the wall it just left,
    /// and they climb it in place.
    pub wall_cooldown: f32,
    /// Set when a wall run starts, cleared on touching the ground. Without it
    /// `wall_run_duration` limits nothing: the run ends, the character falls a
    /// few centimetres, the same wall is still there, and it starts again — so
    /// holding forward carries them along an endless wall forever. A *different*
    /// wall (the far side of a corridor) is still allowed straight away, which
    /// is the trick the limit exists to permit.
    pub wall_used: bool,
    /// A run up a wall has been spent since the feet last touched the ground.
    /// One per ground touch, or a character could climb any height by
    /// pressing jump against the wall again on the way down.
    pub climb_used: bool,
    /// Blocks re-grabbing a ledge or a swing anchor for a moment after letting
    /// go of one. Dropping off a ledge would otherwise re-grab the same lip on
    /// the next frame, and the character would hang there forever.
    pub grab_cooldown: f32,
    /// Blocks starting another move (a jump, vault, climb, climb down, run
    /// up a wall or ladder) for a moment after climbing up from a hang, so
    /// the press or push that climbed does not carry straight on into the
    /// next move on top. Set for the climb plus a short settle.
    pub climb_cooldown: f32,
    /// Seconds the stick has pushed against the end of a ledge while
    /// hanging, for the leap across a gap to the next one.
    pub edge_push: f32,
    /// The next vault plants the left hand (the mirrored clip). Flips with
    /// every vault while a mirrored clip is set.
    pub vault_left: bool,
    /// The character has a mirrored vault clip to play, set by the animation
    /// driver. Without one every vault is right-handed.
    pub vault_mirror: bool,
    /// The stick held through a corner or a leap still points the way it
    /// did before, which on the new wall can read as "away from it" (let go)
    /// or "into it" (climb). Until it comes back to centre it only moves the
    /// character along the ledge.
    pub stick_latched: bool,
    /// The corner being gone round, while it is.
    pub corner: Option<CornerMove>,
    /// How much lip there is either side of the hold while hanging, `[left,
    /// right]`, in metres (measured up to a little past a hand's spread).
    /// At the end of a ledge a hand with no lip under it takes hold of the
    /// end instead of hanging in the air.
    pub lip_room: [f32; 2],
    /// Where each braced foot is planted on the wall, and the one stepping:
    /// like the hands, the feet keep their spots while the body shimmies and
    /// step over one at a time. `None` when the feet are not braced.
    pub feet_hold: Option<HangHands>,
    /// Yaw the character is turning toward, in radians.
    pub facing: f32,
    /// Clip the animation driver last asked for, so it crossfades on a real
    /// change rather than every frame.
    pub last_clip: String,
    /// Hands are (or were last frame) pinned by IK, so they need releasing
    /// once the traversal is over.
    pub hands_pinned: bool,
    /// The hand bones' real names, resolved when a move starts: `[left,
    /// right]`. See `anim::resolve_bone`.
    pub hand_bones: [String; 2],
    /// Where each hand holds the lip while hanging, moved one at a time as
    /// the character shimmies. `None` outside a hang.
    pub hang_hands: Option<HangHands>,
    /// Where the feet are planted on the wall while hanging against one,
    /// `[left, right]`: `None` dangling (nothing under the hang to push on).
    /// Kept through the first half of a pull-up from the hang.
    pub brace: Option<[Vec3; 2]>,
    /// The foot bones' real names, resolved with the hands', and whether
    /// they are pinned now.
    pub foot_bones: [String; 2],
    pub feet_pinned: bool,
    /// On footing narrower than `balance_width`, held to `balance_speed`.
    pub balancing: bool,
    /// Seconds held at an edge by the edge stop, `0` when not at one.
    pub edge_hold: f32,
    /// The ground drops away just ahead of the way the body is moving.
    pub drop_ahead: bool,
    /// The stick has been back at centre since this hang began, so pulling
    /// it away from the wall now means "let go" rather than being the walk
    /// that led into the hang.
    pub hang_armed: bool,
    /// The movement intent this frame (`ParkourInput.move_dir`), which the
    /// drive consumes. Kept for the debug drawing and the recorder, which
    /// show what the player asked for beside what the character did.
    pub last_input: Vec3,
    pub last_sprint: bool,
    /// While airborne with a ledge ahead: why it was not grabbed this frame
    /// (`rising`, `above_reach`, `cooldown`, ...), or empty. Recorded, so a
    /// missed grab can be read off the run instead of guessed at.
    pub grab_block: &'static str,
    /// What the probe saw this frame, and the direction it was cast in. Kept
    /// only so the editor gizmo can draw what the controller actually decided
    /// from, rather than re-casting its own rays and showing something subtly
    /// different from the state machine's view of the world.
    pub last_probe: crate::probe::ParkourProbe,
    pub last_forward: Vec3,
    /// Every spot a landing search tried this frame and what it made of it,
    /// for the debug drawing: where a climb or a vault would put the
    /// character down, and why the other spots were refused.
    pub room_trace: Vec<crate::probe::RoomSpot>,
    /// The edges around the character, judged for the debug painting (see
    /// [`crate::paint`]). Filled only while Parkour Debug's Paint Edges is on.
    pub paint: crate::paint::EdgePaint,
}

impl Default for ParkourMotion {
    fn default() -> Self {
        Self {
            // Airborne, not Grounded: a character that spawns slightly above
            // the floor should fall to it. The first ground probe promotes it
            // to Grounded on the same frame if it is already standing.
            state: ParkourState::default_start(),
            state_time: 0.0,
            velocity: Vec3::ZERO,
            traversal: None,
            coyote: 0.0,
            jump_buffer: 0.0,
            action_buffer: 0.0,
            hang: None,
            ladder: None,
            ladder_grip: None,
            swing: None,
            wall_normal: Vec3::ZERO,
            wall_cooldown: 0.0,
            wall_used: false,
            climb_used: false,
            grab_cooldown: 0.0,
            climb_cooldown: 0.0,
            edge_push: 0.0,
            vault_left: false,
            vault_mirror: false,
            stick_latched: false,
            corner: None,
            lip_room: [1.0, 1.0],
            feet_hold: None,
            facing: 0.0,
            last_clip: String::new(),
            hands_pinned: false,
            hand_bones: [String::new(), String::new()],
            hang_hands: None,
            brace: None,
            foot_bones: [String::new(), String::new()],
            feet_pinned: false,
            balancing: false,
            edge_hold: 0.0,
            drop_ahead: false,
            hang_armed: false,
            last_input: Vec3::ZERO,
            last_sprint: false,
            grab_block: "",
            last_probe: crate::probe::ParkourProbe::default(),
            last_forward: Vec3::NEG_Z,
            room_trace: Vec::new(),
            paint: crate::paint::EdgePaint::default(),
        }
    }
}

impl ParkourMotion {
    /// Switch state, resetting the per-state clock. Callers that need the old
    /// state (to emit an event) read it before calling.
    pub fn enter(&mut self, state: ParkourState) {
        if self.state != state {
            self.state = state;
            self.state_time = 0.0;
            if state == ParkourState::Hanging {
                self.hang_armed = false;
            }
        }
    }
}

/// Movement intent for one frame, written by the `parkour_*` script actions
/// and consumed by the drive system.
///
/// The one-shot fields are *buffered*, not level-triggered: the drive system
/// clears them when it consumes them, so a press that arrives after the drive
/// system has already run this frame survives into the next one instead of
/// being lost. Nothing here is authored or saved.
///
/// # Why it is reflected
///
/// It is transient, so nothing serializes it and `#[reflect(Component)]` buys
/// no persistence. It is here to be *read*: this is the only place the
/// character's intent exists, and the difference between "the script never
/// asked" and "the script asked and the controller declined" is otherwise
/// invisible — a character that will not move looks identical either way. With
/// this registered, the inspector shows the live intent and a tool driving the
/// editor can both watch it and write it, which is what makes the controller
/// testable without a keyboard.
#[derive(Component, Default, Debug, Reflect)]
#[reflect(Component, Default)]
pub struct ParkourInput {
    /// Desired movement in world space. The XZ part is a direction whose
    /// length scales speed (so an analogue stick works as-is); `y` is the
    /// vertical intent ladders and hangs read.
    pub move_dir: Vec3,
    pub sprint: bool,
    pub jump_pressed: bool,
    pub action_pressed: bool,
    pub release_pressed: bool,
}
