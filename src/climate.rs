//! Monthly solar climate from NASA POWER (free, no API key).
//!
//! We use two long-term monthly averages of daily sunshine on flat ground:
//! all-sky (real weather, clouds included) and clear-sky. Their ratio tells
//! us how much the weather cuts the sunshine in each month.

use crate::osm::{USER_AGENT, cache_dir};
use anyhow::{Context, Result, bail};
use serde::Serialize;

const MONTHS: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];

#[derive(Debug, Clone, Serialize)]
pub struct Climate {
    /// Average daily all-sky horizontal sunshine per month, kWh/m²/day.
    pub allsky: [f64; 12],
    /// Average daily clear-sky horizontal sunshine per month, kWh/m²/day.
    pub clrsky: Option<[f64; 12]>,
    /// Where the numbers came from, shown in reports.
    pub source: String,
}

impl Climate {
    /// Used when NASA POWER can't be reached: no data, weather cuts 40%.
    pub fn fallback() -> Self {
        Self {
            allsky: [0.0; 12],
            clrsky: None,
            source: "default guess (NASA POWER unavailable): 60% of clear sky".into(),
        }
    }

    /// Fraction of clear-sky sunshine that actually arrives in month m (0-based).
    pub fn weather_ratio(&self, m: usize) -> f64 {
        match self.clrsky {
            Some(c) if c[m] > 0.0 && self.allsky[m] > 0.0 => (self.allsky[m] / c[m]).min(1.0),
            _ => 0.6,
        }
    }
}

fn month_values(v: &serde_json::Value, param: &str) -> Option<[f64; 12]> {
    let p = v.pointer(&format!("/properties/parameter/{param}"))?;
    let mut out = [0.0; 12];
    for (i, m) in MONTHS.iter().enumerate() {
        let x = p.get(*m)?.as_f64()?;
        if x < 0.0 {
            return None; // -999 = missing
        }
        out[i] = x;
    }
    Some(out)
}

pub async fn fetch(client: &reqwest::Client, lat: f64, lon: f64) -> Result<Climate> {
    let path = cache_dir().join(format!("power_{lat:.2}_{lon:.2}.json"));
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => {
            let url = format!(
                "https://power.larc.nasa.gov/api/temporal/climatology/point?\
                 parameters=ALLSKY_SFC_SW_DWN,CLRSKY_SFC_SW_DWN&community=RE\
                 &longitude={lon:.2}&latitude={lat:.2}&format=JSON"
            );
            let resp = client
                .get(url)
                .header("User-Agent", USER_AGENT)
                .send()
                .await
                .context("could not reach NASA POWER")?;
            if !resp.status().is_success() {
                bail!("NASA POWER returned {}", resp.status());
            }
            let text = resp.text().await?;
            std::fs::write(&path, &text).ok();
            text
        }
    };
    let v: serde_json::Value = serde_json::from_str(&raw)?;
    let allsky = month_values(&v, "ALLSKY_SFC_SW_DWN").context("NASA POWER: no all-sky data")?;
    Ok(Climate {
        allsky,
        clrsky: month_values(&v, "CLRSKY_SFC_SW_DWN"),
        source: "NASA POWER long-term monthly averages".into(),
    })
}
