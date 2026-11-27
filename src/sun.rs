//! Sun position from date, UTC time and location.
//!
//! Uses the low-precision algorithm from the Astronomical Almanac
//! (about 0.01° accuracy between 1950 and 2050), which is far more
//! precise than the building data it is used with.

use std::f64::consts::PI;

const DEG: f64 = PI / 180.0;

/// Position of the sun as seen from one place at one moment.
#[derive(Debug, Clone, Copy)]
pub struct SunPos {
    /// Altitude above the horizon, degrees (negative = below).
    pub altitude: f64,
    /// Azimuth, degrees clockwise from north (90 = east, 180 = south).
    pub azimuth: f64,
    /// Earth–sun distance in astronomical units.
    pub distance_au: f64,
}

impl SunPos {
    /// Unit vector pointing at the sun in local east/north/up coordinates.
    pub fn direction(&self) -> [f64; 3] {
        let alt = self.altitude * DEG;
        let az = self.azimuth * DEG;
        [alt.cos() * az.sin(), alt.cos() * az.cos(), alt.sin()]
    }
}

/// Julian day for a Gregorian calendar date and UTC hour (fractional).
pub fn julian_day(year: i32, month: u32, day: u32, hour_utc: f64) -> f64 {
    let (mut y, mut m) = (year as f64, month as f64);
    if m <= 2.0 {
        y -= 1.0;
        m += 12.0;
    }
    let a = (y / 100.0).floor();
    let b = 2.0 - a + (a / 4.0).floor();
    (365.25 * (y + 4716.0)).floor() + (30.6001 * (m + 1.0)).floor() + day as f64 + b - 1524.5
        + hour_utc / 24.0
}

/// Sun position for a Julian day at latitude/longitude in degrees (east positive).
pub fn position(jd: f64, lat: f64, lon: f64) -> SunPos {
    let n = jd - 2451545.0;
    let l = (280.460 + 0.985_647_4 * n).rem_euclid(360.0);
    let g = ((357.528 + 0.985_600_3 * n).rem_euclid(360.0)) * DEG;
    let lambda = (l + 1.915 * g.sin() + 0.020 * (2.0 * g).sin()) * DEG;
    let eps = (23.439 - 0.000_000_4 * n) * DEG;

    let ra = (eps.cos() * lambda.sin()).atan2(lambda.cos());
    let dec = (eps.sin() * lambda.sin()).asin();

    let gmst_h = (18.697_374_558 + 24.065_709_824_419_08 * n).rem_euclid(24.0);
    let ha = (gmst_h * 15.0 + lon) * DEG - ra;

    let phi = lat * DEG;
    let alt = (phi.sin() * dec.sin() + phi.cos() * dec.cos() * ha.cos()).asin();
    let az = (-ha.sin()).atan2(dec.tan() * phi.cos() - phi.sin() * ha.cos());

    SunPos {
        altitude: alt / DEG,
        azimuth: (az / DEG).rem_euclid(360.0),
        distance_au: 1.000_14 - 0.016_71 * g.cos() - 0.000_14 * (2.0 * g).cos(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn j2000_epoch() {
        assert!((julian_day(2000, 1, 1, 12.0) - 2451545.0).abs() < 1e-9);
    }

    /// At solar noon on the June solstice the altitude is 90 - lat + 23.44.
    #[test]
    fn solstice_noon_ulaanbaatar() {
        let (lat, lon) = (47.92, 106.92);
        // Solar noon in UB is about 04:50 UTC; scan for the highest altitude.
        let best = (0..24 * 60)
            .map(|m| position(julian_day(2026, 6, 21, m as f64 / 60.0), lat, lon))
            .max_by(|a, b| a.altitude.total_cmp(&b.altitude))
            .unwrap();
        assert!((best.altitude - (90.0 - lat + 23.44)).abs() < 0.2, "{best:?}");
        assert!((best.azimuth - 180.0).abs() < 2.0, "{best:?}");
    }

    /// Sunrise at the equinox is close to due east everywhere.
    #[test]
    fn equinox_sunrise_east() {
        // Korean sunrise is before 00:00 UTC, so look for the below→above crossing.
        let alts: Vec<SunPos> = (0..24 * 60)
            .map(|m| position(julian_day(2026, 3, 20, m as f64 / 60.0), 37.28, 127.04))
            .collect();
        let rise = alts.windows(2).find(|w| w[0].altitude <= 0.0 && w[1].altitude > 0.0).unwrap()[1];
        assert!((rise.azimuth - 90.0).abs() < 2.0, "{rise:?}");
    }
}
