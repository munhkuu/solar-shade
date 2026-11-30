// CCTV planner tab. Every number (placement, coverage, pixel density, DORI
// levels, suggestions, the installer plan) comes from the Rust server
// (src/cctv.rs, src/cctv_plan.rs); this file only draws and handles input.

const COMPASS = ["N", "NE", "E", "SE", "S", "SW", "W", "NW"];
const compassName = (d) => COMPASS[Math.round((((d % 360) + 360) % 360) / 45) % 8];
const D2R = Math.PI / 180;

export function initCctv(ctx) {
  const { THREE, $, world, camera, controls, renderer, view, toThree, api, status, fmt } = ctx;

  let info = null, area = null, active = false;
  let cams = [], sel = -1, polygon = null, drawing = null, report = null;
  let busy = false, dirty = false, drag = null, suppressClick = false;
  // Settings for the next camera, edited while no camera is selected.
  const next = { height: 3.5, tilt: 20, hfov: 69.7, res_w: 1920, range: 30, lens_mm: 4, heading: 0 };

  const group = new THREE.Group();
  const camLayer = new THREE.Group(), covLayer = new THREE.Group(), areaLayer = new THREE.Group();
  group.add(covLayer, areaLayer, camLayer);
  group.visible = false;
  const ray = new THREE.Raycaster();
  const ground = new THREE.Plane(new THREE.Vector3(0, 1, 0), 0);
  const matBody = new THREE.MeshBasicMaterial({ color: 0x1c7ed6 });
  const matBodySel = new THREE.MeshBasicMaterial({ color: 0x0b4f9c });
  const matAim = new THREE.MeshBasicMaterial({ color: 0xe8590c });
  const matPole = new THREE.MeshStandardMaterial({ color: 0x6b6b70 });

  // ---------- data from the engine ----------
  const ready = api("/api/cctv/info").then((r) => {
    info = r;
    const lens = $("cam-lens");
    for (const l of r.lenses) lens.add(new Option(l.label, l.focal_mm));
    lens.add(new Option("Other lens (set the angle below)", "custom"));
    const key = [`<span><i style="background:${r.blind_color};opacity:.7"></i>Blind spot</span>`,
      `<span><i style="background:${r.low_color}"></i>Seen, too few pixels</span>`,
      ...r.dori.map((d) => `<span><i style="background:${d.color}"></i>${d.name} ≥ ${d.px_m} px/m</span>`)];
    $("dori-key").innerHTML = key.join("");
    showForm();
  }).catch((e) => status("cctv-status", e.message, true));

  // ---------- helpers ----------
  const asCamera = (c) => ({
    x: c.x ?? 0, y: c.y ?? 0, height: c.height, heading: c.heading ?? 0, tilt: c.tilt, hfov: c.hfov,
    res_w: c.res_w, range: c.range, lens_mm: c.lens_mm ?? null, mount: c.mount || "pole", building: c.building ?? null,
  });
  const template = () => asCamera(sel >= 0 ? cams[sel] : next);
  const post = (url, body) => api(url, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
  const body = (extra = {}) => ({ area: area.id, cameras: cams.map(asCamera), polygon, ...extra });

  function pointerRay(e) {
    const rect = renderer.domElement.getBoundingClientRect();
    ray.setFromCamera(new THREE.Vector2(((e.clientX - rect.left) / rect.width) * 2 - 1,
      -((e.clientY - rect.top) / rect.height) * 2 + 1), camera);
    return ray;
  }
  function groundAt(r) {
    const p = new THREE.Vector3();
    return r.ray.intersectPlane(ground, p) ? [p.x, -p.z] : null;
  }

  // Camera axes in local east/north/up (same maths as Camera::view in cctv.rs).
  function axes(c) {
    const h = c.heading * D2R, t = c.tilt * D2R;
    const f = [Math.sin(h) * Math.cos(t), Math.cos(h) * Math.cos(t), -Math.sin(t)];
    const r = [Math.cos(h), -Math.sin(h), 0];
    const u = [r[1] * f[2], -r[0] * f[2], r[0] * f[1] - r[1] * f[0]];
    const th = Math.tan(c.hfov * D2R / 2);
    return { f, r, u, th, tv: th * 9 / 16 };
  }
  // Where a ray from the lens meets the ground, or ends at the range.
  function reach(c, d) {
    const len = Math.hypot(...d);
    let t = c.range / len;
    if (d[2] < 0) t = Math.min(t, c.height / -d[2]);
    return [c.x + d[0] * t, c.y + d[1] * t, c.height + d[2] * t];
  }

  function label(n, isSel) {
    const cv = document.createElement("canvas");
    cv.width = cv.height = 64;
    const g = cv.getContext("2d");
    g.fillStyle = isSel ? "#0b4f9c" : "#1c7ed6";
    g.beginPath(); g.arc(32, 32, 28, 0, Math.PI * 2); g.fill();
    g.strokeStyle = "#fff"; g.lineWidth = 5; g.stroke();
    g.fillStyle = "#fff"; g.font = "bold 32px system-ui, sans-serif"; g.textAlign = "center"; g.textBaseline = "middle";
    g.fillText(String(n), 32, 34);
    const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: new THREE.CanvasTexture(cv), depthTest: false }));
    s.renderOrder = 10;
    return s;
  }

  // ---------- drawing cameras ----------
  let handles = [];
  function drawCameras() {
    camLayer.clear();
    handles = [];
    cams.forEach((c, i) => {
      const eye = toThree(c.x, c.y, c.height);
      if (c.mount !== "wall") {
        const pole = new THREE.Mesh(new THREE.CylinderGeometry(0.08, 0.1, c.height, 8), matPole);
        pole.position.copy(toThree(c.x, c.y, c.height / 2));
        camLayer.add(pole);
      }
      const bodyM = new THREE.Mesh(new THREE.SphereGeometry(0.45, 16, 12), i === sel ? matBodySel : matBody);
      bodyM.position.copy(eye);
      bodyM.userData = { kind: "move", i };
      const tag = label(i + 1, i === sel);
      tag.position.copy(eye).add(new THREE.Vector3(0, 1.4, 0));
      tag.userData = { kind: "move", i };
      const a = axes(c);
      const aimP = reach(c, a.f);
      const aim = new THREE.Mesh(new THREE.SphereGeometry(0.5, 16, 12), matAim);
      aim.position.copy(toThree(aimP[0], aimP[1], Math.max(aimP[2], 0.3)));
      aim.userData = { kind: "aim", i };
      // Frame edges: lens → the four corners where they meet the ground (or the range).
      const corners = [[1, 1], [-1, 1], [-1, -1], [1, -1]].map(([sx, sy]) =>
        reach(c, a.f.map((v, k) => v + sx * a.th * a.r[k] + sy * a.tv * a.u[k])));
      const pts = [];
      for (const q of corners) pts.push(eye, toThree(...q));
      for (let k = 0; k < 4; k++) pts.push(toThree(...corners[k]), toThree(...corners[(k + 1) % 4]));
      pts.push(eye, aim.position);
      const lines = new THREE.LineSegments(new THREE.BufferGeometry().setFromPoints(pts),
        new THREE.LineBasicMaterial({ color: i === sel ? 0x0b4f9c : 0x1c7ed6, transparent: true, opacity: i === sel ? 0.9 : 0.5 }));
      camLayer.add(lines, bodyM, tag, aim);
      handles.push(bodyM, tag, aim);
    });
    rescale();
  }

  // Keep handles grabbable when zoomed out (Fitts's law).
  function rescale() {
    const s = Math.min(6, Math.max(1, camera.position.distanceTo(controls.target) / 90));
    for (const h of handles) {
      if (h.isSprite) h.scale.set(1.6 * s, 1.6 * s, 1);
      else h.scale.setScalar(s);
    }
  }
  controls.addEventListener("change", rescale);

  // ---------- coverage overlay ----------
  function hexRGB(h) { const n = parseInt(h.slice(1), 16); return [n >> 16, (n >> 8) & 255, n & 255]; }

  function drawCoverage(r) {
    covLayer.clear();
    const g = r.grid;
    if (!g.nx || !g.ny || !info) return;
    const blind = hexRGB(info.blind_color), low = hexRGB(info.low_color);
    const lv = info.dori.map((d) => hexRGB(d.color));
    const data = new Uint8Array(g.nx * g.ny * 4);
    for (let k = 0; k < r.level.length; k++) {
      const l = r.level[k];
      if (l === 255) continue;
      const [c, a] = l === 0 ? (r.px[k] > 0 ? [low, 150] : [blind, 120]) : [lv[l - 1], 185];
      data.set([c[0], c[1], c[2], a], k * 4);
    }
    const tex = new THREE.DataTexture(data, g.nx, g.ny, THREE.RGBAFormat);
    tex.magFilter = tex.minFilter = THREE.NearestFilter;
    tex.colorSpace = THREE.SRGBColorSpace;
    tex.needsUpdate = true;
    const w = g.nx * g.cell, h = g.ny * g.cell;
    const plane = new THREE.Mesh(new THREE.PlaneGeometry(w, h),
      new THREE.MeshBasicMaterial({ map: tex, transparent: true, depthWrite: false }));
    plane.rotation.x = -Math.PI / 2;
    plane.position.copy(toThree(g.x0 + w / 2, g.y0 + h / 2, 0.06));
    covLayer.add(plane);
    if (r.outline.length) {
      const pos = new Float32Array(r.outline.length * 6);
      r.outline.forEach(([x1, y1, x2, y2], k) => pos.set([x1, 0.12, -y1, x2, 0.12, -y2], k * 6));
      const geo = new THREE.BufferGeometry();
      geo.setAttribute("position", new THREE.BufferAttribute(pos, 3));
      covLayer.add(new THREE.LineSegments(geo, new THREE.LineBasicMaterial({ color: info.blind_color })));
    }
  }

  function drawArea() {
    areaLayer.clear();
    const pts = drawing || polygon;
    if (!pts || !pts.length) return;
    const v = pts.map(([x, y]) => toThree(x, y, 0.18));
    if (!drawing && v.length > 2) v.push(v[0]);
    const line = new THREE.Line(new THREE.BufferGeometry().setFromPoints(v),
      new THREE.LineDashedMaterial({ color: 0x1d1d1f, dashSize: 1.5, gapSize: 0.9 }));
    line.computeLineDistances();
    areaLayer.add(line);
    for (const p of v.slice(0, pts.length)) {
      const dot = new THREE.Mesh(new THREE.SphereGeometry(0.35, 10, 8), new THREE.MeshBasicMaterial({ color: 0x1d1d1f }));
      dot.position.copy(p);
      areaLayer.add(dot);
    }
  }

  // ---------- sidebar ----------
  function showForm() {
    if (!info) return;
    const c = sel >= 0 ? cams[sel] : next;
    $("cam-form-title").textContent = sel >= 0 ? `Camera ${sel + 1}` : "Settings for the next camera";
    const preset = info.lenses.find((l) => l.focal_mm === c.lens_mm);
    $("cam-lens").value = preset ? String(preset.focal_mm) : "custom";
    $("cam-fov").value = c.hfov; $("cam-fov-l").textContent = `${fmt(c.hfov)}°`;
    $("cam-height").value = c.height; $("cam-height-l").textContent = `${fmt(c.height, 1)} m`;
    $("cam-tilt").value = c.tilt; $("cam-tilt-l").textContent = `${fmt(c.tilt)}°`;
    $("cam-res").value = String(c.res_w);
    $("cam-range").value = c.range;
    $("cam-del").hidden = $("cam-new").hidden = sel < 0;
    // Where each DORI level ends along the axis, for this lens and resolution.
    const d = info.dori.map((x) => Math.min(c.range, c.res_w / (2 * x.px_m * Math.tan(c.hfov * D2R / 2))));
    $("cam-dori").textContent = `Faces identifiable up to ${fmt(d[3], 1)} m, people recognisable to ${fmt(d[2], 1)} m, ` +
      `detectable to ${fmt(d[0])} m` + (d[0] >= c.range ? " (cut at the range)" : "") + ".";
  }

  function showList() {
    const stats = report?.per_camera || [];
    $("cam-list").innerHTML = cams.map((c, i) => {
      const s = stats[i];
      return `<button type="button" data-i="${i}" aria-pressed="${i === sel}">` +
        `<b>${i + 1}</b><span>${c.mount === "wall" ? "Wall" : "Pole"} · ${fmt(c.height, 1)} m · faces ${compassName(c.heading)} · ` +
        `${c.lens_mm ? `${c.lens_mm} mm` : `${fmt(c.hfov)}°`}</span><em>${s ? `${fmt(s.covered_m2)} m²` : ""}</em></button>`;
    }).join("");
    $("cam-list").querySelectorAll("button").forEach((b) => b.addEventListener("click", () => selectCam(+b.dataset.i, true)));
    $("cam-plan").disabled = !cams.length;
  }

  function showReport(r) {
    $("cctv-out").hidden = false;
    $("c-cov").textContent = `${fmt(r.covered_pct)}%`;
    $("c-ident").textContent = `${fmt(r.identify_pct)}%`;
    $("c-blind").textContent = `${fmt(r.blind_m2)} m²`;
    $("c-area").textContent = r.drawn_area
      ? `of the ${fmt(r.area_m2)} m² site seen well enough to detect a person`
      : `of everything within ${fmt(info.default_radius)} m of the cameras (draw the site for a real number)`;
    const spots = r.blind_spots.filter((b) => b.area_m2 >= 1).slice(0, 5);
    $("c-spots").innerHTML = spots.length
      ? `<div class="note" style="margin-top:8px">Largest blind spots (click to look)</div><div class="blk">` +
        spots.map((b, k) => `<div role="button" tabindex="0" data-k="${k}"><span>Blind spot ${k + 1}</span><span>${fmt(b.area_m2)} m²</span></div>`).join("") + "</div>"
      : '<p class="note">No blind spots of 1 m² or more.</p>';
    $("c-spots").querySelectorAll("[data-k]").forEach((el) => {
      const go = () => { const b = spots[+el.dataset.k]; lookAt(b.x, b.y, 35); };
      el.addEventListener("click", go);
      el.addEventListener("keydown", (e) => { if (e.key === "Enter") go(); });
    });
  }

  function lookAt(x, y, dist) {
    const off = camera.position.clone().sub(controls.target).setLength(dist);
    controls.target.copy(toThree(x, y, 0));
    camera.position.copy(controls.target).add(off);
  }

  function setNote() {
    $("area-note").textContent = polygon
      ? `Site outline drawn (${polygon.length} corners). Coverage counts only inside it.`
      : `No outline yet: checking everything within ${info ? fmt(info.default_radius) : 100} m of the cameras. Draw the site for a real coverage number.`;
    $("clear-area").hidden = !polygon;
    $("draw-area").textContent = drawing ? "Cancel outline" : polygon ? "Redraw site outline" : "Draw site outline";
  }

  // ---------- state changes ----------
  function save() {
    if (area) localStorage.setItem(`cctv:${area.id}`, JSON.stringify({ cams, polygon }));
  }

  function changed() {
    status("cctv-note", "");
    drawCameras(); showList(); showForm(); save(); refresh();
  }

  function selectCam(i, fly = false) {
    sel = i;
    drawCameras(); showList(); showForm();
    if (fly && i >= 0) lookAt(cams[i].x, cams[i].y, 45);
  }

  async function refresh() {
    if (!area || !active || !info) return;
    if (!cams.length && !polygon) {
      covLayer.clear(); report = null;
      $("cctv-out").hidden = true;
      return status("cctv-status", "Click the ground or a wall on the map to place your first camera.");
    }
    if (busy) { dirty = true; return; }
    busy = true;
    status("cctv-status", "Checking what the cameras see…");
    try {
      const r = await post("/api/cctv/coverage", body());
      report = r;
      drawCoverage(r); showReport(r); showList();
      status("cctv-status", `${fmt(r.area_m2)} m² checked on a ${fmt(r.grid.cell, 1)} m grid in ${fmt(r.millis)} ms.`);
    } catch (e) { status("cctv-status", e.message, true); }
    busy = false;
    if (dirty) { dirty = false; refresh(); }
  }

  async function place(point, building) {
    try {
      const c = await post("/api/cctv/place", { area: area.id, x: point[0], y: point[1], z: point[2], building, template: asCamera(next) });
      cams.push(c);
      sel = cams.length - 1;
      changed();
      $("hint").textContent = "Drag the orange dot to aim · drag the blue camera to move it";
    } catch (e) { status("cctv-status", e.message, true); }
  }

  // ---------- input from app.js ----------
  /** Click (not drag) on the map in CCTV mode. `hit` is the building under the pointer, if any. */
  function click(e, hit) {
    if (suppressClick) { suppressClick = false; return; }
    if (!area) return;
    const r = pointerRay(e);
    if (drawing) {
      const p = groundAt(r);
      if (!p) return;
      const first = drawing[0];
      const near = first && Math.hypot(p[0] - first[0], p[1] - first[1]) < Math.max(1.5, camera.position.distanceTo(controls.target) / 60);
      if (near && drawing.length >= 3) return finishDrawing();
      drawing.push(p);
      drawArea();
      $("draw-area").textContent = drawing.length >= 3 ? "Finish outline" : "Cancel outline";
      return;
    }
    const h = r.intersectObjects(handles)[0];
    if (h) return selectCam(h.object.userData.i);
    if (hit) return place([hit.point.x, -hit.point.z, hit.point.y], hit.object.userData.idx);
    const p = groundAt(r);
    if (p) place([p[0], p[1], 0], null);
  }

  // Dragging handles: capture phase on the container runs before OrbitControls.
  view.addEventListener("pointerdown", (e) => {
    if (!active || drawing || e.button !== 0 || !cams.length) return;
    const h = pointerRay(e).intersectObjects(handles)[0];
    if (!h) return;
    controls.enabled = false;
    drag = h.object.userData;
    if (sel !== drag.i) selectCam(drag.i);
    renderer.domElement.setPointerCapture(e.pointerId);
  }, true);

  renderer.domElement.addEventListener("pointermove", (e) => {
    if (!active) return;
    const p = groundAt(pointerRay(e));
    if (drag && p) {
      const c = cams[drag.i];
      if (drag.kind === "aim") {
        const dx = p[0] - c.x, dy = p[1] - c.y, dist = Math.max(0.5, Math.hypot(dx, dy));
        c.heading = ((Math.atan2(dx, dy) / D2R) + 360) % 360;
        c.tilt = Math.min(80, Math.max(0, Math.atan(c.height / dist) / D2R));
      } else {
        c.x = p[0]; c.y = p[1]; c.mount = "pole"; c.building = null;
      }
      drawCameras(); showForm(); refresh();
      return;
    }
    if (!drag && report && p && !drawing) hover(p);
  });

  function endDrag() {
    if (!drag) return;
    drag = null;
    controls.enabled = true;
    suppressClick = true;
    setTimeout(() => (suppressClick = false), 0);
    showList(); save();
  }
  addEventListener("pointerup", endDrag);
  addEventListener("pointercancel", endDrag);

  function hover(p) {
    const g = report.grid;
    const i = Math.floor((p[0] - g.x0) / g.cell), j = Math.floor((p[1] - g.y0) / g.cell);
    if (i < 0 || j < 0 || i >= g.nx || j >= g.ny) return;
    const k = j * g.nx + i, l = report.level[k];
    if (l === 255) return ($("hint").textContent = "Outside the checked area");
    const px = report.px[k], n = report.cams[k];
    $("hint").textContent = l === 0
      ? (px ? `Seen, but only ${px} px/m: too few to detect a person` : "Blind spot: no camera sees here")
      : `${info.dori[l - 1].name} · ${px} px/m · ${n} camera${n === 1 ? "" : "s"}`;
  }

  // ---------- controls ----------
  function edit(fn) {
    const c = sel >= 0 ? cams[sel] : next;
    fn(c);
    if (sel >= 0) changed(); else showForm();
  }
  $("cam-lens").addEventListener("change", () => edit((c) => {
    const l = info.lenses.find((x) => String(x.focal_mm) === $("cam-lens").value);
    if (l) { c.lens_mm = l.focal_mm; c.hfov = Math.round(l.hfov * 10) / 10; } else c.lens_mm = null;
  }));
  $("cam-fov").addEventListener("input", () => edit((c) => { c.hfov = +$("cam-fov").value; c.lens_mm = null; }));
  $("cam-height").addEventListener("input", () => edit((c) => (c.height = +$("cam-height").value)));
  $("cam-tilt").addEventListener("input", () => edit((c) => (c.tilt = +$("cam-tilt").value)));
  $("cam-res").addEventListener("change", () => edit((c) => (c.res_w = +$("cam-res").value)));
  $("cam-range").addEventListener("change", () => edit((c) => {
    const v = parseFloat(String($("cam-range").value).replace(",", "."));
    if (v > 0) c.range = Math.min(200, Math.max(5, v));
  }));
  $("cam-new").addEventListener("click", () => selectCam(-1));
  $("cam-del").addEventListener("click", removeSelected);
  function removeSelected() {
    if (sel < 0) return;
    cams.splice(sel, 1);
    sel = -1;
    changed();
  }

  $("draw-area").addEventListener("click", () => {
    if (drawing) return drawing.length >= 3 ? finishDrawing() : cancelDrawing();
    drawing = [];
    $("draw-area").textContent = "Cancel outline";
    $("hint").textContent = "Click the corners of the site · click the first corner or press Enter to finish · Esc cancels";
    drawArea();
  });
  $("clear-area").addEventListener("click", () => { polygon = null; drawArea(); setNote(); save(); refresh(); });
  function finishDrawing() {
    polygon = drawing.length >= 3 ? drawing : polygon;
    drawing = null;
    $("hint").textContent = "Click the ground or a wall to add a camera";
    drawArea(); setNote(); save(); refresh();
  }
  function cancelDrawing() {
    drawing = null;
    $("hint").textContent = "Click the ground or a wall to add a camera";
    drawArea(); setNote();
  }
  addEventListener("keydown", (e) => {
    if (!active || e.target.closest?.("input, select, textarea")) return;
    if (drawing && e.key === "Enter") finishDrawing();
    else if (drawing && e.key === "Escape") cancelDrawing();
    else if ((e.key === "Delete" || e.key === "Backspace") && sel >= 0) removeSelected();
  });

  $("cam-suggest").addEventListener("click", async () => {
    if (!area) return;
    if (!cams.length && !polygon) return status("cctv-status", "Draw the site outline or place one camera first, so it knows where to look.", true);
    $("cam-suggest").disabled = true;
    status("cctv-note", "Trying camera spots on walls and poles…");
    try {
      const s = await post("/api/cctv/suggest", body({ template: template() }));
      if (!s) status("cctv-note", "No spot found that covers more: the area is covered, or out of reach for this lens.");
      else {
        cams.push(s.camera);
        sel = cams.length - 1;
        changed();
        lookAt(s.camera.x, s.camera.y, 60);
        const b = s.camera.building != null ? area.buildings[s.camera.building] : null;
        const where = s.camera.mount === "wall" ? `on the wall of ${b?.name || "a building"}` : "on a pole";
        status("cctv-note", `Added camera ${cams.length} ${where}: covers about ${fmt(s.gain_m2)} m² more. Remove it if it doesn't fit.`);
      }
    } catch (e) { status("cctv-status", e.message, true); }
    $("cam-suggest").disabled = false;
  });

  $("cam-plan").addEventListener("click", async () => {
    if (!cams.length) return;
    // Open the tab inside the click so pop-up blockers allow it, then fill it.
    const w = open("", "_blank");
    if (w) w.document.write("<p style='font:14px system-ui;padding:20px'>Building the installer plan…</p>");
    try {
      const res = await fetch("/api/cctv/plan", { method: "POST", headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body({ title: $("plan-title").value })) });
      const html = await res.text();
      if (!res.ok) throw new Error((() => { try { return JSON.parse(html).error; } catch { return ""; } })() || `Server error ${res.status}`);
      if (!w) return status("cctv-status", "Your browser blocked the new tab. Allow pop-ups for this page and try again.", true);
      w.document.open(); w.document.write(html); w.document.close();
    } catch (e) { if (w) w.close(); status("cctv-status", e.message, true); }
  });

  // ---------- hooks for app.js ----------
  return {
    /** Called after a new area's scene is built (world was cleared). */
    async onArea(a) {
      area = a;
      world.add(group);
      cams = []; sel = -1; polygon = null; drawing = null; report = null;
      covLayer.clear(); areaLayer.clear();
      try {
        const saved = JSON.parse(localStorage.getItem(`cctv:${a.id}`) || "null");
        if (saved) { cams = saved.cams || []; polygon = saved.polygon || null; }
      } catch { /* ignore a broken save */ }
      await ready;
      drawCameras(); drawArea(); showList(); showForm(); setNote();
      $("cctv-out").hidden = true;
      refresh();
    },
    setActive(on) {
      active = on;
      group.visible = on;
      if (!on && drawing) cancelDrawing();
      if (on) {
        if (area) $("hint").textContent = cams.length
          ? "Click the ground or a wall to add a camera · drag the orange dot to aim"
          : "Click the ground or a wall to place a camera";
        setNote();
        refresh();
      }
    },
    click,
  };
}
