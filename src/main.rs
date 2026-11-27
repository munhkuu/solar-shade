//! solar-shade: rooftop solar potential from open map data.

mod climate;
mod energy;
mod geo;
mod osm;
mod server;
mod shade;
mod sun;
mod sunlight;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about = "Rooftop solar and shade analysis from OpenStreetMap + NASA POWER")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Start the 3D web viewer.
    Serve {
        #[arg(long, default_value_t = 8080)]
        port: u16,
    },
    /// Analyse the building at a point and print a report.
    Analyze {
        #[arg(long, allow_hyphen_values = true)]
        lat: f64,
        #[arg(long, allow_hyphen_values = true)]
        lon: f64,
        /// Search radius for surrounding buildings, metres.
        #[arg(long, default_value_t = 250.0)]
        radius: f64,
        #[arg(long, default_value_t = 35.0)]
        tilt: f64,
        #[arg(long, default_value_t = 180.0)]
        azimuth: f64,
        /// Override the building height, metres.
        #[arg(long)]
        height: Option<f64>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Serve { port } => server::serve(port).await,
        Cmd::Analyze { lat, lon, radius, tilt, azimuth, height } => {
            let client = server::http_client();
            let mut area = server::load_area(&client, lat, lon, radius).await?;
            let Some(idx) = pick_building(&area.buildings) else {
                bail!("no buildings found within {radius} m");
            };
            if let Some(h) = height {
                area.buildings[idx].h = h;
                area.buildings[idx].estimated = false;
            }
            let params = energy::Params { tilt, azimuth, ..Default::default() };
            let (b, c, p) = (area.buildings.clone(), area.climate.clone(), params.clone());
            let r = tokio::task::spawn_blocking(move || energy::analyze_roof(&b, idx, lat, lon, &c, &p)).await?;
            print_report(&area, idx, &params, &r);
            Ok(())
        }
    }
}

/// The building under the point, or else the nearest one.
fn pick_building(bs: &[osm::Building]) -> Option<usize> {
    if let Some(i) = bs.iter().position(|b| geo::point_in_poly([0.0, 0.0], &b.poly)) {
        return Some(i);
    }
    let dist = |b: &osm::Building| geo::dist_to_edge([0.0, 0.0], &b.poly);
    (0..bs.len()).min_by(|&a, &b| dist(&bs[a]).total_cmp(&dist(&bs[b])))
}

fn print_report(area: &server::Area, idx: usize, p: &energy::Params, r: &energy::Report) {
    let b = &area.buildings[idx];
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let name = b.name.as_deref().map(|n| format!(" \"{n}\"")).unwrap_or_default();
    println!("Building  OSM {} ({}){name}", b.osm_id, b.kind);
    let est = if b.estimated { "  (ESTIMATED from building type, check it, use --height)" } else { "" };
    println!("Height    {:.1} m{est}", b.h);
    println!("Roof      {:.0} m², {:.0} m² good for panels (≤15% shade loss)", r.roof_m2, r.good_m2);
    println!("Shade     {:.1}% average loss; {} nearby buildings can cast shadows", r.shade_loss_pct, r.blockers);
    println!(
        "Panels    {} × {:.0} W, {:.0}° tilt facing {:.0}° → {:.1} kWp (packing {:.0}%)",
        r.panels, p.panel_watts, p.tilt, p.azimuth, r.kwp, r.packing * 100.0
    );
    println!("Energy    {:.0} kWh/year = {:.0} kWh per kWp", r.annual_kwh, r.specific_yield);
    println!("Sunshine  {:.0} kWh/m²/yr on flat ground, {:.0} on an unshaded panel", r.horizontal_kwh_m2, r.unshaded_kwh_m2);
    let max = r.monthly_kwh.iter().cloned().fold(1.0, f64::max);
    for (m, v) in months.iter().zip(r.monthly_kwh) {
        println!("  {m} {v:>7.0} kWh {}", "█".repeat((v / max * 30.0).round() as usize));
    }
    println!("Climate   {}", r.climate_source);
    println!("Computed  {} roof points in {} ms", r.cells.len(), r.millis);
}
