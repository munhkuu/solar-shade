//! Printable installer plan for the CCTV planner: one A4 page (or two) with
//! the coverage map as SVG, the camera list and the blind spots.

use crate::cctv::{self, BLIND_COLOR, Camera, CoverageReport, DORI, LOW_COLOR, Mount};
use crate::geo::{P2, Projection};
use crate::osm::Building;
use std::fmt::Write;

const COMPASS: [&str; 8] = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn compass_name(deg: f64) -> &'static str {
    COMPASS[((deg.rem_euclid(360.0) / 45.0).round() as usize) % 8]
}

/// Today's date (UTC) as YYYY-MM-DD, without a date crate.
fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    civil_date((secs / 86_400) as i64)
}

/// Days since 1970-01-01 → YYYY-MM-DD (Howard Hinnant's algorithm).
fn civil_date(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

/// Map frame: local metres → SVG units (1 unit = 1 m, north up).
struct Frame {
    minx: f64,
    maxy: f64,
    w: f64,
    h: f64,
}

impl Frame {
    fn x(&self, x: f64) -> f64 {
        x - self.minx
    }
    fn y(&self, y: f64) -> f64 {
        self.maxy - y
    }
}

/// How far the camera's frame reaches over the ground (to the top edge of the
/// picture, or the range).
fn ground_reach(c: &Camera) -> f64 {
    let half_v = ((c.hfov.to_radians() / 2.0).tan() * 9.0 / 16.0).atan();
    let top = c.tilt.to_radians() - half_v;
    if top > 0.01 { (c.height / top.tan()).min(c.range) } else { c.range }
}

fn svg_map(r: &CoverageReport, cams: &[Camera], buildings: &[Building], polygon: Option<&[P2]>) -> String {
    let g = r.grid;
    let pad = 6.0;
    let mut bb = [g.x0, g.y0, g.x0 + g.nx as f64 * g.cell, g.y0 + g.ny as f64 * g.cell];
    for c in cams {
        bb = [bb[0].min(c.x), bb[1].min(c.y), bb[2].max(c.x), bb[3].max(c.y)];
    }
    let f = Frame { minx: bb[0] - pad, maxy: bb[3] + pad, w: bb[2] - bb[0] + 2.0 * pad, h: bb[3] - bb[1] + 2.0 * pad };
    let unit = (f.w.max(f.h) / 180.0).max(0.25); // line/label scale for this map size
    let mut s = String::new();
    let _ = write!(
        s,
        r#"<svg viewBox="0 0 {:.1} {:.1}" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="Coverage map">"#,
        f.w, f.h
    );
    let _ = write!(s, r##"<rect width="100%" height="100%" fill="#f8f7f4"/>"##);

    // Coverage: one path per class, built from runs of equal cells in each row.
    let classes: Vec<(&str, Box<dyn Fn(usize) -> bool>)> = {
        let mut v: Vec<(&str, Box<dyn Fn(usize) -> bool>)> = vec![
            (BLIND_COLOR, Box::new(|k| r.level[k] == 0 && r.px[k] == 0)),
            (LOW_COLOR, Box::new(|k| r.level[k] == 0 && r.px[k] > 0)),
        ];
        for (lv, (_, _, col)) in DORI.iter().enumerate() {
            let want = lv as u8 + 1;
            v.push((col, Box::new(move |k| r.level[k] == want)));
        }
        v
    };
    for (colour, is) in &classes {
        let mut d = String::new();
        for j in 0..g.ny {
            let mut i = 0;
            while i < g.nx {
                if !is(j * g.nx + i) {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < g.nx && is(j * g.nx + i) {
                    i += 1;
                }
                let x = f.x(g.x0 + start as f64 * g.cell);
                let y = f.y(g.y0 + (j + 1) as f64 * g.cell);
                let _ = write!(d, "M{x:.2} {y:.2}h{:.2}v{:.2}h-{:.2}z", (i - start) as f64 * g.cell, g.cell, (i - start) as f64 * g.cell);
            }
        }
        if !d.is_empty() {
            let op = if *colour == BLIND_COLOR { 0.45 } else { 0.85 };
            let _ = write!(s, r#"<path d="{d}" fill="{colour}" fill-opacity="{op}"/>"#);
        }
    }

    // Buildings.
    let view_bb = [bb[0] - pad, bb[1] - pad, bb[2] + pad, bb[3] + pad];
    for b in buildings {
        if b.bbox[2] < view_bb[0] || b.bbox[0] > view_bb[2] || b.bbox[3] < view_bb[1] || b.bbox[1] > view_bb[3] {
            continue;
        }
        let pts: Vec<String> = b.poly.iter().map(|p| format!("{:.2},{:.2}", f.x(p[0]), f.y(p[1]))).collect();
        let _ = write!(
            s,
            r##"<polygon points="{}" fill="#cfcac1" stroke="#8a857c" stroke-width="{:.2}"/>"##,
            pts.join(" "),
            unit * 0.4
        );
    }

    // Blind-spot outlines.
    if !r.outline.is_empty() {
        let mut d = String::new();
        for e in &r.outline {
            let _ = write!(d, "M{:.2} {:.2}L{:.2} {:.2}", f.x(e[0]), f.y(e[1]), f.x(e[2]), f.y(e[3]));
        }
        let _ = write!(s, r#"<path d="{d}" stroke="{BLIND_COLOR}" stroke-width="{:.2}" fill="none"/>"#, unit * 0.5);
    }

    // Drawn site outline.
    if let Some(p) = polygon.filter(|p| p.len() >= 3) {
        let pts: Vec<String> = p.iter().map(|q| format!("{:.2},{:.2}", f.x(q[0]), f.y(q[1]))).collect();
        let _ = write!(
            s,
            r##"<polygon points="{}" fill="none" stroke="#1d1d1f" stroke-width="{:.2}" stroke-dasharray="{:.2} {:.2}"/>"##,
            pts.join(" "),
            unit * 0.6,
            unit * 2.0,
            unit * 1.2
        );
    }

    // Cameras: view wedge, dot and number.
    for (n, c) in cams.iter().enumerate() {
        let (cx, cy) = (f.x(c.x), f.y(c.y));
        let reach = ground_reach(c);
        let (a1, a2) = ((c.heading - c.hfov / 2.0).to_radians(), (c.heading + c.hfov / 2.0).to_radians());
        let (x1, y1) = (cx + reach * a1.sin(), cy - reach * a1.cos());
        let (x2, y2) = (cx + reach * a2.sin(), cy - reach * a2.cos());
        let _ = write!(
            s,
            r##"<path d="M{cx:.2} {cy:.2}L{x1:.2} {y1:.2}A{reach:.2} {reach:.2} 0 0 1 {x2:.2} {y2:.2}Z" fill="#1c7ed6" fill-opacity="0.08" stroke="#1c7ed6" stroke-width="{:.2}" stroke-dasharray="{:.2} {:.2}"/>"##,
            unit * 0.4,
            unit,
            unit
        );
        let rad = unit * 2.6;
        let _ = write!(
            s,
            r##"<circle cx="{cx:.2}" cy="{cy:.2}" r="{rad:.2}" fill="#1c7ed6" stroke="#fff" stroke-width="{:.2}"/><text x="{cx:.2}" y="{:.2}" font-size="{:.2}" text-anchor="middle" fill="#fff" font-weight="700" font-family="system-ui,sans-serif">{}</text>"##,
            unit * 0.5,
            cy + rad * 0.38,
            rad * 1.1,
            n + 1
        );
    }

    // Scale bar and north arrow, bottom left / top right.
    let target = f.w / 5.0;
    let bar = [2.0, 5.0, 10.0, 20.0, 25.0, 50.0, 100.0, 200.0]
        .into_iter()
        .filter(|v| *v <= target)
        .last()
        .unwrap_or(1.0);
    let (bx, by) = (unit * 3.0, f.h - unit * 4.0);
    let _ = write!(
        s,
        r##"<g font-family="system-ui,sans-serif" font-size="{fs:.2}" fill="#1d1d1f"><rect x="{bx:.2}" y="{:.2}" width="{bar:.2}" height="{:.2}" fill="#1d1d1f"/><text x="{bx:.2}" y="{:.2}">0</text><text x="{:.2}" y="{:.2}" text-anchor="end">{bar} m</text></g>"##,
        by,
        unit * 0.8,
        by - unit,
        bx + bar,
        by - unit,
        fs = unit * 2.4
    );
    let (nx, ny) = (f.w - unit * 5.0, unit * 3.0);
    let _ = write!(
        s,
        r##"<g font-family="system-ui,sans-serif"><path d="M{nx:.2} {ny:.2}l{:.2} {:.2}h-{:.2}z" fill="#1d1d1f"/><text x="{nx:.2}" y="{:.2}" font-size="{:.2}" text-anchor="middle" font-weight="700">N</text></g>"##,
        unit * 1.6,
        unit * 4.5,
        unit * 3.2,
        ny + unit * 7.5,
        unit * 2.6
    );
    s.push_str("</svg>");
    s
}

fn mount_text(c: &Camera, buildings: &[Building]) -> String {
    match (c.mount, c.building.and_then(|i| buildings.get(i))) {
        (Mount::Wall, Some(b)) => {
            let name = b.name.clone().unwrap_or_else(|| format!("building ({})", if b.kind.is_empty() { "unknown" } else { &b.kind }));
            format!("Wall of {}", esc(&name))
        }
        (Mount::Wall, None) => "Wall".into(),
        (Mount::Pole, _) => "Pole / post".into(),
    }
}

/// The whole plan page.
pub fn render(
    r: &CoverageReport,
    cams: &[Camera],
    buildings: &[Building],
    polygon: Option<&[P2]>,
    proj: Projection,
    title: &str,
) -> String {
    let title = if title.trim().is_empty() { "CCTV installer plan".to_string() } else { esc(title.trim()) };
    let map = svg_map(r, cams, buildings, polygon);
    let fmt0 = |v: f64| format!("{v:.0}");

    let mut rows = String::new();
    for (n, c) in cams.iter().enumerate() {
        let (lat, lon) = proj.to_latlon([c.x, c.y]);
        let st = r.per_camera.get(n);
        let lens = c.lens_mm.map(|f| format!("{f} mm, ")).unwrap_or_default();
        let dori = c.dori_m();
        let _ = write!(
            rows,
            "<tr><td class=n>{}</td><td>{}</td><td class=mono>{lat:.6}, {lon:.6}</td><td>{:.1} m</td>\
             <td>{:.0}° {}</td><td>{:.0}° down</td><td>{lens}{:.0}°</td><td>{:.0} px</td><td>{:.0} m</td>\
             <td>{:.1} / {:.1} m</td><td>{} m²</td></tr>",
            n + 1,
            mount_text(c, buildings),
            c.height,
            c.heading,
            compass_name(c.heading),
            c.tilt,
            c.hfov,
            c.res_w,
            c.range,
            dori[3],
            dori[2],
            st.map(|s| fmt0(s.covered_m2)).unwrap_or_default(),
        );
    }

    let mut blind = String::new();
    for (k, b) in r.blind_spots.iter().filter(|b| b.area_m2 >= 1.0).take(6).enumerate() {
        let (lat, lon) = proj.to_latlon([b.x, b.y]);
        let _ = write!(blind, "<li><b>{:.0} m²</b> around <span class=mono>{lat:.6}, {lon:.6}</span>{}</li>",
            b.area_m2, if k == 0 && b.area_m2 > r.area_m2 * 0.3 { " (the largest uncovered part)" } else { "" });
    }
    if blind.is_empty() {
        blind = "<li>No blind spots of 1 m² or more.</li>".into();
    }

    let mut legend = format!(r#"<span><i style="background:{BLIND_COLOR};opacity:.6"></i>Blind spot</span><span><i style="background:{LOW_COLOR}"></i>Seen, under 25 px/m</span>"#);
    for (t, name, col) in DORI {
        let _ = write!(legend, r#"<span><i style="background:{col}"></i>{name} ≥ {t:.0} px/m</span>"#);
    }

    let area_note = if r.drawn_area {
        "the site outline drawn on the map (dashed)".to_string()
    } else {
        format!("everything within {:.0} m of a camera (no site outline was drawn)", cctv::DEFAULT_RADIUS)
    };
    let (lat0, lon0) = proj.to_latlon([0.0, 0.0]);

    format!(
        r##"<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>{title}</title>
<style>
  @page {{ size: A4; margin: 12mm; }}
  * {{ box-sizing: border-box; }}
  body {{ font: 12px/1.45 system-ui, -apple-system, "Segoe UI", Roboto, sans-serif; color: #1d1d1f; margin: 0 auto; max-width: 190mm; padding: 16px; }}
  h1 {{ font-size: 20px; margin: 0; }}
  .meta {{ color: #6b6b70; margin: 2px 0 12px; }}
  .kpis {{ display: grid; grid-template-columns: repeat(4, 1fr); gap: 8px; margin-bottom: 12px; }}
  .kpi {{ border: 1px solid #e3e0da; border-radius: 8px; padding: 8px 10px; }}
  .kpi b {{ display: block; font-size: 20px; }}
  .kpi span {{ color: #6b6b70; font-size: 11px; }}
  .map {{ border: 1px solid #e3e0da; border-radius: 8px; overflow: hidden; }}
  .map svg {{ display: block; width: 100%; height: auto; max-height: 150mm; }}
  .legend {{ display: flex; flex-wrap: wrap; gap: 4px 14px; margin: 6px 0 14px; font-size: 11px; color: #444; }}
  .legend i {{ display: inline-block; width: 11px; height: 11px; border-radius: 2px; margin-right: 5px; vertical-align: -1px; }}
  h2 {{ font-size: 14px; margin: 14px 0 6px; }}
  table {{ width: 100%; border-collapse: collapse; font-size: 11px; }}
  th {{ text-align: left; font-weight: 600; color: #6b6b70; border-bottom: 1px solid #c9c5bd; padding: 4px; }}
  td {{ border-bottom: 1px solid #e3e0da; padding: 4px; vertical-align: top; }}
  td.n {{ font-weight: 700; color: #1c7ed6; }}
  .mono {{ font-family: ui-monospace, Menlo, Consolas, monospace; font-size: 10.5px; }}
  ul {{ margin: 0; padding-left: 18px; }}
  .note {{ color: #6b6b70; font-size: 10.5px; margin-top: 14px; }}
  .print {{ position: fixed; right: 16px; top: 16px; padding: 10px 18px; border-radius: 8px; border: 0;
    background: #e8590c; color: #fff; font: 600 14px system-ui, sans-serif; cursor: pointer; }}
  .camtable {{ break-inside: auto; }} tr {{ break-inside: avoid; }}
  @media print {{ .print {{ display: none; }} body {{ padding: 0; }} }}
</style></head><body>
<button class="print" onclick="print()">Print / save as PDF</button>
<h1>{title}</h1>
<div class="meta">{date} · site near {lat0:.5}, {lon0:.5} · {ncam} camera{plural} · checked at {th:.1} m above ground (face height)</div>
<div class="kpis">
  <div class="kpi"><b>{cov:.0}%</b><span>of the area covered (detect level or better)</span></div>
  <div class="kpi"><b>{ident:.0}%</b><span>at identify level (≥ 250 px/m)</span></div>
  <div class="kpi"><b>{blind_m2:.0} m²</b><span>blind spots</span></div>
  <div class="kpi"><b>{area:.0} m²</b><span>area checked</span></div>
</div>
<div class="map">{map}</div>
<div class="legend">{legend}<span><i style="background:#1c7ed6;opacity:.3"></i>Camera view (to the top of the picture)</span></div>
<h2>Cameras</h2>
<table class="camtable"><thead><tr><th>#</th><th>Mount</th><th>GPS (lat, lon)</th><th>Height</th><th>Aim</th><th>Tilt</th><th>Lens / view</th><th>Resolution</th><th>Range</th><th>Identify / recognise to</th><th>Covers</th></tr></thead>
<tbody>{rows}</tbody></table>
<h2>Largest blind spots</h2>
<ul>{blind}</ul>
<p class="note">How it was worked out: the area checked is {area_note}, on a {cell:.1} m grid. A spot counts as seen by a camera when a point {th:.1} m above it is inside the camera's picture and range and the straight line to it is not blocked by a building. Pixel density (pixels per metre at that point) is graded by EN 62676-4: detect 25, observe 62, recognise 125, identify 250 px/m. Aim is a compass bearing (0° = north, clockwise); tilt is below horizontal. Lens angles assume a 1/2.8" sensor without distortion; use the angle on your camera's datasheet if it differs.
Limits: building heights come from OpenStreetMap and can be wrong; trees, fences, cars, lighting at night, IR reach and lens distortion are not modelled. Check every position on site before drilling.
Map data © OpenStreetMap contributors.</p>
</body></html>"##,
        date = today(),
        ncam = cams.len(),
        plural = if cams.len() == 1 { "" } else { "s" },
        th = r.target_h,
        cov = r.covered_pct,
        ident = r.identify_pct,
        blind_m2 = r.blind_m2,
        area = r.area_m2,
        cell = r.grid.cell,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cctv::{Region, coverage};

    #[test]
    fn dates() {
        assert_eq!(civil_date(0), "1970-01-01");
        assert_eq!(civil_date(20_785), "2026-11-28");
        assert_eq!(civil_date(11_016), "2000-02-29");
    }

    #[test]
    fn plan_lists_cameras_and_escapes_names() {
        let mut b = Building::new(1, vec![[0.0, 10.0], [20.0, 10.0], [20.0, 20.0], [0.0, 20.0]], 0.0, 9.0);
        b.name = Some("<Shop & Co>".into());
        let bs = vec![b];
        let t = Camera {
            x: 0.0, y: 0.0, height: 4.0, heading: 0.0, tilt: 20.0, hfov: 70.0, res_w: 1920.0,
            range: 30.0, lens_mm: Some(4.0), mount: Mount::Pole, building: None,
        };
        let wall = cctv::mount_on_wall(&bs[0], 0, [10.0, 9.9], 3.0, &t);
        let cams = vec![t, wall];
        let poly = vec![[-20.0, -20.0], [30.0, -20.0], [30.0, 9.0], [-20.0, 9.0]];
        let r = coverage(&bs, &cams, &Region::Poly(poly.clone()), 1.6);
        let html = render(&r, &cams, &bs, Some(&poly), Projection::new(47.92, 106.92), "Yard <test>");
        assert!(html.contains("Yard &lt;test&gt;"));
        assert!(html.contains("Wall of &lt;Shop &amp; Co&gt;"));
        assert!(!html.contains("<Shop"));
        assert_eq!(html.matches("<td class=n>").count(), 2);
        assert!(html.contains("4 mm, 70°"));
        assert!(html.contains("<svg"));
    }
}
