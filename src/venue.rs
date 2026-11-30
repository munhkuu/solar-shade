//! Event planner: which spots in an outdoor audience can see the stage and
//! read the screens, and where one more screen would help most.
//!
//! Everything that blocks a view is a vertical prism, the same as a
//! building: real buildings from OpenStreetMap, obstacles drawn by the user
//! (tents as boxes, light towers and trees as cylinders) and the screen
//! panels themselves.
//!
//! Screen rules (rules of thumb, named in the UI):
//! - 4-6-8 rule: general video stays readable up to 8× the image height.
//! - LED pixel pitch: closest comfortable distance ≈ 1 m per mm of pitch.
//! - Viewers must be within `max_angle` of the screen's axis (default 60°).
//!
//! Not modelled: people blocking each other, ground slope, sound.

use crate::geo::{self, P2};
use crate::osm::Building;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

/// Distance in front of a screen's face where its target point sits, metres.
/// Keeps the sight line from clipping the screen's own panel.
const FACE_OFFSET: f64 = 0.3;
const PANEL_DEPTH: f64 = 0.3;
/// Viewers face the stage; screens further than this from that direction don't count.
const MAX_TURN: f64 = 60.0;

fn d_deck() -> f64 {
    1.5
}
fn d_pitch() -> f64 {
    4.0
}

/// A rectangular stage. `facing` is the compass direction the audience side
/// faces, degrees from north.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Stage {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub depth: f64,
    pub facing: f64,
    #[serde(default = "d_deck")]
    pub deck_h: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Screen {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    /// Image height, metres.
    pub height: f64,
    /// Height of the screen's bottom edge above ground, metres.
    pub bottom: f64,
    /// Compass direction the screen faces, degrees from north.
    pub facing: f64,
    /// LED pixel pitch, mm.
    #[serde(default = "d_pitch")]
    pub pitch_mm: f64,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Obstacle {
    /// Tents, trucks, mixing desks. `rot` is degrees clockwise from north.
    Box {
        x: f64,
        y: f64,
        w: f64,
        d: f64,
        h: f64,
        #[serde(default)]
        rot: f64,
    },
    /// Light towers, poles, trees.
    Cyl { x: f64, y: f64, r: f64, h: f64 },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub eye_h: f64,
    pub cell: f64,
    /// Beyond this distance performers are too small to enjoy without a screen.
    pub stage_reach: f64,
    /// Share of the stage's 9 sample points that must be visible.
    pub min_stage_share: f64,
    pub max_angle: f64,
    /// For the capacity estimate.
    pub people_per_m2: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self { eye_h: 1.6, cell: 1.0, stage_reach: 60.0, min_stage_share: 0.5, max_angle: 60.0, people_per_m2: 2.0 }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Plan {
    pub stage: Stage,
    #[serde(default)]
    pub screens: Vec<Screen>,
    pub audience: Vec<P2>,
    #[serde(default)]
    pub obstacles: Vec<Obstacle>,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub suggest: bool,
}

fn unit(deg: f64) -> P2 {
    let r = deg.to_radians();
    [r.sin(), r.cos()]
}

/// Corners of a rectangle centred at (x, y) with `w` across and `d` along `facing`.
fn rect(x: f64, y: f64, w: f64, d: f64, facing: f64) -> Vec<P2> {
    let f = unit(facing);
    let s = [f[1], -f[0]]; // to the right of `facing`
    let (hw, hd) = (w / 2.0, d / 2.0);
    [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
        .iter()
        .map(|(a, b)| [x + a * hw * s[0] + b * hd * f[0], y + a * hw * s[1] + b * hd * f[1]])
        .collect()
}

pub fn stage_poly(s: &Stage) -> Vec<P2> {
    rect(s.x, s.y, s.width, s.depth, s.facing)
}

/// 9 points where performers stand (3 × 3 over the deck), 1 m above it.
pub fn stage_points(s: &Stage) -> Vec<[f64; 3]> {
    let f = unit(s.facing);
    let r = [f[1], -f[0]];
    let mut pts = Vec::with_capacity(9);
    for a in [-1.0 / 3.0, 0.0, 1.0 / 3.0] {
        for b in [-1.0 / 3.0, 0.0, 1.0 / 3.0] {
            pts.push([
                s.x + a * s.width * r[0] + b * s.depth * f[0],
                s.y + a * s.width * r[1] + b * s.depth * f[1],
                s.deck_h + 1.0,
            ]);
        }
    }
    pts
}

fn screen_target(s: &Screen) -> [f64; 3] {
    let n = unit(s.facing);
    [s.x + n[0] * FACE_OFFSET, s.y + n[1] * FACE_OFFSET, s.bottom + s.height / 2.0]
}

fn screen_panel(s: &Screen) -> Building {
    Building::new(-1, rect(s.x, s.y, s.width, PANEL_DEPTH, s.facing), s.bottom, s.bottom + s.height)
}

fn obstacle_prism(o: &Obstacle) -> Building {
    match *o {
        Obstacle::Box { x, y, w, d, h, rot } => Building::new(-2, rect(x, y, w, d, rot), 0.0, h),
        Obstacle::Cyl { x, y, r, h } => {
            let poly = (0..12)
                .map(|i| {
                    let a = i as f64 * std::f64::consts::TAU / 12.0;
                    [x + r * a.cos(), y + r * a.sin()]
                })
                .collect();
            Building::new(-3, poly, 0.0, h)
        }
    }
}

/// True if the straight segment a→b passes through any solid. Works in any
/// direction: the segment is clipped to each solid's height band, leaving a
/// 2D segment to test against its footprint.
pub fn segment_blocked(solids: &[Building], a: [f64; 3], b: [f64; 3]) -> bool {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    solids.iter().any(|s| {
        let (t0, t1) = if d[2].abs() < 1e-12 {
            if a[2] < s.min_h || a[2] > s.h {
                return false;
            }
            (0.0, 1.0)
        } else {
            let (ta, tb) = ((s.min_h - a[2]) / d[2], (s.h - a[2]) / d[2]);
            let (t0, t1) = (ta.min(tb).max(0.0), ta.max(tb).min(1.0));
            if t0 > t1 {
                return false;
            }
            (t0, t1)
        };
        let p = [a[0] + t0 * d[0], a[1] + t0 * d[1]];
        let q = [a[0] + t1 * d[0], a[1] + t1 * d[1]];
        let bb = s.bbox;
        if p[0].max(q[0]) < bb[0] || p[0].min(q[0]) > bb[2] || p[1].max(q[1]) < bb[1] || p[1].min(q[1]) > bb[3] {
            return false;
        }
        geo::segment_hits_poly(p, q, &s.poly)
    })
}

/// How a screen looks from one spot.
struct ScreenView {
    visible: bool,
    readable: bool,
    dist: f64,
}

/// `look`: where the viewer faces (the stage). A screen more than
/// `MAX_TURN` degrees away from that direction is behind or beside them and
/// doesn't count as readable.
fn view_screen(solids: &[Building], eye: [f64; 3], s: &Screen, max_angle: f64, look: Option<P2>) -> ScreenView {
    let c = screen_target(s);
    let n = unit(s.facing);
    let (vx, vy) = (eye[0] - c[0], eye[1] - c[1]);
    let horiz = (vx * vx + vy * vy).sqrt().max(1e-9);
    let dist = (vx * vx + vy * vy + (eye[2] - c[2]).powi(2)).sqrt();
    let cos = (vx * n[0] + vy * n[1]) / horiz;
    let visible = cos > 0.0 && !segment_blocked(solids, eye, c);
    let readable = visible
        && cos >= max_angle.to_radians().cos()
        && dist <= 8.0 * s.height
        && dist >= s.pitch_mm // ≈ 1 m per mm of pitch
        && look.is_none_or(|l| {
            let (lx, ly) = (l[0] - eye[0], l[1] - eye[1]);
            let (sx, sy) = (c[0] - eye[0], c[1] - eye[1]);
            let norm = (lx.hypot(ly) * sx.hypot(sy)).max(1e-9);
            (lx * sx + ly * sy) / norm >= MAX_TURN.to_radians().cos()
        });
    ScreenView { visible, readable, dist }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Quality {
    /// Can't see the stage well and can't read a screen.
    Poor,
    /// Relies on a screen.
    Screen,
    /// Sees the stage well (within reach).
    Good,
}

#[derive(Debug, Serialize)]
pub struct Cell {
    pub x: f64,
    pub y: f64,
    pub q: Quality,
    /// Share of the stage sample points visible (0–1).
    pub stage: f64,
    pub stage_dist: f64,
    /// Index of the nearest readable screen, if any.
    pub screen: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct Suggestion {
    pub screen: Screen,
    /// Poor spots this screen would turn readable.
    pub fixes: usize,
    pub fixes_pct: f64,
}

#[derive(Debug, Serialize)]
pub struct ScreenStat {
    pub readable_pct: f64,
    pub visible_pct: f64,
}

#[derive(Debug, Serialize)]
pub struct VenueReport {
    pub cells: Vec<Cell>,
    pub cell_m: f64,
    pub audience_m2: f64,
    pub capacity: u32,
    pub good_pct: f64,
    pub screen_pct: f64,
    pub poor_pct: f64,
    pub screens: Vec<ScreenStat>,
    pub suggestion: Option<Suggestion>,
    pub solids: usize,
    pub millis: u128,
}

/// Buildings near the venue plus every drawn obstacle and screen panel.
fn solids_for(buildings: &[Building], plan: &Plan) -> Vec<Building> {
    let mut pts: Vec<P2> = plan.audience.clone();
    pts.extend(stage_poly(&plan.stage));
    pts.extend(plan.screens.iter().map(|s| [s.x, s.y]));
    let bb = geo::bbox(&pts);
    let m = 5.0;
    let mut solids: Vec<Building> = buildings
        .iter()
        .filter(|b| b.bbox[2] >= bb[0] - m && b.bbox[0] <= bb[2] + m && b.bbox[3] >= bb[1] - m && b.bbox[1] <= bb[3] + m)
        .cloned()
        .collect();
    solids.extend(plan.obstacles.iter().map(obstacle_prism));
    solids.extend(plan.screens.iter().map(screen_panel));
    solids
}

fn audience_grid(plan: &Plan, solids: &[Building], cell: f64) -> Vec<P2> {
    let poly = &plan.audience;
    let bb = geo::bbox(poly);
    let eye = plan.settings.eye_h;
    let stage = stage_poly(&plan.stage);
    let inside_solid = |p: P2| {
        solids.iter().any(|s| {
            eye >= s.min_h
                && eye <= s.h
                && p[0] >= s.bbox[0]
                && p[0] <= s.bbox[2]
                && p[1] >= s.bbox[1]
                && p[1] <= s.bbox[3]
                && geo::point_in_poly(p, &s.poly)
        })
    };
    let mut out = Vec::new();
    let mut y = bb[1] + cell / 2.0;
    while y < bb[3] {
        let mut x = bb[0] + cell / 2.0;
        while x < bb[2] {
            let p = [x, y];
            if geo::point_in_poly(p, poly) && !geo::point_in_poly(p, &stage) && !inside_solid(p) {
                out.push(p);
            }
            x += cell;
        }
        y += cell;
    }
    out
}

pub fn analyze(buildings: &[Building], plan: &Plan) -> VenueReport {
    let t0 = std::time::Instant::now();
    let set = &plan.settings;
    // Huge areas: coarsen the grid to stay under ~20k spots.
    let cell_m = set.cell.clamp(0.5, 5.0).max((geo::area(&plan.audience) / 20_000.0).sqrt());
    let solids = solids_for(buildings, plan);
    let spots = audience_grid(plan, &solids, cell_m);
    let stage_pts = stage_points(&plan.stage);
    let stage_outline = stage_poly(&plan.stage);
    let eye_h = set.eye_h;
    let look = Some([plan.stage.x, plan.stage.y]);

    let cells: Vec<Cell> = spots
        .par_iter()
        .map(|p| {
            let eye = [p[0], p[1], eye_h];
            let seen = stage_pts.iter().filter(|t| !segment_blocked(&solids, eye, **t)).count();
            let stage_share = seen as f64 / stage_pts.len() as f64;
            let stage_dist = geo::dist_to_edge(*p, &stage_outline);
            let screen = plan
                .screens
                .iter()
                .enumerate()
                .map(|(i, s)| (i, view_screen(&solids, eye, s, set.max_angle, look)))
                .filter(|(_, v)| v.readable)
                .min_by(|a, b| a.1.dist.total_cmp(&b.1.dist))
                .map(|(i, _)| i);
            let q = if stage_share >= set.min_stage_share && stage_dist <= set.stage_reach {
                Quality::Good
            } else if screen.is_some() {
                Quality::Screen
            } else {
                Quality::Poor
            };
            Cell { x: p[0], y: p[1], q, stage: stage_share, stage_dist, screen }
        })
        .collect();

    let n = cells.len().max(1) as f64;
    let pct = |q: Quality| cells.iter().filter(|c| c.q == q).count() as f64 / n * 100.0;
    let screens = plan
        .screens
        .iter()
        .map(|s| {
            let views: Vec<ScreenView> =
                spots.par_iter().map(|p| view_screen(&solids, [p[0], p[1], eye_h], s, set.max_angle, look)).collect();
            ScreenStat {
                readable_pct: views.iter().filter(|v| v.readable).count() as f64 / n * 100.0,
                visible_pct: views.iter().filter(|v| v.visible).count() as f64 / n * 100.0,
            }
        })
        .collect();
    let suggestion = if plan.suggest { suggest_screen(plan, &solids, &cells, eye_h) } else { None };
    let audience_m2 = cells.len() as f64 * cell_m * cell_m;

    VenueReport {
        good_pct: pct(Quality::Good),
        screen_pct: pct(Quality::Screen),
        poor_pct: pct(Quality::Poor),
        capacity: (audience_m2 * set.people_per_m2).floor() as u32,
        audience_m2,
        cell_m,
        screens,
        suggestion,
        solids: solids.len(),
        millis: t0.elapsed().as_millis(),
        cells,
    }
}

/// Tries screen spots around the edge of the audience (every 5 m, just
/// outside it) and on delay towers inside it (every 12 m), each facing the
/// middle of the crowd, and returns the one that fixes the most poor spots.
fn suggest_screen(plan: &Plan, solids: &[Building], cells: &[Cell], eye_h: f64) -> Option<Suggestion> {
    let poor: Vec<P2> = cells.iter().filter(|c| c.q == Quality::Poor).map(|c| [c.x, c.y]).collect();
    if poor.is_empty() {
        return None;
    }
    let poly = &plan.audience;
    let n = poly.len();
    let cx = poly.iter().map(|p| p[0]).sum::<f64>() / n as f64;
    let cy = poly.iter().map(|p| p[1]).sum::<f64>() / n as f64;
    let ccw = geo::signed_area(poly) > 0.0;
    let (w, h, bottom, pitch) =
        plan.screens.first().map(|s| (s.width, s.height, s.bottom, s.pitch_mm)).unwrap_or((6.0, 3.5, 3.0, 4.0));

    let mut spots: Vec<P2> = Vec::new();
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        let out = geo::outward_normal(a, b, ccw);
        let steps = (len / 5.0).floor().max(1.0) as usize;
        for k in 0..steps {
            let t = (k as f64 + 0.5) / steps as f64;
            spots.push([a[0] + t * (b[0] - a[0]) + out[0], a[1] + t * (b[1] - a[1]) + out[1]]);
        }
    }
    let bb = geo::bbox(poly);
    let mut y = bb[1] + 6.0;
    while y < bb[3] {
        let mut x = bb[0] + 6.0;
        while x < bb[2] {
            if geo::point_in_poly([x, y], poly) {
                spots.push([x, y]);
            }
            x += 12.0;
        }
        y += 12.0;
    }

    let max_angle = plan.settings.max_angle;
    spots
        .par_iter()
        .filter_map(|p| {
            let (dx, dy) = (cx - p[0], cy - p[1]);
            if dx.hypot(dy) < 1.0 {
                return None; // right at the centre: no sensible facing
            }
            let facing = dx.atan2(dy).to_degrees().rem_euclid(360.0);
            let s = Screen { x: p[0], y: p[1], width: w, height: h, bottom, facing, pitch_mm: pitch };
            let fixes =
                poor.iter().filter(|q| view_screen(solids, [q[0], q[1], eye_h], &s, max_angle, Some([plan.stage.x, plan.stage.y])).readable).count();
            Some((s, fixes))
        })
        .max_by_key(|(_, f)| *f)
        .filter(|(_, f)| *f > 0)
        .map(|(screen, fixes)| Suggestion { screen, fixes, fixes_pct: fixes as f64 / cells.len().max(1) as f64 * 100.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<P2> {
        vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
    }

    /// Stage at the north end facing south; audience 40 × 40 m south of it.
    fn plan() -> Plan {
        Plan {
            stage: Stage { x: 0.0, y: 10.0, width: 12.0, depth: 8.0, facing: 180.0, deck_h: 1.5 },
            screens: vec![],
            audience: square(-20.0, -40.0, 20.0, 0.0),
            obstacles: vec![],
            settings: Settings::default(),
            suggest: false,
        }
    }

    #[test]
    fn segment_test_any_direction() {
        let wall = vec![Building::new(1, square(-1.0, 4.0, 1.0, 6.0), 0.0, 5.0)];
        assert!(segment_blocked(&wall, [0.0, 0.0, 1.6], [0.0, 10.0, 1.6])); // level
        assert!(segment_blocked(&wall, [0.0, 0.0, 8.0], [0.0, 10.0, 0.5])); // downward
        assert!(!segment_blocked(&wall, [0.0, 0.0, 6.0], [0.0, 10.0, 7.0])); // above it
        assert!(!segment_blocked(&wall, [3.0, 0.0, 1.6], [3.0, 10.0, 1.6])); // beside it
    }

    #[test]
    fn open_field_sees_the_stage() {
        let r = analyze(&[], &plan());
        assert_eq!(r.good_pct, 100.0);
        assert!((r.audience_m2 - 1600.0).abs() < 1.0);
        assert_eq!(r.capacity, 3200);
    }

    #[test]
    fn tent_blocks_the_spots_behind_it() {
        let mut p = plan();
        p.obstacles.push(Obstacle::Box { x: 0.0, y: -10.0, w: 20.0, d: 4.0, h: 4.0, rot: 0.0 });
        let r = analyze(&[], &p);
        let behind = r.cells.iter().find(|c| c.x.abs() < 1.0 && (c.y + 16.0).abs() < 1.0).unwrap();
        assert!(behind.stage < 0.5, "{behind:?}");
        // Spots inside the tent are not counted as audience.
        assert!(r.cells.iter().all(|c| !(c.x.abs() < 9.0 && (c.y + 10.0).abs() < 1.5)));
    }

    #[test]
    fn far_spots_need_a_screen() {
        let mut p = plan();
        p.settings.stage_reach = 20.0;
        let r = analyze(&[], &p);
        assert!(r.poor_pct > 30.0, "{}", r.poor_pct);
        p.screens.push(Screen { x: 0.0, y: 2.0, width: 8.0, height: 4.5, bottom: 4.0, facing: 180.0, pitch_mm: 4.0 });
        let with = analyze(&[], &p);
        assert!(with.poor_pct < r.poor_pct);
        assert!(with.screens[0].readable_pct > 0.0);
    }

    #[test]
    fn screen_rules() {
        let s = Screen { x: 0.0, y: 0.0, width: 8.0, height: 4.0, bottom: 3.0, facing: 180.0, pitch_mm: 4.0 };
        let v = |x: f64, y: f64| view_screen(&[], [x, y, 1.6], &s, 60.0, None);
        assert!(v(0.0, -20.0).readable); // 20 m, straight on
        assert!(!v(0.0, -40.0).readable); // beyond 8 × 4 m
        assert!(!v(0.0, -2.0).readable); // closer than 4 m (4 mm pitch)
        assert!(!v(0.0, 20.0).visible); // behind it
        assert!(!v(-20.0, -5.0).readable); // ~76° off axis
    }

    #[test]
    fn screen_behind_the_viewer_does_not_count() {
        let s = Screen { x: 0.0, y: -30.0, width: 8.0, height: 4.0, bottom: 3.0, facing: 0.0, pitch_mm: 4.0 };
        // Viewer at y = -20 faces the stage at y = +10; the screen is behind them.
        let v = view_screen(&[], [0.0, -20.0, 1.6], &s, 60.0, Some([0.0, 10.0]));
        assert!(v.visible && !v.readable);
        // Without a stage to face, the same screen would be readable.
        assert!(view_screen(&[], [0.0, -20.0, 1.6], &s, 60.0, None).readable);
    }

    #[test]
    fn suggestion_fixes_poor_spots() {
        let mut p = plan();
        p.settings.stage_reach = 15.0;
        p.suggest = true;
        let r = analyze(&[], &p);
        let s = r.suggestion.expect("should suggest a screen");
        assert!(s.fixes > 0);
        // Check the claim: adding it really does fix about that many poor spots.
        p.screens.push(s.screen.clone());
        p.suggest = false;
        let after = analyze(&[], &p);
        let poor_before = r.cells.iter().filter(|c| c.q == Quality::Poor).count();
        let poor_after = after.cells.iter().filter(|c| c.q == Quality::Poor).count();
        // The new panel itself can block or remove a few spots; allow a margin.
        assert!(
            poor_before.saturating_sub(poor_after) >= s.fixes * 9 / 10,
            "{poor_before} → {poor_after}, claimed {}",
            s.fixes
        );
    }
}
