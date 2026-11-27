//! Local web server: the 3D viewer page plus a small JSON API.

use crate::climate::{self, Climate};
use crate::energy::{self, Params};
use crate::osm::{self, Building, USER_AGENT};
use crate::sunlight;
use anyhow::Result;
use axum::extract::{Query, State};
use axum::http::{StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub struct Area {
    pub lat: f64,
    pub lon: f64,
    pub buildings: Vec<Building>,
    pub climate: Climate,
}

/// Downloads buildings and climate for an area at the same time.
pub async fn load_area(client: &reqwest::Client, lat: f64, lon: f64, radius: f64) -> Result<Area> {
    let (buildings, climate) =
        tokio::join!(osm::fetch_buildings(client, lat, lon, radius), climate::fetch(client, lat, lon));
    let climate = climate.unwrap_or_else(|e| {
        eprintln!("climate: {e:#}; using fallback");
        Climate::fallback()
    });
    Ok(Area { lat, lon, buildings: buildings?, climate })
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(std::time::Duration::from_secs(90))
        .build()
        .expect("http client")
}

struct AppState {
    client: reqwest::Client,
    areas: Mutex<HashMap<String, Arc<Area>>>,
}

type Shared = Arc<AppState>;

struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        ApiError(StatusCode::BAD_GATEWAY, format!("{e:#}"))
    }
}

pub async fn serve(port: u16) -> Result<()> {
    let state = Arc::new(AppState { client: http_client(), areas: Mutex::new(HashMap::new()) });
    let app = Router::new()
        .route("/", get(|| async { Html(include_str!("../static/index.html")) }))
        .route(
            "/app.js",
            get(|| async { ([(header::CONTENT_TYPE, "text/javascript")], include_str!("../static/app.js")) }),
        )
        .route("/api/geocode", get(geocode))
        .route("/api/area", get(area))
        .route("/api/roof", post(roof))
        .route("/api/sunpath", get(sunpath))
        .route("/api/facade", post(facade))
        .route("/api/window", post(window))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    println!("solar-shade running at http://localhost:{port}  (Ctrl+C to stop)");
    axum::serve(listener, app).await?;
    Ok(())
}

#[derive(Deserialize)]
struct GeoQ {
    q: String,
}

async fn geocode(State(s): State<Shared>, Query(q): Query<GeoQ>) -> Result<Json<Value>, ApiError> {
    let resp: Vec<Value> = s
        .client
        .get("https://nominatim.openstreetmap.org/search")
        .query(&[("format", "jsonv2"), ("limit", "5"), ("q", q.q.as_str())])
        .send()
        .await
        .map_err(anyhow::Error::from)?
        .json()
        .await
        .map_err(anyhow::Error::from)?;
    let out: Vec<Value> = resp
        .iter()
        .filter_map(|r| {
            let lat: f64 = r["lat"].as_str()?.parse().ok()?;
            let lon: f64 = r["lon"].as_str()?.parse().ok()?;
            Some(json!({ "name": r["display_name"], "lat": lat, "lon": lon }))
        })
        .collect();
    Ok(Json(json!(out)))
}

#[derive(Deserialize)]
struct AreaQ {
    lat: f64,
    lon: f64,
    radius: Option<f64>,
}

async fn area(State(s): State<Shared>, Query(q): Query<AreaQ>) -> Result<Json<Value>, ApiError> {
    if !(-85.0..=85.0).contains(&q.lat) || !(-180.0..=180.0).contains(&q.lon) {
        return Err(ApiError(StatusCode::BAD_REQUEST, "latitude/longitude out of range".into()));
    }
    let radius = q.radius.unwrap_or(250.0).clamp(50.0, 600.0);
    let a = load_area(&s.client, q.lat, q.lon, radius).await?;
    let id = format!("{:.5},{:.5},{radius:.0}", q.lat, q.lon);
    let body = json!({
        "id": id, "lat": a.lat, "lon": a.lon, "radius": radius,
        "buildings": a.buildings, "climate": a.climate,
    });
    s.areas.lock().unwrap().insert(id, Arc::new(a));
    Ok(Json(body))
}

#[derive(Deserialize)]
struct RoofReq {
    area: String,
    building: usize,
    /// Height correction for the chosen building, metres.
    height: Option<f64>,
    #[serde(default)]
    params: Params,
}

async fn roof(State(s): State<Shared>, Json(r): Json<RoofReq>) -> Result<Json<Value>, ApiError> {
    let area = s
        .areas
        .lock()
        .unwrap()
        .get(&r.area)
        .cloned()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "area not loaded, search again".into()))?;
    if r.building >= area.buildings.len() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "no such building".into()));
    }
    let mut p = r.params;
    p.tilt = p.tilt.clamp(0.0, 90.0);
    p.cell = p.cell.clamp(0.5, 5.0);
    let report = tokio::task::spawn_blocking(move || {
        let mut buildings = area.buildings.clone();
        if let Some(h) = r.height.filter(|h| *h > 0.5 && *h < 1000.0) {
            buildings[r.building].h = h;
        }
        energy::analyze_roof(&buildings, r.building, area.lat, area.lon, &area.climate, &p)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(report)))
}

#[derive(Deserialize)]
struct SunQ {
    lat: f64,
    lon: f64,
    month: u32,
}

async fn sunpath(Query(q): Query<SunQ>) -> Json<Value> {
    Json(json!(energy::sun_path(q.lat, q.lon, q.month)))
}

#[derive(Deserialize)]
struct FacadeReq {
    area: String,
    building: usize,
    height: Option<f64>,
    /// A clicked point on a wall (local metres); only used by /api/window.
    x: Option<f64>,
    y: Option<f64>,
    z: Option<f64>,
}

/// Looks up the area and applies the height correction for the chosen building.
fn prepare(s: &AppState, r: &FacadeReq) -> Result<(Arc<Area>, Vec<Building>), ApiError> {
    let area = s
        .areas
        .lock()
        .unwrap()
        .get(&r.area)
        .cloned()
        .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "area not loaded, search again".into()))?;
    if r.building >= area.buildings.len() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "no such building".into()));
    }
    let mut buildings = area.buildings.clone();
    if let Some(h) = r.height.filter(|h| *h > 0.5 && *h < 1000.0) {
        buildings[r.building].h = h.max(buildings[r.building].min_h + 0.5);
    }
    Ok((area, buildings))
}

async fn facade(State(s): State<Shared>, Json(r): Json<FacadeReq>) -> Result<Json<Value>, ApiError> {
    let (area, buildings) = prepare(&s, &r)?;
    let report = tokio::task::spawn_blocking(move || {
        sunlight::analyze_facade(&buildings, r.building, area.lat, area.lon)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(report)))
}

async fn window(State(s): State<Shared>, Json(r): Json<FacadeReq>) -> Result<Json<Value>, ApiError> {
    let (area, buildings) = prepare(&s, &r)?;
    let (Some(x), Some(y), Some(z)) = (r.x, r.y, r.z) else {
        return Err(ApiError(StatusCode::BAD_REQUEST, "x, y and z are required".into()));
    };
    let report = tokio::task::spawn_blocking(move || {
        let w = sunlight::window_at(&buildings[r.building], [x, y], z);
        sunlight::analyze_window(&buildings, w, area.lat, area.lon)
    })
    .await
    .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json!(report)))
}
