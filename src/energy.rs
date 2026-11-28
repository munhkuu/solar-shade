//! Roof analysis: shade map, sunshine on tilted panels and yearly kWh.
//!
//! Model, step by step:
//! 1. One representative day per month (the 15th), sun position every 10 min.
//! 2. Clear-sky sunshine from a simple air-mass model, rescaled so the daily
//!    totals match NASA POWER clear-sky values, then cut by the month's real
//!    weather ratio (all-sky / clear-sky).
//! 3. Split into direct and diffuse light with the Liu–Jordan correlation.
//! 4. For every roof point: direct light counts only when the ray to the sun
//!    is clear; diffuse light is scaled by how much sky the point can see.
//! 5. kWh = sunshine on panels × panel area × module efficiency × losses.

use crate::climate::Climate;
use crate::geo::{self, P2};
use crate::osm::{Building, HeightSource};
use crate::shade::{MIN_ALTITUDE, Scene, sky_samples};
use crate::sun;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

const STEP_H: f64 = 10.0 / 60.0;
const SOLAR_CONSTANT: f64 = 1361.0;
const DAYS: [f64; 12] = [31., 28., 31., 30., 31., 30., 31., 31., 30., 31., 30., 31.];
const YEAR: i32 = 2026;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Params {
    /// Panel tilt from horizontal, degrees.
    pub tilt: f64,
    /// Direction the panels face, degrees from north (180 = south).
    pub azimuth: f64,
    /// Roof grid spacing, metres.
    pub cell: f64,
    /// Keep-clear strip along the roof edge, metres.
    pub setback: f64,
    /// Share of the good roof area covered by panels. None = auto
    /// (tilted rows need gaps so they don't shade each other).
    pub packing: Option<f64>,
    pub panel_watts: f64,
    pub panel_m2: f64,
    /// Inverter, wiring, heat, dirt and other losses combined.
    pub performance_ratio: f64,
    /// Ground reflectance.
    pub albedo: f64,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            tilt: 35.0,
            azimuth: 180.0,
            cell: 1.0,
            setback: 0.6,
            packing: None,
            panel_watts: 450.0,
            panel_m2: 2.0,
            performance_ratio: 0.8,
            albedo: 0.2,
        }
    }
}

impl Params {
    pub fn packing(&self) -> f64 {
        self.packing.unwrap_or(if self.tilt <= 10.0 { 0.85 } else { 0.45 })
    }
}

/// Light available during one 10-minute step.
struct Step {
    dir: [f64; 3],
    /// Direct-normal sunshine × step length, Wh/m².
    dni_wh: f64,
}

/// One representative day, with the sun steps where shading is traced.
struct Day {
    steps: Vec<Step>,
    /// Daily diffuse and global horizontal sunshine, Wh/m².
    diffuse_wh: f64,
    global_wh: f64,
}

fn air_mass(alt_deg: f64) -> f64 {
    1.0 / (alt_deg.to_radians().sin() + 0.50572 * (alt_deg + 6.07995).powf(-1.6364))
}

fn build_day(lat: f64, lon: f64, m: usize, climate: &Climate) -> Day {
    struct Raw {
        dir: [f64; 3],
        alt: f64,
        sin_alt: f64,
        ghi_cs: f64,
    }
    let mut raw = Vec::new();
    let mut extra_wh = 0.0;
    for i in 0..(24.0 / STEP_H) as usize {
        let jd = sun::julian_day(YEAR, m as u32 + 1, 15, (i as f64 + 0.5) * STEP_H);
        let p = sun::position(jd, lat, lon);
        if p.altitude <= 0.0 {
            continue;
        }
        let i0 = SOLAR_CONSTANT / (p.distance_au * p.distance_au);
        let sin_alt = p.altitude.to_radians().sin();
        let dni_cs = i0 * 0.7f64.powf(air_mass(p.altitude).powf(0.678));
        let ghi_cs = dni_cs * sin_alt * 1.1; // +10% sky diffuse on clear days
        extra_wh += i0 * sin_alt * STEP_H;
        raw.push(Raw { dir: p.direction(), alt: p.altitude, sin_alt, ghi_cs });
    }
    let model_clear_wh: f64 = raw.iter().map(|r| r.ghi_cs * STEP_H).sum();
    let scale = match climate.clrsky {
        Some(c) if model_clear_wh > 0.0 => c[m] * 1000.0 / model_clear_wh,
        _ => 1.0,
    };
    let weather = climate.weather_ratio(m);

    let global_wh = model_clear_wh * scale * weather;
    let kt = if extra_wh > 0.0 { (global_wh / extra_wh).clamp(0.05, 0.85) } else { 0.5 };
    // Liu & Jordan: share of the daily sunshine that arrives as diffuse sky light.
    let fd = (1.390 - 4.027 * kt + 5.531 * kt * kt - 3.108 * kt * kt * kt).clamp(0.1, 0.95);

    let steps = raw
        .iter()
        .filter(|r| r.alt >= MIN_ALTITUDE)
        .map(|r| {
            let ghi = r.ghi_cs * scale * weather;
            Step { dir: r.dir, dni_wh: ghi * (1.0 - fd) / r.sin_alt * STEP_H }
        })
        .collect();
    Day { steps, diffuse_wh: global_wh * fd, global_wh }
}

#[derive(Debug, Serialize)]
pub struct Cell {
    pub x: f64,
    pub y: f64,
    /// Yearly sunshine on a panel at this spot, kWh/m².
    pub annual: f64,
    /// annual / the same panel with no shade at all (1.0 = no shade).
    pub ratio: f64,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub roof_m2: f64,
    pub z: f64,
    pub cell_m: f64,
    pub cells: Vec<Cell>,
    pub good_m2: f64,
    pub panels: u32,
    pub kwp: f64,
    pub annual_kwh: f64,
    pub monthly_kwh: [f64; 12],
    /// kWh per installed kWp per year — the standard yield figure.
    pub specific_yield: f64,
    /// Average shade loss over the whole roof, percent.
    pub shade_loss_pct: f64,
    /// Yearly sunshine on an unshaded panel with these settings, kWh/m².
    pub unshaded_kwh_m2: f64,
    /// Yearly sunshine on flat open ground, kWh/m².
    pub horizontal_kwh_m2: f64,
    pub packing: f64,
    pub blockers: usize,
    /// Of those, how many have guessed heights (worth checking).
    pub blockers_guessed: usize,
    /// Height used for this roof and where it came from.
    pub height_m: f64,
    pub height_source: HeightSource,
    pub climate_source: String,
    pub millis: u128,
}

/// Points on the roof, one per grid cell, skipping the edge strip.
fn roof_grid(poly: &[P2], cell: f64, setback: f64) -> Vec<P2> {
    let bb = geo::bbox(poly);
    let mut pts = Vec::new();
    let mut y = bb[1] + cell / 2.0;
    while y < bb[3] {
        let mut x = bb[0] + cell / 2.0;
        while x < bb[2] {
            let p = [x, y];
            if geo::point_in_poly(p, poly) && geo::dist_to_edge(p, poly) >= setback {
                pts.push(p);
            }
            x += cell;
        }
        y += cell;
    }
    pts
}

pub fn analyze_roof(
    buildings: &[Building],
    roof_idx: usize,
    lat: f64,
    lon: f64,
    climate: &Climate,
    params: &Params,
) -> Report {
    let t_start = std::time::Instant::now();
    let roof = &buildings[roof_idx];
    let roof_m2 = geo::area(&roof.poly);
    // Keep the grid at ≤ 5000 points so huge roofs stay fast.
    let cell = params.cell.max((roof_m2 / 5000.0).sqrt());
    let z = roof.h + 0.3;
    let mut pts = roof_grid(&roof.poly, cell, params.setback);
    if pts.is_empty() {
        pts = roof_grid(&roof.poly, cell, 0.0);
    }

    let n = pts.len().max(1) as f64;
    let centre = [pts.iter().map(|p| p[0]).sum::<f64>() / n, pts.iter().map(|p| p[1]).sum::<f64>() / n];
    let scene = Scene::for_roof(buildings, centre, z, 800.0);
    let days: Vec<Day> = (0..12).map(|m| build_day(lat, lon, m, climate)).collect();
    let sky = sky_samples(96);

    let (beta, gamma) = (params.tilt.to_radians(), params.azimuth.to_radians());
    let normal = [beta.sin() * gamma.sin(), beta.sin() * gamma.cos(), beta.cos()];
    let sky_part = (1.0 + beta.cos()) / 2.0;
    let ground_part = params.albedo * (1.0 - beta.cos()) / 2.0;
    let cos_inc = |d: &[f64; 3]| (d[0] * normal[0] + d[1] * normal[1] + d[2] * normal[2]).max(0.0);

    // Monthly kWh/m² on a panel at one point; `None` scene = no shading at all.
    let monthly = |p: Option<P2>| -> [f64; 12] {
        let o = p.map(|p| [p[0], p[1], z]);
        let svf = match o {
            Some(o) => sky.iter().filter(|d| !scene.blocked(o, **d)).count() as f64 / sky.len() as f64,
            None => 1.0,
        };
        let mut out = [0.0; 12];
        for (m, day) in days.iter().enumerate() {
            let beam: f64 = day
                .steps
                .iter()
                .filter(|s| o.is_none_or(|o| !scene.blocked(o, s.dir)))
                .map(|s| s.dni_wh * cos_inc(&s.dir))
                .sum();
            let wh = beam + day.diffuse_wh * svf * sky_part + day.global_wh * ground_part;
            out[m] = wh * DAYS[m] / 1000.0;
        }
        out
    };

    let reference = monthly(None);
    let ref_annual: f64 = reference.iter().sum();
    let per_point: Vec<[f64; 12]> = pts.par_iter().map(|p| monthly(Some(*p))).collect();

    let cells: Vec<Cell> = pts
        .iter()
        .zip(&per_point)
        .map(|(p, mo)| {
            let annual: f64 = mo.iter().sum();
            Cell { x: p[0], y: p[1], annual, ratio: if ref_annual > 0.0 { annual / ref_annual } else { 0.0 } }
        })
        .collect();

    // "Good" spots lose at most 15% to shade — panels elsewhere rarely pay off.
    let good: Vec<usize> = (0..cells.len()).filter(|&i| cells[i].ratio >= 0.85).collect();
    let good_m2 = good.len() as f64 * cell * cell;
    let packing = params.packing();
    let panels = (good_m2 * packing / params.panel_m2).floor() as u32;
    let kwp = panels as f64 * params.panel_watts / 1000.0;
    let efficiency = params.panel_watts / (1000.0 * params.panel_m2);
    let panel_area = panels as f64 * params.panel_m2;

    let mut monthly_kwh = [0.0; 12];
    if !good.is_empty() {
        for m in 0..12 {
            let mean = good.iter().map(|&i| per_point[i][m]).sum::<f64>() / good.len() as f64;
            monthly_kwh[m] = mean * panel_area * efficiency * params.performance_ratio;
        }
    }
    let annual_kwh: f64 = monthly_kwh.iter().sum();
    let mean_ratio = cells.iter().map(|c| c.ratio).sum::<f64>() / cells.len().max(1) as f64;

    Report {
        roof_m2,
        z,
        cell_m: cell,
        good_m2,
        panels,
        kwp,
        annual_kwh,
        monthly_kwh,
        specific_yield: if kwp > 0.0 { annual_kwh / kwp } else { 0.0 },
        shade_loss_pct: (1.0 - mean_ratio) * 100.0,
        unshaded_kwh_m2: ref_annual,
        horizontal_kwh_m2: days.iter().zip(DAYS).map(|(d, n)| d.global_wh * n / 1000.0).sum(),
        packing,
        blockers: scene.blocker_count(),
        blockers_guessed: scene.guessed_count(roof_idx),
        height_m: roof.h,
        height_source: roof.height_source,
        climate_source: climate.source.clone(),
        millis: t_start.elapsed().as_millis(),
        cells,
    }
}

#[derive(Debug, Serialize)]
pub struct SunPoint {
    pub hour_utc: f64,
    pub altitude: f64,
    pub azimuth: f64,
    pub dir: [f64; 3],
}

/// The sun's path on the 15th of a month (1-12), every 10 minutes while up.
pub fn sun_path(lat: f64, lon: f64, month: u32) -> Vec<SunPoint> {
    (0..144)
        .filter_map(|i| {
            let h = i as f64 * STEP_H;
            let p = sun::position(sun::julian_day(YEAR, month.clamp(1, 12), 15, h), lat, lon);
            (p.altitude > 0.0).then(|| SunPoint { hour_utc: h, altitude: p.altitude, azimuth: p.azimuth, dir: p.direction() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64, s: f64, h: f64) -> Building {
        Building::new(0, vec![[x, y], [x + s, y], [x + s, y + s], [x, y + s]], 0.0, h)
    }

    /// Ulaanbaatar-like climate (NASA POWER ballpark), kWh/m²/day.
    fn ub_climate() -> Climate {
        Climate {
            allsky: [2.2, 3.3, 4.6, 5.6, 6.1, 6.0, 5.6, 5.0, 4.4, 3.3, 2.3, 1.8],
            clrsky: Some([2.6, 3.9, 5.5, 6.9, 7.6, 7.8, 7.4, 6.6, 5.4, 4.0, 2.8, 2.2]),
            source: "test".into(),
        }
    }

    #[test]
    fn open_roof_yield_is_plausible() {
        let b = vec![square(0.0, 0.0, 20.0, 10.0)];
        let r = analyze_roof(&b, 0, 47.92, 106.92, &ub_climate(), &Params::default());
        // Horizontal yearly sunshine must match the input climate exactly.
        let c = ub_climate();
        let expected: f64 = c.allsky.iter().zip(DAYS).map(|(v, d)| v * d).sum();
        assert!((r.horizontal_kwh_m2 - expected).abs() < 1.0, "{} vs {expected}", r.horizontal_kwh_m2);
        // A 35° south panel in a sunny cold climate gains vs flat ground.
        assert!(r.unshaded_kwh_m2 > r.horizontal_kwh_m2 * 1.1, "{}", r.unshaded_kwh_m2);
        assert!(r.shade_loss_pct < 1.0);
        // Typical yields in Mongolia are 1,300–1,700 kWh/kWp.
        assert!((1250.0..1800.0).contains(&r.specific_yield), "{}", r.specific_yield);
    }

    #[test]
    fn tower_to_the_south_casts_shade() {
        let b = vec![square(0.0, 0.0, 20.0, 10.0), square(-10.0, -40.0, 40.0, 60.0)];
        let r = analyze_roof(&b, 0, 47.92, 106.92, &ub_climate(), &Params::default());
        assert!(r.shade_loss_pct > 10.0, "{}", r.shade_loss_pct);
        // The northern half of the roof is further from the tower, so sunnier.
        let half = |north: bool| {
            let v: Vec<f64> = r.cells.iter().filter(|c| (c.y > 10.0) == north).map(|c| c.ratio).collect();
            v.iter().sum::<f64>() / v.len() as f64
        };
        assert!(half(true) > half(false));
    }

    #[test]
    fn winter_produces_less_than_summer() {
        let b = vec![square(0.0, 0.0, 20.0, 10.0)];
        let r = analyze_roof(&b, 0, 47.92, 106.92, &ub_climate(), &Params::default());
        assert!(r.monthly_kwh[11] < r.monthly_kwh[5]);
    }
}
