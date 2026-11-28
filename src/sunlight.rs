//! Window sunlight: hours of direct sun on a building's facade, floor by floor.
//!
//! A "window" is a point 0.3 m outside a wall, at window height on a floor,
//! with the wall's outward direction. Each 5-minute slot of a day is one of:
//! night, sun behind the wall, shaded by a building, or sun on the window.
//!
//! The pass/fail line uses the standard Korean courts apply to apartments
//! (일조권): on the winter solstice, at least 2 hours of continuous sun
//! between 09:00 and 15:00 solar time, or 4 hours in total between 08:00
//! and 16:00. Solar time here is UTC + longitude/15 (the equation of time,
//! about 2 minutes in late December, is ignored).

use crate::geo::{self, P2};
use crate::osm::{Building, HeightSource};
use crate::shade::{Scene, sky_samples};
use crate::sun;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashMap;

const SLOT_MIN: f64 = 5.0;
const SLOTS: usize = (24.0 * 60.0 / SLOT_MIN) as usize;
const YEAR: i32 = 2026;
/// Height of the window centre above its floor, metres.
const SILL: f64 = 1.5;
/// How far outside the wall the test point sits, metres.
const OFFSET: f64 = 0.3;
const DAYS: [f64; 12] = [31., 28., 31., 30., 31., 30., 31., 31., 30., 31., 30., 31.];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Slot {
    Night,
    Behind,
    Shaded,
    Sun,
}

#[derive(Debug, Clone, Copy)]
pub struct Window {
    pub o: [f64; 3],
    /// Horizontal outward unit normal of the wall (east, north).
    pub n: P2,
}

/// Sun direction and altitude for each 5-minute slot of a day, in solar time.
pub struct DaySun(Vec<([f64; 3], f64)>);

impl DaySun {
    pub fn new(lat: f64, lon: f64, month: u32, day: u32) -> Self {
        DaySun(
            (0..SLOTS)
                .map(|i| {
                    let solar_h = (i as f64 + 0.5) * SLOT_MIN / 60.0;
                    // Hours outside 0–24 just shift the Julian day, which is fine.
                    let jd = sun::julian_day(YEAR, month, day, solar_h - lon / 15.0);
                    let p = sun::position(jd, lat, lon);
                    (p.direction(), p.altitude)
                })
                .collect(),
        )
    }
}

fn faces(w: &Window, d: &[f64; 3]) -> bool {
    d[0] * w.n[0] + d[1] * w.n[1] > 0.0
}

pub fn slots(scene: &Scene, w: &Window, day: &DaySun) -> Vec<Slot> {
    day.0
        .iter()
        .map(|(d, alt)| {
            if *alt <= 0.0 {
                Slot::Night
            } else if !faces(w, d) {
                Slot::Behind
            } else if scene.blocked(w.o, *d) {
                Slot::Shaded
            } else {
                Slot::Sun
            }
        })
        .collect()
}

fn slot_range(from_h: f64, to_h: f64) -> std::ops::Range<usize> {
    let per_h = 60.0 / SLOT_MIN;
    (from_h * per_h) as usize..(to_h * per_h) as usize
}

fn hours(s: &[Slot]) -> f64 {
    s.iter().filter(|x| **x == Slot::Sun).count() as f64 * SLOT_MIN / 60.0
}

fn longest_run(s: &[Slot]) -> f64 {
    let (mut best, mut cur) = (0usize, 0usize);
    for x in s {
        cur = if *x == Slot::Sun { cur + 1 } else { 0 };
        best = best.max(cur);
    }
    best as f64 * SLOT_MIN / 60.0
}

#[derive(Debug, Clone, Serialize)]
pub struct WinterStats {
    /// Direct sun on the window over the whole winter-solstice day, hours.
    pub total_h: f64,
    /// Total sun between 08:00 and 16:00 solar time.
    pub total_8_16_h: f64,
    /// Longest unbroken sunny stretch between 09:00 and 15:00 solar time.
    pub continuous_9_15_h: f64,
    /// Meets the Korean court standard (2 h continuous 9–15 or 4 h total 8–16).
    pub passes: bool,
}

pub fn winter_stats(s: &[Slot]) -> WinterStats {
    let total_8_16_h = hours(&s[slot_range(8.0, 16.0)]);
    let continuous_9_15_h = longest_run(&s[slot_range(9.0, 15.0)]);
    WinterStats {
        total_h: hours(s),
        total_8_16_h,
        continuous_9_15_h,
        passes: continuous_9_15_h >= 2.0 || total_8_16_h >= 4.0,
    }
}

fn floor_layout(b: &Building) -> (u32, f64) {
    // Floors the user entered win over the 3 m rule, if they still fit the height.
    if let Some(f) = b.correction.as_ref().filter(|c| (c.height - b.h).abs() < 0.05).and_then(|c| c.floors) {
        let f = f.max(1);
        return (f, (b.h - b.min_h) / f as f64);
    }
    let floors = (((b.h - b.min_h) / 3.0).round() as u32).max(1);
    (floors, (b.h - b.min_h) / floors as f64)
}

/// Windows on every wall and floor of a building, about `spacing` metres apart.
/// Walls touching a neighbouring building (row houses, blocks) are skipped.
pub fn facade_windows(buildings: &[Building], idx: usize, spacing: f64) -> Vec<(Window, u32)> {
    let b = &buildings[idx];
    let ccw = geo::signed_area(&b.poly) > 0.0;
    let (floors, floor_h) = floor_layout(b);
    let n = b.poly.len();
    let mut out = Vec::new();
    for i in 0..n {
        let (a, c) = (b.poly[i], b.poly[(i + 1) % n]);
        let len = ((c[0] - a[0]).powi(2) + (c[1] - a[1]).powi(2)).sqrt();
        if len < 1.5 {
            continue;
        }
        let nrm = geo::outward_normal(a, c, ccw);
        let count = ((len / spacing).floor() as usize).max(1);
        for k in 0..count {
            let t = (k as f64 + 0.5) / count as f64;
            let p = [
                a[0] + t * (c[0] - a[0]) + nrm[0] * OFFSET,
                a[1] + t * (c[1] - a[1]) + nrm[1] * OFFSET,
            ];
            for f in 0..floors {
                let z = b.min_h + f as f64 * floor_h + SILL.min(floor_h * 0.5);
                let inside_neighbour = buildings.iter().enumerate().any(|(j, o)| {
                    j != idx
                        && z >= o.min_h
                        && z <= o.h
                        && p[0] >= o.bbox[0]
                        && p[0] <= o.bbox[2]
                        && p[1] >= o.bbox[1]
                        && p[1] <= o.bbox[3]
                        && geo::point_in_poly(p, &o.poly)
                });
                if !inside_neighbour {
                    out.push((Window { o: [p[0], p[1], z], n: nrm }, f + 1));
                }
            }
        }
    }
    out
}

#[derive(Debug, Serialize)]
pub struct FacadePoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub nx: f64,
    pub ny: f64,
    pub floor: u32,
    pub winter_h: f64,
    pub continuous_h: f64,
    pub equinox_h: f64,
    pub summer_h: f64,
    pub passes: bool,
}

#[derive(Debug, Serialize)]
pub struct FloorSummary {
    pub floor: u32,
    pub windows: usize,
    pub pass_pct: f64,
    pub mean_winter_h: f64,
}

#[derive(Debug, Serialize)]
pub struct FacadeReport {
    pub points: Vec<FacadePoint>,
    pub floors: Vec<FloorSummary>,
    pub floor_h: f64,
    pub pass_pct: f64,
    pub mean_winter_h: f64,
    pub spacing_m: f64,
    pub blockers: usize,
    /// Of those, how many have guessed heights (worth checking).
    pub blockers_guessed: usize,
    pub height_m: f64,
    pub height_source: HeightSource,
    pub millis: u128,
}

pub fn analyze_facade(buildings: &[Building], idx: usize, lat: f64, lon: f64) -> FacadeReport {
    let t0 = std::time::Instant::now();
    let b = &buildings[idx];
    let n = b.poly.len();
    let perimeter: f64 = (0..n)
        .map(|i| {
            let (a, c) = (b.poly[i], b.poly[(i + 1) % n]);
            ((c[0] - a[0]).powi(2) + (c[1] - a[1]).powi(2)).sqrt()
        })
        .sum();
    let (floors, floor_h) = floor_layout(b);
    // Keep it to ≤ ~6000 windows on very large buildings.
    let spacing = 2.5f64.max(perimeter * floors as f64 / 6000.0);
    let windows = facade_windows(buildings, idx, spacing);

    let centre = [(b.bbox[0] + b.bbox[2]) / 2.0, (b.bbox[1] + b.bbox[3]) / 2.0];
    let scene = Scene::for_roof(buildings, centre, b.min_h, 800.0);
    let winter = DaySun::new(lat, lon, 12, 21);
    let equinox = DaySun::new(lat, lon, 3, 20);
    let summer = DaySun::new(lat, lon, 6, 21);

    let points: Vec<FacadePoint> = windows
        .par_iter()
        .map(|(w, floor)| {
            let ws = winter_stats(&slots(&scene, w, &winter));
            FacadePoint {
                x: w.o[0],
                y: w.o[1],
                z: w.o[2],
                nx: w.n[0],
                ny: w.n[1],
                floor: *floor,
                winter_h: ws.total_h,
                continuous_h: ws.continuous_9_15_h,
                equinox_h: hours(&slots(&scene, w, &equinox)),
                summer_h: hours(&slots(&scene, w, &summer)),
                passes: ws.passes,
            }
        })
        .collect();

    let by_floor: Vec<FloorSummary> = (1..=floors)
        .filter_map(|f| {
            let on: Vec<&FacadePoint> = points.iter().filter(|p| p.floor == f).collect();
            let n = on.len() as f64;
            (!on.is_empty()).then(|| FloorSummary {
                floor: f,
                windows: on.len(),
                pass_pct: on.iter().filter(|p| p.passes).count() as f64 / n * 100.0,
                mean_winter_h: on.iter().map(|p| p.winter_h).sum::<f64>() / n,
            })
        })
        .collect();
    let n = points.len().max(1) as f64;
    FacadeReport {
        pass_pct: points.iter().filter(|p| p.passes).count() as f64 / n * 100.0,
        mean_winter_h: points.iter().map(|p| p.winter_h).sum::<f64>() / n,
        floors: by_floor,
        floor_h,
        spacing_m: spacing,
        blockers: scene.blocker_count(),
        blockers_guessed: scene.guessed_count(idx),
        height_m: b.h,
        height_source: b.height_source,
        millis: t0.elapsed().as_millis(),
        points,
    }
}

#[derive(Debug, Serialize)]
pub struct Blocker {
    pub index: usize,
    pub name: Option<String>,
    pub kind: String,
    pub height: f64,
    pub height_source: HeightSource,
    pub distance_m: f64,
    /// Hours of sun this building takes from the window over a year.
    pub hours_per_year: f64,
}

#[derive(Debug, Serialize)]
pub struct WindowReport {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Compass direction the window faces, degrees from north.
    pub facing_deg: f64,
    pub winter: WinterStats,
    /// Average daily direct-sun hours per month (15th of each month).
    pub monthly_h: [f64; 12],
    pub sun_hours_per_year: f64,
    /// 288 slots (5 min each, solar time from 00:00) on the winter solstice.
    pub winter_timeline: Vec<Slot>,
    /// Share of the sky in front of the window not hidden by buildings.
    pub sky_view_pct: f64,
    pub blockers: Vec<Blocker>,
    /// Height of the building the window is on, and where it came from.
    pub height_m: Option<f64>,
    pub height_source: Option<HeightSource>,
}

/// `owner` is the index of the building the window is on, if it is one of `buildings`.
pub fn analyze_window(buildings: &[Building], owner: Option<usize>, w: Window, lat: f64, lon: f64) -> WindowReport {
    let scene = Scene::for_roof(buildings, [w.o[0], w.o[1]], w.o[2], 800.0);
    let winter_timeline = slots(&scene, &w, &DaySun::new(lat, lon, 12, 21));

    // Monthly sun hours, and which buildings take the sun (hours over a year).
    let mut monthly_h = [0.0; 12];
    let mut stolen: HashMap<usize, f64> = HashMap::new();
    for m in 0..12 {
        let day = DaySun::new(lat, lon, m as u32 + 1, 15);
        for (d, alt) in &day.0 {
            if *alt <= 0.0 || !faces(&w, d) {
                continue;
            }
            match scene.first_blocker(w.o, *d) {
                None => monthly_h[m] += SLOT_MIN / 60.0,
                Some(i) => *stolen.entry(i).or_default() += SLOT_MIN / 60.0 * DAYS[m],
            }
        }
    }

    // Sky in front of the window: sample the hemisphere, keep the half facing out.
    let sky: Vec<[f64; 3]> = sky_samples(400).into_iter().filter(|d| faces(&w, d)).collect();
    let open = sky.iter().filter(|d| !scene.blocked(w.o, **d)).count();

    let mut blockers: Vec<Blocker> = stolen
        .into_iter()
        .map(|(i, h)| {
            let b = &buildings[i];
            Blocker {
                index: i,
                name: b.name.clone(),
                kind: b.kind.clone(),
                height: b.h,
                height_source: b.height_source,
                distance_m: geo::dist_to_edge([w.o[0], w.o[1]], &b.poly),
                hours_per_year: h,
            }
        })
        .collect();
    blockers.sort_by(|a, b| b.hours_per_year.total_cmp(&a.hours_per_year));
    blockers.truncate(5);

    WindowReport {
        x: w.o[0],
        y: w.o[1],
        z: w.o[2],
        facing_deg: w.n[0].atan2(w.n[1]).to_degrees().rem_euclid(360.0),
        winter: winter_stats(&winter_timeline),
        sun_hours_per_year: monthly_h.iter().zip(DAYS).map(|(h, d)| h * d).sum(),
        monthly_h,
        winter_timeline,
        sky_view_pct: if sky.is_empty() { 0.0 } else { open as f64 / sky.len() as f64 * 100.0 },
        blockers,
        height_m: owner.map(|i| buildings[i].h),
        height_source: owner.map(|i| buildings[i].height_source),
    }
}

/// Window on building `idx` nearest to a clicked point, snapped to its floor.
pub fn window_at(b: &Building, p: P2, z: f64) -> Window {
    let ccw = geo::signed_area(&b.poly) > 0.0;
    let n = b.poly.len();
    let (i, _) = (0..n)
        .map(|i| (i, geo::dist_to_segment(p, b.poly[i], b.poly[(i + 1) % n])))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    let (a, c) = (b.poly[i], b.poly[(i + 1) % n]);
    let nrm = geo::outward_normal(a, c, ccw);
    // Project the click onto the wall, then step outside it.
    let (dx, dy) = (c[0] - a[0], c[1] - a[1]);
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy)).clamp(0.02, 0.98);
    let (floors, floor_h) = floor_layout(b);
    let f = (((z - b.min_h) / floor_h).floor() as u32).min(floors - 1);
    let wz = b.min_h + f as f64 * floor_h + SILL.min(floor_h * 0.5);
    Window { o: [a[0] + t * dx + nrm[0] * OFFSET, a[1] + t * dy + nrm[1] * OFFSET, wz], n: nrm }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UB: (f64, f64) = (47.92, 106.92);

    fn rect(x0: f64, y0: f64, x1: f64, y1: f64, h: f64) -> Building {
        Building::new(0, vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]], 0.0, h)
    }

    fn win(n: P2, z: f64) -> Window {
        Window { o: [0.0, 0.0, z], n }
    }

    #[test]
    fn open_south_window_gets_winter_sun() {
        let r = analyze_window(&[], None, win([0.0, -1.0], 4.5), UB.0, UB.1);
        // Dec 21 at 48°N: ~8.3 h of daylight, all of it in the southern half of the sky.
        assert!(r.winter.total_h > 7.5 && r.winter.total_h < 9.0, "{:?}", r.winter);
        assert!(r.winter.passes);
        assert!(r.sky_view_pct > 99.0);
    }

    #[test]
    fn north_window_gets_no_winter_sun() {
        let r = analyze_window(&[], None, win([0.0, 1.0], 4.5), UB.0, UB.1);
        assert_eq!(r.winter.total_h, 0.0);
        assert!(!r.winter.passes);
        // ...but it does get early-morning and evening sun in summer.
        assert!(r.monthly_h[5] > 2.0, "{:?}", r.monthly_h);
    }

    #[test]
    fn tower_to_the_south_blocks_low_floor() {
        let tower = vec![rect(-40.0, -45.0, 40.0, -25.0, 50.0)];
        let low = analyze_window(&tower, None, win([0.0, -1.0], 1.5), UB.0, UB.1);
        assert!(!low.winter.passes, "{:?}", low.winter);
        assert_eq!(low.blockers.first().map(|b| b.index), Some(0));
        assert!(low.sky_view_pct < 90.0);
    }

    #[test]
    fn facade_skips_shared_walls() {
        // Two blocks touching along x = 10: the shared wall gets no windows.
        let bs = vec![rect(0.0, 0.0, 10.0, 10.0, 6.0), rect(10.0, 0.0, 20.0, 10.0, 6.0)];
        let ws = facade_windows(&bs, 0, 2.5);
        assert!(ws.iter().all(|(w, _)| w.n[0] < 0.5), "east wall should be skipped");
        assert!(ws.iter().any(|(w, _)| w.n[1] < -0.5));
        assert!(ws.iter().all(|(_, f)| *f == 1 || *f == 2));
    }

    #[test]
    fn facade_report_runs() {
        // An 18 m block 20 m south: the top floor (13.5 m) sees over it at
        // noon in winter (sun ≈ 18.7°), the ground floor never does.
        let bs = vec![rect(0.0, 0.0, 30.0, 12.0, 15.0), rect(-10.0, -40.0, 40.0, -20.0, 18.0)];
        let r = analyze_facade(&bs, 0, UB.0, UB.1);
        assert_eq!(r.floors.len(), 5);
        assert!(
            r.floors[4].mean_winter_h > r.floors[0].mean_winter_h,
            "{:?}",
            r.floors.iter().map(|f| f.mean_winter_h).collect::<Vec<_>>()
        );
    }

    #[test]
    fn saved_floors_set_the_floor_count() {
        use crate::heights::{Correction, set};
        let mut b = rect(0.0, 0.0, 20.0, 10.0, 9.0);
        assert_eq!(floor_layout(&b).0, 3);
        // The user says it is 4 floors of 4.5 m (an old Soviet-era block).
        let c = Correction { height: 18.0, date: String::new(), source: "user".into(), floors: Some(4), note: None };
        set(&mut b, Some(&c));
        assert_eq!(floor_layout(&b), (4, 4.5));
        assert_eq!(b.height_source, HeightSource::Corrected);
        // A later one-off override that changes the height falls back to 3 m floors.
        b.override_height(30.0);
        assert_eq!(floor_layout(&b).0, 10);
    }

    #[test]
    fn reports_carry_height_source() {
        let mut tower = rect(-10.0, -40.0, 40.0, -20.0, 50.0);
        tower.height_source = HeightSource::Guessed;
        let bs = vec![rect(0.0, 0.0, 30.0, 12.0, 15.0), tower];
        let f = analyze_facade(&bs, 0, UB.0, UB.1);
        assert_eq!((f.height_m, f.height_source, f.blockers_guessed), (15.0, HeightSource::Map, 1));
        let w = window_at(&bs[0], [15.0, 0.0], 1.5); // ground floor, middle of the south wall
        let w = analyze_window(&bs, Some(0), w, UB.0, UB.1);
        assert_eq!(w.height_source, Some(HeightSource::Map));
        assert_eq!(w.blockers[0].height_source, HeightSource::Guessed);
    }

    #[test]
    fn click_snaps_to_wall_and_floor() {
        let b = rect(0.0, 0.0, 20.0, 10.0, 15.0);
        let w = window_at(&b, [5.0, 0.2], 7.0); // near the south wall, 3rd floor
        assert!((w.n[1] + 1.0).abs() < 1e-9);
        assert!((w.o[1] + OFFSET).abs() < 1e-9);
        assert!((w.o[2] - 7.5).abs() < 1e-9);
    }
}
