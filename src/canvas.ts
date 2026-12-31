// Canvas files (.canvas, JSON Canvas 1.0): cards, files, links and groups on
// a board, joined by arrows. Fields we don't know are kept as they were read.

import "./canvas.css";
import { call } from "./api";
import { loadRenderer } from "./markdown";
import { saveFile } from "./save";
import { h, type App, type View } from "./types";

type Side = "top" | "right" | "bottom" | "left";

interface CanvasNode {
  id: string;
  type: "text" | "file" | "link" | "group" | string;
  x: number;
  y: number;
  width: number;
  height: number;
  color?: string;
  text?: string;
  file?: string;
  url?: string;
  label?: string;
  [key: string]: unknown;
}

interface CanvasEdge {
  id: string;
  fromNode: string;
  toNode: string;
  fromSide?: Side;
  toSide?: Side;
  fromEnd?: "none" | "arrow";
  toEnd?: "none" | "arrow";
  color?: string;
  label?: string;
  [key: string]: unknown;
}

interface CanvasDoc {
  nodes: CanvasNode[];
  edges: CanvasEdge[];
  [key: string]: unknown;
}

const SVG = "http://www.w3.org/2000/svg";
const SIDES: Side[] = ["top", "right", "bottom", "left"];
// The six preset colours of the format, in its order.
const PRESETS: Record<string, string> = { "1": "#e5484d", "2": "#f76b15", "3": "#e2b008", "4": "#30a46c", "5": "#00a2c7", "6": "#8e4ec6" };

const dirname = (path: string) => path.replace(/[\\/][^\\/]*$/, "") || "/";
const basename = (path: string) => path.replace(/^.*[\\/]/, "");
const newId = () => Array.from(crypto.getRandomValues(new Uint8Array(8)), (b) => b.toString(16).padStart(2, "0")).join("");
const colour = (c: unknown) => (typeof c === "string" ? PRESETS[c] ?? (/^#[0-9a-f]{3,8}$/i.test(c) ? c : null) : null);
const num = (v: unknown, fallback: number) => (typeof v === "number" && Number.isFinite(v) ? v : fallback);

function parse(text: string): CanvasDoc {
  if (!text.trim()) return { nodes: [], edges: [] };
  const doc = JSON.parse(text);
  if (!doc || typeof doc !== "object" || Array.isArray(doc)) throw new Error("This is not a canvas file.");
  if (!Array.isArray(doc.nodes)) doc.nodes = [];
  if (!Array.isArray(doc.edges)) doc.edges = [];
  doc.nodes = doc.nodes.filter((n: unknown) => n && typeof n === "object" && typeof (n as CanvasNode).id === "string");
  for (const n of doc.nodes) {
    n.x = num(n.x, 0);
    n.y = num(n.y, 0);
    n.width = num(n.width, 250);
    n.height = num(n.height, 60);
  }
  doc.edges = doc.edges.filter((e: unknown) => e && typeof e === "object" && typeof (e as CanvasEdge).fromNode === "string" && typeof (e as CanvasEdge).toNode === "string");
  return doc as CanvasDoc;
}

const write = (doc: CanvasDoc) => JSON.stringify(doc, null, "\t") + "\n";

/** The point in the middle of a node's side. */
function anchor(n: CanvasNode, side: Side): [number, number] {
  switch (side) {
    case "top": return [n.x + n.width / 2, n.y];
    case "bottom": return [n.x + n.width / 2, n.y + n.height];
    case "left": return [n.x, n.y + n.height / 2];
    default: return [n.x + n.width, n.y + n.height / 2];
  }
}

/** The side of `n` that faces the point. */
function facing(n: CanvasNode, x: number, y: number): Side {
  const dx = (x - (n.x + n.width / 2)) / Math.max(n.width, 1);
  const dy = (y - (n.y + n.height / 2)) / Math.max(n.height, 1);
  return Math.abs(dx) > Math.abs(dy) ? (dx > 0 ? "right" : "left") : dy > 0 ? "bottom" : "top";
}

const NORMAL: Record<Side, [number, number]> = { top: [0, -1], bottom: [0, 1], left: [-1, 0], right: [1, 0] };

function curve(a: [number, number], sa: Side, b: [number, number], sb: Side | null): string {
  const d = Math.max(40, Math.min(200, Math.hypot(b[0] - a[0], b[1] - a[1]) / 2));
  const [nx, ny] = NORMAL[sa];
  const [mx, my] = sb ? NORMAL[sb] : [0, 0];
  return `M${a[0]},${a[1]} C${a[0] + nx * d},${a[1] + ny * d} ${b[0] + mx * d},${b[1] + my * d} ${b[0]},${b[1]}`;
}

async function open(app: App, path: string): Promise<View> {
  let mtime = await call<number | null>("files.mtime", { path });
  const source = await call<string>("files.read", { path });
  let doc: CanvasDoc;
  try {
    doc = parse(source);
  } catch (err) {
    // Shown, never saved over.
    return { el: h("div", { class: "canvas-note" }, `This canvas can't be read: ${(err as Error).message}`), kind: "Canvas" };
  }
  const base = () => app.root() ?? dirname(path);
  let version = 0;
  let saved = 0;
  let zoom = 1;
  let pan = { x: 40, y: 40 };
  let selected = new Set<string>();
  let editing: string | null = null;
  let render: Awaited<ReturnType<typeof loadRenderer>> | null = null;
  const previews = new Map<string, string>();

  const world = h("div", { class: "canvas-world" });
  const edgesSvg = document.createElementNS(SVG, "svg");
  edgesSvg.classList.add("canvas-edges");
  const marker = `canvas-arrow-${newId()}`;
  const stage = h("div", { class: "canvas-stage", tabIndex: 0 }, world);
  const zoomInfo = h("span", { class: "canvas-zoom" }, "100%");
  const el = h("div", { class: "canvas" },
    h("div", { class: "bar canvas-bar" },
      h("button", { type: "button", class: "flat", title: "Add a card", onclick: () => addText(-pan.x / zoom + 80, -pan.y / zoom + 80) }, "Add card"),
      h("button", { type: "button", class: "flat", title: "Show everything", onclick: () => fit() }, "Fit"),
      zoomInfo),
    stage);

  const changed = () => {
    version++;
    view.onChange?.();
  };
  const byId = (id: string) => doc.nodes.find((n) => n.id === id);

  const transform = () => {
    world.style.transform = `translate(${pan.x}px, ${pan.y}px) scale(${zoom})`;
    stage.style.backgroundPosition = `${pan.x}px ${pan.y}px`;
    stage.style.backgroundSize = `${24 * zoom}px ${24 * zoom}px`;
    zoomInfo.textContent = `${Math.round(zoom * 100)}%`;
  };

  const toWorld = (e: { clientX: number; clientY: number }) => {
    const r = stage.getBoundingClientRect();
    return { x: (e.clientX - r.left - pan.x) / zoom, y: (e.clientY - r.top - pan.y) / zoom };
  };

  const filePath = (file: string) => (file.startsWith("/") ? file : `${base().replace(/\/$/, "")}/${file}`);

  const body = (n: CanvasNode): HTMLElement => {
    if (n.type === "text") {
      const text = typeof n.text === "string" ? n.text : "";
      if (render) return render.renderMarkdown(text, base());
      return h("div", { class: "canvas-plain" }, text);
    }
    if (n.type === "file") {
      const file = typeof n.file === "string" ? n.file : "";
      const preview = previews.get(file);
      return h("div", { class: "canvas-file" },
        h("div", { class: "canvas-file-name" }, basename(file) || "No file"),
        preview !== undefined && render ? render.renderMarkdown(preview, dirname(filePath(file))) : null);
    }
    if (n.type === "link") return h("div", { class: "canvas-link" }, typeof n.url === "string" ? n.url : "");
    return h("div", {});
  };

  const loadPreview = (file: string) => {
    if (previews.has(file) || !/\.md$/i.test(file)) return;
    previews.set(file, "");
    call<string>("files.read", { path: filePath(file) }).then((text) => {
      previews.set(file, text.slice(0, 2000));
      draw();
    }, () => {});
  };

  const nodeEl = (n: CanvasNode): HTMLElement => {
    const c = colour(n.color);
    const group = n.type === "group";
    const e = h("div", { class: `canvas-node canvas-${group ? "group" : "card"}`, "data-id": n.id });
    if (c) e.style.setProperty("--card", c);
    if (selected.has(n.id)) e.classList.add("canvas-selected");
    if (group) e.append(h("div", { class: "canvas-group-label" }, typeof n.label === "string" ? n.label : ""));
    else if (editing === n.id) {
      const box = h("textarea", { class: "canvas-edit", spellcheck: true, value: typeof n.text === "string" ? n.text : "" });
      const done = () => {
        if (editing !== n.id) return;
        editing = null;
        if (box.value !== (n.text ?? "")) {
          n.text = box.value;
          changed();
        }
        draw();
        stage.focus({ preventScroll: true });
      };
      box.onblur = done;
      box.onkeydown = (ev: KeyboardEvent) => {
        ev.stopPropagation();
        if (ev.key === "Escape") done();
      };
      e.append(box);
      requestAnimationFrame(() => box.focus());
    } else {
      e.append(h("div", { class: "canvas-body" }, body(n)));
      if (n.type === "file" && typeof n.file === "string") loadPreview(n.file);
    }
    for (const side of SIDES) e.append(h("div", { class: `canvas-handle canvas-handle-${side}`, "data-side": side }));
    e.append(h("div", { class: "canvas-resize" }));
    place(e, n);
    return e;
  };

  const place = (e: HTMLElement, n: CanvasNode) => {
    e.style.left = `${n.x}px`;
    e.style.top = `${n.y}px`;
    e.style.width = `${n.width}px`;
    e.style.height = `${n.height}px`;
  };

  const drawEdges = (temp: string | null = null) => {
    const defs = document.createElementNS(SVG, "defs");
    const m = document.createElementNS(SVG, "marker");
    for (const [k, v] of Object.entries({ id: marker, viewBox: "0 0 10 10", refX: "9", refY: "5", markerWidth: "8", markerHeight: "8", orient: "auto-start-reverse" })) m.setAttribute(k, v);
    const tip = document.createElementNS(SVG, "path");
    tip.setAttribute("d", "M0,0 L10,5 L0,10 z");
    m.append(tip);
    defs.append(m);
    const parts: Element[] = [defs];
    for (const edge of doc.edges) {
      const a = byId(edge.fromNode);
      const b = byId(edge.toNode);
      if (!a || !b) continue;
      const sa = SIDES.includes(edge.fromSide as Side) ? (edge.fromSide as Side) : facing(a, b.x + b.width / 2, b.y + b.height / 2);
      const sb = SIDES.includes(edge.toSide as Side) ? (edge.toSide as Side) : facing(b, a.x + a.width / 2, a.y + a.height / 2);
      const p = document.createElementNS(SVG, "path");
      p.setAttribute("d", curve(anchor(a, sa), sa, anchor(b, sb), sb));
      p.classList.add("canvas-edge");
      if (selected.has(edge.id)) p.classList.add("canvas-selected");
      p.dataset.edge = edge.id;
      const c = colour(edge.color);
      if (c) p.style.stroke = c;
      if (edge.toEnd !== "none") p.setAttribute("marker-end", `url(#${marker})`);
      if (edge.fromEnd === "arrow") p.setAttribute("marker-start", `url(#${marker})`);
      const hit = p.cloneNode() as SVGPathElement;
      hit.removeAttribute("marker-end");
      hit.removeAttribute("marker-start");
      hit.setAttribute("class", "canvas-edge-hit");
      parts.push(p, hit);
      if (typeof edge.label === "string" && edge.label) {
        const [ax, ay] = anchor(a, sa);
        const [bx, by] = anchor(b, sb);
        const t = document.createElementNS(SVG, "text");
        t.setAttribute("x", String((ax + bx) / 2));
        t.setAttribute("y", String((ay + by) / 2));
        t.setAttribute("text-anchor", "middle");
        t.classList.add("canvas-edge-label");
        t.textContent = edge.label;
        parts.push(t);
      }
    }
    if (temp) {
      const p = document.createElementNS(SVG, "path");
      p.setAttribute("d", temp);
      p.classList.add("canvas-edge", "canvas-edge-new");
      p.setAttribute("marker-end", `url(#${marker})`);
      parts.push(p);
    }
    edgesSvg.replaceChildren(...parts);
  };

  const draw = () => {
    // Rebuilding would take the text box away from someone typing in it.
    if (editing && world.querySelector(".canvas-edit")) return drawEdges();
    // Groups go behind everything, then the arrows, then the cards.
    const groups = doc.nodes.filter((n) => n.type === "group");
    const cards = doc.nodes.filter((n) => n.type !== "group");
    world.replaceChildren(...groups.map(nodeEl), edgesSvg, ...cards.map(nodeEl));
    drawEdges();
  };

  const addText = (x: number, y: number) => {
    const n: CanvasNode = { id: newId(), type: "text", text: "", x: Math.round(x), y: Math.round(y), width: 250, height: 60 };
    doc.nodes.push(n);
    selected = new Set([n.id]);
    editing = n.id;
    changed();
    draw();
  };

  const fit = () => {
    if (!doc.nodes.length) {
      zoom = 1;
      pan = { x: 40, y: 40 };
      return transform();
    }
    const x0 = Math.min(...doc.nodes.map((n) => n.x));
    const y0 = Math.min(...doc.nodes.map((n) => n.y));
    const x1 = Math.max(...doc.nodes.map((n) => n.x + n.width));
    const y1 = Math.max(...doc.nodes.map((n) => n.y + n.height));
    const r = stage.getBoundingClientRect();
    zoom = Math.max(0.1, Math.min(1, (r.width - 80) / Math.max(x1 - x0, 1), (r.height - 80) / Math.max(y1 - y0, 1)));
    pan = { x: (r.width - (x1 - x0) * zoom) / 2 - x0 * zoom, y: (r.height - (y1 - y0) * zoom) / 2 - y0 * zoom };
    transform();
  };

  const remove = () => {
    if (!selected.size) return;
    doc.nodes = doc.nodes.filter((n) => !selected.has(n.id));
    doc.edges = doc.edges.filter((e) => !selected.has(e.id) && byId(e.fromNode) && byId(e.toNode));
    selected.clear();
    changed();
    draw();
  };

  // What a pointer that went down is doing until it goes up.
  let drag: ((e: PointerEvent, end: boolean) => void) | null = null;

  stage.addEventListener("pointerdown", (e) => {
    if (e.button !== 0 && e.button !== 1) return;
    const target = e.target as Element;
    if (target.closest(".canvas-edit")) return;
    stage.focus({ preventScroll: true });
    const nodeDiv = target.closest<HTMLElement>(".canvas-node");
    const node = nodeDiv ? byId(nodeDiv.dataset.id!) : undefined;
    const edgeId = (target as SVGElement).dataset?.edge;
    const start = { x: e.clientX, y: e.clientY };

    if (e.button === 1 || (!node && !edgeId)) {
      if (e.button === 0 && !e.shiftKey && selected.size) {
        selected.clear();
        draw();
      }
      const from = { ...pan };
      drag = (ev) => {
        pan = { x: from.x + ev.clientX - start.x, y: from.y + ev.clientY - start.y };
        transform();
      };
    } else if (edgeId) {
      selected = e.shiftKey ? new Set([...selected, edgeId]) : new Set([edgeId]);
      draw();
      return;
    } else if (node && target.classList.contains("canvas-handle")) {
      const side = (target as HTMLElement).dataset.side as Side;
      drag = (ev, end) => {
        const p = toWorld(ev);
        const hit = nodeAt(p.x, p.y);
        const over = hit && hit.id !== node.id ? hit : undefined;
        if (!end) return drawEdges(curve(anchor(node, side), side, [p.x, p.y], over ? facing(over, p.x, p.y) : null));
        if (over) {
          doc.edges.push({ id: newId(), fromNode: node.id, fromSide: side, toNode: over.id, toSide: facing(over, p.x, p.y) });
          changed();
        }
        drawEdges();
      };
    } else if (node && target.classList.contains("canvas-resize")) {
      const from = { w: node.width, h: node.height };
      drag = (ev, end) => {
        node.width = Math.max(60, Math.round(from.w + (ev.clientX - start.x) / zoom));
        node.height = Math.max(30, Math.round(from.h + (ev.clientY - start.y) / zoom));
        place(nodeDiv!, node);
        drawEdges();
        if (end && (node.width !== from.w || node.height !== from.h)) changed();
      };
    } else if (node) {
      if (!selected.has(node.id)) {
        selected = e.shiftKey ? new Set([...selected, node.id]) : new Set([node.id]);
        draw();
      }
      // Moving a group takes what lies inside it along.
      const moving = new Set(selected);
      for (const id of selected) {
        const g = byId(id);
        if (g?.type !== "group") continue;
        for (const n of doc.nodes) if (n.x >= g.x && n.y >= g.y && n.x + n.width <= g.x + g.width && n.y + n.height <= g.y + g.height) moving.add(n.id);
      }
      const from = new Map([...moving].map((id) => byId(id)).filter((n) => n).map((n) => [n!, { x: n!.x, y: n!.y }]));
      let moved = false;
      drag = (ev, end) => {
        const dx = Math.round((ev.clientX - start.x) / zoom);
        const dy = Math.round((ev.clientY - start.y) / zoom);
        if (dx || dy) moved = true;
        for (const [n, p] of from) {
          n.x = p.x + dx;
          n.y = p.y + dy;
          const div = world.querySelector<HTMLElement>(`[data-id="${CSS.escape(n.id)}"]`);
          if (div) place(div, n);
        }
        drawEdges();
        if (end && moved) changed();
      };
    }
    stage.setPointerCapture(e.pointerId);
    e.preventDefault();
  });
  stage.addEventListener("pointermove", (e) => drag?.(e, false));
  const finish = (e: PointerEvent) => {
    const d = drag;
    drag = null;
    d?.(e, true);
  };
  stage.addEventListener("pointerup", finish);
  stage.addEventListener("pointercancel", finish);

  // The topmost card under a point, else the innermost group.
  const nodeAt = (x: number, y: number) => {
    const under = doc.nodes.filter((n) => x >= n.x && x <= n.x + n.width && y >= n.y && y <= n.y + n.height);
    return under.filter((n) => n.type !== "group").pop() ?? under.pop();
  };

  stage.addEventListener("dblclick", (e) => {
    // The pointer is captured by the stage, so the target says little: look at the point instead.
    if ((e.target as Element).closest(".canvas-edit")) return;
    const p = toWorld(e);
    const node = nodeAt(p.x, p.y);
    if (!node) return addText(p.x - 125, p.y - 30);
    if (node.type === "text") {
      editing = node.id;
      draw();
    } else if (node.type === "file" && typeof node.file === "string") {
      app.openFile(filePath(node.file)).catch((err) => app.toast((err as Error).message, "error"));
    } else if (node.type === "group") {
      addText(p.x - 125, p.y - 30);
    }
  });

  stage.addEventListener("wheel", (e) => {
    e.preventDefault();
    if (e.ctrlKey || e.metaKey) {
      const r = stage.getBoundingClientRect();
      const [cx, cy] = [e.clientX - r.left, e.clientY - r.top];
      const next = Math.max(0.1, Math.min(4, zoom * Math.exp(-e.deltaY / 300)));
      pan = { x: cx - ((cx - pan.x) / zoom) * next, y: cy - ((cy - pan.y) / zoom) * next };
      zoom = next;
    } else {
      pan = { x: pan.x - (e.shiftKey ? e.deltaY : e.deltaX), y: pan.y - (e.shiftKey ? 0 : e.deltaY) };
    }
    transform();
  }, { passive: false });

  stage.addEventListener("keydown", (e) => {
    if (editing) return;
    if (e.key === "Delete" || e.key === "Backspace") {
      e.preventDefault();
      remove();
    } else if (e.key === "Escape" && selected.size) {
      selected.clear();
      draw();
    }
  });

  const view: View = {
    el,
    kind: "Canvas",
    isDirty: () => version !== saved,
    save: async (auto) => {
      if (auto && editing) return false; // someone is typing in a card
      let at = 0;
      const now = await saveFile(path, () => ((at = version), write(doc)), mtime, auto);
      if (now === false) return false;
      mtime = now;
      saved = at;
      view.onChange?.();
    },
    file: {
      text: () => write(doc),
      mtime: () => mtime,
      restore(text) {
        doc = parse(text);
        selected.clear();
        editing = null;
        changed();
        draw();
      },
    },
    focus: () => stage.focus({ preventScroll: true }),
  };

  transform();
  draw();
  requestAnimationFrame(fit);
  loadRenderer().then((r) => {
    render = r;
    draw();
  }, () => {});
  return view;
}

export function init(app: App): void {
  app.addViewer((p) => /\.canvas$/i.test(p), (p) => open(app, p));
  app.addCommand({
    id: "canvas.new",
    title: "New canvas",
    async run() {
      const root = app.root();
      if (!root) return app.toast("Open a folder first");
      const dir = root.replace(/\/$/, "");
      try {
        let path = `${dir}/Untitled.canvas`;
        for (let i = 2; (await call<number | null>("files.mtime", { path })) !== null; i++) path = `${dir}/Untitled ${i}.canvas`;
        await call("files.create_file", { path });
        await call("files.write", { path, text: write({ nodes: [], edges: [] }) });
        await app.openFile(path);
      } catch (err) {
        app.toast((err as Error).message, "error");
      }
    },
  });
}
