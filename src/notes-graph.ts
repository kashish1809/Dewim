// The graph of notes: every note is a dot and every link a line between two.
// The layout is a small force simulation drawn on a canvas.

import "./notes-graph.css";
import { call, on } from "./api";
import { iconButton } from "./icons";
import { basename, same } from "./paths";
import { h, type App, type View } from "./types";

interface Node { id: string; title: string; tags: string[]; folder: string; exists: boolean }
interface Graph { nodes: Node[]; edges: { from: string; to: string }[] }

interface Dot extends Node {
  x: number; y: number; vx: number; vy: number;
  degree: number; r: number;
  /** Being dragged, so the simulation leaves it where the pointer is. */
  held: boolean;
  near: Set<Dot>;
}

const isNote = (path: string | null): path is string => !!path && /\.md$/i.test(path);
const stem = (path: string) => basename(path).replace(/\.md$/i, "");

/** Repulsion only reaches the dots in the cells around a dot, so thousands stay smooth. */
const CELL = 90;
const LINK = 46;
const REPEL = 70;
const GRAVITY = 0.025;
const DECAY = 0.0228;
const SETTLED = 0.003;
/** Room kept free around a fitted graph, in pixels. */
const MARGIN = 36;
/** A handful of notes isn't blown up to fill the pane. */
const MAX_FIT = 1.5;
const TAU = Math.PI * 2;

export function init(app: App): void {
  app.addCommand({
    id: "notes.graph",
    title: "Show the graph of notes",
    run() {
      if (!app.root()) return app.toast("Open a folder first.");
      app.openTab("Graph", () => graphView(app, null));
    },
  });
  app.addCommand({
    id: "notes.local_graph",
    title: "Show this note's graph",
    run() {
      const path = app.activePath();
      if (!app.root()) return app.toast("Open a folder first.");
      if (!isNote(path)) return app.toast("Open a note to see its graph.");
      app.openTab(`Graph of ${stem(path)}`, () => graphView(app, path));
    },
  });
}

/** Move the dots one step: they push each other away, links pull, and all drift to the middle.
 *  `alpha` is how strongly, and what comes back is for the next step. */
function step(dots: Dot[], edges: [Dot, Dot][], alpha: number): number {
  const grid = new Map<number, Dot[]>();
  const key = (cx: number, cy: number) => (cx + 32768) * 65536 + (cy + 32768);
  for (const d of dots) {
    const id = key(Math.floor(d.x / CELL), Math.floor(d.y / CELL));
    const cell = grid.get(id);
    if (cell) cell.push(d);
    else grid.set(id, [d]);
  }
  const push = REPEL * alpha;
  for (const d of dots) {
    const cx = Math.floor(d.x / CELL), cy = Math.floor(d.y / CELL);
    for (let i = -1; i <= 1; i++) {
      for (let j = -1; j <= 1; j++) {
        const cell = grid.get(key(cx + i, cy + j));
        if (!cell) continue;
        for (const o of cell) {
          if (o === d) continue;
          let dx = d.x - o.x, dy = d.y - o.y, q = dx * dx + dy * dy;
          if (q < 0.01) { dx = Math.random() - 0.5; dy = Math.random() - 0.5; q = 0.25; }
          const f = push / Math.max(q, 25);
          d.vx += dx * f;
          d.vy += dy * f;
        }
      }
    }
  }
  for (const [a, b] of edges) {
    const dx = b.x - a.x, dy = b.y - a.y;
    const l = Math.sqrt(dx * dx + dy * dy) || 1;
    const f = ((l - LINK) / l) * alpha * 0.5 / Math.max(1, Math.min(a.degree, b.degree));
    a.vx += dx * f; a.vy += dy * f;
    b.vx -= dx * f; b.vy -= dy * f;
  }
  for (const d of dots) {
    if (d.held) { d.vx = d.vy = 0; continue; }
    d.vx -= d.x * GRAVITY * alpha;
    d.vy -= d.y * GRAVITY * alpha;
    d.vx *= 0.6;
    d.vy *= 0.6;
    d.x += d.vx;
    d.y += d.vy;
  }
  return alpha - alpha * DECAY;
}

/** Where to put the graph so all of it shows in the middle of a pane of this size, in CSS pixels.
 *  Null when there is nothing to show, or no room because the tab is hidden. */
function fitView(dots: Dot[], width: number, height: number): { k: number; tx: number; ty: number } | null {
  if (!dots.length || !width || !height) return null;
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  for (const d of dots) {
    x0 = Math.min(x0, d.x - d.r); x1 = Math.max(x1, d.x + d.r);
    y0 = Math.min(y0, d.y - d.r); y1 = Math.max(y1, d.y + d.r);
  }
  const k = Math.max(0.05, Math.min((width - MARGIN * 2) / (x1 - x0), (height - MARGIN * 2) / (y1 - y0), MAX_FIT));
  return { k, tx: width / 2 - ((x0 + x1) / 2) * k, ty: height / 2 - ((y0 + y1) / 2) * k };
}

/** `start` is the note a local graph is about, or null for every note. */
function graphView(app: App, start: string | null): View {
  const local = start !== null;
  let focus = start;
  /** The note opened last, which has a ring. It keeps it while the graph itself is the active tab. */
  let active = start ?? app.activePath();
  let dots: Dot[] = [];
  let byId = new Map<string, Dot>();
  let edges: [Dot, Dot][] = [];
  let shown: Dot[] = [];
  let shownEdges: [Dot, Dot][] = [];
  let alpha = 0;
  /** Screen position = world position * k + (tx, ty). */
  let k = 1, tx = 0, ty = 0;
  let width = 0, height = 0;
  /** Keep the whole graph in view until the user moves it. It stays on while nothing moves,
   *  as the notes may still be loading and the pane can change size. */
  let auto = true;
  let hover: Dot | null = null;
  let drag: { dot: Dot | null; x: number; y: number; tx: number; ty: number; moved: boolean } | null = null;
  let frame = 0;
  let timer = 0;
  let turn = 0;
  let disposed = false;

  const search = h("input", { type: "search", placeholder: "Search notes", spellcheck: false });
  search.setAttribute("aria-label", "Highlight notes whose title has this text");
  const tagSelect = h("select", { class: "notes-graph-tags", "aria-label": "Show only notes with this tag" }, h("option", { value: "" }, "All tags"));
  const missing = h("input", { type: "checkbox", checked: true });
  const depth = h("select", { "aria-label": "How many links away to show" },
    ...[1, 2, 3].map((n) => h("option", { value: String(n) }, n === 1 ? "1 link away" : `${n} links away`)));
  const note = h("span", { class: "notes-graph-note", role: "status" });
  const fitButton = h("button", { class: "flat", title: "Show every note", onclick: () => { auto = true; fit(); wake(); } }, "Fit");
  const canvas = h("canvas", { role: "img", "aria-label": local ? "Graph of the links of this note" : "Graph of notes" });
  const main = h("div", { class: "notes-graph-main" }, canvas);
  const el = h("div", { class: "notes-graph" },
    h("div", { class: "bar" }, search, tagSelect, ...(local ? [depth] : []),
      h("label", { class: "notes-graph-toggle" }, missing, "Missing notes"),
      h("div", { class: "notes-graph-end" }, note, fitButton, iconButton("refresh", "Refresh", () => load()))),
    main);

  // ---------- Loading ----------

  const say = (text: string, more = text) => { note.textContent = text; note.title = more; };

  async function load() {
    const root = app.root();
    if (!root || disposed) return;
    const mine = ++turn;
    if (local && !focus) return say("Open a note to see its graph.");
    let graph: Graph;
    try {
      graph = await call<Graph>("notes.graph", local ? { root, path: focus, depth: Number(depth.value) } : { root });
    } catch (err) {
      if (mine === turn) say(err instanceof Error ? err.message : String(err));
      return;
    }
    if (mine !== turn || disposed) return;
    const old = byId;
    byId = new Map();
    for (const n of graph.nodes) {
      const was = old.get(n.id);
      byId.set(n.id, was
        ? Object.assign(was, n, { degree: 0, near: new Set<Dot>() })
        : { ...n, x: NaN, y: NaN, vx: 0, vy: 0, degree: 0, r: 0, held: false, near: new Set<Dot>() });
    }
    edges = [];
    for (const e of graph.edges) {
      const a = byId.get(e.from), b = byId.get(e.to);
      if (!a || !b || a === b || a.near.has(b)) continue;
      edges.push([a, b]);
      a.degree++; b.degree++;
      a.near.add(b); b.near.add(a);
    }
    dots = [...byId.values()];
    // A new note starts beside a note it links to, so a refresh only moves what changed.
    const spread = 20 * Math.sqrt(dots.length) + 20;
    for (const d of dots) {
      d.r = Math.min(14, 3.5 + Math.sqrt(d.degree) * 1.6);
      if (!Number.isNaN(d.x)) continue;
      const by = [...d.near].find((o) => !Number.isNaN(o.x));
      const angle = Math.random() * TAU, far = Math.random() * (by ? LINK : spread);
      d.x = (by?.x ?? 0) + Math.cos(angle) * far;
      d.y = (by?.y ?? 0) + Math.sin(angle) * far;
    }
    if (hover && !byId.has(hover.id)) hover = null;

    const tags = [...new Set(dots.flatMap((d) => d.tags))].sort();
    const chosen = tagSelect.value;
    tagSelect.replaceChildren(h("option", { value: "" }, "All tags"),
      ...tags.map((t) => h("option", { value: t }, t.startsWith("#") ? t : `#${t}`)));
    tagSelect.value = tags.includes(chosen) ? chosen : "";
    filter(old.size ? 0.3 : 1);
  }

  /** Work out what is shown from the tag and missing notes choices. */
  function filter(heat: number) {
    const tag = tagSelect.value;
    shown = dots.filter((d) => (missing.checked || d.exists) && (!tag || d.tags.includes(tag)));
    const set = new Set(shown);
    shownEdges = edges.filter(([a, b]) => set.has(a) && set.has(b));
    const count = (n: number, one: string) => `${n} ${n === 1 ? one : `${one}s`}`;
    const notes = count(shown.filter((d) => d.exists).length, "note");
    if (dots.length) say(notes, `${notes}, ${count(shownEdges.length, "link")}`);
    else say("No notes here yet.");
    reheat(heat);
  }

  function refreshSoon() {
    clearTimeout(timer);
    timer = window.setTimeout(() => void load(), 400);
  }

  // ---------- Simulation ----------

  const moving = () => alpha > SETTLED || !!drag?.dot;

  function loop() {
    frame = 0;
    if (disposed) return;
    if (moving()) alpha = step(shown, shownEdges, alpha);
    if (auto) fit();
    draw();
    if (moving()) frame = requestAnimationFrame(loop);
  }

  /** Draw again on the next frame. */
  function wake() {
    if (!frame && !disposed) frame = requestAnimationFrame(loop);
  }

  function reheat(to: number) {
    alpha = Math.max(alpha, to);
    wake();
  }

  function fit() {
    const view = fitView(shown, width, height);
    if (view) ({ k, tx, ty } = view);
  }

  // ---------- Drawing ----------

  function draw() {
    const c = canvas.getContext("2d");
    if (!c || !width || !height) return;
    const dpr = window.devicePixelRatio || 1;
    const across = Math.round(width * dpr), down = Math.round(height * dpr);
    if (canvas.width !== across) canvas.width = across;
    if (canvas.height !== down) canvas.height = down;
    const style = getComputedStyle(el);
    const colour = (name: string, fallback: string) => style.getPropertyValue(name).trim() || fallback;
    const text = colour("--text", "#ddd"), soft = colour("--soft", "#aaa"), muted = colour("--muted", "#888");
    const line = colour("--line", "#555"), accent = colour("--accent", "#6aa0ff"), panel = colour("--raise", colour("--panel", "#222"));
    const border = colour("--border", "#444");

    c.setTransform(dpr, 0, 0, dpr, 0, 0);
    c.clearRect(0, 0, width, height);
    if (!shown.length) return;

    const query = search.value.trim().toLowerCase();
    const found = (d: Dot) => !!query && d.title.toLowerCase().includes(query);
    const lit = hover ? new Set([hover, ...hover.near]) : null;
    const dim = (d: Dot) => (lit ? !lit.has(d) : !!query && !found(d));

    c.setTransform(dpr * k, 0, 0, dpr * k, dpr * tx, dpr * ty);
    c.lineWidth = 1 / k;
    c.strokeStyle = line;
    c.globalAlpha = lit || query ? 0.35 : 0.9;
    c.beginPath();
    for (const [a, b] of shownEdges) {
      if (hover && (a === hover || b === hover)) continue;
      c.moveTo(a.x, a.y);
      c.lineTo(b.x, b.y);
    }
    c.stroke();
    if (hover) {
      c.globalAlpha = 1;
      c.strokeStyle = accent;
      c.lineWidth = 1.5 / k;
      c.beginPath();
      const visible = new Set(shown);
      for (const o of hover.near) {
        if (!visible.has(o)) continue;
        c.moveTo(hover.x, hover.y);
        c.lineTo(o.x, o.y);
      }
      c.stroke();
    }

    for (const d of shown) {
      const sx = d.x * k + tx, sy = d.y * k + ty;
      if (sx < -40 || sy < -40 || sx > width + 40 || sy > height + 40) continue;
      c.globalAlpha = dim(d) ? 0.22 : d.exists ? 1 : 0.6;
      c.beginPath();
      c.arc(d.x, d.y, d.r, 0, TAU);
      const bright = d === hover || found(d);
      if (d.exists) {
        c.fillStyle = bright ? accent : soft;
        c.fill();
      } else {
        c.lineWidth = 1.25 / k;
        c.strokeStyle = bright ? accent : muted;
        c.stroke();
      }
      if (same(d.id, active)) {
        c.globalAlpha = 1;
        c.lineWidth = 2 / k;
        c.strokeStyle = accent;
        c.beginPath();
        c.arc(d.x, d.y, d.r + 3.5 / k, 0, TAU);
        c.stroke();
      }
    }

    // Labels are drawn at screen size so they stay sharp.
    c.setTransform(dpr, 0, 0, dpr, 0, 0);
    c.font = `12px ${style.fontFamily || "sans-serif"}`;
    c.textAlign = "center";
    c.textBaseline = "top";
    c.fillStyle = text;
    const labelAll = k >= 1.3;
    for (const d of shown) {
      if (d === hover) continue;
      if (!labelAll && !(lit?.has(d) && k >= 0.7) && !same(d.id, active)) continue;
      const sx = d.x * k + tx, sy = d.y * k + ty + d.r * k + 3;
      if (sx < -100 || sy < -20 || sx > width + 100 || sy > height + 20) continue;
      c.globalAlpha = dim(d) ? 0.3 : d.exists ? 0.9 : 0.6;
      c.fillText(d.title, sx, sy, 220);
    }
    if (hover) {
      const label = hover.exists ? hover.title : `${hover.title} (missing)`;
      const w = Math.min(c.measureText(label).width, 320) + 12;
      const sx = hover.x * k + tx, sy = hover.y * k + ty + hover.r * k + 4;
      const x = Math.max(4, Math.min(width - w - 4, sx - w / 2));
      const y = Math.min(height - 24, sy);
      c.globalAlpha = 1;
      c.fillStyle = panel;
      c.strokeStyle = border;
      c.lineWidth = 1;
      c.beginPath();
      c.roundRect(x, y, w, 20, 5);
      c.fill();
      c.stroke();
      c.fillStyle = text;
      c.fillText(label, x + w / 2, y + 4, 320);
    }
    c.globalAlpha = 1;
  }

  // ---------- Pointer ----------

  const point = (e: MouseEvent) => {
    const rect = canvas.getBoundingClientRect();
    return { x: e.clientX - rect.left, y: e.clientY - rect.top };
  };

  function hit(x: number, y: number): Dot | null {
    const wx = (x - tx) / k, wy = (y - ty) / k;
    let best: Dot | null = null, bestQ = Infinity;
    for (const d of shown) {
      const dx = d.x - wx, dy = d.y - wy, q = dx * dx + dy * dy;
      const reach = d.r + 4 / k;
      if (q <= reach * reach && q < bestQ) { best = d; bestQ = q; }
    }
    return best;
  }

  canvas.addEventListener("pointerdown", (e) => {
    if (e.button !== 0) return;
    canvas.setPointerCapture(e.pointerId);
    const p = point(e);
    const dot = hit(p.x, p.y);
    drag = { dot, x: e.clientX, y: e.clientY, tx, ty, moved: false };
    if (dot) dot.held = true;
  });
  canvas.addEventListener("pointermove", (e) => {
    const p = point(e);
    if (drag) {
      if (!drag.moved && Math.abs(e.clientX - drag.x) + Math.abs(e.clientY - drag.y) < 4) return;
      drag.moved = true;
      auto = false;
      if (drag.dot) {
        drag.dot.x = (p.x - tx) / k;
        drag.dot.y = (p.y - ty) / k;
        reheat(0.25);
      } else {
        tx = drag.tx + e.clientX - drag.x;
        ty = drag.ty + e.clientY - drag.y;
        wake();
      }
      return;
    }
    const dot = hit(p.x, p.y);
    if (dot !== hover) {
      hover = dot;
      canvas.style.cursor = dot ? (dot.exists ? "pointer" : "default") : "";
      wake();
    }
  });
  const release = (open: boolean) => {
    const was = drag;
    drag = null;
    if (!was) return;
    if (was.dot) was.dot.held = false;
    if (open && !was.moved && was.dot?.exists) void app.openFile(was.dot.id);
    wake();
  };
  canvas.addEventListener("pointerup", () => release(true));
  canvas.addEventListener("pointercancel", () => release(false));
  canvas.addEventListener("pointerleave", () => {
    if (!drag && hover) { hover = null; canvas.style.cursor = ""; wake(); }
  });
  canvas.addEventListener("wheel", (e) => {
    e.preventDefault();
    if (!e.deltaY) return; // sideways, which doesn't zoom
    auto = false;
    const p = point(e);
    const speed = e.deltaMode === 1 ? 0.05 : e.deltaMode === 2 ? 1 : 0.0015;
    const next = Math.min(8, Math.max(0.05, k * Math.exp(-e.deltaY * speed)));
    tx = p.x - ((p.x - tx) * next) / k;
    ty = p.y - ((p.y - ty) * next) / k;
    k = next;
    wake();
  }, { passive: false });

  // ---------- Toolbar and events ----------

  search.addEventListener("input", () => wake());
  search.addEventListener("keydown", (e) => {
    if (e.key !== "Enter") return;
    const query = search.value.trim().toLowerCase();
    const first = query ? shown.find((d) => d.title.toLowerCase().includes(query)) : null;
    if (!first) return;
    auto = false;
    tx = width / 2 - first.x * k;
    ty = height / 2 - first.y * k;
    wake();
  });
  tagSelect.addEventListener("change", () => { auto = true; filter(0.5); });
  missing.addEventListener("change", () => { auto = true; filter(0.5); });
  depth.addEventListener("change", () => { auto = true; void load(); });

  const resize = new ResizeObserver(() => {
    width = main.clientWidth;
    height = main.clientHeight;
    if (auto) fit();
    // Not on the next frame: a canvas is blank after its size changes.
    draw();
  });
  resize.observe(main);

  const stop = on<{ paths?: string[]; all?: boolean }>("files-watch", ({ paths, all }) => {
    if (!disposed && (all || paths?.some((p) => isNote(p)))) refreshSoon();
  });
  app.on("save", (path) => {
    if (!disposed && isNote(path)) refreshSoon();
  });
  app.on("active", (path) => {
    if (disposed) return;
    if (isNote(path)) active = path;
    if (local && isNote(path) && path !== focus) {
      focus = path;
      auto = true;
      void load();
    } else wake();
  });
  app.on("folder", () => {
    if (disposed) return;
    dots = []; byId = new Map(); edges = []; shown = []; shownEdges = [];
    hover = null;
    auto = true;
    if (local) focus = isNote(app.activePath()) ? app.activePath() : null;
    wake();
    void load();
  });

  void load();

  return {
    el,
    kind: "Graph",
    icon: "graph",
    focus: () => search.focus(),
    dispose() {
      disposed = true;
      turn++;
      cancelAnimationFrame(frame);
      frame = 0;
      clearTimeout(timer);
      resize.disconnect();
      stop();
    },
  };
}
