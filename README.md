# solar-shade

Several tools on one line-of-sight engine:

- **Roof solar:** how much solar power a roof can make, and what shades it.
- **Window sunlight:** how many hours of direct sun every window on every floor
  gets, what blocks it, and whether it meets the Korean courts' winter sunlight
  standard (일조권): on 21 Dec, 2 h unbroken sun between 09:00 and 15:00, or 4 h in total between 08:00 and 16:00.
- **CCTV planner:** place cameras on walls or poles and see what they cover,
  how sharply (EN 62676-4 detect / observe / recognise / identify), and where
  the blind spots are; get a suggested next camera and a printable installer plan.
- **Drone check:** plan a flight and see where buildings block your line of
  sight to the drone, where it passes too close to a building, and where it goes
  past your own distance or height limits.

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
(add `&mode=sun` for window sunlight, `&mode=cctv` for the CCTV planner, `&mode=drone` for the drone check).

In sunlight mode, click a building and press *Analyse all windows* to colour
its facade, then click any wall for that window's 21 December timeline, sun
hours by month, how much sky it sees, and the buildings that block its sun.

In the CCTV planner, click the ground for a camera on a pole or a wall to fix
one there. Drag the orange dot to aim it (heading and tilt), drag the camera to
move it, and set lens (2.8 / 4 / 6 mm on a 1/2.8" sensor or any angle), mount
height, tilt, resolution and range in the sidebar. Draw the site outline for a
real coverage number (otherwise it checks 100 m around the cameras).
*Suggest next camera* tries spots every ~5 m along walls and every 8 m on poles
and adds the one that covers the most blind area. *Print installer plan* opens
an A4 page with the coverage map, camera GPS positions and settings, and the
largest blind spots. Cameras and the outline are kept in the browser per area.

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

## Drone check

Click the map where you will stand (the pilot), then click to add waypoints
and set each one's height above the ground. Drag any point to move it. Every
5 m along the path the drone is checked from your eye:

- **Line of sight:** is the straight line from your eye to the drone free of
  buildings, and if not, which building is in the way.
- **Distance:** across the ground and in a straight line (slant).
- **Clearance:** the gap to the nearest building, split into across and above/below.

The path turns **green** (in sight and clear), **red** (a building blocks the
view) or **orange** (too close to a building, or past your limits). The summary
gives the share of the path in sight and lists the worst stretches; click one to
draw the sight line and highlight the building. **Move pilot to best spot**
tests a 25 × 25 grid of places to stand around the path (never inside a
building) and moves you to the one that keeps the most of the path in sight and
within your distance limit, with an undo.

Max distance, max height and minimum gap to buildings are **your settings**.
The defaults (500 m, 120 m, 10 m) are examples, not legal limits. Drone rules
differ by country (for example Mongolia and Korea) and by place, so check the
current local law and permits before you fly.

If you stand on a roof, set your eye height to the roof height plus your own;
the tool warns you when your spot is inside a building's outline.

API: `POST /api/drone` and `POST /api/drone/best` with
`{area, pilot: {x, y, h}, waypoints: [{x, y, h}], limits}` (local metres from
`/api/area`); `src/drone.rs` works in lat/lon and height above ground.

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

### CCTV coverage

1. Ground grid at 0.5 m inside the site outline (cells inside buildings are skipped).
2. Each cell is checked at 1.6 m, face height. A camera sees it when the point
   is inside its 16:9 picture and range, and the straight line from the lens is
   not blocked by a building. That line can go in any direction (also down), so
   `Scene::segment_blocker` clips it to each building's height band and tests
   the 2D piece against the footprint. The upward sun rays keep their own,
   faster test.
3. Pixel density = `res_w / (2 · depth · tan(hfov/2))`, depth along the camera's
   axis. EN 62676-4 grades: detect 25, observe 62, recognise 125, identify 250 px/m.
   Covered = detect level or better from at least one camera.

## Known limits

- Heights come from OpenStreetMap and are often missing (shown purple, guessed from
  building type) or wrong. Correct them (see *Fixing heights*) before trusting a result.
- No trees, chimneys, roof shapes or terrain. Every roof is treated as flat.
- Multipolygon buildings use outer rings only (courtyards count as roof).
- It's an estimate for screening, not an installer's quote.
- CCTV: lens angles assume a distortion-free sensor (datasheets often list a
  wider angle). Trees, fences, parked cars, night lighting and IR reach are not
  modelled. Check positions on site.
- Drone check: the ground is flat (no hills or terrain yet), trees are not
  modelled, and only buildings inside the loaded map (300 m around the search
  point) are known; points beyond it are counted and flagged. "In sight" means
  no building in the way, not that a small drone is still visible to the eye.

## Tests

```sh
cargo test
```
