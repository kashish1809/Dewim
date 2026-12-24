import "./pdf.css";
import * as pdfjs from "pdfjs-dist/legacy/build/pdf.mjs";
import { call } from "./api";
import { h, type App, type View } from "./types";

pdfjs.GlobalWorkerOptions.workerSrc = new URL("pdfjs-dist/legacy/build/pdf.worker.min.mjs", import.meta.url).toString();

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
  task: pdfjs.RenderTask | null;
}

const CSS_PER_POINT = 96 / 72;
const MAX_PIXELS = 16_000_000; // larger canvases fail or use too much memory

export async function createPdfView(path: string): Promise<PdfView> {
  let doc: pdfjs.PDFDocumentProxy | null = null;
  let pages: Page[] = [];
  let scale = 1; // CSS pixels per point
  let fit = true;
  let loads = 0;

  const box = h("div", { class: "pdf-pages", tabIndex: 0 });
  const number = h("input", { value: "1", "aria-label": "Page", onchange: () => goTo(Number(number.value)) });
  const count = h("span", {}, "/ 0");
  const percent = h("span", { class: "pdf-zoom" });
  const button = (text: string, title: string, onclick: () => void) => h("button", { title, onclick }, text);
  const bar = h("div", { class: "pdf-bar" },
    number, count, h("span", { class: "pdf-gap" }),
    button("−", "Zoom out (Ctrl+-)", () => zoom(scale / 1.2)), percent,
    button("+", "Zoom in (Ctrl+=)", () => zoom(scale * 1.2)),
    button("Fit width", "Fit the page width (Ctrl+0)", fitWidth));
  const el = h("div", { class: "pdf-view" }, bar, box);

  // ---------- Loading ----------

  async function load() {
    const mine = ++loads;
    const raw = atob(await call<string>("files.read_base64", { path }));
    const data = Uint8Array.from(raw, (c) => c.charCodeAt(0));
    const next = await pdfjs.getDocument({ data }).promise;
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
    pages = sizes.map(({ width, height }) => ({ el: h("div", { class: "pdf-page" }), width, height, drawn: 0, task: null }));
    layout();
    box.replaceChildren(...pages.map((p) => p.el));
    box.scrollTo(left, top);
    pages.forEach((p) => seen.observe(p.el));
    count.textContent = `/ ${pages.length}`;
    updateNumber();
    old?.loadingTask.destroy();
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
      await new pdfjs.TextLayer({ textContentSource: proxy.streamTextContent(), container, viewport }).render();
      // The old picture stays until the new one is ready, so zooming doesn't flicker.
      if (page.drawn === at && doc === from) page.el.replaceChildren(canvas, container);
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

  box.addEventListener("scroll", updateNumber, { passive: true });
  box.addEventListener("wheel", (e) => {
    if (!e.ctrlKey) return;
    e.preventDefault();
    const r = box.getBoundingClientRect();
    zoom(scale * Math.exp(-e.deltaY / 400), e.clientX - r.left, e.clientY - r.top);
  }, { passive: false });
  el.addEventListener("keydown", (e) => {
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

export function init(app: App): void {
  app.addViewer((path) => /\.pdf$/i.test(path), createPdfView);
}
