// 3D viewer for solar-shade. All maths happens in the Rust server;
// this file only draws the scene and talks to /api/*.
import * as THREE from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { initCctv } from "/cctv.js";
import { initDrone } from "/drone.js";

const $ = (id) => document.getElementById(id);
const MONTHS = ["Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"];
const fmt = (n, d = 0) => n.toLocaleString("en-US", { maximumFractionDigits: d, minimumFractionDigits: d });

// ---------- scene ----------
const view = $("view");
const renderer = new THREE.WebGLRenderer({ antialias: true });
renderer.setPixelRatio(Math.min(devicePixelRatio, 2));
renderer.shadowMap.enabled = true;
renderer.shadowMap.type = THREE.PCFSoftShadowMap;
view.prepend(renderer.domElement);

const scene = new THREE.Scene();
scene.background = new THREE.Color(0xdfe7ee);
const camera = new THREE.PerspectiveCamera(45, 1, 1, 5000);
camera.position.set(-250, 300, 350);
const controls = new OrbitControls(camera, renderer.domElement);
controls.maxPolarAngle = Math.PI * 0.48;
controls.enableDamping = true;

scene.add(new THREE.HemisphereLight(0xffffff, 0x8899aa, 0.9));
const sunLight = new THREE.DirectionalLight(0xffffff, 2.2);
sunLight.castShadow = true;
sunLight.shadow.mapSize.set(4096, 4096);
sunLight.shadow.bias = -0.0004;
scene.add(sunLight, sunLight.target);

const world = new THREE.Group();
scene.add(world);

function resize() {
  const w = view.clientWidth, h = view.clientHeight;
  renderer.setSize(w, h);
  camera.aspect = w / h;
  camera.updateProjectionMatrix();
}
addEventListener("resize", resize);
resize();
renderer.setAnimationLoop(() => { controls.update(); renderer.render(scene, camera); });

// Local east/north/up metres → three.js (x = east, y = up, z = south).
const toThree = (x, y, z = 0) => new THREE.Vector3(x, z, -y);

// Same projection as src/geo.rs.
function projection(lat0, lon0) {
  const phi = lat0 * Math.PI / 180;
  const my = 111132.92 - 559.82 * Math.cos(2 * phi) + 1.175 * Math.cos(4 * phi);
  const mx = 111412.84 * Math.cos(phi) - 93.5 * Math.cos(3 * phi);
  return { fwd: (lat, lon) => [(lon - lon0) * mx, (lat - lat0) * my], mx, my };
}

// ---------- state ----------
let area = null, selected = -1, meshes = [], heat = null, sunPath = [];
let mode = "solar", facadeMesh = null, winMarker = null;
// CCTV planner tab (static/cctv.js), wired to the same scene.
const cctv = initCctv({ THREE, $, world, camera, controls, renderer, view, toThree, api, status, fmt });

// ---------- mode tabs ----------
const SUBTITLES = {
  solar: "How much solar power can this roof make, and what shades it?",
  sun: "How many hours of sun does each window get, and what blocks it?",
  venue: "Where can the crowd see the stage and read the screens?",
  cctv: "Where should the cameras go, and what can they see?",
  drone: "Can you keep your drone in sight the whole flight, and where do buildings get in the way?",
};
document.querySelectorAll(".tabs button").forEach((t) => t.addEventListener("click", () => setMode(t.dataset.mode)));
function setMode(m) {
  mode = m;
  document.querySelectorAll(".tabs button").forEach((t) => t.setAttribute("aria-selected", String(t.dataset.mode === m)));
  $("sub").textContent = SUBTITLES[m];
  $("solar-sec").hidden = m !== "solar";
  $("sun-sec").hidden = m !== "sun";
  $("venue-sec").hidden = m !== "venue";
  $("sel-sec").hidden = m === "venue" || m === "cctv" || m === "drone";
  $("drone-sec").hidden = $("drone-res").hidden = m !== "drone";
  // CCTV has its own steps 2–4 and no building selection or sun slider.
  for (const id of ["cctv-sec", "cctv-area-sec", "cctv-out-sec"]) $(id).hidden = m !== "cctv";
  $("shadow-sec").hidden = m === "cctv" || m === "drone";
  if (selected >= 0) meshes[selected].material = m === "cctv" || m === "drone" ? matFor(area.buildings[selected]) : matSel;
  cctv?.setActive(m === "cctv");
  document.querySelectorAll(".solar-only").forEach((e) => (e.hidden = m !== "solar"));
  $("step2").textContent = m === "solar" ? "2 · Click a roof" : "2 · Click a building";
  clearOverlays();
  if (area) $("hint").textContent = HINTS[m];
  drone.setActive(m === "drone"); // after the default hint, so it can show its own
  document.dispatchEvent(new CustomEvent("ss:mode", { detail: m }));
}
const HINTS = {
  solar: "Drag to orbit · scroll to zoom · click a roof",
  sun: "Click a building, then any of its walls for one window",
  venue: "Pick a tool on the left, then click the ground",
  cctv: "Click the ground or a wall to place a camera",
  drone: "Click where you will stand, then click to add waypoints",
};

function clearOverlays() {
  for (const o of [heat, facadeMesh, winMarker]) if (o) world.remove(o);
  heat = facadeMesh = winMarker = null;
  $("out").hidden = $("sun-out").hidden = $("win-out").hidden = true;
  status("an-status", ""); status("sun-status", "");
}
const matOk = new THREE.MeshStandardMaterial({ color: 0xd9d4cc, roughness: 0.9 });
const matEst = new THREE.MeshStandardMaterial({ color: 0xc9c0e0, roughness: 0.9 });
const matSel = new THREE.MeshStandardMaterial({ color: 0xff8a3d, roughness: 0.7 });
const matFix = new THREE.MeshStandardMaterial({ color: 0xa8dcc6, roughness: 0.9 });
const matFor = (b) => ({ guessed: matEst, corrected: matFix })[b.height_source] || matOk;
const SRC_LABEL = { map: "from the map", guessed: "guessed", corrected: "corrected by you" };
const srcTag = (b) => b.height_source === "guessed" ? ' <span class="tag">(height guessed)</span>' : "";
// Drone check tab (static/drone.js), wired to the same scene.
const drone = initDrone({ THREE, $, world, camera, controls, renderer, view, toThree, api, status, fmt, matFor,
  get meshes() { return meshes; } });

// ---------- loading an area ----------
$("search").addEventListener("submit", async (e) => {
  e.preventDefault();
  const q = $("q").value.trim();
  const m = q.match(/^\s*(-?\d+(?:\.\d+)?)\s*[, ]\s*(-?\d+(?:\.\d+)?)\s*$/);
  $("results-list").innerHTML = "";
  if (m) return loadArea(+m[1], +m[2]);
  status("load-status", "Searching…");
  try {
    const res = await api(`/api/geocode?q=${encodeURIComponent(q)}`);
    if (!res.length) return status("load-status", "Nothing found. Try another spelling, or paste coordinates.", true);
    status("load-status", "Pick one:");
    for (const r of res) {
      const b = document.createElement("button");
      b.textContent = r.name;
      b.title = r.name;
      b.onclick = () => { $("results-list").innerHTML = ""; loadArea(r.lat, r.lon); };
      $("results-list").append(b);
    }
  } catch (err) { status("load-status", err.message, true); }
});

async function loadArea(lat, lon) {
  status("load-status", "Downloading buildings and sunshine data… (up to ~30 s the first time)");
  $("hint").textContent = "Loading…";
  try {
    area = await api(`/api/area?lat=${lat}&lon=${lon}&radius=300`);
  } catch (err) {
    $("hint").textContent = "Search for a place to start";
    return status("load-status", err.message, true);
  }
  if (!area.buildings.length) return status("load-status", "No buildings mapped here. Try a spot nearby.", true);
  loadSummary();
  history.replaceState(null, "", `?lat=${lat}&lon=${lon}${mode !== "solar" ? `&mode=${mode}` : ""}`);
  buildScene();
  if (mode !== "venue") select(pickCentre(), true);
  cctv.onArea(area);
  drone.onArea(area);
  await loadSunPath();
}

function loadSummary() {
  const n = (s) => area.buildings.filter((b) => b.height_source === s).length;
  const est = n("guessed"), fix = n("corrected");
  status("load-status", `${area.buildings.length} buildings loaded` +
    (est ? `, ${est} with guessed heights (purple)` : "") +
    (fix ? `, ${fix} you corrected (green)` : "") + ".");
}

function extrude(b) {
  const shape = new THREE.Shape(b.poly.map(([x, y]) => new THREE.Vector2(x, y)));
  const g = new THREE.ExtrudeGeometry(shape, { depth: Math.max(0.5, b.h - b.min_h), bevelEnabled: false });
  g.rotateX(-Math.PI / 2);
  g.translate(0, b.min_h, 0);
  return g;
}

function buildScene() {
  world.clear();
  meshes = [];
  heat = facadeMesh = winMarker = null;
  selected = -1;
  const proj = projection(area.lat, area.lon);
  addGround(proj, area.radius + 150);
  area.buildings.forEach((b, i) => {
    const mesh = new THREE.Mesh(extrude(b), matFor(b));
    mesh.castShadow = mesh.receiveShadow = true;
    mesh.userData.idx = i;
    world.add(mesh);
    meshes.push(mesh);
  });
  const r = area.radius;
  Object.assign(sunLight.shadow.camera, { left: -r, right: r, top: r, bottom: -r, near: 1, far: 3000 });
  sunLight.shadow.camera.updateProjectionMatrix();
  document.dispatchEvent(new CustomEvent("ss:area"));
  $("hint").textContent = HINTS[mode];
}

// OpenStreetMap tiles laid flat as the ground.
function addGround(proj, r) {
  const z = 17, n = 2 ** z;
  const tx = (lon) => Math.floor((lon + 180) / 360 * n);
  const ty = (lat) => { const p = lat * Math.PI / 180; return Math.floor((1 - Math.log(Math.tan(p) + 1 / Math.cos(p)) / Math.PI) / 2 * n); };
  const tLon = (x) => x / n * 360 - 180;
  const tLat = (y) => Math.atan(Math.sinh(Math.PI * (1 - 2 * y / n))) * 180 / Math.PI;
  const dLat = r / proj.my, dLon = r / proj.mx;
  const x0 = tx(area.lon - dLon), x1 = tx(area.lon + dLon);
  const y0 = ty(area.lat + dLat), y1 = ty(area.lat - dLat);
  const loader = new THREE.TextureLoader();
  loader.crossOrigin = "anonymous";
  const base = new THREE.Mesh(new THREE.PlaneGeometry(r * 4, r * 4),
    new THREE.MeshStandardMaterial({ color: 0xe8e4dc }));
  base.rotation.x = -Math.PI / 2; base.position.y = -0.2; base.receiveShadow = true;
  world.add(base);
  for (let x = x0; x <= x1; x++) for (let y = y0; y <= y1; y++) {
    const [ax, ay] = proj.fwd(tLat(y), tLon(x)), [bx, by] = proj.fwd(tLat(y + 1), tLon(x + 1));
    const tex = loader.load(`https://tile.openstreetmap.org/${z}/${x}/${y}.png`);
    tex.colorSpace = THREE.SRGBColorSpace;
    const m = new THREE.Mesh(new THREE.PlaneGeometry(bx - ax, ay - by),
      new THREE.MeshStandardMaterial({ map: tex, roughness: 1 }));
    m.rotation.x = -Math.PI / 2;
    m.position.copy(toThree((ax + bx) / 2, (ay + by) / 2, -0.1));
    m.receiveShadow = true;
    world.add(m);
  }
}

function centroid(b) {
  return [b.poly.reduce((s, p) => s + p[0], 0) / b.poly.length, b.poly.reduce((s, p) => s + p[1], 0) / b.poly.length];
}

function pickCentre() {
  let best = -1, bestD = Infinity;
  area.buildings.forEach((b, i) => {
    const [cx, cy] = centroid(b);
    const d = cx * cx + cy * cy;
    if (d < bestD) { bestD = d; best = i; }
  });
  return best;
}

// ---------- selecting a roof ----------
const ray = new THREE.Raycaster();
let downAt = null;
renderer.domElement.addEventListener("pointerdown", (e) => { downAt = [e.clientX, e.clientY]; });
renderer.domElement.addEventListener("pointerup", (e) => {
  // The event planner (venue.js) and drone check (drone.js) handle their own clicks.
  if (mode === "venue" || mode === "drone") return;
  if (!area || !downAt || Math.hypot(e.clientX - downAt[0], e.clientY - downAt[1]) > 5) return;
  const rect = renderer.domElement.getBoundingClientRect();
  ray.setFromCamera(new THREE.Vector2(((e.clientX - rect.left) / rect.width) * 2 - 1,
    -((e.clientY - rect.top) / rect.height) * 2 + 1), camera);
  const hit = ray.intersectObjects(meshes)[0];
  if (mode === "cctv") return cctv.click(e, hit);
  if (!hit) return;
  const idx = hit.object.userData.idx;
  if (picking) return copyFrom(idx);
  const wall = hit.face && Math.abs(hit.face.normal.y) < 0.3;
  if (mode === "sun" && idx === selected && wall) return analyseWindow(hit.point);
  select(idx);
  if (mode === "sun" && wall) analyseWindow(hit.point);
});

function select(i, fly = false) {
  if (i < 0) return;
  stopPicking();
  if (selected >= 0) meshes[selected].material = matFor(area.buildings[selected]);
  selected = i;
  meshes[i].material = mode === "cctv" || mode === "drone" ? matFor(area.buildings[i]) : matSel;
  clearOverlays();
  status("height-status", "");
  $("go-sun").disabled = false;
  const b = area.buildings[i];
  $("sel").innerHTML = `<span class="bname"></span>${b.height_source === "guessed" ? '<span class="badge">height guessed</span>' : ""}`;
  $("sel").querySelector(".bname").textContent = b.name || `Building (${b.kind || "unknown type"})`;
  $("sel-form").hidden = false;
  showHeight(b);
  $("go").disabled = false;
  const [cx, cy] = centroid(b);
  controls.target.copy(toThree(cx, cy, b.h / 2));
  if (fly) {
    // Look at the building from the south-east, far enough to see its neighbours.
    const size = Math.max(b.bbox_w || 0, 40, b.h * 2);
    camera.position.copy(controls.target).add(new THREE.Vector3(size * 1.6, size * 1.3, size * 2.2));
  }
}

// ---------- fixing heights (all maths and saving happen in Rust: POST /api/height) ----------
const floorH = () => parseFloat($("floor-h").value) || 3;
$("floor-h").value = localStorage.getItem("floorH") || "3";

function showHeight(b) {
  $("height").value = b.h.toFixed(1);
  const fl = b.correction?.floors ?? Math.max(1, Math.round((b.h - b.min_h) / floorH()));
  $("floors").value = fl;
  $("hsrc").className = `src ${b.height_source}`;
  $("hsrc").textContent = SRC_LABEL[b.height_source];
  const note = $("height-note");
  if (b.height_source === "corrected" && b.correction) {
    const when = new Date(b.correction.date).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
    note.innerHTML = `Saved ${esc(when)} (${esc(b.correction.note || "typed")}). Used every time this area loads. ` +
      `Map: ${fmt(b.map_h, 1)} m (${SRC_LABEL[b.map_source]}). <button type="button" class="link" id="reset-h">Undo, use the map height</button>`;
    $("reset-h").onclick = () => saveHeight({ reset: true }, "Back to the map height.");
  } else if (b.height_source === "guessed") {
    note.textContent = "OpenStreetMap has no height here, so this is a guess from the building type. Type the floors for a real result.";
  } else {
    note.textContent = "From OpenStreetMap, which can be wrong. If the 3D shape looks off, fix it here; it is saved for next time.";
  }
}

async function saveHeight(change, done) {
  if (selected < 0) return;
  const i = selected;
  status("height-status", "Saving…");
  try {
    const r = await api("/api/height", {
      method: "POST", headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ area: area.id, building: i, ...change }),
    });
    // The server also updated every other copy of this building (same OSM id).
    area.buildings.forEach((b, k) => {
      if (k !== i && b.osm_type === r.building.osm_type && b.osm_id === r.building.osm_id) {
        area.buildings[k] = { ...b, ...r.building, poly: b.poly };
        redraw(k);
      }
    });
    area.buildings[i] = { ...area.buildings[i], ...r.building };
    redraw(i);
    showHeight(area.buildings[i]);
    clearOverlays();
    loadSummary();
    status("height-status", done || `Saved ${fmt(r.building.h, 1)} m. It will be used whenever this area loads.`);
  } catch (err) {
    showHeight(area.buildings[i]);
    status("height-status", err.message, true);
  }
}

function redraw(k) {
  meshes[k].geometry.dispose();
  meshes[k].geometry = extrude(area.buildings[k]);
  meshes[k].material = k === selected ? matSel : matFor(area.buildings[k]);
}

$("height").addEventListener("change", () => {
  const h = parseFloat($("height").value.replace(",", "."));
  if (h > 0) saveHeight({ height: h });
});
// Typing floors previews the metres; leaving the box (or Enter) saves.
$("floors").addEventListener("input", () => {
  const f = parseInt($("floors").value, 10), b = area?.buildings[selected];
  if (b && f > 0) $("height").value = (b.min_h + f * floorH()).toFixed(1);
});
$("floors").addEventListener("change", () => {
  const f = parseInt($("floors").value, 10);
  if (f > 0) saveHeight({ floors: f, floor_h: floorH() });
});
$("floor-h").addEventListener("change", () => {
  localStorage.setItem("floorH", String(floorH()));
  const f = parseInt($("floors").value, 10);
  if (f > 0 && selected >= 0) saveHeight({ floors: f, floor_h: floorH() });
});

// Copy from a neighbour: press the button, then click the other building.
let picking = false;
$("copy-h").addEventListener("click", () => (picking ? stopPicking() : startPicking()));
addEventListener("keydown", (e) => { if (e.key === "Escape" && picking) { stopPicking(); status("height-status", ""); } });
function startPicking() {
  picking = true;
  $("copy-h").setAttribute("aria-pressed", "true");
  $("copy-h").textContent = "Now click the building to copy from (Esc to cancel)";
  view.classList.add("picking");
  $("hint").textContent = "Click the building whose height you want to copy";
}
function stopPicking() {
  if (!picking) return;
  picking = false;
  $("copy-h").setAttribute("aria-pressed", "false");
  $("copy-h").textContent = "Copy height from a neighbour";
  view.classList.remove("picking");
  if (area) $("hint").textContent = mode === "solar"
    ? "Drag to orbit · scroll to zoom · click a roof"
    : "Click a building, then any of its walls for one window";
}
function copyFrom(idx) {
  if (idx === selected) return status("height-status", "That is the same building. Click a different one, or press Esc.", true);
  const n = area.buildings[idx];
  stopPicking();
  const name = n.name || `the ${n.kind || "building"} next door`;
  const warn = n.height_source === "guessed" ? " Careful: that building's height is only a guess too." : "";
  saveHeight({ copy_from: idx }, `Copied ${fmt(n.h, 1)} m from ${name} (${SRC_LABEL[n.height_source]}). Saved.${warn}`);
}

// ---------- window sunlight ----------
const sunBody = (extra = {}) => JSON.stringify({
  area: area.id, building: selected, height: parseFloat($("height").value), ...extra,
});

$("go-sun").addEventListener("click", async () => {
  if (selected < 0) return;
  $("go-sun").disabled = true;
  status("sun-status", "Checking every window on every floor for three days of the year…");
  try {
    const r = await api("/api/facade", { method: "POST", headers: { "Content-Type": "application/json" }, body: sunBody() });
    showFacade(r);
    status("sun-status", `Done: ${fmt(r.points.length)} windows in ${fmt(r.millis)} ms. Click a wall for one window.`);
  } catch (err) { status("sun-status", err.message, true); }
  $("go-sun").disabled = false;
});

// 0 h → deep purple, 6 h or more → yellow (same scale as the roof heatmap).
const sunColor = (h) => heatColor(0.4 + 0.6 * Math.min(1, h / 6));

function showFacade(r) {
  if (facadeMesh) world.remove(facadeMesh);
  const geo = new THREE.PlaneGeometry(Math.min(2.2, r.spacing_m * 0.8), Math.min(2.2, r.floor_h * 0.65));
  facadeMesh = new THREE.InstancedMesh(geo, new THREE.MeshBasicMaterial({ side: THREE.DoubleSide }), r.points.length);
  const o = new THREE.Object3D();
  r.points.forEach((p, i) => {
    o.position.copy(toThree(p.x - p.nx * 0.15, p.y - p.ny * 0.15, p.z));
    o.lookAt(toThree(p.x + p.nx * 5, p.y + p.ny * 5, p.z));
    o.updateMatrix();
    facadeMesh.setMatrixAt(i, o.matrix);
    facadeMesh.setColorAt(i, sunColor(p.winter_h));
  });
  world.add(facadeMesh);

  $("sun-out").hidden = false;
  $("s-pass").textContent = `${fmt(r.pass_pct)}%`;
  $("s-winter").textContent = `${fmt(r.mean_winter_h, 1)} h`;
  $("s-count").textContent = fmt(r.points.length);
  const rows = [...r.floors].reverse().map((f) =>
    `<tr><td>Floor ${f.floor}</td><td>${fmt(f.mean_winter_h, 1)} h</td><td>${fmt(f.pass_pct)}%</td></tr>`).join("");
  $("s-floors").innerHTML = `<tr><th>Floor</th><th>Sun on 21 Dec</th><th>Meets standard</th></tr>${rows}`;
  $("s-height").textContent = heightLine(r);
}

const COMPASS = ["north", "north-east", "east", "south-east", "south", "south-west", "west", "north-west"];

async function analyseWindow(point) {
  const x = point.x, y = -point.z, z = point.y;
  status("sun-status", "Checking this window for every month of the year…");
  try {
    const r = await api("/api/window", { method: "POST", headers: { "Content-Type": "application/json" }, body: sunBody({ x, y, z }) });
    showWindow(r);
    status("sun-status", "");
  } catch (err) { status("sun-status", err.message, true); }
}

function showWindow(r) {
  if (winMarker) world.remove(winMarker);
  winMarker = new THREE.Mesh(new THREE.SphereGeometry(0.9, 16, 12), new THREE.MeshBasicMaterial({ color: 0x1c7ed6 }));
  winMarker.position.copy(toThree(r.x, r.y, r.z));
  world.add(winMarker);

  const b = area.buildings[selected];
  const floorH = (parseFloat($("height").value) - b.min_h) / Math.max(1, Math.round((parseFloat($("height").value) - b.min_h) / 3));
  const floor = Math.floor((r.z - b.min_h) / floorH) + 1;
  const face = COMPASS[Math.round(r.facing_deg / 45) % 8];
  const w = r.winter;
  $("win-out").hidden = false;
  $("w-title").innerHTML = `Floor ${floor}, faces ${face} · ` +
    (w.passes ? '<span class="yes">meets the standard</span>' : '<span class="no">below the standard</span>');
  $("w-winter").textContent = `${fmt(w.total_h, 1)} h`;
  $("w-cont").textContent = `${fmt(w.continuous_9_15_h, 1)} h`;
  $("w-year").textContent = fmt(r.sun_hours_per_year);
  $("w-sky").textContent = `${fmt(r.sky_view_pct)}%`;
  $("w-height").textContent = r.height_source
    ? `This building's height: ${fmt(r.height_m, 1)} m (${SRC_LABEL[r.height_source]}).` : "";
  drawTimeline(r.winter_timeline);
  drawHours(r.monthly_h);
  $("w-blockers").innerHTML = r.blockers.length
    ? `<div class="note" style="margin-top:10px">What blocks the sun most (hours a year)</div><div class="blk">` +
      r.blockers.map((k) => `<div><span>${esc(k.name || `Building (${k.kind || "unknown"})`)}, ${fmt(k.height)} m tall${srcTag(k)}, ${fmt(k.distance_m)} m away</span><span>${fmt(k.hours_per_year)} h</span></div>`).join("") + "</div>"
    : '<p class="note">No building blocks this window’s sun.</p>';
}

const SLOT_COLOR = { Sun: "#ffd43b", Shaded: "#7048a8", Behind: "#c9c5bd", Night: "#3b3b44" };
function drawTimeline(slots) {
  const W = 320, H = 46, bar = 26, sw = W / slots.length;
  const rects = slots.map((s, i) => `<rect x="${(i * sw).toFixed(2)}" y="2" width="${(sw + 0.3).toFixed(2)}" height="${bar}" fill="${SLOT_COLOR[s]}"/>`).join("");
  const ticks = [6, 9, 12, 15, 18].map((h) => {
    const x = (h / 24) * W;
    return `<line x1="${x}" x2="${x}" y1="${bar + 2}" y2="${bar + 6}" stroke="currentColor" opacity=".4"/><text x="${x}" y="${H - 2}" text-anchor="middle">${h}:00</text>`;
  }).join("");
  const win = `<rect x="${(9 / 24) * W}" y="1" width="${(6 / 24) * W}" height="${bar + 2}" fill="none" stroke="#e8590c" stroke-width="1.5" rx="2"/>`;
  $("w-timeline").innerHTML = `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="Sun on the window through 21 December">${rects}${win}${ticks}</svg>`;
}

function drawHours(vals) {
  const W = 320, H = 110, pad = 18, max = Math.max(...vals, 1), bw = (W - 4) / 12;
  const bars = vals.map((v, i) => {
    const h = (v / max) * (H - pad - 8);
    return `<rect x="${i * bw + 3}" y="${H - pad - h}" width="${bw - 5}" height="${h}" rx="2"><title>${MONTHS[i]}: ${fmt(v, 1)} h a day</title></rect>` +
      `<text x="${i * bw + bw / 2 + 1}" y="${H - 4}" text-anchor="middle">${MONTHS[i][0]}</text>`;
  }).join("");
  $("w-chart").innerHTML = `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="Sun hours per day by month">${bars}</svg>`;
}

const esc = (s) => s.replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);

// ---------- analysis ----------
$("go").addEventListener("click", async () => {
  if (selected < 0) return;
  $("go").disabled = true;
  status("an-status", "Tracing shadows for every square metre over a whole year…");
  try {
    const r = await api("/api/roof", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        area: area.id, building: selected, height: parseFloat($("height").value),
        params: { tilt: +$("tilt").value, azimuth: +$("azimuth").value, panel_watts: +$("watts").value },
      }),
    });
    showReport(r);
    status("an-status", `Done: ${fmt(r.cells.length)} roof points in ${fmt(r.millis)} ms.`);
  } catch (err) { status("an-status", err.message, true); }
  $("go").disabled = false;
});

const STOPS = [[0.4, 0x2b1b6b], [0.6, 0x8f2d8f], [0.75, 0xe0475b], [0.85, 0xf88f3a], [1.0, 0xffe066]];
function heatColor(v) {
  const c = new THREE.Color();
  if (v <= STOPS[0][0]) return c.setHex(STOPS[0][1]);
  for (let k = 1; k < STOPS.length; k++) {
    if (v <= STOPS[k][0]) {
      const t = (v - STOPS[k - 1][0]) / (STOPS[k][0] - STOPS[k - 1][0]);
      return c.setHex(STOPS[k - 1][1]).lerp(new THREE.Color(STOPS[k][1]), t);
    }
  }
  return c.setHex(STOPS.at(-1)[1]);
}

function showReport(r) {
  if (heat) world.remove(heat);
  const s = r.cell_m * 0.92;
  const geo = new THREE.PlaneGeometry(s, s);
  geo.rotateX(-Math.PI / 2);
  heat = new THREE.InstancedMesh(geo, new THREE.MeshBasicMaterial(), r.cells.length);
  const m = new THREE.Matrix4();
  r.cells.forEach((c, i) => {
    m.makeTranslation(c.x, r.z - 0.25, -c.y);
    heat.setMatrixAt(i, m);
    heat.setColorAt(i, heatColor(c.ratio));
  });
  world.add(heat);

  $("out").hidden = false;
  $("k-kwh").textContent = fmt(r.annual_kwh);
  $("k-kwp").textContent = fmt(r.kwp, 1);
  $("k-panels").textContent = `kWp · ${fmt(r.panels)} panels`;
  $("k-yield").textContent = fmt(r.specific_yield);
  $("k-shade").textContent = `${fmt(r.shade_loss_pct, 1)}%`;
  $("k-good").textContent = `${fmt(r.good_m2)} m²`;
  drawChart(r.monthly_kwh);
  $("method").textContent = heightLine(r) + " " +
    `Good area = spots losing ≤15% to shade, of ${fmt(r.roof_m2)} m² roof. Panels cover ${fmt(r.packing * 100)}% of it ` +
    `(tilted rows need gaps). ${fmt(r.blockers)} nearby buildings can shade this roof. Sunshine: ${r.climate_source}, ` +
    `${fmt(r.horizontal_kwh_m2)} kWh/m² a year on flat ground. Trees, chimneys and terrain are not modelled. ` +
    `This is an estimate, not an installer's quote.`;
}

// "Height 24 m (corrected by you). 2 of 9 buildings that can shade it have guessed heights: …"
function heightLine(r) {
  const g = r.blockers_guessed
    ? ` ${fmt(r.blockers_guessed)} of the ${fmt(r.blockers)} buildings that can shade it have guessed heights (purple); fix those for a better result.`
    : "";
  return `Height used: ${fmt(r.height_m, 1)} m (${SRC_LABEL[r.height_source]}).${g}`;
}

function drawChart(vals) {
  const W = 320, H = 130, pad = 18, max = Math.max(...vals, 1), bw = (W - 4) / 12;
  const bars = vals.map((v, i) => {
    const h = (v / max) * (H - pad - 8);
    return `<rect x="${i * bw + 3}" y="${H - pad - h}" width="${bw - 5}" height="${h}" rx="2"><title>${MONTHS[i]}: ${fmt(v)} kWh</title></rect>` +
      `<text x="${i * bw + bw / 2 + 1}" y="${H - 4}" text-anchor="middle">${MONTHS[i][0]}</text>`;
  }).join("");
  $("chart").innerHTML = `<svg viewBox="0 0 ${W} ${H}" role="img" aria-label="kWh per month">${bars}</svg>`;
}

// ---------- sun / shadows ----------
MONTHS.forEach((m, i) => $("month").add(new Option(m, i + 1)));
$("month").value = String(new Date().getMonth() + 1);
$("month").addEventListener("change", loadSunPath);
$("hour").addEventListener("input", placeSun);

async function loadSunPath() {
  if (!area) return;
  sunPath = await api(`/api/sunpath?lat=${area.lat}&lon=${area.lon}&month=${$("month").value}`);
  placeSun();
}

function placeSun() {
  if (!sunPath.length) return;
  const p = sunPath[Math.round(($("hour").value / 100) * (sunPath.length - 1))];
  const solar = ((p.hour_utc + area.lon / 15) % 24 + 24) % 24;
  $("hour-l").textContent = `${String(Math.floor(solar)).padStart(2, "0")}:${String(Math.floor((solar % 1) * 60)).padStart(2, "0")}`;
  sunLight.position.copy(toThree(p.dir[0], p.dir[1], p.dir[2]).multiplyScalar(1200));
  sunLight.target.position.set(0, 0, 0);
  sunLight.intensity = 0.6 + 2.0 * Math.min(1, p.altitude / 30);
}

// Open straight at a place: /?lat=47.9189&lon=106.9176 (optionally &analyse=1).
const qs = new URLSearchParams(location.search);
if (qs.has("lat") && qs.has("lon")) {
  $("q").value = `${qs.get("lat")}, ${qs.get("lon")}`;
  if (["sun", "venue", "cctv", "drone"].includes(qs.get("mode"))) setMode(qs.get("mode"));
  loadArea(+qs.get("lat"), +qs.get("lon")).then(() => {
    if (qs.has("analyse") && selected >= 0) $(mode === "sun" ? "go-sun" : "go").click();
  });
}

// Shared with the other tool modules (venue.js).
window.solarShade = {
  THREE, scene, world, camera, renderer, controls, toThree, api, status, fmt, MONTHS,
  get area() { return area; },
  get mode() { return mode; },
};

// ---------- helpers ----------
async function api(url, opts) {
  const res = await fetch(url, opts);
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || `Server error ${res.status}`);
  return body;
}

function status(id, msg, err = false) {
  $(id).textContent = msg;
  $(id).classList.toggle("err", err);
}
