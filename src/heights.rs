//! Height corrections the user made, remembered by OSM id.
//!
//! Stored in `~/.cache/solar-shade/heights.json` as
//! `{ "way/123": { "height": 24.0, "date": "2026-11-28T03:12:45Z", "source": "user", ... } }`
//! and applied to every area as it loads (web server and CLI).

use crate::osm::{Building, HeightSource};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Default storey height for the floors input, metres.
pub const DEFAULT_FLOOR_M: f64 = 3.0;
const MAX_H: f64 = 1000.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Correction {
    /// Roof height above ground, metres.
    pub height: f64,
    /// When it was saved, UTC (RFC 3339).
    pub date: String,
    /// Who made it. Always "user" for now.
    pub source: String,
    /// Number of floors, when the height was entered as floors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floors: Option<u32>,
    /// How it was made: "typed", "12 floors × 3.00 m", "copied from way/123 …".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// All corrections, keyed by `Building::key()` ("way/123").
pub type Corrections = BTreeMap<String, Correction>;

pub fn default_path() -> PathBuf {
    crate::osm::cache_dir().join("heights.json")
}

/// Reads the corrections file. A missing file is an empty list; a broken one is
/// an error (so nothing ever overwrites it by accident).
pub fn load(path: &Path) -> Result<Corrections> {
    match std::fs::read_to_string(path) {
        Ok(s) if s.trim().is_empty() => Ok(Corrections::new()),
        Ok(s) => serde_json::from_str(&s).with_context(|| format!("{} is not valid JSON", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Corrections::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Writes atomically (temp file + rename) so a crash never leaves half a file.
pub fn save(path: &Path, all: &Corrections) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(all)? + "\n")?;
    std::fs::rename(&tmp, path).with_context(|| format!("writing {}", path.display()))
}

/// Adds or replaces one correction on disk and returns the full list.
pub fn upsert(path: &Path, key: &str, c: Correction) -> Result<Corrections> {
    let mut all = load(path)?;
    all.insert(key.to_string(), c);
    save(path, &all)?;
    Ok(all)
}

/// Forgets one correction on disk. Returns true if there was one.
pub fn remove(path: &Path, key: &str) -> Result<bool> {
    let mut all = load(path)?;
    let had = all.remove(key).is_some();
    if had {
        save(path, &all)?;
    }
    Ok(had)
}

/// Puts a saved correction on a building (or takes it off with `None`).
pub fn set(b: &mut Building, c: Option<&Correction>) {
    match c {
        Some(c) if c.height > b.min_h + 0.5 && c.height < MAX_H => {
            b.h = c.height;
            b.height_source = HeightSource::Corrected;
            b.correction = Some(c.clone());
        }
        Some(_) => {} // impossible for this footprint (e.g. below min_height): ignore
        None => {
            b.h = b.map_h;
            b.height_source = b.map_source;
            b.correction = None;
        }
    }
}

/// Applies every matching correction. Returns how many buildings changed.
pub fn apply(buildings: &mut [Building], all: &Corrections) -> usize {
    let mut n = 0;
    for b in buildings.iter_mut() {
        if let Some(c) = all.get(&b.key()) {
            set(b, Some(c));
            n += usize::from(b.height_source == HeightSource::Corrected);
        }
    }
    n
}

/// Loads `path` and applies it, warning (not failing) if the file is broken.
pub fn apply_saved(buildings: &mut [Building], path: &Path) -> usize {
    match load(path) {
        Ok(all) => apply(buildings, &all),
        Err(e) => {
            eprintln!("height corrections not applied: {e:#}");
            0
        }
    }
}

/// The three ways to give a height in the UI.
pub enum Input<'a> {
    Metres(f64),
    Floors { floors: u32, floor_h: f64 },
    CopyFrom(&'a Building),
}

/// Works out the corrected height for `target` and builds the record to save.
pub fn resolve(target: &Building, input: Input, date: String) -> Result<Correction> {
    let (height, floors, note) = match input {
        Input::Metres(h) => (h, None, "typed".to_string()),
        Input::Floors { floors, floor_h } => {
            if !(1..=300).contains(&floors) {
                bail!("floors must be between 1 and 300");
            }
            if !(2.0..=8.0).contains(&floor_h) {
                bail!("floor height must be between 2 and 8 m");
            }
            let h = target.min_h + floors as f64 * floor_h;
            (h, Some(floors), format!("{floors} floors × {floor_h:.2} m"))
        }
        Input::CopyFrom(n) => {
            if n.key() == target.key() {
                bail!("pick a different building to copy from");
            }
            let name = n.name.as_deref().map(|s| format!(" \"{s}\"")).unwrap_or_default();
            let what = format!("copied from {}{name} ({})", n.key(), n.height_source.label());
            (n.h, n.correction.as_ref().and_then(|c| c.floors), what)
        }
    };
    if !height.is_finite() || height <= target.min_h + 0.5 || height >= MAX_H {
        bail!("height must be above {:.1} m and below {MAX_H} m", target.min_h + 0.5);
    }
    let height = (height * 100.0).round() / 100.0;
    Ok(Correction { height, date, source: "user".into(), floors, note: Some(note) })
}

/// Current UTC time as "YYYY-MM-DDTHH:MM:SSZ" (no date crate needed).
pub fn now_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    format_utc(secs)
}

fn format_utc(secs: i64) -> String {
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn building(id: i64, h: f64, source: HeightSource) -> Building {
        let mut b = Building::new(id, vec![[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]], 0.0, h);
        b.height_source = source;
        b.map_source = source;
        b
    }

    fn corr(h: f64) -> Correction {
        Correction { height: h, date: "2026-11-28T00:00:00Z".into(), source: "user".into(), floors: None, note: None }
    }

    fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("solar-shade-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("heights.json")
    }

    #[test]
    fn missing_file_is_empty() {
        let p = temp_file("missing");
        assert!(load(&p).unwrap().is_empty());
    }

    #[test]
    fn save_load_round_trip() {
        let p = temp_file("roundtrip");
        upsert(&p, "way/1", corr(24.0)).unwrap();
        let all = upsert(&p, "relation/2", Correction { floors: Some(4), ..corr(12.0) }).unwrap();
        assert_eq!(all.len(), 2);
        let back = load(&p).unwrap();
        assert_eq!(back, all);
        assert_eq!(back["way/1"].source, "user");
        // Replacing keeps one entry per building.
        upsert(&p, "way/1", corr(30.0)).unwrap();
        assert_eq!(load(&p).unwrap()["way/1"].height, 30.0);
        assert!(remove(&p, "way/1").unwrap());
        assert!(!remove(&p, "way/1").unwrap());
        assert_eq!(load(&p).unwrap().len(), 1);
    }

    #[test]
    fn broken_file_is_an_error_and_never_overwritten() {
        let p = temp_file("broken");
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "{ not json").unwrap();
        assert!(load(&p).is_err());
        assert!(upsert(&p, "way/1", corr(5.0)).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ not json");
        // Loading an area still works, just without corrections.
        let mut bs = vec![building(1, 3.0, HeightSource::Map)];
        assert_eq!(apply_saved(&mut bs, &p), 0);
        assert_eq!(bs[0].h, 3.0);
    }

    #[test]
    fn apply_matches_type_and_id() {
        let mut bs = vec![building(1, 3.0, HeightSource::Map), building(2, 9.0, HeightSource::Guessed)];
        bs[1].osm_type = "relation".into();
        let mut all = Corrections::new();
        all.insert("way/1".into(), corr(48.0)); // e.g. the Government Palace, mapped at 3 m
        all.insert("way/2".into(), corr(20.0)); // wrong type: must not touch relation/2
        assert_eq!(apply(&mut bs, &all), 1);
        assert_eq!((bs[0].h, bs[0].height_source, bs[0].map_h), (48.0, HeightSource::Corrected, 3.0));
        assert_eq!((bs[1].h, bs[1].height_source), (9.0, HeightSource::Guessed));
    }

    #[test]
    fn removing_restores_the_map_height() {
        let mut b = building(1, 9.0, HeightSource::Guessed);
        set(&mut b, Some(&corr(15.0)));
        assert_eq!(b.height_source, HeightSource::Corrected);
        set(&mut b, None);
        assert_eq!((b.h, b.height_source, b.correction.is_none()), (9.0, HeightSource::Guessed, true));
    }

    #[test]
    fn impossible_correction_is_ignored() {
        let mut b = building(1, 20.0, HeightSource::Map);
        b.min_h = 10.0;
        set(&mut b, Some(&corr(8.0)));
        assert_eq!((b.h, b.height_source), (20.0, HeightSource::Map));
    }

    #[test]
    fn resolve_floors_and_neighbour() {
        let target = building(1, 9.0, HeightSource::Guessed);
        let c = resolve(&target, Input::Floors { floors: 12, floor_h: 3.2 }, now_utc()).unwrap();
        assert_eq!((c.height, c.floors), (38.4, Some(12)));
        assert_eq!(c.note.as_deref(), Some("12 floors × 3.20 m"));

        let mut n = building(2, 27.5, HeightSource::Map);
        n.name = Some("Blue Sky".into());
        let c = resolve(&target, Input::CopyFrom(&n), now_utc()).unwrap();
        assert_eq!(c.height, 27.5);
        assert!(c.note.unwrap().contains("way/2 \"Blue Sky\""));

        assert!(resolve(&target, Input::CopyFrom(&target), now_utc()).is_err());
        assert!(resolve(&target, Input::Metres(0.2), now_utc()).is_err());
        assert!(resolve(&target, Input::Metres(f64::NAN), now_utc()).is_err());
        assert!(resolve(&target, Input::Floors { floors: 0, floor_h: 3.0 }, now_utc()).is_err());
    }

    #[test]
    fn utc_dates() {
        assert_eq!(format_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_utc(1_795_833_045), "2026-11-28T02:30:45Z");
        assert_eq!(format_utc(951_782_400), "2000-02-29T00:00:00Z");
    }
}
