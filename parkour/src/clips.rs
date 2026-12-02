//! The root paths of the traversal clips the plugin plays.
//!
//! A vault or a climb looks right only when the body moves exactly as the
//! animation was authored to move: the hands are keyed to land on an obstacle
//! a set distance ahead and a set height up. So the traversal does not invent
//! its own arc; it plays the clip's root path, baked here from the
//! root-motion export of Quaternius' Universal Animation Library 2 (CC0) at
//! 30 samples a second, and stretched to the obstacle actually in front of
//! the character.
//!
//! The paths are straight lines (the 2 m climb waits a moment first). All the
//! going-over motion is in the animation's hips and legs, which is why an arc
//! on top of it read as a jump: the body was lifted twice.
//!
//! Each sample is `[forward, up]` in metres from where the clip starts.

/// One clip's authored root path.
pub struct ClipPath {
    /// The animation clip it was baked from, by its library name.
    pub name: &'static str,
    /// Length of the clip, in seconds.
    pub duration: f32,
    /// How far up the root ends, in metres.
    pub rise: f32,
    /// How far forward the root ends, in metres.
    pub reach: f32,
    /// How far ahead of the start the obstacle's near lip was when the clip
    /// was authored, measured from where its hands (or the leading foot, for
    /// the step) touch down. The path is stretched by the real distance over
    /// this, which is what puts the hands on the lip.
    pub lip: f32,
    /// Top of the obstacle the clip was authored against, in metres above
    /// the start. The hand plants are measured from it.
    pub surface: f32,
    /// Where a hand rests on the obstacle, and when.
    pub plants: &'static [HandPlant],
    pub samples: &'static [[f32; 2]],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hand {
    Left,
    Right,
}

/// A hand resting on the obstacle for part of a clip.
///
/// The authored hand only *nearly* touches: it was keyed against an obstacle
/// of one exact size, and it slides and rises a few centimetres while
/// planted. On anything else it floats. So for this window the hand is pinned
/// by two-bone IK to the real top surface, at the spot the clip first puts it
/// down, and released as the clip lifts it away.
#[derive(Clone, Copy, Debug)]
pub struct HandPlant {
    pub hand: Hand,
    /// Sideways from the character's centre line, in metres: positive is
    /// the character's left.
    pub side: f32,
    /// Ahead of the clip's start, in metres, before the path's stretch.
    pub ahead: f32,
    /// Height of the wrist (the hand bone's origin) above the surface while
    /// the palm is flat on it.
    pub wrist: f32,
    /// Clip time the hand lands, and lifts, in seconds.
    pub from: f32,
    pub to: f32,
}

impl HandPlant {
    /// How strongly the hand is pinned at clip time `t`: eased in over the
    /// last moment of the reach, held, and eased out as it lifts.
    pub fn weight(&self, t: f32) -> f32 {
        const IN: f32 = 0.06;
        const OUT: f32 = 0.08;
        let smooth = |x: f32| {
            let x = x.clamp(0.0, 1.0);
            x * x * (3.0 - 2.0 * x)
        };
        if t < self.from {
            smooth(1.0 - (self.from - t) / IN)
        } else if t <= self.to {
            1.0
        } else {
            smooth(1.0 - (t - self.to) / OUT)
        }
    }
}

impl ClipPath {
    /// The root offset `(forward, up)` at `t` seconds into the clip.
    pub fn at(&self, t: f32) -> (f32, f32) {
        let last = self.samples.len() - 1;
        let f = (t / self.duration).clamp(0.0, 1.0) * last as f32;
        let i = (f.floor() as usize).min(last);
        let j = (i + 1).min(last);
        let a = f - i as f32;
        let (p, q) = (self.samples[i], self.samples[j]);
        (p[0] + (q[0] - p[0]) * a, p[1] + (q[1] - p[1]) * a)
    }
}

/// A hand-planted safety vault over a rail about 1 m high.
pub const SAFETY_VAULT: ClipPath = ClipPath {
    name: "SafetyVault",
    duration: 0.7333,
    rise: 0.0,
    reach: 2.901,
    // The planted hand sits about 1.0 m ahead, on top of the rail.
    lip: 0.95,
    surface: 1.0,
    plants: &[HandPlant { hand: Hand::Right, side: -0.23, ahead: 1.01, wrist: 0.07, from: 0.14, to: 0.32 }],
    samples: &[
        [0.000, 0.0], [0.132, 0.0], [0.264, 0.0], [0.396, 0.0], [0.528, 0.0], [0.659, 0.0],
        [0.791, 0.0], [0.923, 0.0], [1.055, 0.0], [1.187, 0.0], [1.319, 0.0], [1.451, 0.0],
        [1.583, 0.0], [1.714, 0.0], [1.846, 0.0], [1.978, 0.0], [2.110, 0.0], [2.242, 0.0],
        [2.374, 0.0], [2.506, 0.0], [2.638, 0.0], [2.770, 0.0], [2.901, 0.0],
    ],
};

/// [`SAFETY_VAULT`] mirrored: the same path, the left hand planted instead.
/// Vaults alternate between the two when `ParkourAnimations::vault_mirror`
/// names a mirrored clip to play with it.
pub const SAFETY_VAULT_MIRROR: ClipPath = ClipPath {
    name: "SafetyVault_Mirror",
    plants: &[HandPlant { hand: Hand::Left, side: 0.23, ahead: 1.01, wrist: 0.07, from: 0.14, to: 0.32 }],
    ..SAFETY_VAULT
};

/// A stride up onto something about 0.5 m high, no hands.
pub const STEP_UP: ClipPath = ClipPath {
    name: "StepUp",
    duration: 0.6667,
    rise: 0.5,
    reach: 2.178,
    // The leading foot lifts onto the step about half a metre ahead.
    lip: 0.5,
    surface: 0.5,
    plants: &[],
    samples: &[
        [0.000, 0.000], [0.093, 0.025], [0.185, 0.050], [0.278, 0.075], [0.371, 0.100],
        [0.464, 0.125], [0.556, 0.150], [0.649, 0.175], [0.742, 0.200], [0.835, 0.225],
        [0.927, 0.250], [1.020, 0.275], [1.149, 0.300], [1.277, 0.325], [1.406, 0.350],
        [1.534, 0.375], [1.663, 0.400], [1.792, 0.425], [1.920, 0.450], [2.049, 0.475],
        [2.178, 0.500],
    ],
};

/// A one-hand climb onto a ledge about 1 m high.
pub const CLIMB_UP_1M: ClipPath = ClipPath {
    name: "ClimbUp_1m",
    duration: 0.6667,
    rise: 1.0,
    reach: 1.676,
    // The hand plants about 0.78 m ahead, just past the lip.
    lip: 0.75,
    surface: 1.0,
    plants: &[HandPlant { hand: Hand::Left, side: 0.32, ahead: 0.78, wrist: 0.06, from: 0.16, to: 0.34 }],
    samples: &[
        [0.000, 0.000], [0.084, 0.050], [0.168, 0.100], [0.251, 0.150], [0.335, 0.200],
        [0.419, 0.250], [0.503, 0.300], [0.587, 0.350], [0.671, 0.400], [0.754, 0.450],
        [0.838, 0.500], [0.922, 0.550], [1.006, 0.600], [1.090, 0.650], [1.173, 0.700],
        [1.257, 0.750], [1.341, 0.800], [1.425, 0.850], [1.509, 0.900], [1.593, 0.950],
        [1.676, 1.000],
    ],
};

/// A two-hand pull-up onto a ledge about 2 m high.
pub const CLIMB_UP_2M: ClipPath = ClipPath {
    name: "ClimbUp_2m",
    duration: 1.3,
    rise: 2.0,
    reach: 1.676,
    // Both hands catch the lip about 0.7 m ahead.
    lip: 0.7,
    surface: 2.0,
    // The hands hook over the edge, so the wrists sit about level with it.
    plants: &[
        HandPlant { hand: Hand::Right, side: -0.24, ahead: 0.67, wrist: 0.03, from: 0.40, to: 0.68 },
        HandPlant { hand: Hand::Left, side: 0.29, ahead: 0.78, wrist: 0.03, from: 0.53, to: 0.84 },
    ],
    samples: &[
        [0.000, 0.000], [0.000, 0.000], [0.000, 0.000], [0.000, 0.000], [0.000, 0.000],
        [0.000, 0.000], [0.000, 0.000], [0.034, 0.040], [0.067, 0.080], [0.101, 0.120],
        [0.134, 0.160], [0.201, 0.240], [0.246, 0.293], [0.291, 0.347], [0.335, 0.400],
        [0.372, 0.444], [0.408, 0.487], [0.445, 0.531], [0.482, 0.575], [0.518, 0.618],
        [0.555, 0.662], [0.591, 0.705], [0.628, 0.749], [0.664, 0.793], [0.701, 0.836],
        [0.738, 0.880], [0.805, 0.960], [0.872, 1.040], [0.939, 1.120], [1.006, 1.200],
        [1.073, 1.280], [1.140, 1.360], [1.207, 1.440], [1.274, 1.520], [1.341, 1.600],
        [1.408, 1.680], [1.475, 1.760], [1.542, 1.840], [1.609, 1.920], [1.676, 2.000],
    ],
};

/// The climb that fits a ledge `rise` metres above the feet: whichever was
/// authored nearest to that height.
pub fn climb_for(rise: f32) -> &'static ClipPath {
    if rise < 0.75 {
        &STEP_UP
    } else if rise < 1.5 {
        &CLIMB_UP_1M
    } else {
        &CLIMB_UP_2M
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_starts_at_zero_and_ends_at_its_reach_and_rise() {
        for clip in [&SAFETY_VAULT, &SAFETY_VAULT_MIRROR, &STEP_UP, &CLIMB_UP_1M, &CLIMB_UP_2M] {
            assert_eq!(clip.at(0.0), (0.0, 0.0), "{}", clip.name);
            let (f, u) = clip.at(clip.duration);
            assert!((f - clip.reach).abs() < 1e-3, "{}", clip.name);
            assert!((u - clip.rise).abs() < 1e-3, "{}", clip.name);
        }
    }

    #[test]
    fn the_mirrored_vault_plants_the_other_hand_on_the_other_side() {
        let (a, b) = (SAFETY_VAULT.plants[0], SAFETY_VAULT_MIRROR.plants[0]);
        assert_ne!(a.hand, b.hand);
        assert_eq!(a.side, -b.side);
        assert_eq!((a.ahead, a.from, a.to), (b.ahead, b.from, b.to));
        assert_eq!(SAFETY_VAULT.reach, SAFETY_VAULT_MIRROR.reach);
    }

    #[test]
    fn a_plant_is_held_through_its_window_and_released_after() {
        let plant = SAFETY_VAULT.plants[0];
        assert_eq!(plant.weight(0.0), 0.0);
        assert_eq!(plant.weight(plant.from), 1.0);
        assert_eq!(plant.weight(plant.to), 1.0);
        assert_eq!(plant.weight(plant.to + 0.2), 0.0);
        let rising = plant.weight(plant.from - 0.03);
        assert!(rising > 0.0 && rising < 1.0);
    }

    #[test]
    fn climbs_are_picked_by_the_nearest_authored_height() {
        assert_eq!(climb_for(0.4).name, "StepUp");
        assert_eq!(climb_for(1.1).name, "ClimbUp_1m");
        assert_eq!(climb_for(1.9).name, "ClimbUp_2m");
    }
}
