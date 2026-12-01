//! Drone line-of-sight check.
//!
//! A flight path is a list of waypoints (lat/lon + height above ground) and
//! a pilot standing somewhere with an eye height. Every 5 m along the path we
//! ask: can the pilot see the drone (a straight 3D segment that no building
//! prism touches), how far away is it, and how close does it pass to the
//! nearest building? Limits (distance, height, clearance) are user settings
//! because the rules differ by country; nothing here claims a legal value.
//!
//! Ground is flat (no terrain), trees are not modelled, and building heights
//! come from OpenStreetMap, so results are only as good as those heights.

use crate::geo::{self, P2, Projection};
use crate::osm::Building;
use crate::shade::Scene;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::time::Instant;

/// Spacing of samples along the path, metres.
pub const STEP_M: f64 = 5.0;
/// Most problem stretches listed in a report.
const MAX_ISSUES: usize = 6;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Waypoint {
    pub lat: f64,
    pub lon: f64,
    /// Height above the (flat) ground, metres.
    pub alt: f64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Pilot {
    pub lat: f64,
    pub lon: f64,
    /// Eye height above the ground, metres. Add the roof height when the
    /// pilot stands on a roof.
    pub eye: f64,
}

/// The user's own limits. Defaults are example values only.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// Furthest horizontal distance from the pilot.
    pub max_distance_m: f64,
    /// Highest flight height above the ground.
    pub max_height_m: f64,
    /// Closest the drone may come to any building (3D gap).
    pub min_clearance_m: f64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_distance_m: 500.0, max_height_m: 120.0, min_clearance_m: 10.0 }
    }
}

impl Limits {
    /// Keeps settings inside sane bounds (no negative or absurd values).
    pub fn sanitized(self) -> Self {
        let fix = |v: f64, lo: f64, hi: f64, d: f64| if v.is_finite() { v.clamp(lo, hi) } else { d };
        let d = Self::default();
        Self {
            max_distance_m: fix(self.max_distance_m, 1.0, 50_000.0, d.max_distance_m),
            max_height_m: fix(self.max_height_m, 1.0, 10_000.0, d.max_height_m),
            min_clearance_m: fix(self.min_clearance_m, 0.0, 500.0, d.min_clearance_m),
        }
    }
}

/// Colour of a sample on the map: green, red or orange.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// In sight, clear of buildings, inside the limits.
    Ok,
    /// A building stands between the pilot and the drone.
    Blocked,
    /// In sight but closer to a building than the minimum clearance.
    TooClose,
    /// In sight but further or higher than the user's limits.
    PastLimits,
}

/// Gap between the drone and the nearest building.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Clearance {
    pub building: usize,
    /// Distance across the ground to the footprint (0 when above or inside it).
    pub horizontal_m: f64,
    /// Height gap to the building's height band (0 when level with it).
    pub vertical_m: f64,
    /// Straight-line gap, from the two above.
    pub distance_m: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Sample {
    /// Local metres (east, north, up).
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Distance flown from the first waypoint, metres (3D).
    pub along_m: f64,
    /// Leg index: between waypoint `leg` and `leg + 1`.
    pub leg: usize,
    pub visible: bool,
    /// Building nearest the pilot that blocks the view.
    pub blocker: Option<usize>,
    pub horizontal_m: f64,
    pub slant_m: f64,
    pub clearance: Option<Clearance>,
    pub too_close: bool,
    pub past_distance: bool,
    pub past_height: bool,
    pub status: Status,
}

/// One stretch of path with the same problem.
#[derive(Debug, Clone, Serialize)]
pub struct Issue {
    pub status: Status,
    pub from_m: f64,
    pub to_m: f64,
    pub building: Option<usize>,
    /// The worst sample of the stretch (for "show me").
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Plain-language description.
    pub text: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct PilotOut {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub lat: f64,
    pub lon: f64,
    /// The pilot stands inside this building's footprint, below its roof.
    pub inside: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WaypointOut {
    pub lat: f64,
    pub lon: f64,
    pub alt: f64,
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub pilot: PilotOut,
    pub waypoints: Vec<WaypointOut>,
    pub samples: Vec<Sample>,
    pub step_m: f64,
    pub length_m: f64,
    /// Share of the path the pilot can see (whatever else is wrong).
    pub visible_pct: f64,
    /// Share of the path that is green: seen, clear and inside the limits.
    pub ok_pct: f64,
    pub blocked_pct: f64,
    pub warn_pct: f64,
    pub max_horizontal_m: f64,
    pub max_slant_m: f64,
    pub max_alt_m: f64,
    /// Smallest gap to any building along the path.
    pub min_clearance_m: Option<f64>,
    pub issues: Vec<Issue>,
    /// Samples beyond the loaded map, where buildings are unknown.
    pub outside_map: usize,
    pub limits: Limits,
    pub millis: u128,
}

/// Points every ≤ `step` metres (3D) along the polyline, including every
/// waypoint. Returns (point, distance along, leg).
pub fn sample_path(pts: &[[f64; 3]], step: f64) -> Vec<([f64; 3], f64, usize)> {
    let mut out = Vec::new();
    let mut along = 0.0;
    for (leg, w) in pts.windows(2).enumerate() {
        let (a, b) = (w[0], w[1]);
        let len = dist3(a, b);
        let n = (len / step).ceil().max(1.0) as usize;
        for k in 0..n {
            let t = k as f64 / n as f64;
            out.push((lerp3(a, b, t), along + t * len, leg));
        }
        along += len;
    }
    if let Some(&last) = pts.last() {
        out.push((last, along, pts.len().saturating_sub(2)));
    }
    out
}

/// Nearest building to point `p` (3D gap to its prism), skipping buildings
/// whose bounding box is already further than the best so far.
pub fn nearest_building(buildings: &[Building], p: [f64; 3]) -> Option<Clearance> {
    let mut best: Option<Clearance> = None;
    for (i, b) in buildings.iter().enumerate() {
        let bb = b.bbox;
        let dx = (bb[0] - p[0]).max(0.0).max(p[0] - bb[2]);
        let dy = (bb[1] - p[1]).max(0.0).max(p[1] - bb[3]);
        let vertical = (p[2] - b.h).max(b.min_h - p[2]).max(0.0);
        if best.is_some_and(|c| (dx * dx + dy * dy + vertical * vertical).sqrt() >= c.distance_m) {
            continue;
        }
        let q: P2 = [p[0], p[1]];
        let horizontal = if geo::point_in_poly(q, &b.poly) { 0.0 } else { geo::dist_to_edge(q, &b.poly) };
        let distance = horizontal.hypot(vertical);
        if best.is_none_or(|c| distance < c.distance_m) {
            best = Some(Clearance { building: i, horizontal_m: horizontal, vertical_m: vertical, distance_m: distance });
        }
    }
    best
}

/// Checks one drone position seen from `eye`.
fn check(scene: &Scene, buildings: &[Building], eye: [f64; 3], p: [f64; 3], lim: &Limits) -> Sample {
    let blocker = scene.nearest_blocker(eye, p).map(|(i, _)| i);
    let horizontal = (p[0] - eye[0]).hypot(p[1] - eye[1]);
    let slant = dist3(eye, p);
    let clearance = nearest_building(buildings, p);
    let too_close = clearance.is_some_and(|c| c.distance_m < lim.min_clearance_m);
    let past_distance = horizontal > lim.max_distance_m;
    let past_height = p[2] > lim.max_height_m;
    let status = if blocker.is_some() {
        Status::Blocked
    } else if too_close {
        Status::TooClose
    } else if past_distance || past_height {
        Status::PastLimits
    } else {
        Status::Ok
    };
    Sample {
        x: p[0],
        y: p[1],
        z: p[2],
        along_m: 0.0,
        leg: 0,
        visible: blocker.is_none(),
        blocker,
        horizontal_m: horizontal,
        slant_m: slant,
        clearance,
        too_close,
        past_distance,
        past_height,
        status,
    }
}

/// How much of the path each sample stands for: half the gap to each neighbour.
fn weights(samples: &[Sample]) -> Vec<f64> {
    let n = samples.len();
    if n == 1 {
        return vec![1.0];
    }
    (0..n)
        .map(|i| {
            let prev = samples[i.saturating_sub(1)].along_m;
            let next = samples[(i + 1).min(n - 1)].along_m;
            (next - prev) / 2.0
        })
        .collect()
}

fn pct(samples: &[Sample], w: &[f64], f: impl Fn(&Sample) -> bool) -> f64 {
    let total: f64 = w.iter().sum();
    if total <= 0.0 {
        // A single point (or zero-length path): all or nothing.
        return if !samples.is_empty() && samples.iter().all(&f) { 100.0 } else { 0.0 };
    }
    // `+ 0.0` turns the -0.0 of an empty sum into 0.0.
    100.0 * samples.iter().zip(w).filter(|(s, _)| f(s)).map(|(_, w)| w).sum::<f64>() / total + 0.0
}

pub fn building_label(b: &Building) -> String {
    match (&b.name, b.kind.as_str()) {
        (Some(n), _) if !n.trim().is_empty() => n.clone(),
        (_, "" | "yes") => "a building".into(),
        (_, k) => format!("a {} building", k.replace('_', " ")),
    }
}

/// Groups neighbouring samples with the same problem into stretches,
/// worst first (blocked, then too close, then past the limits; longer first).
pub fn issues(samples: &[Sample], buildings: &[Building], lim: &Limits) -> Vec<Issue> {
    let same = |a: &Sample, b: &Sample| {
        a.status == b.status
            && (a.status != Status::Blocked || a.blocker == b.blocker)
            && (a.status != Status::TooClose
                || a.clearance.map(|c| c.building) == b.clearance.map(|c| c.building))
    };
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for i in 0..samples.len() {
        if samples[i].status == Status::Ok {
            continue;
        }
        match runs.last_mut() {
            Some((_, end)) if *end + 1 == i && same(&samples[*end], &samples[i]) => *end = i,
            _ => runs.push((i, i)),
        }
    }
    let rank = |st: Status| match st {
        Status::Blocked => 0,
        Status::TooClose => 1,
        Status::PastLimits => 2,
        Status::Ok => 3,
    };
    let mut out: Vec<Issue> = runs
        .into_iter()
        .map(|(a, b)| {
            let run = &samples[a..=b];
            let first = &run[0];
            let (worst, building, text) = match first.status {
                Status::Blocked => {
                    let w = run.iter().max_by(|x, y| x.slant_m.total_cmp(&y.slant_m)).unwrap();
                    let idx = first.blocker.unwrap();
                    let bl = &buildings[idx];
                    (w, Some(idx), format!("Out of sight behind {} ({:.0} m tall)", building_label(bl), bl.h))
                }
                Status::TooClose => {
                    let gap = |s: &Sample| s.clearance.map_or(f64::MAX, |c| c.distance_m);
                    let w = run.iter().min_by(|x, y| gap(x).total_cmp(&gap(y))).unwrap();
                    let c = w.clearance.unwrap();
                    let bl = &buildings[c.building];
                    let text = if c.distance_m < 0.05 {
                        format!("Flies into {}", building_label(bl))
                    } else {
                        format!(
                            "{:.1} m from {} ({:.1} m across, {:.1} m above or below; you want {:.0} m)",
                            c.distance_m,
                            building_label(bl),
                            c.horizontal_m,
                            c.vertical_m,
                            lim.min_clearance_m
                        )
                    };
                    (w, Some(c.building), text)
                }
                _ => {
                    let w = run.iter().max_by(|x, y| x.horizontal_m.total_cmp(&y.horizontal_m)).unwrap();
                    let hi = run.iter().map(|s| s.z).fold(0.0, f64::max);
                    let mut parts = Vec::new();
                    if run.iter().any(|s| s.past_distance) {
                        parts.push(format!("{:.0} m from you (your limit {:.0} m)", w.horizontal_m, lim.max_distance_m));
                    }
                    if run.iter().any(|s| s.past_height) {
                        parts.push(format!("{hi:.0} m high (your limit {:.0} m)", lim.max_height_m));
                    }
                    (w, None, parts.join(", "))
                }
            };
            Issue {
                status: first.status,
                from_m: first.along_m,
                to_m: run[run.len() - 1].along_m,
                building,
                x: worst.x,
                y: worst.y,
                z: worst.z,
                text,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        rank(a.status).cmp(&rank(b.status)).then((b.to_m - b.from_m).total_cmp(&(a.to_m - a.from_m)))
    });
    out.truncate(MAX_ISSUES);
    out
}

fn inside_building(buildings: &[Building], p: [f64; 3]) -> Option<usize> {
    buildings
        .iter()
        .position(|b| p[2] < b.h && p[2] >= b.min_h && geo::point_in_poly([p[0], p[1]], &b.poly))
}

fn local_path(proj: &Projection, wps: &[Waypoint]) -> Vec<[f64; 3]> {
    wps.iter()
        .map(|w| {
            let p = proj.to_local(w.lat, w.lon);
            [p[0], p[1], w.alt.max(0.0)]
        })
        .collect()
}

/// Full check of a flight path from one pilot position. `map_radius` is how
/// far around the projection origin buildings were loaded.
pub fn analyze(
    buildings: &[Building],
    proj: &Projection,
    pilot: Pilot,
    waypoints: &[Waypoint],
    limits: Limits,
    map_radius: f64,
) -> Report {
    let t0 = Instant::now();
    let lim = limits.sanitized();
    let scene = Scene::near(buildings, [0.0, 0.0], f64::INFINITY);
    let pp = proj.to_local(pilot.lat, pilot.lon);
    let eye = [pp[0], pp[1], pilot.eye.max(0.0)];
    let path = local_path(proj, waypoints);
    let samples: Vec<Sample> = sample_path(&path, STEP_M)
        .into_par_iter()
        .map(|(p, along, leg)| {
            let mut s = check(&scene, buildings, eye, p, &lim);
            s.along_m = along;
            s.leg = leg;
            s
        })
        .collect();
    let w = weights(&samples);
    let fold_max = |f: fn(&Sample) -> f64| samples.iter().map(f).fold(0.0, f64::max);
    let outside_map = samples.iter().filter(|s| s.x.hypot(s.y) > map_radius).count();
    Report {
        pilot: PilotOut {
            x: eye[0],
            y: eye[1],
            z: eye[2],
            lat: pilot.lat,
            lon: pilot.lon,
            inside: inside_building(buildings, eye),
        },
        waypoints: waypoints
            .iter()
            .zip(&path)
            .map(|(wp, p)| WaypointOut { lat: wp.lat, lon: wp.lon, alt: p[2], x: p[0], y: p[1] })
            .collect(),
        step_m: STEP_M,
        length_m: samples.last().map_or(0.0, |s| s.along_m),
        visible_pct: pct(&samples, &w, |s| s.visible),
        ok_pct: pct(&samples, &w, |s| s.status == Status::Ok),
        blocked_pct: pct(&samples, &w, |s| s.status == Status::Blocked),
        warn_pct: pct(&samples, &w, |s| matches!(s.status, Status::TooClose | Status::PastLimits)),
        max_horizontal_m: fold_max(|s| s.horizontal_m),
        max_slant_m: fold_max(|s| s.slant_m),
        max_alt_m: fold_max(|s| s.z),
        min_clearance_m: samples.iter().filter_map(|s| s.clearance.map(|c| c.distance_m)).reduce(f64::min),
        issues: issues(&samples, buildings, &lim),
        outside_map,
        samples,
        limits: lim,
        millis: t0.elapsed().as_millis(),
    }
}

/// One tested pilot position.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Spot {
    pub x: f64,
    pub y: f64,
    pub lat: f64,
    pub lon: f64,
    /// Share of the path in sight AND within the distance limit.
    pub score_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BestSpot {
    pub best: Spot,
    pub current: Spot,
    /// True when no tested spot beats the current one.
    pub stay: bool,
    /// Eye height every spot was tested at (the pilot's, unchanged).
    pub eye_m: f64,
    /// Every tested position, for a heatmap.
    pub tested: Vec<Spot>,
    pub grid_step_m: f64,
    pub millis: u128,
}

/// Tries a grid of pilot positions around the path (on open ground, not
/// inside buildings) and returns the one that keeps the most of the path in
/// sight and in range. Ties go to the spot closer to the current pilot.
pub fn best_pilot(
    buildings: &[Building],
    proj: &Projection,
    pilot: Pilot,
    waypoints: &[Waypoint],
    limits: Limits,
) -> Option<BestSpot> {
    let t0 = Instant::now();
    let lim = limits.sanitized();
    let path = local_path(proj, waypoints);
    if path.is_empty() {
        return None;
    }
    let scene = Scene::near(buildings, [0.0, 0.0], f64::INFINITY);
    // Test at most ~150 path points per candidate to keep this interactive.
    let all = sample_path(&path, STEP_M);
    let stride = all.len().div_ceil(150).max(1);
    let pts: Vec<[f64; 3]> = all.iter().step_by(stride).map(|s| s.0).collect();
    let bb = geo::bbox(&pts.iter().map(|p| [p[0], p[1]]).collect::<Vec<_>>());
    let (cx, cy) = ((bb[0] + bb[2]) / 2.0, (bb[1] + bb[3]) / 2.0);
    let half = ((bb[2] - bb[0]).max(bb[3] - bb[1]) / 2.0 + 60.0).clamp(80.0, 300.0);
    let n = 25usize;
    let step = 2.0 * half / (n - 1) as f64;
    let cur = proj.to_local(pilot.lat, pilot.lon);
    let eye_h = pilot.eye.max(0.0);

    let score = |x: f64, y: f64| -> f64 {
        let eye = [x, y, eye_h];
        let good = pts
            .iter()
            .filter(|p| (p[0] - x).hypot(p[1] - y) <= lim.max_distance_m)
            .filter(|p| !scene.segment_blocked(eye, **p))
            .count();
        100.0 * good as f64 / pts.len() as f64
    };
    let spot = |x: f64, y: f64, s: f64| {
        let (lat, lon) = proj.to_latlon([x, y]);
        Spot { x, y, lat, lon, score_pct: s }
    };

    let grid: Vec<P2> = (0..n)
        .flat_map(|i| (0..n).map(move |j| [cx - half + i as f64 * step, cy - half + j as f64 * step]))
        .filter(|p| inside_building(buildings, [p[0], p[1], eye_h]).is_none())
        .collect();
    let tested: Vec<Spot> = grid.par_iter().map(|p| spot(p[0], p[1], score(p[0], p[1]))).collect();
    let current = spot(cur[0], cur[1], score(cur[0], cur[1]));
    let d_cur = |s: &Spot| (s.x - cur[0]).hypot(s.y - cur[1]);
    let top = tested
        .iter()
        .copied()
        .max_by(|a, b| a.score_pct.total_cmp(&b.score_pct).then(d_cur(b).total_cmp(&d_cur(a))))?;
    // Only suggest a move if it actually helps.
    let stay = top.score_pct <= current.score_pct + 0.5;
    let best = if stay { current } else { top };
    Some(BestSpot { best, current, stay, eye_m: eye_h, tested, grid_step_m: step, millis: t0.elapsed().as_millis() })
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt()
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proj() -> Projection {
        Projection::new(47.92, 106.92)
    }

    fn wp(x: f64, y: f64, alt: f64) -> Waypoint {
        let (lat, lon) = proj().to_latlon([x, y]);
        Waypoint { lat, lon, alt }
    }

    fn pilot(x: f64, y: f64) -> Pilot {
        let (lat, lon) = proj().to_latlon([x, y]);
        Pilot { lat, lon, eye: 1.7 }
    }

    /// A 30 m tall, 100 m wide wall from y = -20 to y = -10.
    fn wall() -> Vec<Building> {
        vec![Building::new(1, vec![[-50.0, -20.0], [50.0, -20.0], [50.0, -10.0], [-50.0, -10.0]], 0.0, 30.0)]
    }

    fn run(b: &[Building], p: Pilot, wps: &[Waypoint], lim: Limits) -> Report {
        analyze(b, &proj(), p, wps, lim, 300.0)
    }

    #[test]
    fn samples_every_5_m_including_waypoints() {
        let s = sample_path(&[[0.0, 0.0, 10.0], [20.0, 0.0, 10.0], [20.0, 12.0, 10.0]], STEP_M);
        let along: Vec<f64> = s.iter().map(|x| x.1).collect();
        assert_eq!(along, vec![0.0, 5.0, 10.0, 15.0, 20.0, 24.0, 28.0, 32.0]);
        assert_eq!(s[4].0, [20.0, 0.0, 10.0], "second waypoint is a sample");
        assert_eq!(s.last().unwrap().0, [20.0, 12.0, 10.0]);
        assert!(s.windows(2).all(|w| w[1].1 - w[0].1 <= STEP_M + 1e-9));
        assert_eq!(s[5].2, 1, "samples on the second leg say so");
    }

    #[test]
    fn sampling_interpolates_height_and_handles_one_point() {
        let s = sample_path(&[[0.0, 0.0, 0.0], [0.0, 0.0, 20.0]], STEP_M);
        let z: Vec<f64> = s.iter().map(|x| x.0[2]).collect();
        assert_eq!(z, vec![0.0, 5.0, 10.0, 15.0, 20.0], "a vertical climb is sampled too");
        assert_eq!(sample_path(&[[1.0, 2.0, 3.0]], STEP_M).len(), 1);
        assert!(sample_path(&[], STEP_M).is_empty());
    }

    #[test]
    fn wall_blocks_low_flight_but_not_high() {
        let b = wall();
        let low = run(&b, pilot(0.0, 0.0), &[wp(-20.0, -60.0, 15.0), wp(20.0, -60.0, 15.0)], Limits::default());
        assert!(low.samples.iter().all(|s| s.status == Status::Blocked && s.blocker == Some(0)));
        assert_eq!(low.visible_pct, 0.0);
        assert!(low.issues[0].text.contains("30 m tall"), "{}", low.issues[0].text);

        let lim = Limits { max_height_m: 500.0, ..Default::default() };
        let high = run(&b, pilot(0.0, 0.0), &[wp(-20.0, -60.0, 200.0), wp(20.0, -60.0, 200.0)], lim);
        assert!(high.samples.iter().all(|s| s.visible), "the sight line clears the roof");
        assert!((high.visible_pct - 100.0).abs() < 1e-9);
    }

    #[test]
    fn half_hidden_path_is_about_half_in_sight() {
        let b = wall();
        // From 100 m north of the pilot to 100 m south, at 15 m: hidden once
        // it passes behind the wall (y < -10), so a bit over half is seen.
        let lim = Limits { min_clearance_m: 0.0, ..Default::default() };
        let r = run(&b, pilot(0.0, 0.0), &[wp(0.0, 100.0, 15.0), wp(0.0, -100.0, 15.0)], lim);
        assert!(r.visible_pct > 50.0 && r.visible_pct < 60.0, "{}", r.visible_pct);
        assert!((r.ok_pct + r.blocked_pct + r.warn_pct - 100.0).abs() < 1e-6);
        assert!((r.length_m - 200.0).abs() < 1e-9);
    }

    #[test]
    fn clearance_horizontal_and_vertical() {
        let b = wall();
        // 3 m north of the wall face, at 10 m: across 3, level with it.
        let c = nearest_building(&b, [0.0, -7.0, 10.0]).unwrap();
        assert!((c.horizontal_m - 3.0).abs() < 1e-9 && c.vertical_m == 0.0);
        // 4 m above the roof: across 0, vertical 4.
        let c = nearest_building(&b, [0.0, -15.0, 34.0]).unwrap();
        assert!(c.horizontal_m == 0.0 && (c.vertical_m - 4.0).abs() < 1e-9);
        // Diagonal: 3 m across and 4 m above → 5 m.
        let c = nearest_building(&b, [0.0, -7.0, 34.0]).unwrap();
        assert!((c.distance_m - 5.0).abs() < 1e-9);
        assert!(nearest_building(&[], [0.0, 0.0, 0.0]).is_none());
    }

    #[test]
    fn too_close_and_past_limits_are_orange() {
        let b = wall();
        let lim = Limits { max_distance_m: 100.0, max_height_m: 50.0, min_clearance_m: 10.0 };
        // In sight (pilot north), 3 m from the wall face.
        let r = run(&b, pilot(0.0, 20.0), &[wp(-10.0, -7.0, 10.0), wp(10.0, -7.0, 10.0)], lim);
        assert!(r.samples.iter().all(|s| s.status == Status::TooClose && s.visible));
        assert!(r.issues[0].text.contains("3.0 m from"), "{}", r.issues[0].text);
        // Far north, away from buildings: past distance, then height too.
        let r = run(&b, pilot(0.0, 0.0), &[wp(0.0, 150.0, 40.0), wp(0.0, 150.0, 70.0)], lim);
        assert!(r.samples.iter().all(|s| s.status == Status::PastLimits && s.past_distance));
        assert!(r.samples.last().unwrap().past_height && !r.samples[0].past_height);
        assert!(r.issues[0].text.contains("your limit 100 m"), "{}", r.issues[0].text);
    }

    #[test]
    fn blocked_beats_too_close_and_issues_are_grouped() {
        let b = wall();
        let r = run(&b, pilot(0.0, 0.0), &[wp(-30.0, -25.0, 10.0), wp(30.0, -25.0, 10.0)], Limits::default());
        assert!(r.samples.iter().all(|s| s.status == Status::Blocked && s.too_close), "behind the wall and 5 m from it");
        assert_eq!(r.issues.len(), 1, "one stretch, one blocker");
        assert!(r.issues[0].from_m == 0.0 && (r.issues[0].to_m - 60.0).abs() < 1e-6);
    }

    #[test]
    fn pilot_inside_a_building_is_flagged() {
        let b = wall();
        let r = run(&b, pilot(0.0, -15.0), &[wp(0.0, 50.0, 20.0)], Limits::default());
        assert_eq!(r.pilot.inside, Some(0));
        let on_roof = Pilot { eye: 31.7, ..pilot(0.0, -15.0) };
        assert_eq!(run(&b, on_roof, &[wp(0.0, 50.0, 20.0)], Limits::default()).pilot.inside, None);
    }

    #[test]
    fn samples_beyond_the_map_are_counted() {
        let r = run(&[], pilot(0.0, 0.0), &[wp(0.0, 0.0, 20.0), wp(0.0, 400.0, 20.0)], Limits::default());
        assert_eq!(r.outside_map, 20, "samples at 305..=400 m");
        assert!(r.min_clearance_m.is_none());
    }

    #[test]
    fn best_pilot_moves_out_from_behind_the_wall() {
        let b = wall();
        // Path north of the wall at 15 m; pilot hidden south of it.
        let wps = [wp(-40.0, 40.0, 15.0), wp(40.0, 40.0, 15.0)];
        let best = best_pilot(&b, &proj(), pilot(0.0, -60.0), &wps, Limits::default()).unwrap();
        assert!(best.current.score_pct < 5.0, "{}", best.current.score_pct);
        assert!(!best.stay && (best.best.score_pct - 100.0).abs() < 1e-9);
        assert!(best.best.y > -10.0, "best spot is north of the wall: {:?}", best.best);
        assert!(best.tested.iter().all(|s| !geo::point_in_poly([s.x, s.y], &b[0].poly)), "never inside a building");
        // Already perfect: stay put.
        let stay = best_pilot(&b, &proj(), pilot(0.0, 40.0), &wps, Limits::default()).unwrap();
        assert!(stay.stay);
        assert_eq!((stay.best.x, stay.best.y), (stay.current.x, stay.current.y));
    }

    #[test]
    fn limits_are_sanitized() {
        let l = Limits { max_distance_m: -5.0, max_height_m: f64::NAN, min_clearance_m: -1.0 }.sanitized();
        assert_eq!((l.max_distance_m, l.max_height_m, l.min_clearance_m), (1.0, 120.0, 0.0));
    }
}
