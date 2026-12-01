// Drone check tab. Every calculation happens in Rust (src/drone.rs via
// /api/drone and /api/drone/best); this module only keeps the pilot and
// waypoints the user placed, draws them, and shows the results.

const STATUS_COLOR = { ok: 0x2f9e44, blocked: 0xe03131, too_close: 0xf08c00, past_limits: 0xf08c00 };
const STATUS_CSS = { ok: "c-ok", blocked: "c-blocked", too_close: "c-warn", past_limits: "c-warn" };
const COMPASS = ["north", "north-east", "east", "south-east", "south", "south-west", "west", "north-west"];
const WP_COLOR = 0x1c7ed6, WP_SEL = 0x0b3d91;

export function initDrone(ctx) {
  const { THREE, $, world, camera, controls, renderer, view, toThree, api, status, fmt, matFor } = ctx;

  let area = null, active = false;
  let pilot = null, wps = [], placing = "pilot", sel = -1, report = null;
  let seq = 0, timer = 0, undoPilot = null;
  let drag = null, downAt = null, highlighted = -1;

  const group = new THREE.Group();
  const marks = new THREE.Group(); // pilot, waypoints and path: redrawn on every change
  let heatObj = null, focusObj = null;
  group.add(marks);
  group.visible = false;
  let handles = [];
  const ray = new THREE.Raycaster();
  const ground = new THREE.Plane(new THREE.Vector3(0, 1, 0), 0);
  const matHi = new THREE.MeshStandardMaterial({ color: 0xe03131, roughness: 0.7 });

  // ---------- input ----------
  function aim(e) {
    const r = renderer.domElement.getBoundingClientRect();
    ray.setFromCamera(new THREE.Vector2(((e.clientX - r.left) / r.width) * 2 - 1, -((e.clientY - r.top) / r.height) * 2 + 1), camera);
    return ray;
  }
  function groundAt(e) {
    const v = aim(e).ray.intersectPlane(ground, new THREE.Vector3());
    return v ? [v.x, -v.z] : null;
  }
  // Over a building, use the point straight below the click; else the ground.
  function clickPoint(e) {
    const hit = aim(e).intersectObjects(ctx.meshes)[0];
    return hit ? [hit.point.x, -hit.point.z] : groundAt(e);
  }
  const handleAt = (e) => aim(e).intersectObjects(handles)[0]?.object.userData || null;

  // Capture phase on the container runs before OrbitControls, so dragging
  // a point doesn't also orbit the camera.
  view.addEventListener("pointerdown", (e) => {
    if (!active || !area || e.button !== 0) return;
    downAt = [e.clientX, e.clientY];
    const h = handleAt(e);
    if (!h) return;
    drag = h;
    controls.enabled = false;
    renderer.domElement.setPointerCapture(e.pointerId);
    if (h.kind === "wp") { sel = h.i; showList(); draw(); }
  }, true);

  renderer.domElement.addEventListener("pointermove", (e) => {
    if (!active || !area) return;
    if (!drag) { renderer.domElement.style.cursor = handleAt(e) ? "grab" : ""; return; }
    const p = groundAt(e);
    if (!p) return;
    if (drag.kind === "pilot") pilot = p;
    else Object.assign(wps[drag.i], { x: p[0], y: p[1] });
    draw();
  });

  renderer.domElement.addEventListener("pointerup", (e) => {
    if (!active || !area || !downAt) return;
    const moved = Math.hypot(e.clientX - downAt[0], e.clientY - downAt[1]);
    downAt = null;
    if (drag) {
      drag = null;
      controls.enabled = true;
      if (moved > 3) { clearHelpers(); changed(); }
      return;
    }
    if (moved > 5) return; // that was an orbit, not a click
    const p = clickPoint(e);
    if (!p) return;
    if (placing === "pilot" || !pilot) {
      pilot = p; undoPilot = null; placing = "wp";
    } else {
      wps.push({ x: p[0], y: p[1], h: Math.max(0, +$("d-newh").value || 0) });
      sel = wps.length - 1;
    }
    clearHelpers();
    changed();
  });

  addEventListener("keydown", (e) => {
    if (!active || sel < 0 || e.target.closest("input, select, textarea")) return;
    if (e.key === "Delete" || e.key === "Backspace") { wps.splice(sel, 1); sel = -1; clearHelpers(); changed(); }
  });

  $("d-pilot").addEventListener("click", () => { placing = placing === "pilot" && pilot ? "wp" : "pilot"; refresh(); });
  $("d-undo").addEventListener("click", () => { wps.pop(); sel = -1; clearHelpers(); changed(); });
  $("d-clear").addEventListener("click", () => { wps = []; sel = -1; clearHelpers(); changed(); });
  for (const id of ["d-eye", "d-maxd", "d-maxh", "d-minc"]) $(id).addEventListener("change", () => { clearHelpers(); changed(); });
  $("d-best").addEventListener("click", bestSpot);

  // ---------- talking to Rust ----------
  const limits = () => ({ max_distance_m: +$("d-maxd").value, max_height_m: +$("d-maxh").value, min_clearance_m: +$("d-minc").value });
  const body = () => JSON.stringify({
    area: area.id,
    pilot: { x: pilot[0], y: pilot[1], h: +$("d-eye").value || 0 },
    waypoints: wps.map((w) => ({ x: w.x, y: w.y, h: w.h })),
    limits: limits(),
  });
  const post = (url) => api(url, { method: "POST", headers: { "Content-Type": "application/json" }, body: body() });

  // Something about the plan changed: redraw now, re-check shortly.
  function changed() {
    refresh();
    clearTimeout(timer);
    timer = setTimeout(check, 150);
  }

  async function check() {
    if (!area || !pilot || !wps.length) { report = null; return refresh(); }
    const n = ++seq;
    status("d-status", "Checking…");
    try {
      const r = await post("/api/drone");
      if (n !== seq) return; // a newer check is on its way
      report = r;
      status("d-status", `${fmt(r.samples.length)} points every ${fmt(r.step_m)} m, checked in ${fmt(r.millis)} ms.`);
    } catch (err) {
      if (n === seq) status("d-status", err.message, true);
    }
    refresh();
  }

  async function bestSpot() {
    if (!pilot || !wps.length) return;
    $("d-best").disabled = true;
    status("d-best-status", "Testing up to 625 places you could stand…");
    try {
      const res = await post("/api/drone/best");
      showHeat(res);
      if (res.stay) {
        status("d-best-status", `You're already in the best spot tested: ${fmt(res.current.score_pct)}% of the path in sight and in range. Green squares are as good.`);
      } else {
        const dx = res.best.x - pilot[0], dy = res.best.y - pilot[1];
        const dir = COMPASS[Math.round(((Math.atan2(dx, dy) * 180 / Math.PI + 360) % 360) / 45) % 8];
        undoPilot = pilot;
        pilot = [res.best.x, res.best.y];
        $("d-best-status").classList.remove("err");
        $("d-best-status").innerHTML = `Moved you ${fmt(Math.hypot(dx, dy))} m ${dir}: ${fmt(res.current.score_pct)}% → <b>${fmt(res.best.score_pct)}%</b> of the path in sight and in range, at your eye height of ${fmt(res.eye_m, 1)} m. Squares on the ground show every spot tried (green = better). <button class="linkbtn" id="d-undo-move">Undo</button>`;
        $("d-undo-move").onclick = () => { pilot = undoPilot; undoPilot = null; status("d-best-status", "Moved back."); changed(); };
        changed();
      }
    } catch (err) { status("d-best-status", err.message, true); }
    $("d-best").disabled = false;
  }

  // ---------- drawing ----------
  function refresh() {
    $("d-pilot").setAttribute("aria-pressed", String(placing === "pilot" || !pilot));
    $("d-undo").disabled = $("d-clear").disabled = !wps.length;
    $("d-howto").textContent = !pilot ? "Click the map where you will stand."
      : placing === "pilot" ? "Click the map to move yourself there."
      : wps.length ? "Click to add more waypoints. Drag any point to move it."
      : "Now click the map to add the first waypoint.";
    if (active && area) $("hint").textContent = !pilot ? "Click where you will stand"
      : "Click to add waypoints · drag points to move them";
    showList();
    draw();
    showReport();
  }

  function showList() {
    $("d-empty").hidden = wps.length > 0;
    $("d-wps").innerHTML = "";
    wps.forEach((w, i) => {
      const li = document.createElement("li");
      li.className = i === sel ? "sel" : "";
      li.innerHTML = `<span class="num">${i + 1}</span><label for="wp-h-${i}" style="margin:0">Height (m)</label>` +
        `<input id="wp-h-${i}" type="number" min="0" max="2000" step="1" value="${Math.round(w.h * 10) / 10}">` +
        `<button aria-label="Remove waypoint ${i + 1}" title="Remove">✕</button>`;
      const input = li.querySelector("input");
      input.addEventListener("change", () => { w.h = Math.max(0, +input.value || 0); sel = i; changed(); });
      input.addEventListener("focus", () => { sel = i; draw(); });
      li.querySelector("button").addEventListener("click", () => { wps.splice(i, 1); sel = -1; clearHelpers(); changed(); });
      $("d-wps").append(li);
    });
  }

  function numberSprite(n, selected) {
    const c = document.createElement("canvas");
    c.width = c.height = 64;
    const g = c.getContext("2d");
    g.fillStyle = selected ? "#0b3d91" : "#1c7ed6";
    g.beginPath(); g.arc(32, 32, 28, 0, Math.PI * 2); g.fill();
    g.fillStyle = "#fff"; g.font = "bold 30px system-ui, sans-serif"; g.textAlign = "center"; g.textBaseline = "middle";
    g.fillText(String(n), 32, 34);
    const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: new THREE.CanvasTexture(c), depthTest: false }));
    s.scale.set(6, 6, 1);
    s.renderOrder = 10;
    return s;
  }

  // True when the last result still matches what's on the map.
  function fresh() {
    const r = report;
    return !!r && !!pilot && r.waypoints.length === wps.length &&
      r.waypoints.every((p, i) => Math.abs(p.x - wps[i].x) < 0.01 && Math.abs(p.y - wps[i].y) < 0.01 && Math.abs(p.alt - wps[i].h) < 0.01) &&
      Math.abs(r.pilot.x - pilot[0]) < 0.01 && Math.abs(r.pilot.y - pilot[1]) < 0.01;
  }

  function draw() {
    marks.clear();
    handles = [];
    const stem = (x, y, z) => marks.add(new THREE.Line(
      new THREE.BufferGeometry().setFromPoints([toThree(x, y, 0), toThree(x, y, z)]),
      new THREE.LineBasicMaterial({ color: WP_COLOR, transparent: true, opacity: 0.6 })));
    // A disc on the ground to grab, since dragging moves points across the ground.
    const disc = (x, y, r, data) => {
      const m = new THREE.Mesh(new THREE.CircleGeometry(r, 24),
        new THREE.MeshBasicMaterial({ color: WP_COLOR, transparent: true, opacity: 0.5, side: THREE.DoubleSide }));
      m.rotation.x = -Math.PI / 2;
      m.position.copy(toThree(x, y, 0.3));
      m.userData = data;
      marks.add(m);
      handles.push(m);
    };
    if (pilot) {
      const eye = Math.max(+$("d-eye").value || 0, 1.7);
      const body = new THREE.Mesh(new THREE.CylinderGeometry(1.6, 1.6, eye, 16), new THREE.MeshStandardMaterial({ color: WP_COLOR }));
      body.position.copy(toThree(pilot[0], pilot[1], eye / 2));
      body.userData = { kind: "pilot" };
      marks.add(body);
      handles.push(body);
      disc(pilot[0], pilot[1], 4.2, { kind: "pilot" });
    }
    wps.forEach((w, i) => {
      const ball = new THREE.Mesh(new THREE.SphereGeometry(2.2, 16, 12), new THREE.MeshStandardMaterial({ color: i === sel ? WP_SEL : WP_COLOR }));
      ball.position.copy(toThree(w.x, w.y, w.h));
      ball.userData = { kind: "wp", i };
      const label = numberSprite(i + 1, i === sel);
      label.position.copy(toThree(w.x, w.y, w.h + 6));
      marks.add(ball, label);
      handles.push(ball);
      disc(w.x, w.y, 2.6, { kind: "wp", i });
      stem(w.x, w.y, w.h);
    });
    const r = report;
    if (fresh() && r.samples.length > 1) {
      const pts = [], cols = [];
      r.samples.forEach((s, i) => {
        if (i === 0) return;
        const a = r.samples[i - 1], c = new THREE.Color(STATUS_COLOR[s.status]);
        pts.push(toThree(a.x, a.y, a.z), toThree(s.x, s.y, s.z));
        cols.push(c.r, c.g, c.b, c.r, c.g, c.b);
      });
      const g = new THREE.BufferGeometry().setFromPoints(pts);
      g.setAttribute("color", new THREE.Float32BufferAttribute(cols, 3));
      marks.add(new THREE.LineSegments(g, new THREE.LineBasicMaterial({ vertexColors: true })));
      const dots = new THREE.InstancedMesh(new THREE.SphereGeometry(1, 10, 8), new THREE.MeshBasicMaterial(), r.samples.length);
      const m = new THREE.Matrix4();
      r.samples.forEach((s, i) => {
        dots.setMatrixAt(i, m.makeTranslation(s.x, s.z, -s.y));
        dots.setColorAt(i, new THREE.Color(STATUS_COLOR[s.status]));
      });
      marks.add(dots);
    } else if (wps.length > 1) {
      // Grey dashes while the new check is on its way.
      const line = new THREE.Line(new THREE.BufferGeometry().setFromPoints(wps.map((w) => toThree(w.x, w.y, w.h))),
        new THREE.LineDashedMaterial({ color: 0x888888, dashSize: 3, gapSize: 2 }));
      line.computeLineDistances();
      marks.add(line);
    }
  }

  function showReport() {
    const r = fresh() ? report : null;
    $("d-out").hidden = !r;
    if (!pilot || !wps.length) status("d-status", pilot ? "Add a waypoint to check the flight." : "Place yourself on the map first.");
    pilotWarning(r);
    if (!r) return;
    $("d-vis").textContent = `${fmt(r.visible_pct)}%`;
    $("d-ok").textContent = `${fmt(r.ok_pct)}%`;
    $("d-len").textContent = `${fmt(r.length_m)} m`;
    $("d-far").textContent = `${fmt(r.max_horizontal_m)} m`;
    $("d-clr").textContent = r.min_clearance_m == null ? "no buildings" : `${fmt(r.min_clearance_m, 1)} m`;
    $("d-map-warn").hidden = !r.outside_map;
    $("d-map-warn").textContent = `${fmt(r.outside_map)} points are outside the loaded map (${fmt(area.radius)} m around the search point), so buildings there are unknown. Search closer to that part of the flight to check it.`;
    $("d-issues-h").hidden = !r.issues.length;
    $("d-issues").innerHTML = r.issues.length ? ""
      : '<p class="note"><span class="yes">Nothing in the way.</span> The whole path is in sight, clear of buildings and inside your limits.</p>';
    for (const k of r.issues) {
      const b = document.createElement("button");
      b.innerHTML = `<i class="${STATUS_CSS[k.status]}"></i><span></span><small>${fmt(k.from_m)}–${fmt(k.to_m)} m</small>`;
      b.querySelector("span").textContent = k.text;
      b.title = "Show this spot";
      b.addEventListener("click", () => focusIssue(k));
      $("d-issues").append(b);
    }
  }

  function pilotWarning(r) {
    const box = $("d-pilot-warn");
    const i = r?.pilot.inside;
    box.hidden = i == null;
    if (i == null) return;
    const b = area.buildings[i];
    box.innerHTML = `You're standing inside the outline of <b></b>, so its walls block everything. Move yourself, or if you'll stand on its roof: <button class="linkbtn">stand on the roof (${fmt(b.h + 1.7, 1)} m)</button>`;
    box.querySelector("b").textContent = b.name || (b.kind && b.kind !== "yes" ? `a ${b.kind} building` : "a building");
    box.querySelector("button").onclick = () => { $("d-eye").value = (b.h + 1.7).toFixed(1); changed(); };
  }

  function unhighlight() {
    if (highlighted >= 0 && ctx.meshes[highlighted]) ctx.meshes[highlighted].material = matFor(area.buildings[highlighted]);
    highlighted = -1;
  }

  function focusIssue(k) {
    if (focusObj) group.remove(focusObj);
    unhighlight();
    const eye = +$("d-eye").value || 0;
    focusObj = new THREE.Line(new THREE.BufferGeometry().setFromPoints([toThree(pilot[0], pilot[1], eye), toThree(k.x, k.y, k.z)]),
      new THREE.LineDashedMaterial({ color: STATUS_COLOR[k.status], dashSize: 2, gapSize: 1.5 }));
    focusObj.computeLineDistances();
    group.add(focusObj);
    if (k.building != null) { highlighted = k.building; ctx.meshes[k.building].material = matHi; }
    controls.target.copy(toThree((pilot[0] + k.x) / 2, (pilot[1] + k.y) / 2, k.z / 2));
  }

  // Drop the best-spot squares, the sight line and the highlight.
  function clearHelpers() {
    if (heatObj) group.remove(heatObj);
    if (focusObj) group.remove(focusObj);
    heatObj = focusObj = null;
    unhighlight();
    status("d-best-status", "");
  }

  function showHeat(res) {
    if (heatObj) group.remove(heatObj);
    const s = res.grid_step_m * 0.9;
    const g = new THREE.PlaneGeometry(s, s);
    g.rotateX(-Math.PI / 2);
    heatObj = new THREE.InstancedMesh(g, new THREE.MeshBasicMaterial({ transparent: true, opacity: 0.45, depthWrite: false }), res.tested.length);
    const m = new THREE.Matrix4(), bad = new THREE.Color(0xe03131), good = new THREE.Color(0x2f9e44);
    res.tested.forEach((t, i) => {
      heatObj.setMatrixAt(i, m.makeTranslation(t.x, 0.25, -t.y));
      heatObj.setColorAt(i, bad.clone().lerp(good, t.score_pct / 100));
    });
    group.add(heatObj);
  }

  refresh();

  return {
    /** Called after a new area's scene is built (world was cleared). */
    onArea(a) {
      area = a;
      world.add(group);
      pilot = null; wps = []; placing = "pilot"; sel = -1; report = null; undoPilot = null; seq++;
      heatObj = focusObj = null; highlighted = -1;
      group.clear(); group.add(marks);
      refresh();
    },
    setActive(on) {
      active = on;
      group.visible = on;
      if (!on) {
        drag = null; controls.enabled = true; renderer.domElement.style.cursor = "";
        unhighlight();
      }
      if (on) refresh();
    },
  };
}
