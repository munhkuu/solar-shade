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

    pub fn blocker_count(&self) -> usize {
        self.blockers.len()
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

    #[test]
    fn sky_samples_are_upward_units() {
        for d in sky_samples(64) {
            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            assert!((len - 1.0).abs() < 1e-9 && d[2] > 0.0);
        }
    }
}
