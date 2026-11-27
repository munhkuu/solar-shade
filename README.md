# solar-shade

How much solar power can a roof make, and what shades it?

Type an address (or paste coordinates), click a roof, and get a shade heatmap,
panel count, kWp and yearly/monthly kWh. Everything is computed locally in
Rust from free open data:

- **Buildings:** OpenStreetMap via the Overpass API (footprints and heights)
- **Sunshine:** NASA POWER long-term monthly averages (all-sky and clear-sky)
- **Sun position:** Astronomical Almanac algorithm, every 10 min on the 15th of each month

## Run

```sh
cargo run --release -- serve            # open http://localhost:8080
cargo run --release -- analyze --lat 47.9189 --lon 106.9176 [--height 20] [--tilt 35]
```

Link straight to a place: `http://localhost:8080/?lat=47.9189&lon=106.9176&analyse=1`

Downloads are cached in `~/.cache/solar-shade/`.

## How it works

1. Grid the roof at 1 m (0.6 m keep-clear strip along the edges).
2. For each point, trace a ray toward the sun at every 10-minute step. Buildings
   are vertical prisms, so each ray test is a cheap 2D segment-vs-footprint check.
3. Direct light counts only when the ray is clear. Diffuse light is scaled by the
   share of sky the point can see (96 sky directions).
4. Clear-sky sunshine is scaled to NASA's clear-sky totals, cut by each month's
   real weather ratio, and split into direct/diffuse (Liu–Jordan).
5. Spots losing ≤15% to shade count as "good". kWh = good area × packing ×
   module efficiency × 0.8 performance ratio.

## Known limits

- Heights come from OpenStreetMap and are often missing (shown purple, guessed from
  building type) or wrong. Correct the height before trusting a result.
- No trees, chimneys, roof shapes or terrain. Every roof is treated as flat.
- Multipolygon buildings use outer rings only (courtyards count as roof).
- It's an estimate for screening, not an installer's quote.

## Tests

```sh
cargo test
```
