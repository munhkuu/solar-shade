//! Building footprints and heights from OpenStreetMap (Overpass API).

use crate::geo::{self, P2, Projection};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// Public Overpass servers, tried in order (the main one is often busy).
const OVERPASS_URLS: [&str; 3] = [
    "https://overpass-api.de/api/interpreter",
    "https://overpass.private.coffee/api/interpreter",
    "https://maps.mail.ru/osm/tools/overpass/api/interpreter",
];
pub const USER_AGENT: &str = "solar-shade/0.1 (rooftop solar prototype)";
/// Assumed storey height when only `building:levels` is known.
const LEVEL_M: f64 = 3.0;

#[derive(Debug, Clone, Serialize)]
pub struct Building {
    pub osm_id: i64,
    /// Footprint in local metres (east, north), open ring.
    pub poly: Vec<P2>,
    /// Bottom of the volume above ground (non-zero for overhangs).
    pub min_h: f64,
    /// Roof height above ground, metres.
    pub h: f64,
    /// True when the height was guessed instead of read from the map.
    pub estimated: bool,
    pub kind: String,
    pub name: Option<String>,
    #[serde(skip)]
    pub bbox: [f64; 4],
}

impl Building {
    pub fn new(osm_id: i64, poly: Vec<P2>, min_h: f64, h: f64) -> Self {
        let bbox = geo::bbox(&poly);
        Self { osm_id, poly, min_h, h, estimated: false, kind: "yes".into(), name: None, bbox }
    }
}

#[derive(Deserialize)]
struct OverpassResp {
    elements: Vec<Element>,
}

#[derive(Deserialize)]
struct Element {
    #[serde(rename = "type")]
    kind: String,
    id: i64,
    #[serde(default)]
    tags: HashMap<String, String>,
    #[serde(default)]
    geometry: Vec<Option<LatLon>>,
    #[serde(default)]
    members: Vec<Member>,
}

#[derive(Deserialize)]
struct Member {
    #[serde(default)]
    role: String,
    #[serde(default)]
    geometry: Vec<Option<LatLon>>,
}

#[derive(Deserialize, Clone, Copy)]
struct LatLon {
    lat: f64,
    lon: f64,
}

pub fn cache_dir() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    let dir = PathBuf::from(home).join(".cache/solar-shade");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn url_encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Downloads (or loads from cache) every building within `radius` metres.
pub async fn fetch_buildings(
    client: &reqwest::Client,
    lat: f64,
    lon: f64,
    radius: f64,
) -> Result<Vec<Building>> {
    let path = cache_dir().join(format!("osm_{lat:.4}_{lon:.4}_{radius:.0}.json"));
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(_) => {
            let q = format!(
                "[out:json][timeout:60];(way[\"building\"](around:{radius},{lat},{lon});\
                 relation[\"building\"](around:{radius},{lat},{lon}););out geom;"
            );
            let mut errors = Vec::new();
            let mut found = None;
            for url in OVERPASS_URLS {
                let resp = client
                    .post(url)
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(format!("data={}", url_encode(&q)))
                    .send()
                    .await;
                match resp {
                    Ok(r) if r.status().is_success() => match r.text().await {
                        Ok(t) if t.trim_start().starts_with('{') => {
                            found = Some(t);
                            break;
                        }
                        Ok(_) => errors.push(format!("{url}: not JSON")),
                        Err(e) => errors.push(format!("{url}: {e}")),
                    },
                    Ok(r) => errors.push(format!("{url}: {}", r.status())),
                    Err(e) => errors.push(format!("{url}: {e}")),
                }
            }
            let Some(text) = found else {
                bail!("all OpenStreetMap servers failed, try again in a minute:\n  {}", errors.join("\n  "));
            };
            std::fs::write(&path, &text).ok();
            text
        }
    };
    let data: OverpassResp = serde_json::from_str(&raw).context("bad Overpass JSON")?;
    Ok(parse(data, Projection::new(lat, lon)))
}

fn parse(data: OverpassResp, proj: Projection) -> Vec<Building> {
    let mut out = Vec::new();
    for el in data.elements {
        let rings: Vec<Vec<LatLon>> = match el.kind.as_str() {
            "way" => vec![el.geometry.iter().flatten().copied().collect()],
            // Multipolygons: keep outer ways that are closed rings on their own.
            "relation" => el
                .members
                .iter()
                .filter(|m| m.role == "outer")
                .map(|m| m.geometry.iter().flatten().copied().collect())
                .collect(),
            _ => continue,
        };
        let (min_h, h, estimated) = heights(&el.tags);
        for ring in rings {
            let mut poly: Vec<P2> = ring.iter().map(|p| proj.to_local(p.lat, p.lon)).collect();
            if poly.len() > 1 && poly.first() == poly.last() {
                poly.pop();
            }
            if poly.len() < 3 || h <= min_h || geo::area(&poly) < 4.0 {
                continue;
            }
            let mut b = Building::new(el.id, poly, min_h, h);
            b.estimated = estimated;
            b.kind = el.tags.get("building").cloned().unwrap_or_default();
            b.name = el.tags.get("name").cloned();
            out.push(b);
        }
    }
    out
}

fn metres(s: &str) -> Option<f64> {
    let s = s.trim().trim_end_matches('m').trim().replace(',', ".");
    s.parse::<f64>().ok().filter(|v| v.is_finite() && *v >= 0.0)
}

/// Returns (min_height, height, estimated) for a building's tags.
fn heights(tags: &HashMap<String, String>) -> (f64, f64, bool) {
    let get = |k: &str| tags.get(k).and_then(|v| metres(v));
    let min_h = get("min_height")
        .or_else(|| get("building:min_level").map(|l| l * LEVEL_M))
        .unwrap_or(0.0);
    if let Some(h) = get("height") {
        return (min_h, h, false);
    }
    if let Some(levels) = get("building:levels") {
        let roof = get("roof:levels").unwrap_or(0.0);
        return (min_h, (levels + roof) * LEVEL_M, false);
    }
    let guess = match tags.get("building").map(String::as_str) {
        Some("garage" | "garages" | "shed" | "kiosk" | "carport" | "hut" | "ger") => 3.0,
        Some("house" | "detached" | "semidetached_house" | "terrace" | "bungalow" | "cabin") => 6.0,
        Some("apartments") => 27.0,
        Some("commercial" | "retail" | "office" | "school" | "university" | "hospital") => 12.0,
        Some("industrial" | "warehouse") => 8.0,
        _ => 9.0,
    };
    (min_h, min_h + guess, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn height_sources() {
        assert_eq!(heights(&tags(&[("height", "25 m")])), (0.0, 25.0, false));
        assert_eq!(heights(&tags(&[("building:levels", "5")])), (0.0, 15.0, false));
        assert_eq!(heights(&tags(&[("building", "house")])), (0.0, 6.0, true));
        assert_eq!(heights(&tags(&[("height", "12,5")])).1, 12.5);
    }

    #[test]
    fn parses_way() {
        let json = r#"{"elements":[{"type":"way","id":7,"tags":{"building":"yes","height":"10"},
          "geometry":[{"lat":47.9,"lon":106.9},{"lat":47.9001,"lon":106.9},
                      {"lat":47.9001,"lon":106.9002},{"lat":47.9,"lon":106.9}]}]}"#;
        let data: OverpassResp = serde_json::from_str(json).unwrap();
        let b = parse(data, Projection::new(47.9, 106.9));
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].poly.len(), 3);
        assert_eq!(b[0].h, 10.0);
    }
}
