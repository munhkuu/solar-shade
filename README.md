# solar-shade

Two tools on one shadow engine:

- **Roof solar:** how much solar power a roof can make, and what shades it.
- **Window sunlight:** how many hours of direct sun every window on every floor
  gets, what blocks it, and whether it meets the Korean courts' winter sunlight
  standard (일조권): on 21 Dec, 2 h unbroken sun between 09:00 and 15:00, or 4 h in total between 08:00 and 16:00.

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
(add `&mode=sun` for window sunlight).

In sunlight mode, click a building and press *Analyse all windows* to colour
its facade, then click any wall for that window's 21 December timeline, sun
hours by month, how much sky it sees, and the buildings that block its sun.

Downloads are cached in `~/.cache/solar-shade/`.

## Fixing heights

OpenStreetMap heights are often missing or wrong, so every building is tagged
with where its height came from: **map**, **guessed** (purple, from the
building type) or **corrected** (green, by you). Select a building and either
type the metres, type the **floors** (× an editable floor height, 3 m by
default), or press **Copy height from a neighbour** and click another building.

Every correction is saved straight away by OSM id in
`~/.cache/solar-shade/heights.json` and applied whenever an area loads, in the
web viewer and the CLI. *Undo, use the map height* removes it.

```json
{ "relation/4432623": { "height": 21.0, "date": "2026-11-28T06:36:02Z",
                        "source": "user", "note": "typed" } }
```

From the CLI: `analyze --lat … --lon … --height 21 --save`. Reports say which
height was used and how many of the buildings that can shade the roof or window
have guessed heights.

## Event planner

For outdoor events: which spots in the audience can see the stage, and which can
read a screen. Draw a stage, the audience area, screens and obstacles (tents,
light towers, trees), then press *Check the views*. Every square metre is
coloured green (sees the stage well), amber (relies on a screen) or red (neither).

- **Stage:** 9 sight lines per spot to performers 1 m above the deck. A spot sees it
  well when half of them are clear and it's within the chosen distance (60 m by default).
- **Screens:** readable within 60° of the screen's axis, up to 8× the image height
  (the 4-6-8 rule of thumb) and no closer than about 1 m per mm of LED pixel pitch.
  A screen only counts if it's within 60° of the direction to the stage, because
  people face the stage.
- **Suggest a screen spot:** tries spots every 5 m around the audience and every 12 m
  inside it (delay towers) and picks the one that fixes the most red spots.
- **Print layout sheet:** a top-down plan with the numbers, for the event team.

Try it: `http://localhost:8080/?lat=47.9189&lon=106.9176&mode=venue&demo=1&suggest=1`
(a demo layout on Sükhbaatar Square).

Not modelled: people blocking each other, ground slope, sound. It's a planning aid,
not a crowd-safety assessment.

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
  building type) or wrong. Correct them (see *Fixing heights*) before trusting a result.
- No trees, chimneys, roof shapes or terrain. Every roof is treated as flat.
- Multipolygon buildings use outer rings only (courtyards count as roof).
- It's an estimate for screening, not an installer's quote.

## Tests

```sh
cargo test
```
