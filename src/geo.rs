//! Local flat-earth projection and 2D polygon helpers.
//!
//! Everything is in metres in a local east/north frame centred on the
//! search point. Over the ~1 km areas this tool works with, the error of
//! an equirectangular projection is far below the error of the map data.

pub type P2 = [f64; 2];

/// Converts lat/lon to local metres around a fixed origin.
#[derive(Debug, Clone, Copy)]
pub struct Projection {
    mx: f64,
    my: f64,
    lat0: f64,
    lon0: f64,
}

impl Projection {
    pub fn new(lat0: f64, lon0: f64) -> Self {
        let phi = lat0.to_radians();
        // WGS84 metres per degree at this latitude.
        let my = 111_132.92 - 559.82 * (2.0 * phi).cos() + 1.175 * (4.0 * phi).cos();
        let mx = 111_412.84 * phi.cos() - 93.5 * (3.0 * phi).cos();
        Self { mx, my, lat0, lon0 }
    }

    pub fn to_local(&self, lat: f64, lon: f64) -> P2 {
        [(lon - self.lon0) * self.mx, (lat - self.lat0) * self.my]
    }

    /// Inverse of [`Projection::to_local`]: local metres back to (lat, lon).
    pub fn to_latlon(&self, p: P2) -> (f64, f64) {
        (self.lat0 + p[1] / self.my, self.lon0 + p[0] / self.mx)
    }
}

/// Axis-aligned bounding box [min_x, min_y, max_x, max_y].
pub fn bbox(poly: &[P2]) -> [f64; 4] {
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in poly {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    b
}

/// Even-odd point-in-polygon test. The polygon must be open (last != first).
pub fn point_in_poly(p: P2, poly: &[P2]) -> bool {
    let mut inside = false;
    let n = poly.len();
    let mut j = n - 1;
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn cross(o: P2, a: P2, b: P2) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// True if segments p1-p2 and q1-q2 properly cross.
pub fn segments_intersect(p1: P2, p2: P2, q1: P2, q2: P2) -> bool {
    let d1 = cross(q1, q2, p1);
    let d2 = cross(q1, q2, p2);
    let d3 = cross(p1, p2, q1);
    let d4 = cross(p1, p2, q2);
    (d1 > 0.0) != (d2 > 0.0) && (d3 > 0.0) != (d4 > 0.0)
}

/// True if the segment a-b touches the polygon (crosses an edge or lies inside).
pub fn segment_hits_poly(a: P2, b: P2, poly: &[P2]) -> bool {
    if point_in_poly(a, poly) {
        return true;
    }
    let n = poly.len();
    (0..n).any(|i| segments_intersect(a, b, poly[i], poly[(i + 1) % n]))
}

/// Where the segment a→b first touches the polygon, as a fraction 0..=1 of
/// its length (0 when `a` is already inside). None if it never touches.
pub fn segment_poly_entry(a: P2, b: P2, poly: &[P2]) -> Option<f64> {
    if point_in_poly(a, poly) {
        return Some(0.0);
    }
    let n = poly.len();
    (0..n)
        .filter_map(|i| {
            let (q1, q2) = (poly[i], poly[(i + 1) % n]);
            if !segments_intersect(a, b, q1, q2) {
                return None;
            }
            let (d1, d2) = (cross(q1, q2, a), cross(q1, q2, b));
            Some(d1 / (d1 - d2))
        })
        .min_by(f64::total_cmp)
}

/// Distance from point p to segment a-b.
pub fn dist_to_segment(p: P2, a: P2, b: P2) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0)
    };
    let (cx, cy) = (a[0] + t * dx - p[0], a[1] + t * dy - p[1]);
    (cx * cx + cy * cy).sqrt()
}

/// Distance from p to the nearest polygon edge.
pub fn dist_to_edge(p: P2, poly: &[P2]) -> f64 {
    let n = poly.len();
    (0..n)
        .map(|i| dist_to_segment(p, poly[i], poly[(i + 1) % n]))
        .fold(f64::MAX, f64::min)
}

/// Signed shoelace area: positive when the ring runs counter-clockwise.
pub fn signed_area(poly: &[P2]) -> f64 {
    let n = poly.len();
    let s: f64 = (0..n)
        .map(|i| {
            let (a, b) = (poly[i], poly[(i + 1) % n]);
            a[0] * b[1] - b[0] * a[1]
        })
        .sum();
    s / 2.0
}

/// Polygon area (always positive).
pub fn area(poly: &[P2]) -> f64 {
    signed_area(poly).abs()
}

/// Outward unit normal of edge a→b for a ring with the given winding.
pub fn outward_normal(a: P2, b: P2, ccw: bool) -> P2 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len = (dx * dx + dy * dy).sqrt().max(1e-9);
    if ccw { [dy / len, -dx / len] } else { [-dy / len, dx / len] }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SQ: [P2; 4] = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];

    #[test]
    fn inside_outside() {
        assert!(point_in_poly([5.0, 5.0], &SQ));
        assert!(!point_in_poly([15.0, 5.0], &SQ));
    }

    #[test]
    fn segment_crossing() {
        assert!(segment_hits_poly([-5.0, 5.0], [5.0, 5.0], &SQ));
        assert!(!segment_hits_poly([-5.0, 5.0], [-1.0, 5.0], &SQ));
        assert!(segment_hits_poly([2.0, 2.0], [3.0, 3.0], &SQ)); // fully inside
        assert!(segment_hits_poly([-5.0, 5.0], [15.0, 5.0], &SQ)); // passes through
    }

    #[test]
    fn area_and_edges() {
        assert!((area(&SQ) - 100.0).abs() < 1e-9);
        assert!((dist_to_edge([5.0, 2.0], &SQ) - 2.0).abs() < 1e-9);
    }

    #[test]
    fn projection_scale() {
        let p = Projection::new(47.92, 106.92);
        let d = p.to_local(47.93, 106.92);
        assert!((d[1] - 1112.0).abs() < 5.0, "{d:?}");
        let (lat, lon) = p.to_latlon(p.to_local(47.9234, 106.9171));
        assert!((lat - 47.9234).abs() < 1e-9 && (lon - 106.9171).abs() < 1e-9);
    }

    #[test]
    fn segment_entry_fraction() {
        let t = segment_poly_entry([-10.0, 5.0], [10.0, 5.0], &SQ).unwrap();
        assert!((t - 0.5).abs() < 1e-9, "{t}");
        assert_eq!(segment_poly_entry([5.0, 5.0], [20.0, 5.0], &SQ), Some(0.0));
        assert_eq!(segment_poly_entry([-10.0, 5.0], [-1.0, 5.0], &SQ), None);
    }
}
