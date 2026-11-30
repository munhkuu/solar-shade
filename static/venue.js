// Event planner tab: draw a stage, audience area, screens and obstacles, then
// ask the Rust server (/api/venue) which spots see the stage or a screen.
// Shares the scene and helpers that app.js puts on window.solarShade.
const S = window.solarShade;
const { THREE, toThree, api, status, fmt } = S;
const $ = (id) => document.getElementById(id);

// Defaults for new items (metres, degrees from north).
const NEW = {
  stage: () => ({ width: 16, depth: 10, deck_h: 1.5 }),
  screen: () => ({ width: 6, height: 3.5, bottom: 3, pitch_mm: 4 }),
  tent: () => ({ kind: "box", w: 6, d: 6, h: 3, rot: 0, label: "Tent" }),
  tower: () => ({ kind: "cyl", r: 0.6, h: 12, label: "Light tower" }),
  tree: () => ({ kind: "cyl", r: 2.5, h: 8, label: "Tree" }),
};
const Q_COLOR = { Good: 0x12b886, Screen: 0xfab005, Poor: 0xd6336c };

let st = fresh();
function fresh() {
  return { stage: null, screens: [], audience: [], audienceDone: false, obstacles: [], tool: null, sel: null, result: null, sugg: null };
}

const group = new THREE.Group();
const resultGroup = new THREE.Group();
function attach() {
  if (!group.parent) S.world.add(group);
  if (!resultGroup.parent) S.world.add(resultGroup);
}

// A new area wipes the scene (world.clear()), so start over.
document.addEventListener("ss:area", () => { st = fresh(); group.clear(); resultGroup.clear(); attach(); refresh(); });
document.addEventListener("ss:mode", (e) => {
  group.visible = resultGroup.visible = e.detail === "venue";
  if (e.detail !== "venue") setTool(null);
});
group.visible = resultGroup.visible = S.mode === "venue";

// ---------- geometry helpers ----------
const centroid = (pts) => [pts.reduce((s, p) => s + p[0], 0) / pts.length, pts.reduce((s, p) => s + p[1], 0) / pts.length];
const bearing = (from, to) => ((Math.atan2(to[0] - from[0], to[1] - from[1]) * 180) / Math.PI + 360) % 360;
// A mesh rotated by this faces compass direction `deg` with its local +Z.
const yaw = (deg) => Math.PI - (deg * Math.PI) / 180;

function audienceCentre() {
  return st.audience.length >= 3 ? centroid(st.audience) : null;
}
function faceCrowd(p, fallback = 180) {
  const c = audienceCentre();
  return c && Math.hypot(c[0] - p[0], c[1] - p[1]) > 1 ? Math.round(bearing(p, c)) : fallback;
}

// ---------- tools ----------
document.querySelectorAll(".tools button").forEach((b) =>
  b.addEventListener("click", () => setTool(st.tool === b.dataset.tool ? null : b.dataset.tool)));

const TIPS = {
  null: "Pick a tool, then click the ground. Click an item you placed to edit it.",
  stage: "Click where the stage goes. It turns to face the audience.",
  audience: "Click the corners of the audience area, then press Finish area.",
  screen: "Click where a screen goes. It faces the middle of the audience.",
  tent: "Click to place tents, bars or a mixing desk. Click the tool again to stop.",
  tower: "Click to place light or sound towers. Click the tool again to stop.",
  tree: "Click to place trees. Click the tool again to stop.",
};
function setTool(t) {
  st.tool = t;
  document.querySelectorAll(".tools button").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.tool === t)));
  $("v-tip").textContent = TIPS[t];
  $("v-aud-btns").hidden = t !== "audience";
  if (t === "audience" && st.audienceDone) { st.audience = []; st.audienceDone = false; changed(); }
}

$("v-aud-done").addEventListener("click", () => {
  if (st.audience.length < 3) return status("v-status", "The audience area needs at least 3 corners.", true);
  st.audienceDone = true;
  if (st.stage && st.stage.autoFace) st.stage.facing = faceCrowd([st.stage.x, st.stage.y]);
  st.screens.forEach((s) => { if (s.autoFace) s.facing = faceCrowd([s.x, s.y], s.facing); });
  setTool(null);
  changed();
});
$("v-aud-undo").addEventListener("click", () => { st.audience.pop(); changed(); });

// ---------- clicks on the ground ----------
const ray = new THREE.Raycaster();
const ground = new THREE.Plane(new THREE.Vector3(0, 1, 0), 0);
let down = null;
const canvas = S.renderer.domElement;
canvas.addEventListener("pointerdown", (e) => { down = [e.clientX, e.clientY]; });
canvas.addEventListener("pointerup", (e) => {
  if (S.mode !== "venue" || !S.area || !down || Math.hypot(e.clientX - down[0], e.clientY - down[1]) > 5) return;
  const r = canvas.getBoundingClientRect();
  ray.setFromCamera(new THREE.Vector2(((e.clientX - r.left) / r.width) * 2 - 1, -((e.clientY - r.top) / r.height) * 2 + 1), S.camera);
  const v = new THREE.Vector3();
  if (!ray.ray.intersectPlane(ground, v)) return;
  place([v.x, -v.z]);
});

function place(p) {
  const t = st.tool;
  if (!t) return pick(p);
  if (t === "stage") {
    st.stage = { x: p[0], y: p[1], ...NEW.stage(), facing: faceCrowd(p), autoFace: true };
    st.sel = { type: "stage" };
    setTool(null);
  } else if (t === "audience") {
    st.audience.push(p);
  } else if (t === "screen") {
    const fallback = st.stage ? st.stage.facing : 180;
    st.screens.push({ x: p[0], y: p[1], ...NEW.screen(), facing: faceCrowd(p, fallback), autoFace: true });
    st.sel = { type: "screen", i: st.screens.length - 1 };
  } else {
    st.obstacles.push({ x: p[0], y: p[1], ...NEW[t]() });
    st.sel = { type: "obstacle", i: st.obstacles.length - 1 };
  }
  changed();
}

// With no tool active, a click selects the nearest item (within 5 m).
function pick(p) {
  const near = [];
  if (st.stage) near.push([{ type: "stage" }, st.stage]);
  st.screens.forEach((s, i) => near.push([{ type: "screen", i }, s]));
  st.obstacles.forEach((o, i) => near.push([{ type: "obstacle", i }, o]));
  let best = null, bestD = 5;
  for (const [sel, o] of near) {
    const d = Math.hypot(o.x - p[0], o.y - p[1]) - (sel.type === "stage" ? Math.max(o.width, o.depth) / 2 : 0);
    if (d < bestD) { bestD = d; best = sel; }
  }
  st.sel = best;
  refresh();
}

// ---------- editing the selected item ----------
const FIELDS = {
  stage: [["width", "Width (m)"], ["depth", "Depth (m)"], ["deck_h", "Deck height (m)"], ["facing", "Faces (° from north)"]],
  screen: [["width", "Width (m)"], ["height", "Image height (m)"], ["bottom", "Bottom edge (m)"], ["facing", "Faces (° from north)"], ["pitch_mm", "Pixel pitch (mm)"]],
  box: [["w", "Width (m)"], ["d", "Depth (m)"], ["h", "Height (m)"], ["rot", "Turned (°)"]],
  cyl: [["r", "Radius (m)"], ["h", "Height (m)"]],
};
const ANGLES = new Set(["facing", "rot"]);
function selected() {
  const s = st.sel;
  if (!s) return null;
  if (s.type === "stage") return st.stage;
  return s.type === "screen" ? st.screens[s.i] : st.obstacles[s.i];
}
function renderEditor() {
  const o = selected();
  const box = $("v-edit");
  if (!o) { box.innerHTML = ""; return; }
  const kind = st.sel.type === "obstacle" ? o.kind : st.sel.type;
  const title = st.sel.type === "stage" ? "Stage" : st.sel.type === "screen" ? `Screen ${st.sel.i + 1}` : o.label;
  box.innerHTML = `<div class="edit"><label><b>${title}</b></label><div class="grid2">` +
    FIELDS[kind].map(([k, l]) => `<div><label for="ve-${k}">${l}</label><input id="ve-${k}" data-k="${k}" type="number" step="0.5" value="${+o[k].toFixed(2)}"></div>`).join("") +
    `</div><div class="row"><button id="ve-del">Delete</button>${st.sel.type !== "obstacle" ? '<button id="ve-aim">Face the audience</button>' : ""}</div></div>`;
  box.querySelectorAll("input").forEach((inp) => inp.addEventListener("change", () => {
    const k = inp.dataset.k;
    const v = parseFloat(inp.value);
    const ok = Number.isFinite(v) && (ANGLES.has(k) || (k === "bottom" ? v >= 0 : v > 0));
    if (!ok) { inp.value = +o[k].toFixed(2); return; }
    o[k] = ANGLES.has(k) ? ((v % 360) + 360) % 360 : v;
    if (k === "facing") o.autoFace = false;
    changed();
  }));
  $("ve-del").addEventListener("click", () => {
    if (st.sel.type === "stage") st.stage = null;
    else if (st.sel.type === "screen") st.screens.splice(st.sel.i, 1);
    else st.obstacles.splice(st.sel.i, 1);
    st.sel = null;
    changed();
  });
  const aim = $("ve-aim");
  if (aim) aim.addEventListener("click", () => { o.facing = faceCrowd([o.x, o.y], o.facing); o.autoFace = true; changed(); });
}

function renderList() {
  const items = [];
  if (st.stage) items.push(["Stage", `${fmt(st.stage.width)} × ${fmt(st.stage.depth)} m`, { type: "stage" }]);
  if (st.audience.length) items.push(["Audience area", st.audienceDone ? `${st.audience.length} corners` : `${st.audience.length} corners, not finished`, null]);
  st.screens.forEach((s, i) => items.push([`Screen ${i + 1}`, `${fmt(s.width, 1)} × ${fmt(s.height, 1)} m`, { type: "screen", i }]));
  st.obstacles.forEach((o, i) => items.push([o.label, o.kind === "box" ? `${fmt(o.w)} × ${fmt(o.d)} m` : `${fmt(o.h)} m tall`, { type: "obstacle", i }]));
  $("v-list").innerHTML = items.map(([a, b], k) => `<div data-k="${k}" style="cursor:pointer"><span>${a}</span><span>${b}</span></div>`).join("");
  $("v-list").querySelectorAll("div[data-k]").forEach((d) => d.addEventListener("click", () => {
    const sel = items[+d.dataset.k][2];
    if (sel) { st.sel = sel; refresh(); }
  }));
}

// ---------- drawing ----------
const M = {
  stage: new THREE.MeshStandardMaterial({ color: 0x343a40, roughness: 0.8 }),
  screen: new THREE.MeshStandardMaterial({ color: 0x1c7ed6, roughness: 0.4, emissive: 0x0b3d75 }),
  frame: new THREE.MeshStandardMaterial({ color: 0x212529 }),
  tent: new THREE.MeshStandardMaterial({ color: 0xf1f3f5, roughness: 0.9 }),
  tower: new THREE.MeshStandardMaterial({ color: 0x868e96, metalness: 0.4 }),
  tree: new THREE.MeshStandardMaterial({ color: 0x2f9e44, roughness: 1 }),
  sel: new THREE.MeshStandardMaterial({ color: 0xe8590c }),
  ghost: new THREE.MeshBasicMaterial({ color: 0x4dabf7, transparent: true, opacity: 0.55 }),
};

function add(mesh, x, y, z, facing = 0) {
  mesh.position.copy(toThree(x, y, z));
  mesh.rotation.y = yaw(facing);
  mesh.castShadow = mesh.receiveShadow = true;
  group.add(mesh);
  return mesh;
}

function isSel(type, i) {
  return st.sel && st.sel.type === type && (type === "stage" || st.sel.i === i);
}

function screenMesh(s, mat) {
  const g = new THREE.Group();
  const panel = new THREE.Mesh(new THREE.BoxGeometry(s.width, s.height, 0.3), mat);
  panel.position.y = s.bottom + s.height / 2;
  g.add(panel);
  if (s.bottom > 0.1) {
    for (const side of [-1, 1]) {
      const leg = new THREE.Mesh(new THREE.BoxGeometry(0.25, s.bottom, 0.25), M.frame);
      leg.position.set((side * s.width) / 2.4, s.bottom / 2, -0.2);
      g.add(leg);
    }
  }
  g.position.copy(toThree(s.x, s.y, 0));
  g.rotation.y = yaw(s.facing);
  return g;
}

function redraw() {
  group.clear();
  if (st.audience.length) {
    const pts = st.audience.map(([x, y]) => toThree(x, y, 0.15));
    if (st.audienceDone) pts.push(pts[0]);
    group.add(new THREE.Line(new THREE.BufferGeometry().setFromPoints(pts), new THREE.LineBasicMaterial({ color: 0xe8590c })));
    st.audience.forEach(([x, y]) => {
      const dot = new THREE.Mesh(new THREE.SphereGeometry(0.6, 10, 8), M.sel);
      dot.position.copy(toThree(x, y, 0.3));
      group.add(dot);
    });
    if (st.audienceDone && !st.result) {
      const shape = new THREE.Shape(st.audience.map(([x, y]) => new THREE.Vector2(x, y)));
      const fill = new THREE.Mesh(new THREE.ShapeGeometry(shape),
        new THREE.MeshBasicMaterial({ color: 0xe8590c, transparent: true, opacity: 0.15, side: THREE.DoubleSide }));
      fill.rotation.x = -Math.PI / 2;
      fill.position.y = 0.1;
      group.add(fill);
    }
  }
  if (st.stage) {
    const s = st.stage;
    add(new THREE.Mesh(new THREE.BoxGeometry(s.width, s.deck_h, s.depth), isSel("stage") ? M.sel : M.stage), s.x, s.y, s.deck_h / 2, s.facing);
    // A back wall so the stage's front is obvious.
    const f = [Math.sin((s.facing * Math.PI) / 180), Math.cos((s.facing * Math.PI) / 180)];
    add(new THREE.Mesh(new THREE.BoxGeometry(s.width, 6, 0.4), M.frame), s.x - (f[0] * s.depth) / 2, s.y - (f[1] * s.depth) / 2, s.deck_h + 3, s.facing);
  }
  st.screens.forEach((s, i) => group.add(screenMesh(s, isSel("screen", i) ? M.sel : M.screen)));
  st.obstacles.forEach((o, i) => {
    const mat = isSel("obstacle", i) ? M.sel : o.label === "Tree" ? M.tree : o.kind === "box" ? M.tent : M.tower;
    const geo = o.kind === "box" ? new THREE.BoxGeometry(o.w, o.h, o.d) : new THREE.CylinderGeometry(o.r, o.r, o.h, 16);
    add(new THREE.Mesh(geo, mat), o.x, o.y, o.h / 2, o.rot || 0);
  });
  if (st.sugg) group.add(screenMesh(st.sugg.screen, M.ghost));
}

// Point the camera at the whole layout (once per area, so later edits don't jump).
function frameEvent() {
  const pts = [...st.audience, [st.stage.x, st.stage.y], ...st.screens.map((s) => [s.x, s.y])];
  const xs = pts.map((p) => p[0]), ys = pts.map((p) => p[1]);
  const cx = (Math.min(...xs) + Math.max(...xs)) / 2, cy = (Math.min(...ys) + Math.max(...ys)) / 2;
  const span = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys), 40);
  S.controls.target.copy(toThree(cx, cy, 0));
  S.camera.position.copy(toThree(cx + span * 0.55, cy - span * 1.0, span * 0.85));
  st.framed = true;
}

// ---------- analysis ----------
function plan(suggest = false) {
  return {
    area: S.area.id,
    stage: { x: st.stage.x, y: st.stage.y, width: st.stage.width, depth: st.stage.depth, facing: st.stage.facing, deck_h: st.stage.deck_h },
    screens: st.screens.map(({ x, y, width, height, bottom, facing, pitch_mm }) => ({ x, y, width, height, bottom, facing, pitch_mm })),
    audience: st.audience,
    obstacles: st.obstacles.map((o) => (o.kind === "box"
      ? { kind: "box", x: o.x, y: o.y, w: o.w, d: o.d, h: o.h, rot: o.rot }
      : { kind: "cyl", x: o.x, y: o.y, r: o.r, h: o.h })),
    settings: { stage_reach: +$("v-reach").value || 60, max_angle: +$("v-angle").value || 60 },
    suggest,
  };
}

async function run(suggest = false) {
  status("v-status", suggest ? "Trying screen spots around and inside the audience…" : "Checking what every square metre can see…");
  $("v-go").disabled = $("v-suggest").disabled = true;
  try {
    const r = await api("/api/venue", { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(plan(suggest)) });
    st.result = r;
    st.sugg = suggest ? r.suggestion : null;
    const first = !st.framed;
    showResult(r, suggest);
    if (first) frameEvent();
    status("v-status", `Done: ${fmt(r.cells.length)} spots in ${fmt(r.millis)} ms.`);
  } catch (err) { status("v-status", err.message, true); }
  $("v-suggest").disabled = false;
  redraw();
  renderEditor();
  renderList();
  $("v-go").disabled = !ready();
}
$("v-go").addEventListener("click", () => run(false));
$("v-suggest").addEventListener("click", () => run(true));
["v-reach", "v-angle"].forEach((id) => $(id).addEventListener("change", clearResult));

function showResult(r, suggest) {
  resultGroup.clear();
  const s = r.cell_m * 0.94;
  const geo = new THREE.PlaneGeometry(s, s);
  geo.rotateX(-Math.PI / 2);
  const inst = new THREE.InstancedMesh(geo, new THREE.MeshBasicMaterial({ transparent: true, opacity: 0.85 }), Math.max(1, r.cells.length));
  inst.count = r.cells.length;
  const m = new THREE.Matrix4();
  const c = new THREE.Color();
  r.cells.forEach((cell, i) => {
    m.makeTranslation(cell.x, 0.12, -cell.y);
    inst.setMatrixAt(i, m);
    inst.setColorAt(i, c.setHex(Q_COLOR[cell.q]));
  });
  resultGroup.add(inst);

  $("v-out").hidden = false;
  $("v-good").textContent = `${fmt(r.good_pct)}%`;
  $("v-screen").textContent = `${fmt(r.screen_pct)}%`;
  $("v-poor").textContent = `${fmt(r.poor_pct)}%`;
  $("v-area").textContent = `${fmt(r.audience_m2)} m²`;
  $("v-cap").textContent = fmt(r.capacity);
  $("v-screens").innerHTML = r.screens.map((x, i) =>
    `<div><span>Screen ${i + 1}</span><span>readable from ${fmt(x.readable_pct)}% · visible from ${fmt(x.visible_pct)}%</span></div>`).join("");
  if (suggest) {
    const g = r.suggestion;
    $("v-sugg").innerHTML = g
      ? `The light-blue screen would fix ${fmt(g.fixes)} spots (${fmt(g.fixes_pct)}% of the audience). <button id="v-add">Add it</button>`
      : "No single screen spot helps the spots that see neither well.";
    const addBtn = $("v-add");
    if (addBtn) addBtn.addEventListener("click", () => {
      st.screens.push({ ...g.screen, autoFace: false });
      st.sugg = null;
      $("v-sugg").textContent = "";
      run(false);
    });
  } else {
    $("v-sugg").textContent = "";
  }
}

function clearResult() {
  st.result = null;
  st.sugg = null;
  resultGroup.clear();
  $("v-out").hidden = true;
  $("v-sugg").textContent = "";
}

const ready = () => Boolean(st.stage && st.audienceDone && st.audience.length >= 3);

// Any edit makes old results wrong.
function changed() {
  clearResult();
  refresh();
}

function refresh() {
  redraw();
  renderEditor();
  renderList();
  $("v-go").disabled = !ready();
  if (!S.area) return;
  if (!st.stage) status("v-status", "Add a stage.");
  else if (!st.audienceDone) status("v-status", "Draw the audience area and press Finish area.");
  else if (!st.result) status("v-status", "");
}

// ---------- print sheet ----------
$("v-print").addEventListener("click", () => {
  const r = st.result;
  if (!r) return;
  // Render a top-down view of the event for the sheet (north up).
  const pts = [...st.audience, [st.stage.x, st.stage.y], ...st.screens.map((s) => [s.x, s.y])];
  const xs = pts.map((p) => p[0]), ys = pts.map((p) => p[1]);
  const cx = (Math.min(...xs) + Math.max(...xs)) / 2, cy = (Math.min(...ys) + Math.max(...ys)) / 2;
  const span = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys), 40);
  const cam = S.camera, ctl = S.controls;
  const saved = { pos: cam.position.clone(), up: cam.up.clone() };
  cam.up.set(0, 0, -1);
  cam.position.copy(toThree(cx, cy, span * 1.4));
  cam.lookAt(toThree(cx, cy, 0));
  S.renderer.render(S.scene, cam);
  const img = S.renderer.domElement.toDataURL("image/png");
  cam.up.copy(saved.up);
  cam.position.copy(saved.pos);
  cam.lookAt(ctl.target);

  const esc = (x) => String(x).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
  const rows = (list) => list.map((c) => `<tr>${c.map((x) => `<td>${esc(x)}</td>`).join("")}</tr>`).join("");
  const loc = `${S.area.lat.toFixed(5)}, ${S.area.lon.toFixed(5)}`;
  $("v-sheet").innerHTML = `
    <h2 style="margin:0">Event layout</h2>
    <p style="margin:2pt 0 8pt">Location ${loc} · ${new Date().toISOString().slice(0, 10)} · north is up</p>
    <img src="${img}" alt="Top-down layout coloured by view quality">
    <p>Green: sees the stage well · Amber: relies on a screen · Red: sees neither well</p>
    <table>${rows([
      ["Audience area", `${fmt(r.audience_m2)} m² (about ${fmt(r.capacity)} people at 2 per m²)`],
      ["See the stage well", `${fmt(r.good_pct)}% (within ${fmt(+$("v-reach").value)} m, at least half the stage visible)`],
      ["Rely on a screen", `${fmt(r.screen_pct)}%`],
      ["See neither well", `${fmt(r.poor_pct)}%`],
    ])}</table>
    <table><tr><th>Item</th><th>Size</th><th>Faces</th><th>Note</th></tr>${rows([
      ["Stage", `${fmt(st.stage.width)} × ${fmt(st.stage.depth)} m, deck ${fmt(st.stage.deck_h, 1)} m`, `${fmt(st.stage.facing)}°`, ""],
      ...st.screens.map((s, i) => [`Screen ${i + 1}`, `${fmt(s.width, 1)} × ${fmt(s.height, 1)} m, bottom at ${fmt(s.bottom, 1)} m, ${fmt(s.pitch_mm)} mm pitch`,
        `${fmt(s.facing)}°`, `readable from ${fmt(r.screens[i]?.readable_pct ?? 0)}% of spots`]),
      ...st.obstacles.map((o) => [o.label, o.kind === "box" ? `${fmt(o.w)} × ${fmt(o.d)} × ${fmt(o.h)} m` : `${fmt(o.r * 2)} m wide, ${fmt(o.h)} m tall`, "", ""]),
    ])}</table>
    <p style="font-size:10pt;margin-top:10pt">Method: sight lines from eye height 1.6 m to 9 points on the stage and to each screen's centre,
    blocked by buildings (OpenStreetMap), tents, towers, trees and screens. A screen only counts if it is within 60° of the direction to the stage
    (people face the stage). Screens count as readable within ${fmt(+$("v-angle").value)}° of their axis,
    up to 8× the image height (4-6-8 rule) and no closer than about 1 m per mm of pixel pitch. Not modelled: people blocking each other,
    ground slope, sound. Building heights come from OpenStreetMap and may be wrong. A planning aid, not a safety assessment.</p>`;
  window.print();
});

// ---------- demo layout: ?mode=venue&demo=1 (add &suggest=1 to try a screen spot) ----------
const qs = new URLSearchParams(location.search);
if (qs.has("demo")) {
  document.addEventListener("ss:area", () => {
    st.audience = [[-45, -70], [45, -70], [45, 20], [-45, 20]];
    st.audienceDone = true;
    st.stage = { x: 0, y: 32, ...NEW.stage(), facing: 180, autoFace: true };
    st.screens.push({ x: 26, y: 30, ...NEW.screen(), facing: 200, autoFace: false });
    st.obstacles.push({ x: 0, y: -25, ...NEW.tent(), w: 8, d: 6 });
    st.obstacles.push({ x: -25, y: 0, ...NEW.tower() }, { x: 25, y: 0, ...NEW.tower() });
    refresh();
    run(qs.has("suggest"));
  }, { once: true });
}

attach();
refresh();
