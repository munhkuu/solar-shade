//! Shadow tests: does anything stand between a roof point and the sun?
//!
//! Buildings are vertical prisms (footprint × [min_h, h]). Because the ray
//! always points upward (the sun is above the horizon), the stretch of ray
//! that lies inside a building's height band is one 2D segment, so a 3D ray
//! test turns into a cheap 2D "does this segment touch the footprint" test.

use crate::geo::{self, P2};
use crate::osm::Building;

/// Lowest sun altitude we trace, degrees. Below this, light is negligible
/// and the long rays would only pick up map noise.
pub const MIN_ALTITUDE: f64 = 2.0;

pub struct Scene<'a> {
    /// (index into the full building list, building)
    blockers: Vec<(usize, &'a Building)>,
    max_h: f64,
}

impl<'a> Scene<'a> {
    /// Keeps only buildings that rise above `min_z` within reach of the
    /// lowest traced sun, the only ones that can ever shade points at or
    /// above `min_z` near `centre`.
    pub fn for_roof(all: &'a [Building], centre: P2, min_z: f64, reach: f64) -> Self {
        let tan_min = MIN_ALTITUDE.to_radians().tan();
        let blockers: Vec<(usize, &Building)> = all
            .iter()
            .enumerate()
            .filter(|(_, b)| b.h > min_z)
            .filter(|(_, b)| {
                let d = bbox_distance(centre, b.bbox);
                d <= reach && d * tan_min <= b.h - min_z
            })
            .collect();
        let max_h = blockers.iter().map(|(_, b)| b.h).fold(0.0, f64::max);
        Self { blockers, max_h }
    }

    /// Every building whose footprint comes within `reach` of `centre`, at any
    /// height. Use this for point-to-point sight lines ([`Scene::segment_blocker`]),
    /// which can run downward and so need low buildings too.
    pub fn near(all: &'a [Building], centre: P2, reach: f64) -> Self {
        let blockers: Vec<(usize, &Building)> = all
            .iter()
            .enumerate()
            .filter(|(_, b)| bbox_distance(centre, b.bbox) <= reach)
            .collect();
        let max_h = blockers.iter().map(|(_, b)| b.h).fold(0.0, f64::max);
        Self { blockers, max_h }
    }

    pub fn blocker_count(&self) -> usize {
        self.blockers.len()
    }

    /// True if the straight segment from `a` to `b` passes through a building.
    pub fn segment_blocked(&self, a: [f64; 3], b: [f64; 3]) -> bool {
        self.segment_blocker(a, b).is_some()
    }

    /// Index of a building that the segment `a`→`b` passes through, if any.
    /// Works in any direction (up, down or level). Like the ray test, it clips
    /// the segment to each building's height band, which leaves one 2D
    /// segment to test against the footprint.
    pub fn segment_blocker(&self, a: [f64; 3], b: [f64; 3]) -> Option<usize> {
        if a[2].min(b[2]) >= self.max_h {
            return None;
        }
        let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        for &(idx, bl) in &self.blockers {
            let (t0, t1) = if d[2].abs() < 1e-12 {
                if a[2] < bl.min_h || a[2] > bl.h {
                    continue;
                }
                (0.0, 1.0)
            } else {
                let ta = (bl.min_h - a[2]) / d[2];
                let tb = (bl.h - a[2]) / d[2];
                let (lo, hi) = if ta < tb { (ta, tb) } else { (tb, ta) };
                let (t0, t1) = (lo.max(0.0), hi.min(1.0));
                if t0 > t1 {
                    continue;
                }
                (t0, t1)
            };
            let p = [a[0] + t0 * d[0], a[1] + t0 * d[1]];
            let q = [a[0] + t1 * d[0], a[1] + t1 * d[1]];
            let bb = bl.bbox;
            if p[0].max(q[0]) < bb[0]
                || p[0].min(q[0]) > bb[2]
                || p[1].max(q[1]) < bb[1]
                || p[1].min(q[1]) > bb[3]
            {
                continue;
            }
            if geo::segment_hits_poly(p, q, &bl.poly) {
                return Some(idx);
            }
        }
        None
    }

    /// How many possible shaders (other than building `skip`) have guessed heights.
    pub fn guessed_count(&self, skip: usize) -> usize {
        self.blockers.iter().filter(|(i, b)| *i != skip && b.guessed()).count()
    }

    /// True if the ray from `o` toward unit vector `d` (d[2] > 0) hits a building.
    pub fn blocked(&self, o: [f64; 3], d: [f64; 3]) -> bool {
        self.first_blocker(o, d).is_some()
    }

    /// Index (into the full building list) of a building the ray hits, if any.
    pub fn first_blocker(&self, o: [f64; 3], d: [f64; 3]) -> Option<usize> {
        if d[2] <= 0.0 || o[2] >= self.max_h {
            return None;
        }
        for &(idx, b) in &self.blockers {
            if o[2] >= b.h {
                continue;
            }
            let t0 = ((b.min_h - o[2]) / d[2]).max(0.0);
            let t1 = (b.h - o[2]) / d[2];
            let a = [o[0] + t0 * d[0], o[1] + t0 * d[1]];
            let e = [o[0] + t1 * d[0], o[1] + t1 * d[1]];
            let bb = b.bbox;
            if a[0].max(e[0]) < bb[0]
                || a[0].min(e[0]) > bb[2]
                || a[1].max(e[1]) < bb[1]
                || a[1].min(e[1]) > bb[3]
            {
                continue;
            }
            if geo::segment_hits_poly(a, e, &b.poly) {
                return Some(idx);
            }
        }
        None
    }
}

fn bbox_distance(p: P2, bb: [f64; 4]) -> f64 {
    let dx = (bb[0] - p[0]).max(0.0).max(p[0] - bb[2]);
    let dy = (bb[1] - p[1]).max(0.0).max(p[1] - bb[3]);
    (dx * dx + dy * dy).sqrt()
}

impl<'a> Scene<'a> {
    /// Like [`Scene::segment_blocker`], but returns the building the segment
    /// reaches first (nearest to `a`) and how far along a→b (0..=1) it is
    /// first touched. Line-of-sight reports use this to name the building
    /// that is actually in the way, not just any one that is.
    pub fn nearest_blocker(&self, a: [f64; 3], b: [f64; 3]) -> Option<(usize, f64)> {
        if a[2].min(b[2]) >= self.max_h {
            return None;
        }
        self.blockers
            .iter()
            .filter_map(|&(idx, bl)| segment_entry(a, b, bl).map(|t| (idx, t)))
            .min_by(|x, y| x.1.total_cmp(&y.1))
    }
}

/// Where the segment a→b first touches building `bl`, as a fraction 0..=1
/// of a→b, or None if it misses. Same clipping as `segment_blocker`.
pub fn segment_entry(a: [f64; 3], b: [f64; 3], bl: &Building) -> Option<f64> {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let (t0, t1) = if d[2].abs() < 1e-12 {
        if a[2] < bl.min_h || a[2] > bl.h {
            return None;
        }
        (0.0, 1.0)
    } else {
        let ta = (bl.min_h - a[2]) / d[2];
        let tb = (bl.h - a[2]) / d[2];
        let (t0, t1) = (ta.min(tb).max(0.0), ta.max(tb).min(1.0));
        if t0 > t1 {
            return None;
        }
        (t0, t1)
    };
    let p = [a[0] + t0 * d[0], a[1] + t0 * d[1]];
    let q = [a[0] + t1 * d[0], a[1] + t1 * d[1]];
    let bb = bl.bbox;
    if p[0].max(q[0]) < bb[0] || p[0].min(q[0]) > bb[2] || p[1].max(q[1]) < bb[1] || p[1].min(q[1]) > bb[3] {
        return None;
    }
    geo::segment_poly_entry(p, q, &bl.poly).map(|s| t0 + s * (t1 - t0))
}

/// Fixed set of sky directions for the sky-view factor, cosine-weighted
/// (so each carries equal weight for diffuse light on a flat surface).
pub fn sky_samples(n: usize) -> Vec<[f64; 3]> {
    let golden = std::f64::consts::PI * (3.0 - 5f64.sqrt());
    (0..n)
        .map(|i| {
            let r = ((i as f64 + 0.5) / n as f64).sqrt(); // disk radius → cosine weighting
            let phi = i as f64 * golden;
            let z = (1.0 - r * r).sqrt();
            [r * phi.cos(), r * phi.sin(), z]
        })
        .filter(|d| d[2] > MIN_ALTITUDE.to_radians().sin())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 30 m tall block 10–20 m south of the origin.
    fn wall() -> Vec<Building> {
        vec![Building::new(
            1,
            vec![[-50.0, -20.0], [50.0, -20.0], [50.0, -10.0], [-50.0, -10.0]],
            0.0,
            30.0,
        )]
    }

    #[test]
    fn low_southern_sun_is_blocked() {
        let b = wall();
        let s = Scene::for_roof(&b, [0.0, 0.0], 3.0, 500.0);
        let alt = 20f64.to_radians(); // tan 20° × 20 m ≈ 7 m < 27 m above roof
        let d = [0.0, -alt.cos(), alt.sin()];
        assert!(s.blocked([0.0, 0.0, 3.0], d));
    }

    #[test]
    fn high_or_northern_sun_is_clear() {
        let b = wall();
        let s = Scene::for_roof(&b, [0.0, 0.0], 3.0, 500.0);
        let alt = 75f64.to_radians(); // climbs 27 m within 7.2 m, wall starts at 10 m
        assert!(!s.blocked([0.0, 0.0, 3.0], [0.0, -alt.cos(), alt.sin()]));
        let alt = 10f64.to_radians();
        assert!(!s.blocked([0.0, 0.0, 3.0], [0.0, alt.cos(), alt.sin()]));
    }

    #[test]
    fn roof_above_everything_is_never_shaded() {
        let b = wall();
        let s = Scene::for_roof(&b, [0.0, 0.0], 40.0, 500.0);
        assert_eq!(s.blocker_count(), 0);
    }

    /// A 10 m cube at x 10–20, y −5–5, and a covered passage (6–12 m up) at x 30–40.
    fn blocks() -> Vec<Building> {
        vec![
            Building::new(1, vec![[10.0, -5.0], [20.0, -5.0], [20.0, 5.0], [10.0, 5.0]], 0.0, 10.0),
            Building::new(2, vec![[30.0, -5.0], [40.0, -5.0], [40.0, 5.0], [30.0, 5.0]], 6.0, 12.0),
        ]
    }

    #[test]
    fn level_segment_through_building_is_blocked() {
        let b = blocks();
        let s = Scene::near(&b, [0.0, 0.0], 100.0);
        assert_eq!(s.segment_blocker([0.0, 0.0, 2.0], [25.0, 0.0, 2.0]), Some(0));
        // Stops short of the wall.
        assert!(!s.segment_blocked([0.0, 0.0, 2.0], [9.5, 0.0, 2.0]));
        // Passes beside it.
        assert!(!s.segment_blocked([0.0, 6.0, 2.0], [25.0, 6.0, 2.0]));
    }

    #[test]
    fn downward_sight_lines() {
        let b = blocks();
        let s = Scene::near(&b, [0.0, 0.0], 100.0);
        // Camera 6 m up, looking down at the ground behind the cube: blocked.
        assert!(s.segment_blocked([0.0, 0.0, 6.0], [25.0, 0.0, 0.0]));
        // Same camera, ground in front of the cube: clear.
        assert!(!s.segment_blocked([0.0, 0.0, 6.0], [8.0, 0.0, 0.0]));
        // From 60 m up, the line is 12 m high at the far wall (x 20), so it
        // clears the 10 m roof and lands 5 m behind it.
        assert!(!s.segment_blocked([0.0, 0.0, 60.0], [25.0, 0.0, 0.0]));
        // From 30 m up and far away, it is only 0.5 m high there: blocked.
        assert!(s.segment_blocked([-100.0, 0.0, 30.0], [22.0, 0.0, 0.0]));
        // Reversed direction (looking up from the ground) gives the same answer.
        assert!(s.segment_blocked([25.0, 0.0, 0.0], [0.0, 0.0, 6.0]));
    }

    #[test]
    fn passage_under_overhang_is_open() {
        let b = blocks();
        let s = Scene::near(&b, [0.0, 0.0], 100.0);
        // At 1.6 m you can see under the 6 m overhang...
        assert!(!s.segment_blocked([25.0, 0.0, 1.6], [45.0, 0.0, 1.6]));
        // ...but a line from 9 m up dips through it.
        assert!(s.segment_blocked([25.0, 0.0, 9.0], [45.0, 0.0, 1.0]));
    }

    #[test]
    fn vertical_segment_inside_footprint() {
        let b = blocks();
        let s = Scene::near(&b, [0.0, 0.0], 100.0);
        assert!(s.segment_blocked([15.0, 0.0, 20.0], [15.0, 0.0, 1.0]));
        assert!(!s.segment_blocked([15.0, 0.0, 20.0], [15.0, 0.0, 11.0])); // stays above the roof
    }

    #[test]
    fn segment_test_agrees_with_upward_ray_test() {
        let b = wall();
        let ray = Scene::for_roof(&b, [0.0, 0.0], 0.0, 500.0);
        let seg = Scene::near(&b, [0.0, 0.0], 500.0);
        for az in (0..360).step_by(15) {
            for alt in [3.0f64, 10.0, 25.0, 50.0, 80.0] {
                let (a, al) = ((az as f64).to_radians(), alt.to_radians());
                let d = [a.sin() * al.cos(), a.cos() * al.cos(), al.sin()];
                let o = [0.0, 0.0, 3.0];
                let far = [o[0] + d[0] * 2000.0, o[1] + d[1] * 2000.0, o[2] + d[2] * 2000.0];
                assert_eq!(ray.blocked(o, d), seg.segment_blocked(o, far), "az {az} alt {alt}");
            }
        }
    }

    #[test]
    fn sky_samples_are_upward_units() {
        for d in sky_samples(64) {
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-9 && d[2] > 0.0);
        }
    }

    #[test]
    fn nearest_blocker_says_where_the_wall_is_hit() {
        let b = wall();
        let s = Scene::near(&b, [0.0, 0.0], 500.0);
        // Pilot north of the wall at eye height, drone 60 m south at 20 m.
        let (idx, t) = s.nearest_blocker([0.0, 0.0, 1.7], [0.0, -60.0, 20.0]).unwrap();
        assert_eq!(idx, 0);
        assert!((t - 10.0 / 60.0).abs() < 1e-9, "enters the wall at y = -10: {t}");
        // Steep enough to be above 30 m by y = -10: 1.7 + (200 - 1.7) / 6 ≈ 34.8 m.
        assert!(s.nearest_blocker([0.0, 0.0, 1.7], [0.0, -60.0, 200.0]).is_none());
    }

    #[test]
    fn nearest_blocker_picks_the_first_building_on_the_line() {
        let mut b = wall();
        b.push(Building::new(2, vec![[-5.0, -40.0], [5.0, -40.0], [5.0, -30.0], [-5.0, -30.0]], 0.0, 50.0));
        let s = Scene::near(&b, [0.0, 0.0], 500.0);
        // From the south, the tower (y -40..-30) comes before the wall.
        assert_eq!(s.nearest_blocker([0.0, -60.0, 1.7], [0.0, 0.0, 5.0]).map(|x| x.0), Some(1));
        // From the north, the wall comes first.
        assert_eq!(s.nearest_blocker([0.0, 0.0, 5.0], [0.0, -60.0, 1.7]).map(|x| x.0), Some(0));
    }

    #[test]
    fn nearest_blocker_agrees_with_segment_blocker() {
        let mut b = blocks();
        b.extend(wall());
        let s = Scene::near(&b, [0.0, 0.0], 500.0);
        // A fan of lines in all directions, up, down and level.
        for i in 0..400 {
            let f = i as f64;
            let a = [(f * 7.3) % 120.0 - 60.0, (f * 3.1) % 90.0 - 45.0, (f * 1.7) % 40.0];
            let e = [(f * 5.9) % 120.0 - 60.0, (f * 9.7) % 90.0 - 45.0, (f * 2.3) % 45.0];
            assert_eq!(s.nearest_blocker(a, e).is_some(), s.segment_blocked(a, e), "{a:?} → {e:?}");
        }
    }
}
