//! Painting the level around a character with what it can climb.
//!
//! A debug aid for the question "why won't it climb that?": every edge in
//! reach is found and marked by what the controller would make of it, so the
//! answer is on screen before the character gets there. Green: there is
//! somewhere to land on top, so it can be climbed onto. Yellow: a hold to
//! hang from, with nowhere to land. Red: neither.
//!
//! The level is not walked or meshed; it is cast at. Each frame a few
//! directions around the character are swept with rays at a ladder of
//! heights, each face found is followed up to its top, and a new edge is
//! judged with the same tests the controller uses (`probe::find_landing`,
//! `probe::is_hold`). Marks are kept for a few seconds and judged once, so
//! the cost per frame stays a few dozen rays however much has been found.

use bevy::prelude::*;

use crate::probe::{find_landing, is_hold, Spatial, HOLD_INSET};
use crate::ParkourController;

/// What the controller would do with an edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeKind {
    /// Somewhere to land on top: it can be climbed onto.
    Climb,
    /// A hold to hang from, but nowhere to land.
    Hang,
    /// Neither.
    No,
}

/// One judged spot on an edge.
#[derive(Clone, Copy, Debug)]
pub struct EdgeMark {
    /// On the edge itself, at the height of the top.
    pub edge: Vec3,
    /// Outward normal of the face below the edge, horizontal.
    pub normal: Vec3,
    /// Normal of the top surface.
    pub top_normal: Vec3,
    pub kind: EdgeKind,
    /// Why there is nowhere to land, when not `Climb` (see `find_landing`).
    pub why: &'static str,
    /// When the scan last found it, in seconds of elapsed time.
    pub seen: f32,
}

/// The marks found around one character.
#[derive(Clone, Debug, Default)]
pub struct EdgePaint {
    pub marks: Vec<EdgeMark>,
    phase: u32,
}

/// Directions around the character, all covered every `DIRECTIONS /
/// PER_FRAME` frames.
const DIRECTIONS: u32 = 32;
const PER_FRAME: u32 = 4;
/// How far out the scan looks.
const RANGE: f32 = 4.0;
/// The ladder of heights above the feet the scan casts at. A top is found
/// by the ray just under it, so the spacing is also the window each ray's
/// follow-up looks up through.
const LOWEST: f32 = 0.3;
const HIGHEST: f32 = 3.6;
const STEP: f32 = 0.3;
/// Marks closer than this are one mark.
const SPACING: f32 = 0.3;
/// A mark not found again for this long is dropped, then judged afresh if
/// found again: a level that moves gets re-read.
const KEEP: f32 = 2.5;
/// New marks judged per frame. Judging is the expensive part (a landing
/// search), so a frame that finds a whole new facade spreads it out.
const NEW_PER_FRAME: usize = 8;

impl EdgePaint {
    /// One frame of scanning around a character with its feet at `foot`.
    pub fn scan(&mut self, spatial: &Spatial, controller: &ParkourController, foot: Vec3, now: f32) {
        self.marks.retain(|m| now - m.seen < KEEP);
        let mut judged = 0;
        let stride = DIRECTIONS / PER_FRAME;
        for k in 0..PER_FRAME {
            let i = self.phase + k * stride;
            let angle = i as f32 / DIRECTIONS as f32 * std::f32::consts::TAU;
            let Ok(dir) = Dir3::new(Vec3::new(angle.cos(), 0.0, angle.sin())) else { continue };
            let mut h = LOWEST;
            while h <= HIGHEST + 1e-3 {
                let origin = foot + Vec3::Y * h;
                h += STEP;
                let Some(hit) = spatial.ray(origin, dir, RANGE) else { continue };
                if hit.distance < 1e-3 || hit.normal.y.abs() > 0.35 {
                    continue;
                }
                let n = hit.normal.with_y(0.0).normalize_or_zero();
                if n == Vec3::ZERO {
                    continue;
                }
                let face = origin + *dir * hit.distance;
                // Up the face to its top: a ray down just inside the edge,
                // through the gap to the next ray up.
                let inside = face - n * HOLD_INSET;
                let from = inside + Vec3::Y * (STEP + 0.05);
                let Some(top) = spatial.ray(from, Dir3::NEG_Y, STEP + 0.1) else { continue };
                if top.distance < 1e-3 || top.normal.y < 0.5 {
                    continue;
                }
                let top_point = from - Vec3::Y * top.distance;
                let edge = face.with_y(top_point.y);
                if let Some(m) = self.marks.iter_mut().find(|m| m.edge.distance(edge) < SPACING) {
                    m.seen = now;
                    continue;
                }
                if judged >= NEW_PER_FRAME {
                    continue;
                }
                judged += 1;
                let mut scratch = Vec::new();
                let (kind, why) = match find_landing(spatial, controller, top_point, n, &mut scratch) {
                    Ok(_) => (EdgeKind::Climb, ""),
                    Err(why) if is_hold(spatial, controller, top_point, top.normal, n) => (EdgeKind::Hang, why),
                    Err(why) => (EdgeKind::No, why),
                };
                self.marks.push(EdgeMark { edge, normal: n, top_normal: top.normal, kind, why, seen: now });
            }
        }
        self.phase = (self.phase + 1) % stride;
    }
}
