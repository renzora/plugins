//! Reading the geometry in front of the character.
//!
//! Everything the state machine decides is decided from one [`ParkourProbe`],
//! rebuilt each frame from a handful of ray casts. Casts, not colliders: a
//! traversal needs to know *where the top of the obstacle is* and *whether the
//! far side is open*, and no contact list answers that. Two rays do.
//!
//! The probe deliberately reports geometry, not intent — it says "there is a
//! 0.9 m ledge here, its top is clear, the far side drops away", and
//! [`crate::drive`] decides whether that is a vault, a mantle or a grab based
//! on what state the character is in. Keeping the classification out of here is
//! what lets the same ledge be mantled from the ground and grabbed from the
//! air without probing twice.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;
use renzora::physics::{Cast, CastShape, Overlap, OverlapBatch, PhysicsBackends, PhysicsDim, ResolvedShape};

use crate::{ParkourBlocker, ParkourController, ParkourLadder};

/// Where a [`Spatial`] query hit.
#[derive(Clone, Copy, Debug)]
pub struct Hit {
    pub distance: f32,
    pub normal: Vec3,
    pub entity: Entity,
}

/// The controller's view of the level: casts through whichever backend
/// simulates the 3D world, never touching the character's own body.
///
/// Sensors count as hits, as they did when this cast against avian directly,
/// so a trigger volume a level relies on behaves as it always has.
pub struct Spatial<'a> {
    pub world: &'a World,
    /// The character's own subtree; see [`ProbeWorld::subtree_into`].
    pub exclude: &'a [Entity],
}

impl Spatial<'_> {
    fn run(&self, cast: Cast) -> Option<Hit> {
        let cast = cast.excluding(self.exclude.iter().copied()).with_sensors(true);
        PhysicsBackends::cast_one(self.world, cast)
            .map(|h| Hit { distance: h.distance, normal: h.normal, entity: h.entity })
    }

    /// A solid ray: one that starts inside a collider reports it at distance
    /// zero rather than punching out and finding the geometry behind it.
    pub fn ray(&self, origin: Vec3, dir: Dir3, max_distance: f32) -> Option<Hit> {
        self.run(Cast::ray(PhysicsDim::D3, origin, *dir, max_distance))
    }

    /// `shape`, upright, swept from `origin`, ignoring whatever it already
    /// overlaps there so a capsule resting on the floor can move along it.
    pub fn sweep(&self, shape: &ResolvedShape, origin: Vec3, dir: Dir3, max_distance: f32) -> Option<Hit> {
        let shape = CastShape::Shape(shape.clone());
        self.run(
            Cast::shape(PhysicsDim::D3, shape, origin, Quat::IDENTITY, *dir, max_distance)
                .ignoring_origin_penetration(true),
        )
    }

    /// Whether `shape`, upright with its centre at `centre`, has room there:
    /// it overlaps no solid collider. Sensors do not count; a trigger volume
    /// is not something to bump a head on.
    ///
    /// A backend without overlap queries answers "nothing here", so on one
    /// this says yes, which is how the controller behaved before it asked.
    pub fn fits(&self, shape: &ResolvedShape, centre: Vec3) -> bool {
        let mut query = Overlap::new(PhysicsDim::D3, shape.clone(), centre);
        query.exclude = self.exclude.to_vec();
        let mut batch = OverlapBatch { queries: vec![query], hits: Vec::new() };
        PhysicsBackends::overlap(self.world, &mut batch);
        batch.hits.first().is_none_or(|found| found.is_empty())
    }
}

/// The character's capsule a little slimmer than it is, for asking whether
/// there is room somewhere. At full size it would touch a wall it stands
/// flush against, or the floor it is set down on, and report no room where a
/// person plainly fits.
pub fn room_shape(controller: &ParkourController) -> ResolvedShape {
    let radius = controller.radius * 0.85;
    let segment = (controller.height - controller.radius * 2.0).max(0.05);
    ResolvedShape::Capsule { radius, half_height: segment * 0.5 - 0.05 }
}

/// Centre of the room-check capsule for a character whose feet are at `foot`:
/// its bottom a few centimetres clear of the surface they stand on.
pub fn room_centre(controller: &ParkourController, foot: Vec3) -> Vec3 {
    foot + Vec3::Y * (controller.height * 0.5 + 0.04)
}

/// One spot a landing search looked at, and what it found there, kept for
/// the debug drawing and the recorder. `verdict` is `"ok"` for the spot
/// chosen, otherwise why it was turned down.
#[derive(Clone, Copy, Debug)]
pub struct RoomSpot {
    pub at: Vec3,
    pub verdict: &'static str,
}

/// Where a climb over a lip can put the character down.
#[derive(Clone, Copy, Debug)]
pub struct Landing {
    /// The feet, on the surface they will stand on.
    pub foot: Vec3,
    /// World height of the highest thing between the lip and `foot`: a
    /// railing, a planter, the lip itself. The feet pass over it.
    pub over: f32,
}

/// How far above a lip something may be climbed over on the way in (a
/// balcony's railing), in metres.
pub const CLIMB_OVER: f32 = 1.3;
/// How far in from a lip the search looks for somewhere to stand.
const LANDING_REACH: f32 = 1.5;
/// Spacing of the spots it tries.
const LANDING_STEP: f32 = 0.1;
/// How far below the lip a landing may be (a balcony floor a step down
/// behind its kerb).
const LANDING_DROP: f32 = 0.5;
/// Half the width of floor a standing spot needs under it, in every
/// direction: wide enough to stand on, so a handrail or the top of a fence
/// is something to climb over and not somewhere to stop.
const FOOTING: f32 = 0.12;
/// Height of the centre of the ball swept along the way over, above the
/// highest thing it passes: the feet and shins going over.
const PASS_CLEARANCE: f32 = 0.3;
/// Radius of that ball.
const PASS_RADIUS: f32 = 0.15;

/// Whether the character can stand with its feet at `floor` (a surface hit
/// with normal `normal`): not too steep, wide enough under the feet, and
/// room for the whole body above it.
pub fn stand_verdict(
    spatial: &Spatial,
    controller: &ParkourController,
    floor: Vec3,
    normal: Vec3,
    along: Vec3,
) -> Result<(), &'static str> {
    if normal.angle_between(Vec3::Y) > controller.max_slope.to_radians() {
        return Err("too_steep");
    }
    let along = along.with_y(0.0).normalize_or(Vec3::Z);
    let side = along.cross(Vec3::Y);
    for off in [along, -along, side, -side] {
        let at = floor + off * FOOTING;
        let under = spatial
            .ray(at + Vec3::Y * 0.3, Dir3::NEG_Y, 0.5)
            .is_some_and(|h| h.distance > 1e-3 && (at.y + 0.3 - h.distance - floor.y).abs() < 0.15);
        if !under {
            return Err("narrow");
        }
    }
    if !spatial.fits(&room_shape(controller), room_centre(controller, floor)) {
        return Err("no_room");
    }
    Ok(())
}

/// Whether the feet can travel from over `lip` to over `floor`, passing
/// above everything between at `over` (raised to whatever turns out to be
/// higher). Headroom above the lip first: under a balcony there is none.
fn clear_path(
    spatial: &Spatial,
    lip: Vec3,
    inward: Vec3,
    floor: Vec3,
    over: &mut f32,
) -> Result<(), &'static str> {
    let ball = ResolvedShape::Sphere { radius: PASS_RADIUS };
    let scan_top = lip.y + CLIMB_OVER + 0.5;
    // A few rounds: each obstacle the sweep meets raises the pass to its
    // top and the sweep is tried again over it.
    for _ in 0..4 {
        let h = *over + PASS_CLEARANCE;
        if h > lip.y + CLIMB_OVER + PASS_CLEARANCE + 0.01 {
            return Err("too_high");
        }
        if spatial.ray(lip + Vec3::Y * 0.05, Dir3::Y, h - lip.y + 0.6).is_some() {
            return Err("no_headroom");
        }
        let from = lip.with_y(h) - inward * 0.05;
        let to = floor.with_y(h);
        let Ok(dir) = Dir3::new(to - from) else { return Ok(()) };
        let Some(hit) = spatial.sweep(&ball, from, dir, (to - from).length()) else {
            return Ok(());
        };
        // How tall the thing in the way is, from a ray down just past where
        // the ball touched it.
        let at = from + *dir * (hit.distance + PASS_RADIUS + 0.03);
        let top = spatial
            .ray(at.with_y(scan_top), Dir3::NEG_Y, scan_top - lip.y + LANDING_DROP)
            .filter(|t| t.distance > 1e-3)
            .map(|t| scan_top - t.distance);
        match top {
            // Taller than the pass: go over it instead.
            Some(y) if y > *over + 0.01 => *over = y,
            // Nothing found above the pass, yet the ball hit something: the
            // side of a wall whose top is out of reach.
            _ => return Err("wall"),
        }
    }
    Err("too_high")
}

/// Where a climb over `lip` (the wall below it facing `face_normal`) can put
/// the character down, or why it can put them nowhere.
///
/// Spots are tried inward from the lip until one is a floor wide enough to
/// stand on, with room for the body, and reachable by passing over whatever
/// lies between. That is what lets a balcony be climbed over its railing
/// onto the floor behind, while a sill with the wall straight behind it, a
/// table with a chair pushed in, or the top of a fence is left alone. Every
/// spot tried goes into `trace`, for the debug drawing.
///
/// Each spot finds its own floor, so a sloped top (an awning) is stood on
/// where it actually is, not at the height of its lip.
pub fn find_landing(
    spatial: &Spatial,
    controller: &ParkourController,
    lip: Vec3,
    face_normal: Vec3,
    trace: &mut Vec<RoomSpot>,
) -> Result<Landing, &'static str> {
    let inward = -face_normal.with_y(0.0).normalize_or_zero();
    if inward == Vec3::ZERO {
        return Err("no_face");
    }
    let scan_top = lip.y + CLIMB_OVER + 0.3;
    let reach_down = scan_top - (lip.y - LANDING_DROP);
    let mut over = lip.y;
    let mut why = "no_floor";
    // From where the whole capsule is just on the top (the hold point is
    // already `HOLD_INSET` in from the edge). Starting a capsule radius
    // further in skipped the front of a shallow top: on an awning under a
    // shop sign, every spot from there on put the head in the sign, though
    // the front of the awning had room.
    let mut d = 0.2;
    while d <= LANDING_REACH {
        let at = lip + inward * d;
        d += LANDING_STEP;
        let Some(hit) = spatial.ray(at.with_y(scan_top), Dir3::NEG_Y, reach_down) else {
            trace.push(RoomSpot { at: at.with_y(lip.y), verdict: "no_floor" });
            why = "no_floor";
            continue;
        };
        if hit.distance < 1e-3 {
            // Solid all the way up: a wall, and nothing past it is reachable.
            trace.push(RoomSpot { at: at.with_y(scan_top), verdict: "wall" });
            return Err("wall");
        }
        let floor = at.with_y(scan_top - hit.distance);
        over = over.max(floor.y);
        let verdict = stand_verdict(spatial, controller, floor, hit.normal, inward)
            .and_then(|_| clear_path(spatial, lip, inward, floor, &mut over));
        match verdict {
            Ok(()) => {
                trace.push(RoomSpot { at: floor, verdict: "ok" });
                return Ok(Landing { foot: floor, over });
            }
            Err(w) => {
                trace.push(RoomSpot { at: floor, verdict: w });
                why = w;
                // Past these, nothing further in is reachable either.
                if matches!(w, "wall" | "no_headroom" | "too_high") {
                    return Err(w);
                }
            }
        }
    }
    Err(why)
}

/// Where a vault over `ledge` lands when it carries the character `reach`
/// along `forward` from `start_foot`, or why it cannot: the floor there has
/// to take a standing body, and the way over the top has to be open. A
/// vault that only looked at the ground just past the rail landed on the
/// chair behind a table, or in the wall behind a low fence.
pub fn vault_landing(
    spatial: &Spatial,
    controller: &ParkourController,
    ledge: &Ledge,
    start_foot: Vec3,
    forward: Vec3,
    reach: f32,
    trace: &mut Vec<RoomSpot>,
) -> Result<Vec3, &'static str> {
    let at = start_foot + forward * reach;
    let scan_top = ledge.top.y + 0.5;
    let Some(hit) = spatial.ray(at.with_y(scan_top), Dir3::NEG_Y, scan_top - (start_foot.y - 1.5)) else {
        trace.push(RoomSpot { at: at.with_y(start_foot.y), verdict: "no_floor" });
        return Err("no_floor");
    };
    let floor = at.with_y(scan_top - hit.distance);
    if hit.distance < 1e-3 || floor.y > ledge.top.y - 0.2 {
        trace.push(RoomSpot { at: floor, verdict: "not_lower" });
        return Err("not_lower");
    }
    if let Err(w) = stand_verdict(spatial, controller, floor, hit.normal, forward) {
        trace.push(RoomSpot { at: floor, verdict: w });
        return Err(w);
    }
    // Over the top: a ball at shin height above the rail, from the lip to
    // above the landing.
    let ball = ResolvedShape::Sphere { radius: PASS_RADIUS };
    let from = (ledge.top - forward * 0.1).with_y(ledge.top.y + PASS_CLEARANCE);
    let to = floor.with_y(from.y);
    if let Ok(dir) = Dir3::new(to - from) {
        if spatial.sweep(&ball, from, dir, (to - from).length()).is_some() {
            trace.push(RoomSpot { at: floor, verdict: "path_blocked" });
            return Err("path_blocked");
        }
    }
    trace.push(RoomSpot { at: floor, verdict: "ok" });
    Ok(floor)
}

/// The body while hanging from a lip, slimmer than the walking capsule: a
/// hanging body is pressed close to the wall, nearer than the capsule's
/// radius, and the full capsule there would always touch the wall.
fn hang_room_shape(controller: &ParkourController) -> ResolvedShape {
    let radius = (controller.radius * 0.3).max(0.06);
    let span = controller.height * HANG_DROP - 0.35;
    ResolvedShape::Capsule { radius, half_height: (span * 0.5 - radius).max(0.05) }
}

/// Whether a body hanging from `lip` has room: nothing solid where the body
/// hangs between the hands and the feet. A lip with a balcony, an awning or a
/// buttress right below it is not one to hang from.
pub fn room_to_hang(spatial: &Spatial, controller: &ParkourController, lip: Vec3, wall_normal: Vec3) -> bool {
    let foot = hang_foot(controller, lip, wall_normal);
    let centre = foot + Vec3::Y * (0.15 + (controller.height * HANG_DROP - 0.35) * 0.5);
    spatial.fits(&hang_room_shape(controller), centre)
}

/// Whether `top` is a hold a hand can actually take: a flat top reaching at
/// least a hand's depth back from the edge, open above for the fingers, and
/// room below for the body to hang. Anything with a top in reach used to
/// count, so the character clung to the cracks between stones, the frames of
/// windows and the tops of signs.
pub(crate) fn is_hold(
    spatial: &Spatial,
    controller: &ParkourController,
    top: Vec3,
    top_normal: Vec3,
    face_normal: Vec3,
) -> bool {
    // Sloped tops are holds too (an awning, a pitched coping), up to about
    // 50 degrees; steeper than that the fingers have nothing to hook over.
    if top_normal.y < HOLD_MIN_NORMAL_Y {
        return false;
    }
    let inward = -face_normal.with_y(0.0).normalize_or_zero();
    let deep = top + inward * HOLD_DEPTH;
    // Where the top's own plane is, that far in: on a slope the surface
    // there is higher (or lower) than the lip, and comparing against the
    // lip's height refused every sloped top as too shallow.
    let along = deep - top;
    let expected = top.y - (top_normal.x * along.x + top_normal.z * along.z) / top_normal.y;
    let deep_enough = spatial
        .ray(deep.with_y(expected + 0.3), Dir3::NEG_Y, 0.4)
        .is_some_and(|h| h.distance > 1e-3 && ((expected + 0.3 - h.distance) - expected).abs() < 0.06);
    let open_above = spatial.ray(top + Vec3::Y * 0.02, Dir3::Y, HOLD_HEADROOM).is_none();
    deep_enough && open_above && room_to_hang(spatial, controller, top, face_normal)
}

/// The next hold straight above (`up`) or below a hang from `point` on a
/// wall facing `wall_normal`, within `reach`: another ledge band, a sill, a
/// cornice. Found along a line just inside the current hold's edge, where a
/// stack of ledges on one wall lines up: up it meets the underside of the
/// ledge above, down it lands on the top of the one below.
pub fn next_hold(
    spatial: &Spatial,
    controller: &ParkourController,
    point: Vec3,
    wall_normal: Vec3,
    up: bool,
    reach: f32,
) -> Option<Vec3> {
    let n = wall_normal.with_y(0.0).normalize_or_zero();
    let line = point + n * 0.05;
    let top_y = if up {
        // The underside of whatever is above, then its top from above.
        let under = spatial.ray(line + Vec3::Y * 0.05, Dir3::Y, reach)?;
        let from = line + Vec3::Y * (0.05 + under.distance + 0.8);
        let top = spatial.ray(from, Dir3::NEG_Y, 0.8)?;
        if top.distance < 1e-3 {
            return None; // solid all the way up: not a ledge but a wall
        }
        from.y - top.distance
    } else {
        // Below the current ledge, then down onto the next one.
        let from = line - Vec3::Y * 0.4;
        let top = spatial.ray(from, Dir3::NEG_Y, reach)?;
        if top.distance < 1e-3 {
            return None;
        }
        from.y - top.distance
    };
    let rise = top_y - point.y;
    if (up && !(0.4..=reach).contains(&rise)) || (!up && !(-reach..=-0.4).contains(&rise)) {
        return None;
    }
    let hold = point.with_y(top_y);
    let top_normal = spatial
        .ray(hold + Vec3::Y * 0.3, Dir3::NEG_Y, 0.4)
        .filter(|h| h.distance > 1e-3)
        .map(|h| h.normal)?;
    is_hold(spatial, controller, hold, top_normal, n).then_some(hold)
}

/// Standing on the ledge being held, for a climb from a hang when the ledge
/// is too narrow for an ordinary landing: a band or a brick on a wall with
/// the wall rising straight behind it. The character stands on it with its
/// back off the wall, as near the wall as the body allows. `None` when the
/// ledge is too shallow even for that, or there is no wall behind it (then
/// an ordinary landing would have been found if there were room).
pub fn ledge_stand(spatial: &Spatial, controller: &ParkourController, lip: Vec3, face_normal: Vec3) -> Option<Landing> {
    let n = face_normal.with_y(0.0).normalize_or_zero();
    let inward = Dir3::new(-n).ok()?;
    // The wall behind the top, from just above it.
    let wall = spatial.ray(lip + Vec3::Y * 0.3, inward, 1.0)?;
    if wall.distance < 1e-3 {
        return None;
    }
    // The body's centre a radius off the wall, which has to be over the top.
    let back = controller.radius + 0.02;
    let in_from_edge = HOLD_INSET + wall.distance - back;
    if in_from_edge < LEDGE_STAND_MIN {
        return None;
    }
    let centre = lip + *inward * (wall.distance - back);
    let floor = spatial
        .ray(centre + Vec3::Y * 0.3, Dir3::NEG_Y, 0.5)
        .filter(|h| h.distance > 1e-3 && h.normal.y >= 0.7)?;
    let foot = centre.with_y(centre.y + 0.3 - floor.distance);
    if (foot.y - lip.y).abs() > 0.1 {
        return None;
    }
    if !spatial.fits(&room_shape(controller), room_centre(controller, foot)) {
        return None;
    }
    Some(Landing { foot, over: lip.y })
}

/// Least the body's centre may be in from a ledge's edge to stand on it.
const LEDGE_STAND_MIN: f32 = 0.03;

/// Another hold off to one side of a hang, for a jump to it: on this wall or
/// on another facing much the same way (a building across an alley, a brick
/// set back), within `LEAP_JUMP_REACH` along `along` and `LEAP_JUMP_RISE` up
/// or down. Holds on the ledge already held are left to the shimmy. The
/// nearest one wins. Returns the hold and its wall's normal.
pub fn leap_to_hold(
    spatial: &Spatial,
    controller: &ParkourController,
    point: Vec3,
    wall_normal: Vec3,
    along: Vec3,
) -> Option<(Vec3, Vec3)> {
    let n = wall_normal.with_y(0.0).normalize_or_zero();
    let along = along.with_y(0.0).normalize_or_zero();
    let back = Dir3::new(-n).ok()?;
    if along == Vec3::ZERO {
        return None;
    }
    let top_at = |at: Vec3| {
        let from = at.with_y(point.y + LEAP_JUMP_RISE + 0.3);
        spatial
            .ray(from, Dir3::NEG_Y, 2.0 * LEAP_JUMP_RISE + 0.6)
            .filter(|h| h.distance > 1e-3 && h.normal.y >= HOLD_MIN_NORMAL_Y)
            .map(|h| (from.y - h.distance, h.normal))
    };
    // Whether the lip runs on unbroken from the hold to `to`: the same ledge.
    let same_ledge = |to: Vec3| {
        if (to - point).dot(n).abs() > 0.1 {
            return false;
        }
        (1..8).all(|i| {
            let at = point.lerp(to, i as f32 / 8.0);
            top_at(at).is_some_and(|(y, _)| (y - at.y).abs() < 0.15)
        })
    };
    let mut d = 0.4;
    while d <= LEAP_JUMP_REACH + 1e-3 {
        for k in [0.0, 0.3, -0.3, 0.6, -0.6, 0.9, -0.9, 1.2, -1.2, 1.5, -1.5] {
            let c = point + along * d + n * k;
            let Some((y, _)) = top_at(c) else { continue };
            if (y - point.y).abs() > LEAP_JUMP_RISE {
                continue;
            }
            // The edge just in front of that top, facing the way this wall does.
            let probe_from = (c + n * 0.6).with_y(y - 0.06);
            let Some(face) = spatial.ray(probe_from, back, 0.8) else { continue };
            if !(0.2..=0.62).contains(&face.distance) {
                continue;
            }
            let face_normal = face.normal.with_y(0.0).normalize_or_zero();
            if face_normal.dot(n) < 0.7 {
                continue;
            }
            let face_point = probe_from - n * face.distance;
            let Some((hy, top_normal)) = top_at(face_point - face_normal * HOLD_INSET) else { continue };
            if (hy - y).abs() > 0.05 {
                continue;
            }
            let hold = (face_point - face_normal * HOLD_INSET).with_y(hy);
            if (hold - point).with_y(0.0).length() > LEAP_JUMP_REACH || same_ledge(hold) {
                continue;
            }
            // Nothing in the way between, at chest height out from the walls.
            let a = point + n * 0.45 + Vec3::Y * 0.2;
            let b = hold + face_normal * 0.45 + Vec3::Y * 0.2;
            if let Ok(dir) = Dir3::new(b - a) {
                if spatial.ray(a, dir, (b - a).length()).is_some() {
                    continue;
                }
            }
            if is_hold(spatial, controller, hold, top_normal, face_normal) {
                return Some((hold, face_normal));
            }
        }
        d += 0.1;
    }
    None
}

/// How far a jump from a hang to another hold carries, measured between the
/// holds, in metres: a lunge pushed off the wall with the feet.
pub const LEAP_JUMP_REACH: f32 = 2.6;
/// Most it rises or drops on the way.
pub const LEAP_JUMP_RISE: f32 = 1.0;

/// The next ledge along the same wall across a gap, for a hang at `point`
/// on a wall facing `wall_normal` that has reached the end of its ledge
/// moving along `along`: within `LEAP_REACH` sideways and `LEAP_RISE` up or
/// down. Returns the hold, a hand's width in from the far ledge's end, and
/// the wall's normal there.
pub fn leap_target(
    spatial: &Spatial,
    controller: &ParkourController,
    point: Vec3,
    wall_normal: Vec3,
    along: Vec3,
) -> Option<(Vec3, Vec3)> {
    let n = wall_normal.with_y(0.0).normalize_or_zero();
    let along = along.with_y(0.0).normalize_or_zero();
    let dir = Dir3::new(along).ok()?;
    // The lip's height at `at`, if there is a top there to hold.
    let lip_at = |at: Vec3| {
        let from = at.with_y(point.y + LEAP_RISE + 0.1);
        spatial
            .ray(from, Dir3::NEG_Y, 2.0 * LEAP_RISE + 0.2)
            .filter(|h| h.distance > 1e-3 && h.normal.y >= 0.5)
            .map(|h| (from.y - h.distance, h.normal))
    };
    let mut d = LEAP_MIN_GAP;
    while d <= LEAP_REACH {
        let at = point + along * d;
        if lip_at(at).is_some() {
            // The near end of the far ledge. Hold it a hand's width in.
            let hold_at = point + along * (d + LEAP_HAND_IN);
            let (y, top_normal) = lip_at(hold_at)?;
            if (y - point.y).abs() > LEAP_RISE {
                return None;
            }
            let hold = hold_at.with_y(y);
            // Nothing in the way at hand height between the two: a gap, not
            // a pillar or a drainpipe with a ledge beyond it.
            let path_from = point + n * 0.15 + Vec3::Y * ((y - point.y).max(0.0) + 0.25);
            if spatial.ray(path_from, dir, d).is_some_and(|h| h.distance < d - 0.05) {
                return None;
            }
            // On this wall, or one in line with it.
            let wall = Dir3::new(-n)
                .ok()
                .and_then(|w| spatial.ray(hold + n * 0.5 - Vec3::Y * 0.3, w, 0.9))
                .map(|h| h.normal.with_y(0.0).normalize_or_zero())
                .filter(|w| w.dot(n) > 0.7)
                .unwrap_or(n);
            return is_hold(spatial, controller, hold, top_normal, wall).then_some((hold, wall));
        }
        d += LEAP_STEP;
    }
    None
}

/// Widest gap a leap from the end of a ledge crosses, in metres: a sideways
/// lunge from a hang, about the body's own height.
pub const LEAP_REACH: f32 = 1.8;
/// Most a leap rises or drops on the way, in metres.
pub const LEAP_RISE: f32 = 0.6;
/// A gap narrower than this is shimmied across, not leapt.
const LEAP_MIN_GAP: f32 = 0.15;
const LEAP_STEP: f32 = 0.05;
/// How far in from the far ledge's end the hands land.
const LEAP_HAND_IN: f32 = 0.3;

/// The ledge carried on round a corner, for a hang at `point` on a wall
/// facing `wall_normal` that is shimmying along `along` and can go no
/// further: either a wall right ahead (an inside corner, the ledge turning
/// in) or the face ending (an outside corner, the ledge wrapping round the
/// end of the wall). Returns the hold point on the new face and that face's
/// normal.
pub fn corner_ahead(
    spatial: &Spatial,
    controller: &ParkourController,
    point: Vec3,
    wall_normal: Vec3,
    along: Vec3,
) -> Option<(Vec3, Vec3, Option<Vec3>)> {
    let n = wall_normal.with_y(0.0).normalize_or_zero();
    let t = along.with_y(0.0).normalize_or_zero();
    if n == Vec3::ZERO || t == Vec3::ZERO {
        return None;
    }
    // Just under the top, where the ledge's own faces are.
    let probe_y = point.y - 0.12;
    let settle = |face: Vec3, normal: Vec3, slide: Vec3| -> Option<(Vec3, Vec3)> {
        let normal = normal.with_y(0.0).normalize_or_zero();
        let hold = (face - normal * HOLD_INSET + slide).with_y(point.y + 0.3);
        let top = spatial.ray(hold, Dir3::NEG_Y, 0.6).filter(|h| h.distance > 1e-3 && h.normal.y > 0.6)?;
        let hold = hold.with_y(hold.y - top.distance);
        ((hold.y - point.y).abs() < 0.3 && room_to_hang(spatial, controller, hold, normal)).then_some((hold, normal))
    };
    // Inside: a wall across the way, facing back along the ledge.
    if let Ok(dir) = Dir3::new(t) {
        let from = (point + n * 0.25).with_y(probe_y);
        if let Some(hit) = spatial.ray(from, dir, CORNER_REACH) {
            if hit.normal.dot(-t) > 0.7 && hit.distance > 1e-3 {
                // Along the new face, away from the old wall, so the body
                // clears the corner.
                return settle(from + t * hit.distance, hit.normal, n * CORNER_CLEAR).map(|(h, n)| (h, n, None));
            }
        }
    }
    // Outside: past the end of this face and behind its plane, looking back
    // for the side the ledge wraps onto.
    if let Ok(back) = Dir3::new(-t) {
        let from = (point + t * (CORNER_REACH + 0.2) - n * 0.25).with_y(probe_y);
        if let Some(hit) = spatial.ray(from, back, CORNER_REACH + 0.2) {
            if hit.normal.dot(t) > 0.7 && hit.distance > 1e-3 {
                if let Some((h, n)) = settle(from - t * hit.distance, hit.normal, -n * CORNER_CLEAR) {
                    return Some((h, n, None));
                }
            }
        }
    }
    // The end of a thin wall: over to its far side.
    round_thin_end(spatial, controller, point, n, t).map(|(h, n, pivot)| (h, n, Some(pivot)))
}

/// How far behind a face the probe looks down for its top, in turn.
const TOP_SCAN_DEPTHS: [f32; 3] = [HOLD_INSET, 0.06, 0.03];

/// Round the end of a thin wall, for a hang at `point` (facing
/// `wall_normal`) at the end of its top, moving along `t`: its end face is
/// too narrow to hang from, so the hands go over to the far side, facing
/// the other way. Returns the hold on the far side, its normal, and the
/// point the body swings round (the middle of the wall's end).
fn round_thin_end(
    spatial: &Spatial,
    controller: &ParkourController,
    point: Vec3,
    n: Vec3,
    t: Vec3,
) -> Option<(Vec3, Vec3, Vec3)> {
    let probe_y = point.y - 0.12;
    // The end face, looked for just behind the front face so a thin wall's
    // end is not missed.
    let back = Dir3::new(-t).ok()?;
    let from = (point + n * (HOLD_INSET - 0.05) + t * (CORNER_REACH + 0.2)).with_y(probe_y);
    let end = spatial
        .ray(from, back, CORNER_REACH + 0.2)
        .filter(|h| h.distance > 1e-3 && h.normal.dot(t) > 0.7)?;
    let end_point = from - t * end.distance;
    // The far face, from behind the wall, level with the hands.
    let behind = (point - n * (THIN_WALL_MAX + 0.3)).with_y(probe_y);
    let far = spatial
        .ray(behind, Dir3::new(n).ok()?, THIN_WALL_MAX + 0.3)
        .filter(|h| h.distance > 1e-3 && h.normal.dot(-n) > 0.7)?;
    let far_face = behind + n * far.distance;
    let thickness = (point + n * HOLD_INSET - far_face).dot(n);
    if thickness > THIN_WALL_MAX {
        return None;
    }
    // On the far top, as far from the end as the hold was on this side.
    let hold = (far_face + n * HOLD_INSET).with_y(point.y + 0.3);
    let top = spatial
        .ray(hold, Dir3::NEG_Y, 0.6)
        .filter(|h| h.distance > 1e-3 && h.normal.y > 0.6)?;
    let hold = hold.with_y(hold.y - top.distance);
    if (hold.y - point.y).abs() > 0.3 || !room_to_hang(spatial, controller, hold, -n) {
        return None;
    }
    let mid = point.lerp(hold, 0.5);
    let pivot = (mid + t * (end_point - mid).dot(t)).with_y(point.y);
    Some((hold, -n, pivot))
}

/// Thickest wall whose end a hang goes round to the far side, rather than
/// onto the end face: an end face this narrow has no room for both hands.
const THIN_WALL_MAX: f32 = 0.8;

/// How far ahead a shimmy looks for a corner, in metres.
const CORNER_REACH: f32 = 0.6;
/// How far along the new face, away from the corner, the hands take hold.
const CORNER_CLEAR: f32 = 0.35;

/// How far back from its edge a hold's top must go, in metres: about the
/// depth of the fingers hooked over it.
const HOLD_DEPTH: f32 = 0.15;
/// Spacing of the probe's ladder of rays looking for a face ahead, in
/// metres: finer than the thinnest ledge worth holding.
const FACE_STEP: f32 = 0.15;

/// Steepest top a hold may have, as the least upward part of its normal
/// (0.64 is about 50 degrees).
const HOLD_MIN_NORMAL_Y: f32 = 0.64;
/// Open space a hold needs above its top for the hands, in metres.
const HOLD_HEADROOM: f32 = 0.25;

/// The rim of a drop the character is walking toward, for climbing down it.
#[derive(Clone, Copy, Debug)]
pub struct Edge {
    /// Point on the walking surface just in from the rim, where the hands
    /// will hold.
    pub lip: Vec3,
    /// Outward normal of the wall below the rim: points away from the
    /// surface the character is standing on, out over the drop.
    pub wall_normal: Vec3,
}

/// The rim of a drop just ahead along `dir`, if there is one worth climbing
/// down: no ground within `min_drop` beyond it, a wall face under it to hang
/// against, and room for the body to hang there.
pub fn edge_ahead(
    spatial: &Spatial,
    controller: &ParkourController,
    foot: Vec3,
    dir: Vec3,
    min_drop: f32,
) -> Option<Edge> {
    let dir = dir.with_y(0.0).normalize_or_zero();
    if dir == Vec3::ZERO {
        return None;
    }
    let beyond = foot + dir * (controller.radius + 0.3);
    // Ground close below the far side is a step down, walked off, not climbed.
    if spatial
        .ray(beyond + Vec3::Y * 0.3, Dir3::NEG_Y, 0.3 + min_drop)
        .is_some()
    {
        return None;
    }
    // The wall under the rim, found looking back toward the character from
    // just below the surface they stand on.
    let below = beyond - Vec3::Y * 0.25;
    let back = Dir3::new(-dir).ok()?;
    let face = spatial.ray(below, back, controller.radius + 0.6)?;
    if face.normal.y.abs() > 0.35 || face.normal.dot(dir) < 0.5 || face.distance < 1e-3 {
        return None;
    }
    let wall_normal = face.normal.with_y(0.0).normalize_or_zero();
    let face_point = below - dir * face.distance;
    // The rim's height, from a ray down just inside it.
    let inside = face_point - wall_normal * HOLD_INSET;
    let top = spatial.ray(inside + Vec3::Y * 0.4, Dir3::NEG_Y, 0.8)?;
    if top.distance < 1e-3 || top.normal.y < 0.7 {
        return None;
    }
    // Held just in from the rim, on the top surface: a point exactly on the
    // wall's plane is one a ray down (the shimmy's lip check) can miss.
    let lip = Vec3::new(inside.x, inside.y + 0.4 - top.distance, inside.z);
    // Only over a real drop: off a low block, hanging would put the feet on
    // the floor, so it is stepped or hopped off instead.
    if hang_touches_floor(spatial, controller, lip, wall_normal) {
        return None;
    }
    // The hang has to have room: a body hanging off a balcony into the
    // awning below would be inside it. With a ledge right under the edge
    // (a roof with a cornice or a floor band a metre down), lower onto that
    // ledge instead: walking off there used to step clean off the roof.
    if !room_to_hang(spatial, controller, lip, wall_normal) {
        let lower = hold_below(spatial, controller, face_point, wall_normal, lip.y)?;
        return Some(Edge { lip: lower, wall_normal });
    }
    Some(Edge { lip, wall_normal })
}

/// How wide the footing is across `dir`, in metres: the floor under `foot`
/// measured out to each side until it drops away, capped at `FOOTING_SPAN` a
/// side. Only a drop on both sides makes it narrow, so walking along the edge
/// of a wide roof is not slowed, while a beam or a post top is.
pub fn footing_width(spatial: &Spatial, foot: Vec3, dir: Vec3) -> f32 {
    let dir = dir.with_y(0.0).normalize_or_zero();
    if dir == Vec3::ZERO {
        return f32::INFINITY;
    }
    let side = Vec3::new(-dir.z, 0.0, dir.x);
    let reach = |s: Vec3| -> f32 {
        let mut out = 0.0;
        while out < FOOTING_SPAN {
            let at = foot + s * (out + FOOTING_STEP) + Vec3::Y * 0.3;
            // A step down is still footing; a drop deeper than that is the edge.
            if spatial.ray(at, Dir3::NEG_Y, 0.3 + FOOTING_DROP).is_none() {
                break;
            }
            out += FOOTING_STEP;
        }
        out
    };
    reach(side) + reach(-side)
}

/// Whether the ground drops away `reach` ahead of `foot` along `dir`, by more
/// than a climb down's worth (`climb_down_min_drop`): an edge worth stopping
/// at. A step or a kerb is walked off.
pub fn drop_ahead(spatial: &Spatial, controller: &ParkourController, foot: Vec3, dir: Vec3, reach: f32) -> bool {
    let dir = dir.with_y(0.0).normalize_or_zero();
    if dir == Vec3::ZERO {
        return false;
    }
    let at = foot + dir * reach + Vec3::Y * controller.step_height;
    spatial
        .ray(at, Dir3::NEG_Y, controller.step_height + controller.climb_down_min_drop)
        .is_none()
}

/// How far to each side `footing_width` looks, and in what steps.
const FOOTING_SPAN: f32 = 0.8;
const FOOTING_STEP: f32 = 0.1;
/// A drop shallower than this beside the feet does not make footing narrow:
/// a kerb or a step is not a beam.
const FOOTING_DROP: f32 = 0.5;

/// A hold on the same wall a little below an edge at height `top_y` whose
/// face is at `face_point`: a ledge sticking out under it, found by looking
/// down just outside the face. Its hold point is measured from its own front
/// face, not the wall's, since it sticks out further.
fn hold_below(spatial: &Spatial, controller: &ParkourController, face_point: Vec3, n: Vec3, top_y: f32) -> Option<Vec3> {
    let back = Dir3::new(-n).ok()?;
    for out in [0.12, 0.25, 0.4] {
        let from = (face_point + n * out).with_y(top_y - 0.05);
        let Some(hit) = spatial.ray(from, Dir3::NEG_Y, HOLD_BELOW_REACH) else { continue };
        if hit.distance < 0.3 || hit.normal.y < 0.7 {
            continue;
        }
        let y = from.y - hit.distance;
        let probe = (face_point + n * (out + 0.8)).with_y(y - 0.06);
        let Some(front) = spatial.ray(probe, back, 1.2) else { continue };
        let hold = (probe - n * (front.distance + HOLD_INSET)).with_y(y);
        let top_normal = spatial
            .ray(hold + Vec3::Y * 0.3, Dir3::NEG_Y, 0.4)
            .filter(|h| h.distance > 1e-3)
            .map(|h| h.normal)?;
        if is_hold(spatial, controller, hold, top_normal, n) {
            return Some(hold);
        }
    }
    None
}

/// How far below an edge `hold_below` looks for a ledge to lower onto.
const HOLD_BELOW_REACH: f32 = 2.4;

/// Where the feet are while hanging from `lip`: the body below it, set back
/// from the wall. The one place this pose is defined, for the hang itself
/// and for the climb down into it.
///
/// Measured from the hang pose (ClimbUp_2m at 0.45 s, on the 1.8 m rig): the
/// feet 1.63 m below the hands and the hands about 0.4 m out in front of the
/// root. Hanging the body lower or nearer than that stretched the arms past
/// the pose, and the hands, pinned to the lip, looked wrong.
pub fn hang_foot(controller: &ParkourController, lip: Vec3, wall_normal: Vec3) -> Vec3 {
    lip - Vec3::Y * (controller.height * HANG_DROP) + wall_normal * (controller.height * HANG_SETBACK)
}

/// Whether a body hanging from `lip` would have its feet on, or nearly on,
/// the floor: a block too low to hang from. Grabbing one played the hang
/// with the feet planted on the ground, arms straight up; from there the
/// character climbs straight on instead.
pub fn hang_touches_floor(spatial: &Spatial, controller: &ParkourController, lip: Vec3, wall_normal: Vec3) -> bool {
    let foot = hang_foot(controller, lip, wall_normal);
    spatial
        .ray(foot + Vec3::Y * 0.5, Dir3::NEG_Y, 0.5 + HANG_FLOOR_GAP)
        .is_some_and(|h| h.distance > 1e-3)
}

/// Where the feet push against the wall under a hang from `lip`, `[left,
/// right]`, or `None` with nothing there to push on (a balcony, an awning,
/// an overhang): then the legs dangle.
pub fn brace_points(spatial: &Spatial, controller: &ParkourController, lip: Vec3, wall_normal: Vec3) -> Option<[Vec3; 2]> {
    let n = wall_normal.with_y(0.0).normalize_or_zero();
    let left = n.cross(Vec3::Y).normalize_or_zero();
    let from = hang_foot(controller, lip, wall_normal).with_y(lip.y - controller.height * BRACE_DROP);
    let hit = spatial.ray(from, Dir3::new(-n).ok()?, 0.9)?;
    if hit.normal.y.abs() > 0.35 || hit.distance < 1e-3 {
        return None;
    }
    let p = from - n * (hit.distance - BRACE_OUT);
    Some([p + left * BRACE_SPREAD, p - left * BRACE_SPREAD])
}

/// How far below the hands the feet push on the wall, as a fraction of the
/// height: knees bent up under the body.
const BRACE_DROP: f32 = 0.62;
/// How far out from the wall the foot bone (the ankle) sits, so the sole
/// rests on it.
const BRACE_OUT: f32 = 0.07;
/// Half the gap between the feet.
const BRACE_SPREAD: f32 = 0.13;

/// How far below the hanging feet the floor has to be, at least, for a hang.
const HANG_FLOOR_GAP: f32 = 0.35;

/// Feet below the hands while hanging, as a fraction of the height.
const HANG_DROP: f32 = 0.905;
/// Root out from the hold while hanging, as a fraction of the height.
const HANG_SETBACK: f32 = 0.2;

/// How far a hold point (a grip's `point`) sits back from the edge, on the
/// top surface. The probe finds tops this far in; the climb down holds at
/// the same depth, so every hang is the same pose.
pub const HOLD_INSET: f32 = 0.14;

/// Where a hand holds a lip whose hold point is `point`, at the height of
/// its top: just out in front of the face, so with the wrist set a little
/// below the top (`anim::HANG_WRIST`) the palm is against the face and the
/// curled fingers hook over the edge. Placed on top of the lip instead, the
/// hand stood upright in the air over it.
pub fn hand_on_lip(point: Vec3, wall_normal: Vec3) -> Vec3 {
    point + wall_normal.with_y(0.0).normalize_or_zero() * (HOLD_INSET + HAND_OUT)
}

/// How far out in front of a lip's face the wrist sits while holding it.
const HAND_OUT: f32 = 0.035;

/// A ledge found ahead of the character: somewhere with a face to climb and a
/// top to stand on.
#[derive(Clone, Copy, Debug)]
pub struct Ledge {
    /// World point on the top surface, just past the lip.
    pub top: Vec3,
    /// Height of `top` above the character's feet. The single number the
    /// vault/mantle/grab classification turns on.
    pub height: f32,
    /// Outward normal of the face — points back at the character.
    pub face_normal: Vec3,
    /// True when a climb over the lip has somewhere to land (see
    /// [`find_landing`]). A ledge under a low soffit can still be grabbed,
    /// but climbing onto it would put the character inside the ceiling.
    pub clear: bool,
    /// Where that climb lands, when `clear`.
    pub climb_to: Option<Landing>,
    /// Why there is nowhere to land, when not `clear`.
    pub room: &'static str,
    /// True when it is a hold a hand can take and hang from: a flat top deep
    /// enough for the fingers, open above, with room below for the body.
    /// Only these are grabbed from the air or from a run up a wall.
    pub grip: bool,
    /// True when the ground drops away within `vault_max_depth` past the lip,
    /// i.e. the obstacle is a *rail* rather than a *platform*. This is what
    /// separates a vault (over and down) from a mantle (up and onto).
    pub thin: bool,
    /// Where a vault would put the character down, on the far side.
    pub landing: Vec3,
}

/// A near-vertical surface found beside or ahead of the character.
#[derive(Clone, Copy, Debug)]
pub struct WallHit {
    /// Outward normal — points from the wall back at the character.
    pub normal: Vec3,
    /// Distance from the capsule's centre line to the surface. A wall run
    /// holds this at roughly the capsule radius; see `drive`.
    pub distance: f32,
}

/// Everything the state machine knows about the character's surroundings this
/// frame.
#[derive(Clone, Debug, Default)]
pub struct ParkourProbe {
    pub grounded: bool,
    pub ground_normal: Vec3,
    /// The ledge ahead, if any — see [`Ledge`].
    pub ledge: Option<Ledge>,
    /// A wall to the character's left, if within reach.
    pub wall_left: Option<WallHit>,
    pub wall_right: Option<WallHit>,
    /// A wall directly ahead. Used for wall jumps, which work off a wall you
    /// ran into as well as one you were running along.
    pub wall_front: Option<WallHit>,
    /// The [`ParkourLadder`] entity the character is facing, if any.
    pub ladder: Option<Entity>,
}

/// The queries [`probe`] needs to resolve a hit entity to the thing that was
/// actually hit — a collider is usually a child of the ladder/blocker that owns
/// it, so both lookups walk up the hierarchy.
#[derive(SystemParam)]
pub struct ProbeWorld<'w, 's> {
    pub parents: Query<'w, 's, &'static ChildOf>,
    pub children: Query<'w, 's, &'static Children>,
    pub ladders: Query<'w, 's, (), With<ParkourLadder>>,
    pub blockers: Query<'w, 's, (), With<ParkourBlocker>>,
}

impl ProbeWorld<'_, '_> {
    /// `root` and everything under it, written into `out`.
    ///
    /// This is what the sweeps exclude. Excluding only the character entity is
    /// not enough: an imported model usually carries its collider on a child
    /// mesh rather than on the entity the controller sits on, and a capsule
    /// that collides with its own body cannot move at all — the character
    /// simply stands still with no error anywhere.
    pub fn subtree_into(&self, root: Entity, out: &mut Vec<Entity>) {
        out.clear();
        out.push(root);
        // `out` doubles as the queue: everything appended is itself visited.
        let mut i = 0;
        while i < out.len() {
            if let Ok(kids) = self.children.get(out[i]) {
                out.extend(kids.iter());
            }
            i += 1;
        }
    }

    /// Nearest ancestor of `entity` (including itself) carrying `M`.
    fn ancestor_with<M: Component>(
        &self,
        entity: Entity,
        q: &Query<(), With<M>>,
    ) -> Option<Entity> {
        let mut e = entity;
        loop {
            if q.contains(e) {
                return Some(e);
            }
            match self.parents.get(e) {
                Ok(child_of) => e = child_of.parent(),
                Err(_) => return None,
            }
        }
    }

    fn is_blocked(&self, entity: Entity) -> bool {
        self.ancestor_with(entity, &self.blockers).is_some()
    }
}

/// Build this frame's probe.
///
/// `foot` is the world point at the bottom of the character's capsule and
/// `forward` is the horizontal direction being probed — the movement intent
/// when there is one, otherwise where the character is facing.
pub fn probe(
    spatial: &Spatial,
    world: &ProbeWorld,
    controller: &ParkourController,
    shape: &ResolvedShape,
    foot: Vec3,
    forward: Vec3,
    trace: &mut Vec<RoomSpot>,
) -> ParkourProbe {
    let mut out = ParkourProbe {
        ground_normal: Vec3::Y,
        ..Default::default()
    };

    let cast = |origin: Vec3, dir: Vec3, dist: f32| -> Option<(Vec3, Vec3, Entity)> {
        let dir3 = Dir3::new(dir).ok()?;
        // A solid ray: a probe that starts inside a collider should report
        // that immediately rather than punching out through the far side and
        // reporting the geometry behind it.
        let hit = spatial.ray(origin, dir3, dist)?;
        if world.is_blocked(hit.entity) {
            return None;
        }
        Some((origin + dir * hit.distance, hit.normal, hit.entity))
    };

    // ── Ground ───────────────────────────────────────────────────────────
    // The capsule, not a ray down the centre line — and deliberately the same
    // test the collide-and-slide primitive uses to decide it has landed. The
    // two have to agree: on the edge of a ledge, a centre ray misses while the
    // capsule is still resting on the corner, and the character then stands
    // there physically supported while the state machine believes they are
    // falling and never lets them land.
    //
    // Also not routed through `cast` below, which drops hits on
    // `ParkourBlocker` geometry: a blocker opts out of *traversal*, not out of
    // being a floor. Standing on one must still work.
    let max_slope = controller.max_slope.to_radians();
    if let Some(hit) = spatial.sweep(shape, foot + Vec3::Y * (controller.height * 0.5), Dir3::NEG_Y, 0.2) {
        // Something under the middle of the capsule, within a step: without
        // it the capsule is balanced on a corner by its rounded bottom, and
        // a character let go of a ledge stood on the window sill below it,
        // half a metre out from the wall. Off the corner it slips instead.
        let under_middle = spatial
            .ray(foot + Vec3::Y * 0.1, Dir3::NEG_Y, 0.1 + controller.step_height + 0.1)
            .is_some();
        if !under_middle {
            // Not standing; the slide takes it off the edge.
        } else if hit.normal.angle_between(Vec3::Y) <= max_slope {
            out.grounded = true;
            out.ground_normal = hit.normal;
        } else if let Some(floor) = spatial.ray(foot + Vec3::Y * 0.1, Dir3::NEG_Y, 0.2) {
            // The capsule's side met a surface too steep to stand on (the
            // foot of a steep ramp, a wall's sloped base) before its bottom
            // met anything. The floor under the centre line still holds the
            // character up; without this they stood on flat ground reading
            // as falling, stuck in the air pose.
            if floor.normal.angle_between(Vec3::Y) <= max_slope {
                out.grounded = true;
                out.ground_normal = floor.normal;
            }
        }
    }

    let Ok(fwd) = Dir3::new(forward.with_y(0.0)) else {
        // No horizontal direction to probe along (straight up/down input on a
        // character that has never faced anywhere). Ground is still valid.
        return out;
    };
    let fwd = *fwd;
    let right = fwd.cross(Vec3::Y).normalize_or_zero();
    let reach = controller.radius + controller.forward_reach;
    let chest = controller.height * 0.6;

    // ── Walls ────────────────────────────────────────────────────────────
    // Near-vertical surfaces beside and ahead of the character, for wall runs
    // and wall jumps. `normal.y` rejects floors and steep ramps, which a ray
    // at chest height can still find on sloped terrain.
    let is_wall = |n: Vec3| n.y.abs() < 0.35;
    let side_reach = controller.radius + 0.35;
    let chest_at = foot + Vec3::Y * chest;
    let wall_along = |dir: Vec3, reach: f32| -> Option<WallHit> {
        let (point, normal, _) = cast(chest_at, dir, reach)?;
        is_wall(normal).then_some(WallHit {
            normal,
            distance: (point - chest_at).length(),
        })
    };
    out.wall_left = wall_along(-right, side_reach);
    out.wall_right = wall_along(right, side_reach);
    out.wall_front = wall_along(fwd, reach);

    // ── The face ahead ───────────────────────────────────────────────────
    // Knee height first: a low rail is invisible to a chest ray, and the low
    // hit is also the one that tells us the obstacle starts near the floor.
    // Falling back to chest height catches walls whose bottom is set back
    // (an overhanging balcony, a shelf).
    // Below `step_height`, not above it: a ray above the step height cannot
    // see an obstacle whose top lies between the two, which is too tall to
    // walk over and so stopped the character dead against it (a 0.45 m block
    // with the default 0.4 m step). Anything this ray finds that is low
    // enough to walk over is dropped by the height test further down.
    //
    // A ladder of rays, every `FACE_STEP` from there up to hand reach, and
    // the lowest face that leads to a top in reach wins. Knee, chest and head
    // alone (as this used to be) missed any ledge thinner than the gaps
    // between them, and took the first face hit even when it had no top: a
    // ledge band sticking out of a flat wall was never found, because the
    // ray below it hit the wall, the scan above that wall started inside the
    // building, and the probe gave up there.
    let ceiling = foot.y + controller.mantle_max_height + 0.35;
    let reach_top = controller.height * 1.15;
    let mut first_face: Option<Entity> = None;
    let mut found = None;
    let mut h = controller.step_height * 0.75;
    while h <= reach_top + 1e-3 {
        let origin = foot + Vec3::Y * h;
        h += FACE_STEP;
        let Some((face_point, face_normal, face_entity)) = cast(origin, fwd, reach).filter(|(_, n, _)| is_wall(*n))
        else {
            continue;
        };
        first_face.get_or_insert(face_entity);
        // ── The top of it ────────────────────────────────────────────────
        // Scan straight down from above, a little past the face so the ray
        // lands on the top surface rather than skimming the lip. Anything
        // higher than `mantle_max_height` above the feet is out of reach from
        // here and isn't reported: jumping raises `foot`, and the same probe
        // then finds it.
        // `HOLD_INSET` in first; a wall thinner than that (a garden wall, a
        // fence panel) is past by then and the ray lands on the floor
        // beyond, so nearer the face after.
        let top_hit = TOP_SCAN_DEPTHS.iter().find_map(|depth| {
            let scan = face_point + fwd * *depth;
            let scan_origin = Vec3::new(scan.x, ceiling, scan.z);
            cast(scan_origin, Vec3::NEG_Y, controller.mantle_max_height + 0.45)
                // A hit at zero distance means the scan started *inside* the
                // obstacle: it is taller than the scan ceiling and has no
                // reachable top. Without this a plain 4 m wall reported a
                // phantom ledge at exactly the ceiling height.
                .filter(|(top, _, _)| scan_origin.y - top.y > 0.01)
                .filter(|(top, _, _)| top.y >= origin.y - 0.05)
        });
        let Some((top, top_normal, _)) = top_hit else {
            continue;
        };
        // A top you would slide off is not a top; one below the ray that
        // found the face is the far side of something, not its top.
        if top_normal.angle_between(Vec3::Y) > max_slope || top.y < origin.y - 0.05 {
            continue;
        }
        let height = top.y - foot.y;
        // Low enough that collide-and-slide walks straight over it (a kerb),
        // or out of reach from here.
        if height <= controller.step_height || height > controller.mantle_max_height {
            continue;
        }
        found = Some((face_normal, top, top_normal, height));
        break;
    }

    // A ladder is identified by what was hit, not by its shape — climbable
    // geometry is a level-design decision, and rungs are usually a trimesh no
    // probe could tell from a fence.
    if let Some(e) = first_face {
        out.ladder = world.ancestor_with(e, &world.ladders);
    }
    let Some((face_normal, top, top_normal, height)) = found else {
        return out;
    };

    // Somewhere to land, not just open air above the lip. A ray up from the
    // lip is all this used to check, and on a real level that is satisfied
    // by a window sill, a sign or the edge of an awning: air straight above
    // the lip, and the facade a body's width further in. The climb then
    // finished with the character inside the building.
    let landing_search = find_landing(spatial, controller, top, face_normal, trace);
    let grip = is_hold(spatial, controller, top, top_normal, face_normal);

    // ── The far side ─────────────────────────────────────────────────────
    // A vault needs the ground past the lip to drop away *and* the space above
    // it to be open. A wall right behind the rail makes it a mantle instead,
    // however thin the rail is.
    let past = top + fwd * controller.vault_max_depth;
    let far_blocked = cast(top + Vec3::Y * 0.3, fwd, controller.vault_max_depth).is_some();
    let far_ground = cast(past + Vec3::Y * 0.1, Vec3::NEG_Y, height + 1.2);
    let (thin, landing) = match far_ground {
        // Ground on the far side, well below the lip: a rail to go over.
        Some((p, _, _)) if p.y < top.y - 0.35 => (true, p),
        // Ground level with the top: it is a platform, mantle onto it.
        Some(_) => (false, top),
        // Nothing within reach on the far side — a drop. Still a vault; the
        // landing is nominal and the character falls from it.
        None => (true, past - Vec3::Y * 0.5),
    };

    out.ledge = Some(Ledge {
        top,
        height,
        face_normal,
        clear: landing_search.is_ok(),
        climb_to: landing_search.ok(),
        room: landing_search.err().unwrap_or(""),
        grip,
        thin: thin && !far_blocked,
        landing,
    });
    out
}
