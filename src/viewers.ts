// Views for files that aren't best shown as text: images and CSV tables.

import "./viewers.css";
import { call } from "./api";
import { newRow, parseCsv, writeCsv, type Csv, type Row } from "./csv";
import { iconButton, type IconName } from "./icons";
import { basename } from "./paths";
import { saveFile } from "./save";
import { h, type App, type View } from "./types";

const MIME: Record<string, string> = {
  png: "image/png", jpg: "image/jpeg", jpeg: "image/jpeg", gif: "image/gif",
  webp: "image/webp", bmp: "image/bmp", ico: "image/x-icon", avif: "image/avif",
};
const extension = (path: string) => path.slice(path.lastIndexOf(".") + 1).toLowerCase();
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

export function init(app: App): void {
  app.addViewer((path) => extension(path) in MIME, createImageView);
  app.addViewer((path) => /\.(csv|tsv)$/i.test(path), createTableView);
  addSvgPreview(app);
}

/** Run `check` whenever a file may have changed on disk. Returns a function that stops it. */
export function watchDisk(check: () => void): () => void {
  window.addEventListener("focus", check);
  window.addEventListener("files-changed", check);
  return () => {
    window.removeEventListener("focus", check);
    window.removeEventListener("files-changed", check);
  };
}

// ---------- Images ----------

/** An image with zoom controls. Scripts in an SVG can't run inside <img>. */
function imagePane(name: string) {
  const img = h("img", { alt: name, draggable: false });
  const stage = h("div", { class: "viewers-stage", tabIndex: 0 }, img);
  const note = h("div", { class: "viewers-note", hidden: true, role: "alert" }, "This image can't be shown. The file may be damaged.");
  const label = h("span", { class: "viewers-zoom" });
  const info = h("span", { class: "viewers-info" });
  let scale = 1;
  let fit = true;

  const apply = () => {
    const { naturalWidth: w, naturalHeight: ht } = img;
    if (!w || !stage.clientWidth) return;
    // Fit only shrinks: a 16 px icon stays 16 px.
    if (fit) scale = Math.min(1, (stage.clientWidth - 32) / w, (stage.clientHeight - 32) / ht);
    scale = Math.min(64, Math.max(0.01, scale));
    img.style.width = `${w * scale}px`;
    img.style.height = `${ht * scale}px`;
    img.classList.toggle("viewers-pixels", scale >= 3);
    label.textContent = `${Math.round(scale * 100)}%`;
  };
  /** Zoom, keeping the image point under (x, y) in place. */
  const zoom = (to: number, x?: number, y?: number) => {
    const box = stage.getBoundingClientRect();
    const px = x ?? box.left + box.width / 2;
    const py = y ?? box.top + box.height / 2;
    const old = img.getBoundingClientRect();
    if (!old.width) return;
    const [fx, fy] = [(px - old.left) / old.width, (py - old.top) / old.height];
    fit = false;
    scale = to;
    apply();
    const now = img.getBoundingClientRect();
    stage.scrollLeft += now.left + fx * now.width - px;
    stage.scrollTop += now.top + fy * now.height - py;
  };
  const showAll = () => {
    fit = true;
    apply();
  };

  img.onload = () => {
    stage.hidden = false;
    note.hidden = true;
    info.textContent = `${img.naturalWidth} × ${img.naturalHeight} px`;
    apply();
  };
  img.onerror = () => {
    stage.hidden = true;
    note.hidden = false;
    info.textContent = "";
  };
  stage.addEventListener("wheel", (e) => {
    if (!e.ctrlKey) return;
    e.preventDefault();
    zoom(scale * Math.exp(-Math.max(-100, Math.min(100, e.deltaY)) / 400), e.clientX, e.clientY);
  }, { passive: false });
  const el = h("div", { class: "viewers" });
  el.onkeydown = (e) => {
    if (e.ctrlKey || e.altKey || e.metaKey) return;
    if (e.key === "+" || e.key === "=") zoom(scale * 1.25);
    else if (e.key === "-") zoom(scale / 1.25);
    else if (e.key === "1") zoom(1);
    else if (e.key === "0") showAll();
  };
  const resize = new ResizeObserver(() => fit && apply());
  resize.observe(stage);

  const button = (text: string, title: string, onclick: () => void) => h("button", { class: "flat", title, "aria-label": title, onclick }, text);
  const bar = h("div", { class: "bar viewers-bar" },
    button("Fit", "Fit to window (0)", showAll),
    button("100%", "Actual size (1)", () => zoom(1)),
    iconButton("zoom-out", "Zoom out (-)", () => zoom(scale / 1.25)),
    label,
    iconButton("zoom-in", "Zoom in (+)", () => zoom(scale * 1.25)),
    info);
  el.append(bar, stage, note);
  return { el, img, stage, dispose: () => resize.disconnect() };
}

async function createImageView(path: string): Promise<View> {
  const pane = imagePane(basename(path));
  let mtime: number | null = null;
  const load = async () => {
    const now = await call<number | null>("files.mtime", { path });
    if (now === null || now === mtime) return;
    pane.img.src = `data:${MIME[extension(path)]};base64,${await call<string>("files.read_base64", { path })}`;
    mtime = now;
  };
  await load();
  const unwatch = watchDisk(() => void load().catch(() => {}));
  return {
    el: pane.el,
    kind: "Image",
    focus: () => pane.stage.focus(),
    dispose: () => {
      unwatch();
      pane.dispose();
    },
  };
}

function addSvgPreview(app: App) {
  let shown: { path: string; img: HTMLImageElement } | null = null;
  let timer = 0;
  const draw = () => {
    const text = app.activeText();
    if (!shown || text === null || app.activePath() !== shown.path) return;
    const url = URL.createObjectURL(new Blob([text], { type: "image/svg+xml" }));
    if (shown.img.src) URL.revokeObjectURL(shown.img.src);
    shown.img.src = url;
  };
  app.on("change", (path) => {
    if (path !== shown?.path) return;
    clearTimeout(timer);
    timer = window.setTimeout(draw, 200);
  });
  app.addCommand({
    id: "image.preview_svg",
    title: "Image: preview this SVG",
    run: () => {
      const path = app.activePath();
      if (!path || !/\.svg$/i.test(path) || app.activeText() === null) return app.toast("Open an .svg file first.");
      const pane = imagePane(basename(path));
      const mine = { path, img: pane.img };
      app.setPreview(basename(path), pane.el, () => {
        pane.dispose();
        URL.revokeObjectURL(pane.img.src);
        if (shown === mine) shown = null;
      });
      shown = mine;
      draw();
    },
  });
}

// ---------- Tables ----------

const ROW = 24;
const GUTTER = 64;

/** 0 → A, 25 → Z, 26 → AA. */
function letters(col: number): string {
  let out = "";
  for (let n = col + 1; n > 0; n = Math.floor((n - 1) / 26)) out = String.fromCharCode(65 + ((n - 1) % 26)) + out;
  return out;
}

async function createTableView(path: string): Promise<View> {
  const parse = (text: string) => parseCsv(text, /\.tsv$/i.test(path) ? "\t" : undefined);
  const read = async () => {
    const mtime = await call<number | null>("files.mtime", { path });
    return { mtime, csv: parse(await call<string>("files.read", { path })) };
  };
  let { mtime, csv } = await read();
  let row = 0;
  let col = 0;
  let cols = 1;
  /** Left edge of each column, plus the right edge of the last. */
  let edges: number[] = [];

  // Each change replaces Row objects, so undo only has to put the old ones back.
  interface Step { undo(): void; redo(): void; row: number; col: number }
  let done: Step[] = [];
  let undone: Step[] = [];
  let saved: Step | undefined;
  let edit: { box: HTMLTextAreaElement; before: string } | null = null;

  const head = h("div", { class: "viewers-head", role: "row" });
  const space = h("div", { class: "viewers-space", role: "presentation" }, head);
  const grid = h("div", { class: "viewers-grid", tabIndex: 0, role: "grid", "aria-label": basename(path) }, space);
  const info = h("span", { class: "viewers-info" });
  const value = (r: number, c: number) => csv.rows[r]?.cells[c] ?? "";
  const oneLine = (s: string) => s.slice(0, 500).replace(/\r\n|\r|\n/g, " ↵ ");

  function measure() {
    cols = csv.rows.reduce((max, r) => Math.max(max, r.cells.length), 1);
    const widths = new Array<number>(cols).fill(6);
    for (const r of csv.rows.slice(0, 200)) r.cells.forEach((c, i) => (widths[i] = Math.max(widths[i], Math.min(c.length, 40))));
    edges = [GUTTER];
    for (const w of widths) edges.push(edges[edges.length - 1] + w * 7.5 + 16);
    col = Math.min(col, cols - 1);
    row = Math.max(0, Math.min(row, csv.rows.length - 1));
  }

  /** Draw only the rows and columns in sight. */
  function draw() {
    const count = csv.rows.length;
    space.style.width = `${edges[cols]}px`;
    space.style.height = `${(count + 1) * ROW}px`;
    const first = Math.max(0, Math.floor(grid.scrollTop / ROW) - 4);
    const end = Math.min(count, first + Math.ceil(grid.clientHeight / ROW) + 8);
    let from = 0;
    while (from < cols - 1 && edges[from + 1] < grid.scrollLeft) from++;
    let to = from;
    while (to < cols && edges[to] < grid.scrollLeft + grid.clientWidth) to++;

    const cell = (c: number, text: string, cls = "") => {
      const el = h("div", { class: `viewers-cell${cls}` }, text);
      el.style.left = `${edges[c]}px`;
      el.style.width = `${edges[c + 1] - edges[c]}px`;
      return el;
    };
    head.replaceChildren(h("div", { class: "viewers-num" }));
    for (let c = from; c < to; c++) head.append(cell(c, letters(c)));

    const out: HTMLElement[] = [];
    for (let r = first; r < end; r++) {
      const el = h("div", { class: "viewers-row", role: "row", "aria-rowindex": r + 1 }, h("div", { class: "viewers-num", role: "rowheader" }, String(r + 1)));
      el.style.top = `${(r + 1) * ROW}px`;
      for (let c = from; c < to; c++) {
        const on = r === row && c === col;
        const box = cell(c, oneLine(value(r, c)), (c < csv.rows[r].cells.length ? "" : " viewers-missing") + (on ? " viewers-on" : ""));
        box.setAttribute("role", "gridcell");
        box.setAttribute("aria-selected", String(on));
        box.dataset.r = String(r);
        box.dataset.c = String(c);
        el.append(box);
      }
      out.push(el);
    }
    // The cell editor stays in place: moving it would take its focus away.
    space.querySelectorAll(".viewers-row").forEach((el) => el.remove());
    head.after(...out);
    info.textContent = `${count.toLocaleString()} rows × ${cols} columns`;
  }

  function select(r: number, c: number) {
    row = Math.max(0, Math.min(r, csv.rows.length - 1));
    col = Math.max(0, Math.min(c, cols - 1));
    const top = row * ROW;
    if (top < grid.scrollTop) grid.scrollTop = top;
    else if (top + 2 * ROW > grid.scrollTop + grid.clientHeight) grid.scrollTop = top + 2 * ROW - grid.clientHeight;
    if (edges[col] - GUTTER < grid.scrollLeft) grid.scrollLeft = edges[col] - GUTTER;
    else if (edges[col + 1] > grid.scrollLeft + grid.clientWidth) grid.scrollLeft = edges[col + 1] - grid.clientWidth;
    draw();
  }

  function run(redo: () => void, undo: () => void) {
    done.push({ redo, undo, row, col });
    undone = [];
    redo();
    view.onChange?.();
  }
  function step(from: Step[], to: Step[], way: "undo" | "redo") {
    const s = from.pop();
    if (!s) return;
    s[way]();
    to.push(s);
    select(s.row, s.col);
    view.onChange?.();
  }
  const undo = () => step(done, undone, "undo");
  const redo = () => step(undone, done, "redo");

  function setCell(r: number, c: number, text: string) {
    const old = csv.rows[r];
    if (!old || value(r, c) === text) return;
    const cells = old.cells.slice();
    while (cells.length <= c) cells.push("");
    cells[c] = text;
    const next: Row = { ...newRow(cells), eol: old.eol };
    run(() => (csv.rows[r] = next), () => (csv.rows[r] = old));
  }
  /** Replace the whole list of rows, for changes to rows and columns. */
  function setRows(next: Row[]) {
    const old = csv.rows;
    const put = (rows: Row[]) => () => {
      csv.rows = rows;
      measure();
    };
    run(put(next), put(old));
    select(row, col);
  }

  function addRow() {
    const at = csv.rows.length ? row + 1 : 0;
    setRows([...csv.rows.slice(0, at), newRow(new Array<string>(cols).fill("")), ...csv.rows.slice(at)]);
    select(at, col);
  }
  function addColumn() {
    if (!csv.rows.length) return addRow();
    const at = col + 1;
    setRows(csv.rows.map((r) => (r.cells.length < at ? r : { ...newRow([...r.cells.slice(0, at), "", ...r.cells.slice(at)]), eol: r.eol })));
    select(row, at);
  }
  function deleteRow() {
    if (csv.rows.length) setRows(csv.rows.filter((_, i) => i !== row));
  }
  function deleteColumn() {
    if (cols < 2) return;
    setRows(csv.rows.map((r) => (r.cells.length <= col || r.cells.length < 2 ? r : { ...newRow(r.cells.filter((_, i) => i !== col)), eol: r.eol })));
  }

  function startEdit(text = value(row, col)) {
    if (edit || !csv.rows.length) return;
    select(row, col);
    const box = h("textarea", { class: "viewers-edit", value: text, spellcheck: false, "aria-label": `Cell ${letters(col)}${row + 1}` });
    const size = () => (box.style.height = `${Math.max(1, box.value.split("\n").length) * 17 + 10}px`);
    box.style.left = `${edges[col]}px`;
    box.style.top = `${(row + 1) * ROW}px`;
    box.style.width = `${Math.max(160, edges[col + 1] - edges[col])}px`;
    // A textarea turns \r\n into \n, so compare with what it really holds.
    edit = { box, before: value(row, col).replace(/\r\n?/g, "\n") };
    box.oninput = () => {
      size();
      view.onChange?.();
    };
    box.onblur = () => endEdit(true);
    box.onkeydown = (e) => {
      e.stopPropagation();
      if (e.isComposing) return;
      if (e.key === "Escape") endEdit(false);
      else if (e.key === "Enter" && !e.shiftKey && !e.altKey) endEdit(true, 1, 0);
      else if (e.key === "Enter" && e.altKey) box.setRangeText("\n", box.selectionStart, box.selectionEnd, "end"), size();
      else if (e.key === "Tab") endEdit(true, 0, e.shiftKey ? -1 : 1);
      else return;
      e.preventDefault();
    };
    space.append(box);
    size();
    box.focus();
    view.onChange?.();
  }
  function endEdit(keep: boolean, down = 0, right = 0) {
    if (!edit) return;
    const { box, before } = edit;
    const focused = document.activeElement === box;
    edit = null; // first: removing the box fires blur
    const eol = value(row, col).includes("\r\n") ? "\r\n" : "\n";
    if (keep && box.value !== before) setCell(row, col, box.value.replaceAll("\n", eol));
    box.remove();
    if (focused) grid.focus({ preventScroll: true });
    if (down || right) select(row + down, col + right);
    else draw();
    view.onChange?.();
  }

  grid.onscroll = draw;
  grid.onmousedown = (e) => {
    const cell = (e.target as Element).closest<HTMLElement>("[data-r]");
    if (!cell || e.button !== 0) return;
    e.preventDefault(); // keep the focus on the grid or the new editor
    endEdit(true);
    grid.focus({ preventScroll: true });
    const [r, c] = [Number(cell.dataset.r), Number(cell.dataset.c)];
    const again = r === row && c === col;
    select(r, c);
    if (again) startEdit();
  };
  grid.onkeydown = (e) => {
    const page = Math.max(1, Math.floor(grid.clientHeight / ROW) - 2);
    const typed = e.getModifierState("AltGraph"); // AltGr only picks a character, such as @
    const mod = !typed && (e.ctrlKey || e.metaKey);
    const key = e.key.toLowerCase();
    if (mod && key === "z") e.shiftKey ? redo() : undo();
    else if (mod && key === "y") redo();
    else if (mod && key === "home") select(0, 0);
    else if (mod && key === "end") select(csv.rows.length - 1, cols - 1);
    else if (mod || (e.altKey && !typed) || e.isComposing) return;
    else if (key === "arrowdown") select(row + 1, col);
    else if (key === "arrowup") select(row - 1, col);
    else if (key === "arrowright") select(row, col + 1);
    else if (key === "arrowleft") select(row, col - 1);
    else if (key === "pagedown") select(row + page, col);
    else if (key === "pageup") select(row - page, col);
    else if (key === "home") select(row, 0);
    else if (key === "end") select(row, cols - 1);
    // At the edges Tab leaves the table, so the keyboard can't get stuck in it.
    else if (key === "tab" && (e.shiftKey ? col > 0 : col < cols - 1)) select(row, col + (e.shiftKey ? -1 : 1));
    else if (key === "enter" || key === "f2") startEdit();
    else if (key === "delete" || key === "backspace") setCell(row, col, ""), draw();
    else if (e.key.length === 1) startEdit(e.key);
    else return;
    e.preventDefault();
  };
  grid.addEventListener("copy", (e) => {
    if (edit) return;
    e.clipboardData?.setData("text/plain", value(row, col));
    e.preventDefault();
  });

  const then = (act: () => void) => () => (endEdit(true), act(), grid.focus({ preventScroll: true }));
  const button = (text: string, act: () => void) => h("button", { class: "flat", onclick: then(act) }, text);
  const tool = (name: IconName, title: string, act: () => void) => iconButton(name, title, then(act));
  const bar = h("div", { class: "bar viewers-bar" },
    tool("undo", "Undo (Ctrl+Z)", undo), tool("redo", "Redo (Ctrl+Y)", redo),
    button("Add row", addRow), button("Delete row", deleteRow),
    button("Add column", addColumn), button("Delete column", deleteColumn), info);

  const isDirty = () => done[done.length - 1] !== saved || (edit !== null && edit.box.value !== edit.before);
  const unwatch = watchDisk(async () => {
    try {
      const now = await call<number | null>("files.mtime", { path });
      if (now === null || now === mtime || edit || isDirty()) return;
      const next = await read();
      if (edit || isDirty()) return;
      ({ mtime, csv } = next);
      done = [];
      undone = [];
      saved = undefined;
      measure();
      draw();
    } catch {} // unreadable just now: keep what is shown
  });
  const resize = new ResizeObserver(draw);
  resize.observe(grid);

  const view: View = {
    el: h("div", { class: "viewers" }, bar, grid),
    kind: "Table",
    isDirty,
    save: async (auto) => {
      if (auto && edit) return false; // someone is typing in a cell; its end is the next change
      endEdit(true);
      let last: Step | undefined;
      const now = await saveFile(path, () => ((last = done[done.length - 1]), writeCsv(csv)), mtime, auto);
      if (now === false) return false;
      mtime = now;
      saved = last;
    },
    file: {
      text: () => writeCsv(csv),
      mtime: () => mtime,
      restore(text) {
        endEdit(true);
        const [before, after] = [csv, parse(text)];
        const put = (next: Csv) => () => {
          csv = next;
          measure();
        };
        run(put(after), put(before));
        draw();
      },
    },
    focus: () => grid.focus({ preventScroll: true }),
    dispose: () => {
      unwatch();
      resize.disconnect();
    },
  };
  measure();
  draw();
  return view;
}
