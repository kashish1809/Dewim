import "./pdf.css";
import type * as Pdfjs from "pdfjs-dist/legacy/build/pdf.mjs";
import { call } from "./api";
import { findIn, hitRects, itemAt, readText, type Hit, type PageText } from "./pdf-find";
import { linkLayer, type Place } from "./pdf-links";
import { iconButton } from "./icons";
import { h, type App, type View } from "./types";
import { whenChanged } from "./watch";

// PDF.js loads with the first PDF, so that a start without one doesn't pay for it.
let loading: Promise<typeof Pdfjs> | null = null;
const loadPdfjs = () =>
  (loading ??= import("pdfjs-dist/legacy/build/pdf.mjs").then((pdfjs) => {
    pdfjs.GlobalWorkerOptions.workerSrc = new URL("pdfjs-dist/legacy/build/pdf.worker.min.mjs", import.meta.url).toString();
    return pdfjs;
  }));

// Character maps, standard fonts and decoders, put there by vite.config.ts. Without them most PDFs still work.
const assets = (dir: string) => new URL(`pdfjs/${dir}/`, document.baseURI).toString();
const ASSETS = {
  cMapUrl: assets("cmaps"), cMapPacked: true, standardFontDataUrl: assets("standard_fonts"),
  wasmUrl: assets("wasm"), iccUrl: assets("iccs"),
};

let app: App | null = null;

export interface PdfView extends View {
  /** Read the file again, keeping scroll and zoom. */
  reload(): Promise<void>;
  /** Show a place, in PDF points from the top left of the page, and highlight it briefly. */
  scrollTo(page: number, x: number, y: number, h?: number): void;
  onDoubleClick?: (page: number, x: number, y: number) => void;
}

interface Page {
  el: HTMLElement;
  width: number; // in points
  height: number;
  /** Scale it was drawn at; 0 when not drawn. */
  drawn: number;
  task: Pdfjs.RenderTask | null;
  /** The elements of its text layer, while drawn. */
  spans: HTMLElement[];
}

const CSS_PER_POINT = 96 / 72;
const MAX_PIXELS = 16_000_000; // larger canvases fail or use too much memory

export async function createPdfView(path: string): Promise<PdfView> {
  let doc: Pdfjs.PDFDocumentProxy | null = null;
  let pages: Page[] = [];
  let scale = 1; // CSS pixels per point
  let fit = true;
  let loads = 0;

  const box = h("div", { class: "pdf-pages", tabIndex: 0 });
  const number = h("input", { value: "1", "aria-label": "Page", onchange: () => goTo(Number(number.value)) });
  const count = h("span", {}, "/ 0");
  const percent = h("span", { class: "pdf-zoom" });
  const bar = h("div", { class: "bar pdf-bar" },
    number, count, h("span", { class: "pdf-gap" }),
    iconButton("zoom-out", "Zoom out (Ctrl+-)", () => zoom(scale / 1.2)), percent,
    iconButton("zoom-in", "Zoom in (Ctrl+=)", () => zoom(scale * 1.2)),
    iconButton("width", "Fit the page width (Ctrl+0)", fitWidth));
  const query = h("input", { placeholder: "Find", "aria-label": "Find in this PDF", spellcheck: false, oninput: () => search(true) });
  const found = h("span", { class: "pdf-found", role: "status" });
  const finder = h("div", { class: "bar pdf-bar pdf-find", hidden: true }, query, found,
    iconButton("up", "Previous match (Shift+Enter)", () => step(-1)),
    iconButton("down", "Next match (Enter)", () => step(1)),
    iconButton("x", "Close (Escape)", closeFind));
  const el = h("div", { class: "pdf-view" }, bar, finder, box);

  // ---------- Loading ----------

  async function load() {
    const mine = ++loads;
    const raw = atob(await call<string>("files.read_base64", { path }));
    const data = Uint8Array.from(raw, (c) => c.charCodeAt(0));
    const next = await (await loadPdfjs()).getDocument({ data, ...ASSETS }).promise;
    const sizes = [];
    for (let i = 1; i <= next.numPages; i++) {
      const page = await next.getPage(i);
      sizes.push(page.getViewport({ scale: 1 }));
    }
    if (mine !== loads) return void next.loadingTask.destroy(); // a newer load, or closed
    const old = doc;
    const [top, left] = [box.scrollTop, box.scrollLeft];
    pages.forEach((p) => p.task?.cancel());
    seen.disconnect();
    near.clear();
    doc = next;
    pages = sizes.map(({ width, height }) => ({ el: h("div", { class: "pdf-page" }), width, height, drawn: 0, task: null, spans: [] }));
    texts = [];
    hits = [];
    layout();
    box.replaceChildren(...pages.map((p) => p.el));
    box.scrollTo(left, top);
    pages.forEach((p) => seen.observe(p.el));
    count.textContent = `/ ${pages.length}`;
    updateNumber();
    old?.loadingTask.destroy();
    if (!finder.hidden) search(false);
  }

  // ---------- Drawing ----------

  // Draw pages near the visible part only, and drop those far away.
  const near = new Set<Page>();
  const seen = new IntersectionObserver((entries) => {
    for (const e of entries) {
      const page = pages.find((p) => p.el === e.target);
      if (!page) continue;
      if (e.isIntersecting) {
        near.add(page);
        draw(page);
      } else {
        near.delete(page);
        page.task?.cancel();
        page.drawn = 0;
        page.spans = [];
        page.el.replaceChildren();
      }
    }
  }, { root: box, rootMargin: "800px 0px" });

  async function draw(page: Page) {
    if (!doc || page.drawn === scale) return;
    const at = (page.drawn = scale);
    const from = doc;
    page.task?.cancel();
    try {
      const proxy = await from.getPage(pages.indexOf(page) + 1);
      if (page.drawn !== at || doc !== from) return;
      const viewport = proxy.getViewport({ scale: at });
      const ratio = Math.min(devicePixelRatio || 1, Math.sqrt(MAX_PIXELS / (viewport.width * viewport.height)));
      const canvas = h("canvas", { width: Math.floor(viewport.width * ratio), height: Math.floor(viewport.height * ratio) });
      page.task = proxy.render({ canvas, viewport, transform: [ratio, 0, 0, ratio, 0, 0] });
      await page.task.promise;
      const container = h("div", { class: "pdf-text" });
      container.style.setProperty("--total-scale-factor", String(at));
      const text = new (await loadPdfjs()).TextLayer({ textContentSource: proxy.streamTextContent(), container, viewport });
      await text.render();
      const links = await linkLayer(from, proxy, follow, copyLink).catch(() => ""); // damaged links must not hide the page
      // The old picture stays until the new one is ready, so zooming doesn't flicker.
      if (page.drawn !== at || doc !== from) return;
      page.el.replaceChildren(canvas, container, links);
      page.spans = text.textDivs;
      showHits(page);
    } catch (err) {
      if ((err as Error).name !== "RenderingCancelledException" && doc === from) console.error(err);
    }
  }

  function layout() {
    if (fit && pages.length && box.clientWidth) {
      scale = Math.max(0.1, (box.clientWidth - 24) / Math.max(...pages.map((p) => p.width)));
    }
    for (const p of pages) {
      p.el.style.width = `${p.width * scale}px`;
      p.el.style.height = `${p.height * scale}px`;
    }
    percent.textContent = `${Math.round((scale / CSS_PER_POINT) * 100)}%`;
  }

  // ---------- Zoom and position ----------

  let redraw = 0;
  /** Change the size, keeping the point at (cx, cy) in the box where it is. */
  function resize(change: () => void, cx = box.clientWidth / 2, cy = 0) {
    const page = pages[current(cy)];
    if (!page) return change();
    const [x, y] = [(box.scrollLeft + cx - page.el.offsetLeft) / scale, (box.scrollTop + cy - page.el.offsetTop) / scale];
    change();
    layout();
    box.scrollTo(page.el.offsetLeft + x * scale - cx, page.el.offsetTop + y * scale - cy);
    clearTimeout(redraw);
    redraw = window.setTimeout(() => near.forEach(draw), 120);
  }

  function zoom(to: number, cx?: number, cy?: number) {
    resize(() => {
      fit = false;
      scale = Math.min(8, Math.max(0.2, to));
    }, cx, cy);
  }

  function fitWidth() {
    resize(() => { fit = true; });
  }

  /** Index of the page at this height in the box. */
  function current(y = box.clientHeight / 3): number {
    const i = pages.findIndex((p) => p.el.offsetTop + p.el.offsetHeight > box.scrollTop + y);
    return i < 0 ? pages.length - 1 : i;
  }

  function updateNumber() {
    if (document.activeElement !== number) number.value = String(current() + 1);
  }

  function goTo(n: number) {
    const page = pages[Math.min(pages.length, Math.max(1, Math.round(n) || 1)) - 1];
    if (page) box.scrollTop = page.el.offsetTop - 10;
    box.focus();
    updateNumber();
  }

  // ---------- Links ----------

  const visited: Place[] = [];
  function follow(to: Place) {
    const i = current(0);
    visited.push({ page: i, y: (box.scrollTop - pages[i].el.offsetTop) / scale });
    show(to, 10);
  }

  function show({ page, y }: Place, margin = 0) {
    const target = pages[page];
    if (target) box.scrollTop = target.el.offsetTop + y * scale - margin;
    box.focus();
  }

  async function copyLink(url: string) {
    try {
      await navigator.clipboard.writeText(url);
      app?.toast(`Copied ${url}`);
    } catch {
      app?.toast(`Couldn't copy the address: ${url}`, "error");
    }
  }

  // ---------- Find ----------

  let texts: PageText[] = []; // read when first searched
  let hits: Hit[] = [];
  let at = -1;
  let searches = 0;

  /** Find the query again. `jump` moves to the first match from the current page on. */
  async function search(jump: boolean) {
    const mine = ++searches;
    const from = doc;
    const next: Hit[] = [];
    if (query.value.trim()) found.textContent = "Searching…";
    for (let i = 0; from && query.value.trim() && i < pages.length; i++) {
      const text = texts[i] ?? await readText(from, i).catch(() => ({ text: "", items: [] }));
      if (mine !== searches || doc !== from) return;
      texts[i] = text;
      next.push(...findIn(text.text, query.value).map(([start, end]) => ({ page: i, start, end })));
    }
    hits = next;
    const here = current();
    at = jump ? hits.findIndex((hit) => hit.page >= here) : Math.min(at, hits.length - 1);
    if (at < 0 && hits.length) at = 0;
    showMatch(jump);
  }

  function step(by: number) {
    if (!hits.length) return;
    at = (at + by + hits.length) % hits.length;
    showMatch(true);
  }

  function showMatch(jump: boolean) {
    found.textContent = hits.length ? `${at + 1} of ${hits.length}` : query.value.trim() ? "No matches" : "";
    near.forEach(showHits);
    const hit = hits[at];
    if (!jump || !hit) return;
    const page = pages[hit.page];
    const { x, y } = itemAt(texts[hit.page], hit.start);
    const [left, top] = [page.el.offsetLeft + x * scale, page.el.offsetTop + y * scale];
    if (top < box.scrollTop + 40 || top > box.scrollTop + box.clientHeight - 20) box.scrollTop = top - box.clientHeight / 3;
    if (left < box.scrollLeft || left > box.scrollLeft + box.clientWidth - 60) box.scrollLeft = left - box.clientWidth / 3;
  }

  function showHits(page: Page) {
    page.el.querySelector(".pdf-hits")?.remove();
    const index = pages.indexOf(page);
    if (finder.hidden || !page.spans.length || !texts[index]) return;
    const layer = h("div", { class: "pdf-hits" });
    const r = page.el.getBoundingClientRect();
    hits.forEach((hit, i) => {
      if (hit.page !== index) return;
      for (const b of hitRects(texts[index], page.spans, hit.start, hit.end)) {
        const mark = h("div", { class: i === at ? "pdf-hit pdf-hit-now" : "pdf-hit" });
        mark.style.left = `${((b.left - r.left) / r.width) * 100}%`;
        mark.style.top = `${((b.top - r.top) / r.height) * 100}%`;
        mark.style.width = `${(b.width / r.width) * 100}%`;
        mark.style.height = `${(b.height / r.height) * 100}%`;
        layer.append(mark);
      }
    });
    page.el.append(layer);
  }

  function openFind() {
    finder.hidden = false;
    query.focus();
    query.select();
    search(false);
  }

  function closeFind() {
    finder.hidden = true;
    searches++;
    near.forEach(showHits);
    box.focus();
  }

  finder.addEventListener("keydown", (e) => {
    if (e.key === "Escape") closeFind();
    else if (e.key === "Enter" && e.target === query) step(e.shiftKey ? -1 : 1);
    else return;
    e.preventDefault();
    e.stopPropagation();
  });

  box.addEventListener("scroll", updateNumber, { passive: true });
  box.addEventListener("wheel", (e) => {
    if (!e.ctrlKey) return;
    e.preventDefault();
    const r = box.getBoundingClientRect();
    zoom(scale * Math.exp(-e.deltaY / 400), e.clientX - r.left, e.clientY - r.top);
  }, { passive: false });
  el.addEventListener("keydown", (e) => {
    const back = e.altKey && e.key === "ArrowLeft" ? visited.pop() : undefined;
    const find = (e.ctrlKey || e.metaKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "f";
    if (back || find) {
      e.preventDefault();
      e.stopPropagation();
      return back ? show(back) : openFind();
    }
    if (!(e.ctrlKey || e.metaKey) || !"-=+0".includes(e.key)) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === "0") fitWidth();
    else zoom(e.key === "-" ? scale / 1.2 : scale * 1.2);
  });
  box.addEventListener("dblclick", (e) => {
    const page = pages.find((p) => p.el.contains(e.target as Node));
    if (!page) return;
    const r = page.el.getBoundingClientRect();
    view.onDoubleClick?.(pages.indexOf(page) + 1, (e.clientX - r.left) / scale, (e.clientY - r.top) / scale);
  });

  let width = 0;
  const sizes = new ResizeObserver(() => {
    if (!fit || !box.clientWidth || box.clientWidth === width) return;
    width = box.clientWidth;
    resize(() => {});
    updateNumber(); // the first load happens before the view is on screen
  });
  sizes.observe(box);

  const view: PdfView = {
    el,
    kind: "PDF",
    reload: load,
    scrollTo(n, x, y, height = 12) {
      const page = pages[n - 1];
      if (!page) return;
      box.scrollTop = page.el.offsetTop + y * scale - box.clientHeight / 3;
      if (page.width * scale > box.clientWidth) box.scrollLeft = page.el.offsetLeft + x * scale - box.clientWidth / 3;
      const mark = h("div", { class: "pdf-mark" });
      mark.style.top = `${((y - 2) / page.height) * 100}%`;
      mark.style.height = `${((height + 4) / page.height) * 100}%`;
      // Beside the page content, which is replaced when the page is drawn.
      const layer = h("div", {}, mark);
      layer.style.cssText = "position:absolute;pointer-events:none";
      layer.style.left = `${page.el.offsetLeft}px`;
      layer.style.top = `${page.el.offsetTop}px`;
      layer.style.width = page.el.style.width;
      layer.style.height = page.el.style.height;
      box.append(layer);
      setTimeout(() => layer.remove(), 1700);
    },
    focus: () => box.focus(),
    dispose() {
      loads++;
      seen.disconnect();
      sizes.disconnect();
      pages.forEach((p) => p.task?.cancel());
      doc?.loadingTask.destroy();
      doc = null;
    },
  };
  await load();
  return view;
}

export function init(a: App): void {
  app = a;
  app.addViewer((path) => /\.pdf$/i.test(path), async (path) => {
    // The tab follows the file, such as when it is exported or built again.
    const mtime = () => call<number | null>("files.mtime", { path }).catch(() => null);
    let shown = await mtime();
    const view = await createPdfView(path);
    const { dispose } = view;
    const stop = whenChanged(path, async () => {
      const now = await mtime();
      if (now === null || now === shown) return;
      shown = now;
      await view.reload().catch(() => {}); // still being written: the next change comes soon
    });
    view.dispose = () => (stop(), dispose?.());
    return view;
  });
}
