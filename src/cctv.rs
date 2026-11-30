//! CCTV planner: what a set of cameras can see on the ground, and how sharply.
//!
//! A camera is a pinhole with a 16:9 sensor. A ground cell counts as seen by a
//! camera when the point at target height (1.6 m, face height, by default) is
//! inside the camera's frame and range, and the straight line from the lens to
//! it does not pass through a building ([`Scene::segment_blocked`]).
//!
//! Pixel density follows EN 62676-4: pixels across one metre of scene at the
//! target. For a pinhole that is `focal_px / depth`, where depth is the
//! distance along the optical axis and `focal_px = res_w / (2 tan(hfov/2))`.
//! The DORI levels are detect 25, observe 62, recognise 125 and identify 250 px/m.
//! A cell is "covered" when at least one camera sees it at detect level or
//! better; everything else inside the area is a blind spot.

use crate::geo::{self, P2};
use crate::osm::Building;
use crate::shade::Scene;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Ground grid spacing, metres.
pub const CELL: f64 = 0.5;
/// With no drawn area, cells within this distance of any camera are checked.
pub const DEFAULT_RADIUS: f64 = 100.0;
/// Height of the checked point above the ground: a standing person's face.
pub const DEFAULT_TARGET_H: f64 = 1.6;
/// Above this many cells the grid gets coarser, to keep a request under a second.
const MAX_CELLS: usize = 800_000;
/// Wall cameras sit this far out from the wall.
const WALL_OFFSET: f64 = 0.3;
/// Sensor height / width (16:9 video).
const ASPECT: f64 = 9.0 / 16.0;
/// Active width of a typical 1/2.8" 1080p sensor (Sony IMX307: 1920 px × 2.9 µm).
pub const SENSOR_1_2_8_MM: f64 = 5.57;

/// EN 62676-4 DORI thresholds (pixels per metre at the target), name and map colour.
pub const DORI: [(f64, &str, &str); 4] = [
    (25.0, "Detect", "#fde725"),
    (62.0, "Observe", "#5ec962"),
    (125.0, "Recognise", "#21918c"),
    (250.0, "Identify", "#3b528b"),
];
pub const BLIND_COLOR: &str = "#e03131";
/// Seen, but with too few pixels to detect anyone.
pub const LOW_COLOR: &str = "#868e96";
/// `level` value for cells outside the checked area (or inside buildings).
pub const OUTSIDE: u8 = 255;

/// 0 = below detect, 1 = detect … 4 = identify.
pub fn dori_level(px_m: f64) -> u8 {
    DORI.iter().filter(|(t, _, _)| px_m >= *t).count() as u8
}

/// Pixels per metre at `depth` metres along the optical axis. The reference
/// formula that `View::frame_px` is tested against.
#[cfg_attr(not(test), allow(dead_code))]
pub fn px_per_m(res_w: f64, hfov_deg: f64, depth: f64) -> f64 {
    res_w / (2.0 * depth.max(1e-6) * (hfov_deg.to_radians() / 2.0).tan())
}

/// The depth at which pixel density falls to `px_m`.
pub fn depth_for(res_w: f64, hfov_deg: f64, px_m: f64) -> f64 {
    res_w / (2.0 * px_m * (hfov_deg.to_radians() / 2.0).tan())
}

/// Horizontal field of view of a rectilinear lens, degrees.
pub fn lens_hfov(focal_mm: f64, sensor_w_mm: f64) -> f64 {
    2.0 * (sensor_w_mm / (2.0 * focal_mm)).atan().to_degrees()
}

#[derive(Debug, Serialize)]
pub struct Lens {
    pub focal_mm: f64,
    pub hfov: f64,
    pub label: String,
}

/// Common fixed lenses on a 1/2.8" sensor. Pinhole angles: datasheets often
/// list a few degrees wider because of barrel distortion.
pub fn lenses() -> Vec<Lens> {
    [(2.8, "wide"), (4.0, "standard"), (6.0, "narrow")]
        .into_iter()
        .map(|(f, kind)| {
            let hfov = lens_hfov(f, SENSOR_1_2_8_MM);
            Lens { focal_mm: f, hfov, label: format!("{f} mm {kind} (~{hfov:.0}°)") }
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mount {
    #[default]
    Pole,
    Wall,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Camera {
    /// Position, local metres east / north.
    pub x: f64,
    pub y: f64,
    /// Lens height above the ground, metres.
    pub height: f64,
    /// Compass direction the camera looks, degrees clockwise from north.
    pub heading: f64,
    /// Downward tilt from horizontal, degrees.
    pub tilt: f64,
    /// Horizontal field of view, degrees.
    pub hfov: f64,
    /// Horizontal resolution, pixels.
    pub res_w: f64,
    /// Farthest useful distance (IR reach, say), metres.
    pub range: f64,
    #[serde(default)]
    pub lens_mm: Option<f64>,
    #[serde(default)]
    pub mount: Mount,
    /// Building the camera is fixed to, for wall mounts.
    #[serde(default)]
    pub building: Option<usize>,
}

impl Camera {
    /// Rejects non-finite numbers and clamps settings to sane ranges.
    pub fn sanitized(mut self) -> Option<Self> {
        let nums = [self.x, self.y, self.height, self.heading, self.tilt, self.hfov, self.res_w, self.range];
        if nums.iter().any(|v| !v.is_finite()) {
            return None;
        }
        self.height = self.height.clamp(0.3, 300.0);
        self.heading = self.heading.rem_euclid(360.0);
        self.tilt = self.tilt.clamp(-30.0, 90.0);
        self.hfov = self.hfov.clamp(5.0, 150.0);
        self.res_w = self.res_w.clamp(320.0, 8000.0);
        self.range = self.range.clamp(1.0, 300.0);
        Some(self)
    }

    pub fn eye(&self) -> [f64; 3] {
        [self.x, self.y, self.height]
    }

    pub fn view(&self) -> View {
        let (h, t) = (self.heading.to_radians(), self.tilt.to_radians());
        let f = [h.sin() * t.cos(), h.cos() * t.cos(), -t.sin()];
        let r = [h.cos(), -h.sin(), 0.0];
        let u = [r[1] * f[2], -r[0] * f[2], r[0] * f[1] - r[1] * f[0]];
        let tan_h = (self.hfov.to_radians() / 2.0).tan();
        View {
            o: self.eye(),
            f,
            r,
            u,
            tan_h,
            tan_v: tan_h * ASPECT,
            range2: self.range * self.range,
            focal_px: self.res_w / (2.0 * tan_h),
        }
    }

    /// Distance along the axis where each DORI level ends, capped at the range.
    pub fn dori_m(&self) -> [f64; 4] {
        DORI.map(|(t, _, _)| depth_for(self.res_w, self.hfov, t).min(self.range))
    }
}

/// A camera's frame, ready for fast point tests.
pub struct View {
    o: [f64; 3],
    f: [f64; 3],
    r: [f64; 3],
    u: [f64; 3],
    tan_h: f64,
    tan_v: f64,
    range2: f64,
    focal_px: f64,
}

impl View {
    /// Pixels per metre at `p` if it is inside the frame and range (buildings ignored).
    pub fn frame_px(&self, p: [f64; 3]) -> Option<f64> {
        let v = [p[0] - self.o[0], p[1] - self.o[1], p[2] - self.o[2]];
        if v[0] * v[0] + v[1] * v[1] + v[2] * v[2] > self.range2 {
            return None;
        }
        let z = v[0] * self.f[0] + v[1] * self.f[1] + v[2] * self.f[2];
        if z <= 0.05 {
            return None;
        }
        let x = v[0] * self.r[0] + v[1] * self.r[1];
        if x.abs() > z * self.tan_h {
            return None;
        }
        let y = v[0] * self.u[0] + v[1] * self.u[1] + v[2] * self.u[2];
        if y.abs() > z * self.tan_v {
            return None;
        }
        Some(self.focal_px / z)
    }
}

/// Regular grid of ground cells; cell (i, j) is row j (south → north), column i.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Grid {
    pub x0: f64,
    pub y0: f64,
    pub cell: f64,
    pub nx: usize,
    pub ny: usize,
}

impl Grid {
    pub fn centre(&self, i: usize, j: usize) -> P2 {
        [self.x0 + (i as f64 + 0.5) * self.cell, self.y0 + (j as f64 + 0.5) * self.cell]
    }
}

/// The ground area being planned.
pub enum Region {
    Poly(Vec<P2>),
    /// Within `r` metres of any of these points.
    Around(Vec<P2>, f64),
}

impl Region {
    /// The drawn polygon if it has 3+ points, else 100 m around the cameras.
    pub fn new(polygon: Option<&[P2]>, cams: &[Camera]) -> Self {
        match polygon {
            Some(p) if p.len() >= 3 => Region::Poly(p.to_vec()),
            _ => Region::Around(cams.iter().map(|c| [c.x, c.y]).collect(), DEFAULT_RADIUS),
        }
    }

    pub fn contains(&self, p: P2) -> bool {
        match self {
            Region::Poly(poly) => geo::point_in_poly(p, poly),
            Region::Around(pts, r) => {
                pts.iter().any(|c| (c[0] - p[0]).powi(2) + (c[1] - p[1]).powi(2) <= r * r)
            }
        }
    }

    /// Distance from `p` to the area (0 inside).
    fn distance(&self, p: P2) -> f64 {
        if self.contains(p) {
            return 0.0;
        }
        match self {
            Region::Poly(poly) => geo::dist_to_edge(p, poly),
            Region::Around(pts, r) => pts
                .iter()
                .map(|c| ((c[0] - p[0]).hypot(c[1] - p[1]) - r).max(0.0))
                .fold(f64::MAX, f64::min),
        }
    }

    pub fn bbox(&self) -> Option<[f64; 4]> {
        match self {
            Region::Poly(p) => Some(geo::bbox(p)),
            Region::Around(pts, _) if pts.is_empty() => None,
            Region::Around(pts, r) => {
                let b = geo::bbox(pts);
                Some([b[0] - r, b[1] - r, b[2] + r, b[3] + r])
            }
        }
    }

    pub fn is_drawn(&self) -> bool {
        matches!(self, Region::Poly(_))
    }
}

fn grid_for(bb: [f64; 4]) -> Grid {
    let (w, h) = ((bb[2] - bb[0]).max(CELL), (bb[3] - bb[1]).max(CELL));
    let mut cell = CELL;
    if (w / cell).ceil() * (h / cell).ceil() > MAX_CELLS as f64 {
        cell = (w * h / MAX_CELLS as f64).sqrt() * 1.01;
    }
    Grid { x0: bb[0], y0: bb[1], cell, nx: (w / cell).ceil() as usize, ny: (h / cell).ceil() as usize }
}

fn bbox_overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// True if a point at `z` above `p` is inside a building (indoors or under a roof).
fn indoors(buildings: &[&Building], p: P2, z: f64) -> bool {
    buildings.iter().any(|b| {
        b.min_h <= z
            && p[0] >= b.bbox[0]
            && p[0] <= b.bbox[2]
            && p[1] >= b.bbox[1]
            && p[1] <= b.bbox[3]
            && geo::point_in_poly(p, &b.poly)
    })
}

#[derive(Debug, Serialize)]
pub struct CameraStats {
    /// Area this camera sees at detect level or better, m².
    pub covered_m2: f64,
    pub identify_m2: f64,
    /// Distance where detect / observe / recognise / identify end, metres.
    pub dori_m: [f64; 4],
}

#[derive(Debug, Serialize)]
pub struct BlindSpot {
    /// A cell inside the blind spot, near its middle.
    pub x: f64,
    pub y: f64,
    pub area_m2: f64,
}

#[derive(Debug, Serialize)]
pub struct CoverageReport {
    pub grid: Grid,
    pub target_h: f64,
    /// Per cell: [`OUTSIDE`], 0 (blind) or DORI level 1–4.
    pub level: Vec<u8>,
    /// Per cell: cameras that see it at detect level or better.
    pub cams: Vec<u8>,
    /// Per cell: best pixel density, px/m (0 = no camera sees it at all).
    pub px: Vec<u16>,
    pub area_m2: f64,
    pub covered_m2: f64,
    pub covered_pct: f64,
    pub blind_m2: f64,
    pub identify_pct: f64,
    /// Area at exactly each level: blind, detect, observe, recognise, identify.
    pub level_m2: [f64; 5],
    /// Share of the area seen by two or more cameras.
    pub overlap_pct: f64,
    pub per_camera: Vec<CameraStats>,
    /// Largest blind spots first.
    pub blind_spots: Vec<BlindSpot>,
    /// Blind-spot borders as line segments [x1, y1, x2, y2].
    pub outline: Vec<[f64; 4]>,
    pub drawn_area: bool,
    pub millis: u128,
}

struct Row {
    level: Vec<u8>,
    cams: Vec<u8>,
    px: Vec<u16>,
    per_cam: Vec<[u32; 2]>,
}

pub fn coverage(buildings: &[Building], cams: &[Camera], region: &Region, target_h: f64) -> CoverageReport {
    let t0 = std::time::Instant::now();
    let Some(bb) = region.bbox() else {
        return empty_report(target_h);
    };
    let grid = grid_for(bb);
    let local: Vec<&Building> = buildings.iter().filter(|b| bbox_overlaps(b.bbox, bb)).collect();
    let views: Vec<View> = cams.iter().map(Camera::view).collect();
    let scenes: Vec<Scene> = cams.iter().map(|c| Scene::near(buildings, [c.x, c.y], c.range + 1.0)).collect();

    let rows: Vec<Row> = (0..grid.ny)
        .into_par_iter()
        .map(|j| {
            let mut row = Row {
                level: vec![OUTSIDE; grid.nx],
                cams: vec![0; grid.nx],
                px: vec![0; grid.nx],
                per_cam: vec![[0, 0]; cams.len()],
            };
            for i in 0..grid.nx {
                let p = grid.centre(i, j);
                if !region.contains(p) || indoors(&local, p, target_h) {
                    continue;
                }
                let target = [p[0], p[1], target_h];
                let (mut best, mut count) = (0.0f64, 0u8);
                for (k, (v, s)) in views.iter().zip(&scenes).enumerate() {
                    let Some(px) = v.frame_px(target) else { continue };
                    if s.segment_blocked(cams[k].eye(), target) {
                        continue;
                    }
                    best = best.max(px);
                    let lv = dori_level(px);
                    if lv >= 1 {
                        count = count.saturating_add(1);
                        row.per_cam[k][0] += 1;
                    }
                    if lv == 4 {
                        row.per_cam[k][1] += 1;
                    }
                }
                row.level[i] = dori_level(best);
                row.cams[i] = count;
                row.px[i] = best.round().min(u16::MAX as f64) as u16;
            }
            row
        })
        .collect();

    let n = grid.nx * grid.ny;
    let (mut level, mut cam_n, mut px) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
    let mut per_cam = vec![[0u32; 2]; cams.len()];
    for r in rows {
        level.extend(r.level);
        cam_n.extend(r.cams);
        px.extend(r.px);
        for (acc, c) in per_cam.iter_mut().zip(r.per_cam) {
            acc[0] += c[0];
            acc[1] += c[1];
        }
    }

    let a = grid.cell * grid.cell;
    let mut counts = [0usize; 5];
    for l in &level {
        if *l != OUTSIDE {
            counts[*l as usize] += 1;
        }
    }
    let inside: usize = counts.iter().sum();
    let pct = |c: usize| if inside == 0 { 0.0 } else { c as f64 / inside as f64 * 100.0 };
    let covered = inside - counts[0];
    let overlap = cam_n.iter().filter(|c| **c >= 2).count();

    let blind_spots = blind_spots(&grid, &level);
    let outline = blind_outline(&grid, &level);
    CoverageReport {
        target_h,
        area_m2: inside as f64 * a,
        covered_m2: covered as f64 * a,
        covered_pct: pct(covered),
        blind_m2: counts[0] as f64 * a,
        identify_pct: pct(counts[4]),
        level_m2: counts.map(|c| c as f64 * a),
        overlap_pct: pct(overlap),
        per_camera: cams
            .iter()
            .zip(per_cam)
            .map(|(c, [cov, id])| CameraStats {
                covered_m2: cov as f64 * a,
                identify_m2: id as f64 * a,
                dori_m: c.dori_m(),
            })
            .collect(),
        blind_spots,
        outline,
        drawn_area: region.is_drawn(),
        millis: t0.elapsed().as_millis(),
        grid,
        level,
        cams: cam_n,
        px,
    }
}

fn empty_report(target_h: f64) -> CoverageReport {
    CoverageReport {
        grid: Grid { x0: 0.0, y0: 0.0, cell: CELL, nx: 0, ny: 0 },
        target_h,
        level: vec![],
        cams: vec![],
        px: vec![],
        area_m2: 0.0,
        covered_m2: 0.0,
        covered_pct: 0.0,
        blind_m2: 0.0,
        identify_pct: 0.0,
        level_m2: [0.0; 5],
        overlap_pct: 0.0,
        per_camera: vec![],
        blind_spots: vec![],
        outline: vec![],
        drawn_area: false,
        millis: 0,
    }
}

/// Connected blind areas (4-neighbour), largest first, at most 10.
fn blind_spots(g: &Grid, level: &[u8]) -> Vec<BlindSpot> {
    let mut seen = vec![false; level.len()];
    let mut out = Vec::new();
    let mut queue = VecDeque::new();
    for start in 0..level.len() {
        if level[start] != 0 || seen[start] {
            continue;
        }
        seen[start] = true;
        queue.push_back(start);
        let mut cells = Vec::new();
        while let Some(k) = queue.pop_front() {
            cells.push(k);
            let (i, j) = (k % g.nx, k / g.nx);
            let mut push = |n: usize| {
                if level[n] == 0 && !seen[n] {
                    seen[n] = true;
                    queue.push_back(n);
                }
            };
            if i > 0 {
                push(k - 1);
            }
            if i + 1 < g.nx {
                push(k + 1);
            }
            if j > 0 {
                push(k - g.nx);
            }
            if j + 1 < g.ny {
                push(k + g.nx);
            }
        }
        let centre = |k: usize| g.centre(k % g.nx, k / g.nx);
        let n = cells.len() as f64;
        let (sx, sy) = cells.iter().fold((0.0, 0.0), |(x, y), &k| {
            let c = centre(k);
            (x + c[0], y + c[1])
        });
        let (mx, my) = (sx / n, sy / n);
        // The mean can fall outside an L-shaped spot; use the nearest cell in it.
        let mid = cells
            .iter()
            .map(|&k| centre(k))
            .min_by(|a, b| {
                let da = (a[0] - mx).powi(2) + (a[1] - my).powi(2);
                let db = (b[0] - mx).powi(2) + (b[1] - my).powi(2);
                da.total_cmp(&db)
            })
            .unwrap();
        out.push(BlindSpot { x: mid[0], y: mid[1], area_m2: n * g.cell * g.cell });
    }
    out.sort_by(|a, b| b.area_m2.total_cmp(&a.area_m2));
    out.truncate(10);
    out
}

/// Edges between blind and non-blind cells, merged into straight runs.
fn blind_outline(g: &Grid, level: &[u8]) -> Vec<[f64; 4]> {
    let blind = |i: isize, j: isize| {
        i >= 0 && j >= 0 && (i as usize) < g.nx && (j as usize) < g.ny && level[j as usize * g.nx + i as usize] == 0
    };
    let mut out = Vec::new();
    // Horizontal edges at y = y0 + j·cell, between rows j-1 and j.
    for j in 0..=g.ny as isize {
        let y = g.y0 + j as f64 * g.cell;
        let mut start: Option<isize> = None;
        for i in 0..=g.nx as isize {
            let edge = i < g.nx as isize && blind(i, j - 1) != blind(i, j);
            match (edge, start) {
                (true, None) => start = Some(i),
                (false, Some(s)) => {
                    out.push([g.x0 + s as f64 * g.cell, y, g.x0 + i as f64 * g.cell, y]);
                    start = None;
                }
                _ => {}
            }
        }
    }
    // Vertical edges at x = x0 + i·cell.
    for i in 0..=g.nx as isize {
        let x = g.x0 + i as f64 * g.cell;
        let mut start: Option<isize> = None;
        for j in 0..=g.ny as isize {
            let edge = j < g.ny as isize && blind(i - 1, j) != blind(i, j);
            match (edge, start) {
                (true, None) => start = Some(j),
                (false, Some(s)) => {
                    out.push([x, g.y0 + s as f64 * g.cell, x, g.y0 + j as f64 * g.cell]);
                    start = None;
                }
                _ => {}
            }
        }
    }
    out
}

/// Compass heading (degrees from north) of a horizontal direction.
pub fn compass(d: P2) -> f64 {
    d[0].atan2(d[1]).to_degrees().rem_euclid(360.0)
}

/// Downward tilt that points the axis at the ground about 40% of the range away.
pub fn default_tilt(height: f64, range: f64) -> f64 {
    (height / (range * 0.4).max(1.0)).atan().to_degrees().clamp(5.0, 60.0)
}

/// A camera fixed to the wall of `b` nearest to the clicked point `p`, at
/// height `z` (clamped to the building), looking straight out from the wall.
pub fn mount_on_wall(b: &Building, idx: usize, p: P2, z: f64, template: &Camera) -> Camera {
    let ccw = geo::signed_area(&b.poly) > 0.0;
    let n = b.poly.len();
    let (i, _) = (0..n)
        .map(|i| (i, geo::dist_to_segment(p, b.poly[i], b.poly[(i + 1) % n])))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap();
    let (a, c) = (b.poly[i], b.poly[(i + 1) % n]);
    let nrm = geo::outward_normal(a, c, ccw);
    let (dx, dy) = (c[0] - a[0], c[1] - a[1]);
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0.02, 0.98);
    let height = z.clamp(1.5, b.h + 0.3);
    Camera {
        x: a[0] + t * dx + nrm[0] * WALL_OFFSET,
        y: a[1] + t * dy + nrm[1] * WALL_OFFSET,
        height,
        heading: compass(nrm),
        tilt: default_tilt(height, template.range),
        mount: Mount::Wall,
        building: Some(idx),
        ..template.clone()
    }
}

/// Nearest point on any building wall to `p`.
fn nearest_wall_point(buildings: &[Building], p: P2) -> Option<P2> {
    let dist = |q: &P2| (q[0] - p[0]).hypot(q[1] - p[1]);
    buildings
        .iter()
        .flat_map(|b| {
            let n = b.poly.len();
            (0..n).map(move |i| {
                let (a, c) = (b.poly[i], b.poly[(i + 1) % n]);
                let (dx, dy) = (c[0] - a[0], c[1] - a[1]);
                let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy).max(1e-9)).clamp(0.0, 1.0);
                [a[0] + t * dx, a[1] + t * dy]
            })
        })
        .min_by(|a, b| dist(a).total_cmp(&dist(b)))
}

/// A pole camera at `p`, looking away from the nearest building.
pub fn mount_on_pole(buildings: &[Building], p: P2, template: &Camera) -> Camera {
    let heading = match nearest_wall_point(buildings, p) {
        Some(q) if (q[0] - p[0]).hypot(q[1] - p[1]) > 0.01 => compass([p[0] - q[0], p[1] - q[1]]),
        _ => template.heading,
    };
    Camera {
        x: p[0],
        y: p[1],
        heading,
        tilt: default_tilt(template.height, template.range),
        mount: Mount::Pole,
        building: None,
        ..template.clone()
    }
}

#[derive(Debug, Serialize)]
pub struct Suggestion {
    pub camera: Camera,
    /// Blind area the new camera would cover, m² (estimated on a 1 m sample grid).
    pub gain_m2: f64,
}

struct Candidate {
    pos: [f64; 3],
    mount: Mount,
    building: Option<usize>,
    headings: Vec<f64>,
}

/// Greedy step: of all candidate spots on building walls and on poles in the
/// open, the one camera (with the template's lens) that covers the most of
/// today's blind area at detect level or better.
pub fn suggest(
    buildings: &[Building],
    cams: &[Camera],
    region: &Region,
    template: &Camera,
    target_h: f64,
) -> Option<Suggestion> {
    let current = coverage(buildings, cams, region, target_h);
    let g = current.grid;
    let stride = ((1.0 / g.cell).round() as usize).max(1);
    let w = (stride as f64 * g.cell).powi(2);
    let samples: Vec<[f64; 3]> = (0..g.ny)
        .step_by(stride)
        .flat_map(|j| (0..g.nx).step_by(stride).map(move |i| (i, j)))
        .filter(|&(i, j)| current.level[j * g.nx + i] == 0)
        .map(|(i, j)| {
            let c = g.centre(i, j);
            [c[0], c[1], target_h]
        })
        .collect();
    if samples.is_empty() {
        return None;
    }
    let bb = region.bbox()?;
    let near_bb = [bb[0] - 3.0, bb[1] - 3.0, bb[2] + 3.0, bb[3] + 3.0];
    let local: Vec<&Building> = buildings.iter().filter(|b| bbox_overlaps(b.bbox, near_bb)).collect();

    let mut cands = Vec::new();
    // Walls: every ~5 m along each wall, under the eaves if the building is low.
    for (idx, b) in buildings.iter().enumerate() {
        if !bbox_overlaps(b.bbox, near_bb) || b.h < 2.2 {
            continue;
        }
        let ccw = geo::signed_area(&b.poly) > 0.0;
        let n = b.poly.len();
        let z = template.height.min(b.h - 0.2);
        for i in 0..n {
            let (a, c) = (b.poly[i], b.poly[(i + 1) % n]);
            let len = (c[0] - a[0]).hypot(c[1] - a[1]);
            if len < 2.0 {
                continue;
            }
            let nrm = geo::outward_normal(a, c, ccw);
            let k = ((len / 5.0).floor() as usize).max(1);
            for s in 0..k {
                let t = (s as f64 + 0.5) / k as f64;
                let p = [
                    a[0] + t * (c[0] - a[0]) + nrm[0] * WALL_OFFSET,
                    a[1] + t * (c[1] - a[1]) + nrm[1] * WALL_OFFSET,
                ];
                if region.distance(p) > 3.0 || indoors(&local, p, z) {
                    continue;
                }
                let out = compass(nrm);
                cands.push(Candidate {
                    pos: [p[0], p[1], z],
                    mount: Mount::Wall,
                    building: Some(idx),
                    headings: [-60.0, -30.0, 0.0, 30.0, 60.0].iter().map(|d| out + d).collect(),
                });
            }
        }
    }
    // Poles: every 8 m in the open.
    let step = 8.0;
    let mut y = bb[1] + step / 2.0;
    while y < bb[3] {
        let mut x = bb[0] + step / 2.0;
        while x < bb[2] {
            let p = [x, y];
            if region.contains(p) && !indoors(&local, p, 0.0) {
                cands.push(Candidate {
                    pos: [x, y, template.height],
                    mount: Mount::Pole,
                    building: None,
                    headings: (0..12).map(|k| k as f64 * 30.0).collect(),
                });
            }
            x += step;
        }
        y += step;
    }
    // Keep it to ~1500 spots on big sites.
    let keep = cands.len().div_ceil(1500).max(1);
    let cands: Vec<Candidate> = cands.into_iter().step_by(keep).collect();

    let mut tilts = vec![template.tilt];
    for t in [10.0, 20.0, 35.0] {
        if tilts.iter().all(|x: &f64| (x - t).abs() > 2.0) {
            tilts.push(t);
        }
    }

    let best = cands
        .par_iter()
        .filter_map(|c| {
            let r2 = template.range * template.range;
            let near: Vec<&[f64; 3]> = samples
                .iter()
                .filter(|s| (s[0] - c.pos[0]).powi(2) + (s[1] - c.pos[1]).powi(2) <= r2)
                .collect();
            if near.is_empty() {
                return None;
            }
            let scene = Scene::near(buildings, [c.pos[0], c.pos[1]], template.range + 1.0);
            // Line of sight to each sample, worked out only when first needed.
            let mut los = vec![0u8; near.len()];
            let mut best: Option<(usize, Camera)> = None;
            for &heading in &c.headings {
                for &tilt in &tilts {
                    let cam = Camera {
                        x: c.pos[0],
                        y: c.pos[1],
                        height: c.pos[2],
                        heading: heading.rem_euclid(360.0),
                        tilt,
                        mount: c.mount,
                        building: c.building,
                        ..template.clone()
                    };
                    let v = cam.view();
                    let mut hits = 0;
                    for (k, s) in near.iter().enumerate() {
                        if !v.frame_px(**s).is_some_and(|px| px >= DORI[0].0) {
                            continue;
                        }
                        if los[k] == 0 {
                            los[k] = if scene.segment_blocked(c.pos, **s) { 2 } else { 1 };
                        }
                        if los[k] == 1 {
                            hits += 1;
                        }
                    }
                    if hits > best.as_ref().map_or(0, |b| b.0) {
                        best = Some((hits, cam));
                    }
                }
            }
            best
        })
        .max_by_key(|(hits, _)| *hits)?;
    Some(Suggestion { gain_m2: best.0 as f64 * w, camera: best.1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(x: f64, y: f64, heading: f64, tilt: f64) -> Camera {
        Camera {
            x,
            y,
            height: 4.0,
            heading,
            tilt,
            hfov: 90.0,
            res_w: 1920.0,
            range: 60.0,
            lens_mm: None,
            mount: Mount::Pole,
            building: None,
        }
    }

    fn square(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<P2> {
        vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
    }

    #[test]
    fn pixel_density_maths() {
        // 1920 px over a 90° view: the scene is 2 × 10 m = 20 m wide at 10 m → 96 px/m.
        assert!((px_per_m(1920.0, 90.0, 10.0) - 96.0).abs() < 1e-9);
        // Density halves when the distance doubles.
        assert!((px_per_m(1920.0, 90.0, 20.0) - 48.0).abs() < 1e-9);
        // Identify (250 px/m) with a 4 MP (2560 px) camera at 60°: 2560 / (2 · 250 · tan 30°) ≈ 8.87 m.
        assert!((depth_for(2560.0, 60.0, 250.0) - 8.868).abs() < 0.01);
        assert!((px_per_m(2560.0, 60.0, depth_for(2560.0, 60.0, 125.0)) - 125.0).abs() < 1e-9);
    }

    #[test]
    fn dori_thresholds() {
        assert_eq!(dori_level(24.9), 0);
        assert_eq!(dori_level(25.0), 1);
        assert_eq!(dori_level(61.9), 1);
        assert_eq!(dori_level(62.0), 2);
        assert_eq!(dori_level(125.0), 3);
        assert_eq!(dori_level(249.0), 3);
        assert_eq!(dori_level(250.0), 4);
    }

    #[test]
    fn lens_angles_on_a_1_2_8_sensor() {
        let l = lenses();
        assert_eq!(l.len(), 3);
        // 2 · atan(5.57 / 5.6) ≈ 89.7°, 4 mm ≈ 69.7°, 6 mm ≈ 49.8°.
        assert!((l[0].hfov - 89.7).abs() < 0.2, "{:?}", l[0]);
        assert!((l[1].hfov - 69.7).abs() < 0.2, "{:?}", l[1]);
        assert!((l[2].hfov - 49.8).abs() < 0.2, "{:?}", l[2]);
    }

    #[test]
    fn frame_test() {
        // Looking north, level, 90° wide: (±10, 10) are on the frame's edges.
        let v = cam(0.0, 0.0, 0.0, 0.0).view();
        let px = v.frame_px([0.0, 10.0, 4.0]).unwrap();
        assert!((px - 96.0).abs() < 1e-9);
        assert!(v.frame_px([9.9, 10.0, 4.0]).is_some());
        assert!(v.frame_px([10.5, 10.0, 4.0]).is_none()); // past the right edge
        assert!(v.frame_px([0.0, -10.0, 4.0]).is_none()); // behind
        assert!(v.frame_px([0.0, 70.0, 4.0]).is_none()); // past the range
        // Vertical view is 16:9 → tan(v/2) = 0.5625: at 10 m, ±5.6 m up/down.
        assert!(v.frame_px([0.0, 10.0, 4.0 - 5.5]).is_some());
        assert!(v.frame_px([0.0, 10.0, 4.0 - 5.8]).is_none());
        // Off-axis points use depth along the axis, not straight-line distance.
        let off = v.frame_px([8.0, 10.0, 4.0]).unwrap();
        assert!((off - 96.0).abs() < 1e-9);
    }

    #[test]
    fn heading_and_tilt() {
        // Facing east and tilted 45° down from 4 m: the axis hits the ground 4 m east.
        let v = cam(0.0, 0.0, 90.0, 45.0).view();
        let depth = (32.0f64).sqrt();
        let px = v.frame_px([4.0, 0.0, 0.0]).unwrap();
        assert!((px - 1920.0 / 2.0 / depth).abs() < 1e-9);
        assert!(v.frame_px([-4.0, 0.0, 0.0]).is_none()); // west = behind
        assert!(v.frame_px([0.0, 4.0, 0.0]).is_none()); // north = 90° off axis
    }

    #[test]
    fn open_ground_coverage() {
        // One camera in the middle of an empty 40 × 40 m yard, looking north.
        let region = Region::Poly(square(-20.0, -20.0, 20.0, 20.0));
        let r = coverage(&[], &[cam(0.0, 0.0, 0.0, 20.0)], &region, 1.6);
        assert!((r.area_m2 - 1600.0).abs() < 1.0, "{}", r.area_m2);
        // It sees part of the northern half (minus the bit right under it).
        assert!(r.covered_pct > 20.0 && r.covered_pct < 50.0, "{}", r.covered_pct);
        assert!((r.covered_m2 + r.blind_m2 - r.area_m2).abs() < 1e-6);
        // The whole south half is blind, joined into the biggest spot.
        assert!(r.blind_spots[0].area_m2 >= 800.0 - 1.0);
        assert!(!r.outline.is_empty());
        // 5 m north, 4.0 m camera, 1.6 m target, tilt 20°:
        // depth = 5·cos20° + 2.4·sin20° ≈ 5.52 m → 1920 / (2 · 5.52) ≈ 174 px/m → recognise.
        let g = r.grid;
        let (i, j) = (((0.1 - g.x0) / g.cell) as usize, ((5.1 - g.y0) / g.cell) as usize);
        assert_eq!(r.level[j * g.nx + i], 3);
        assert_eq!(r.per_camera.len(), 1);
        assert!((r.per_camera[0].covered_m2 - r.covered_m2).abs() < 1e-6);
    }

    #[test]
    fn wall_hides_what_is_behind_it() {
        // A 6 m building straight in front of the camera casts a blind "shadow".
        let b = vec![Building::new(1, square(-5.0, 8.0, 5.0, 12.0), 0.0, 6.0)];
        let region = Region::Poly(square(-20.0, 0.0, 20.0, 40.0));
        let c = cam(0.0, 0.0, 0.0, 10.0);
        let r = coverage(&b, &[c.clone()], &region, 1.6);
        let g = r.grid;
        let at = |x: f64, y: f64| r.level[((y - g.y0) / g.cell) as usize * g.nx + ((x - g.x0) / g.cell) as usize];
        assert_eq!(at(0.1, 10.1), OUTSIDE, "inside the building");
        assert_eq!(at(0.1, 20.1), 0, "behind the building");
        assert!(at(16.1, 20.1) >= 1, "beside it, in view"); // line passes x 6.4 at y 8, clear of the corner
        assert!(at(0.1, 6.1) >= 1, "in front of it");
        let open = coverage(&[], &[c], &region, 1.6);
        assert!(open.covered_m2 > r.covered_m2 + 100.0);
    }

    #[test]
    fn two_cameras_overlap_and_count() {
        let region = Region::Poly(square(-20.0, -20.0, 20.0, 20.0));
        let one = coverage(&[], &[cam(0.0, 0.0, 0.0, 20.0)], &region, 1.6);
        let two = coverage(&[], &[cam(0.0, 0.0, 0.0, 20.0), cam(0.0, 0.0, 180.0, 20.0)], &region, 1.6);
        assert!(two.covered_pct > one.covered_pct * 1.8);
        assert_eq!(two.overlap_pct, 0.0); // back to back, no overlap
        let same = coverage(&[], &[cam(0.0, 0.0, 0.0, 20.0), cam(0.0, 0.0, 0.0, 20.0)], &region, 1.6);
        assert!((same.overlap_pct - one.covered_pct).abs() < 1e-9);
        assert!(same.cams.iter().all(|c| *c == 0 || *c == 2));
    }

    #[test]
    fn default_area_is_100_m_around_cameras() {
        let c = cam(0.0, 0.0, 0.0, 20.0);
        let r = coverage(&[], &[c.clone()], &Region::new(None, &[c]), 1.6);
        let expect = std::f64::consts::PI * DEFAULT_RADIUS * DEFAULT_RADIUS;
        assert!((r.area_m2 - expect).abs() / expect < 0.01, "{}", r.area_m2);
        assert!(!r.drawn_area);
    }

    #[test]
    fn suggestion_covers_the_blind_half() {
        let region = Region::Poly(square(-20.0, -20.0, 20.0, 20.0));
        let cams = [cam(0.0, 0.0, 0.0, 20.0)];
        let before = coverage(&[], &cams, &region, 1.6);
        let s = suggest(&[], &cams, &region, &cams[0], 1.6).expect("a suggestion");
        assert_eq!(s.camera.mount, Mount::Pole);
        assert!(s.gain_m2 > 100.0, "{}", s.gain_m2);
        let after = coverage(&[], &[cams[0].clone(), s.camera.clone()], &region, 1.6);
        assert!(after.covered_m2 > before.covered_m2 + 100.0);
    }

    #[test]
    fn suggestion_uses_walls() {
        // A long building along the north edge; the yard is south of it.
        let b = vec![Building::new(1, square(-20.0, 20.0, 20.0, 30.0), 0.0, 9.0)];
        let region = Region::Poly(square(-20.0, -10.0, 20.0, 20.5));
        let mut t = cam(0.0, 0.0, 0.0, 20.0);
        t.range = 30.0;
        // No cameras yet; the best spot must not be indoors and must cover the yard.
        let s = suggest(&b, &[], &region, &t, 1.6).expect("a suggestion");
        assert!(!geo::point_in_poly([s.camera.x, s.camera.y], &b[0].poly));
        let r = coverage(&b, &[s.camera], &region, 1.6);
        assert!(r.covered_m2 > 200.0);
    }

    #[test]
    fn wall_mount_faces_out() {
        let b = Building::new(1, square(0.0, 0.0, 20.0, 10.0), 0.0, 9.0);
        let t = cam(0.0, 0.0, 0.0, 20.0);
        let c = mount_on_wall(&b, 0, [5.0, 0.1], 3.0, &t);
        assert!((c.heading - 180.0).abs() < 1e-6, "south wall looks south: {}", c.heading);
        assert!((c.y + WALL_OFFSET).abs() < 1e-9);
        assert_eq!(c.height, 3.0);
        // A roof click clamps the height just above the roof edge.
        assert_eq!(mount_on_wall(&b, 0, [5.0, 0.1], 50.0, &t).height, 9.3);
        // A pole next to the building looks away from it.
        let p = mount_on_pole(std::slice::from_ref(&b), [5.0, -3.0], &t);
        assert!((p.heading - 180.0).abs() < 1e-6, "{}", p.heading);
    }

    #[test]
    fn sanitize_rejects_nan() {
        let mut c = cam(0.0, 0.0, 0.0, 20.0);
        c.hfov = f64::NAN;
        assert!(c.sanitized().is_none());
        let mut c = cam(0.0, 0.0, -90.0, 20.0);
        c.hfov = 400.0;
        let c = c.sanitized().unwrap();
        assert_eq!(c.heading, 270.0);
        assert_eq!(c.hfov, 150.0);
    }
}
