// Draws an embedded Neovim's screen on a canvas and sends it keys and mouse
// input. Implements the "linegrid" UI protocol: see `:help ui-linegrid`.

import "./nvim.css";
import { call, on } from "./api";
import { h } from "./types";

const FONT_SIZE = 14;
// A Nerd Font shows the icons LazyVim and other plugins use.
const FONT_FAMILY = '"JetBrainsMono Nerd Font", "JetBrains Mono", "Symbols Nerd Font", "Cascadia Mono", Consolas, monospace';

interface Hl {
  foreground?: number;
  background?: number;
  special?: number;
  reverse?: boolean;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  undercurl?: boolean;
  underdouble?: boolean;
  underdotted?: boolean;
  underdashed?: boolean;
  strikethrough?: boolean;
}

/** The cell after a double-width character has empty text. */
interface Cell {
  text: string;
  hl: number;
}

interface ModeInfo {
  cursor_shape?: "block" | "horizontal" | "vertical";
  cell_percentage?: number;
  attr_id?: number;
}

const BLANK: Cell = { text: " ", hl: 0 };
const BUTTONS = ["left", "middle", "right"];

const hex = (n: number) => "#" + n.toString(16).padStart(6, "0");

const SPECIAL_KEYS: Record<string, string> = {
  Enter: "CR", Escape: "Esc", Backspace: "BS", Tab: "Tab", Delete: "Del",
  ArrowUp: "Up", ArrowDown: "Down", ArrowLeft: "Left", ArrowRight: "Right",
  Home: "Home", End: "End", PageUp: "PageUp", PageDown: "PageDown", Insert: "Insert",
};

/** Browser key event -> Neovim key notation, or null to ignore it. */
export function toNvimKey(e: KeyboardEvent): string | null {
  const special = SPECIAL_KEYS[e.key] ?? (/^F\d{1,2}$/.test(e.key) ? e.key : null);
  // Anything else longer than one character is a modifier, "Dead", "Process"…
  if (!special && [...e.key].length !== 1) return null;

  // AltGr reports Ctrl+Alt on some systems, but it only picks the character.
  const altGr = !special && e.getModifierState("AltGraph");
  const ctrl = e.ctrlKey && !altGr;
  const mods = (ctrl ? "C-" : "") + (e.altKey && !altGr ? "A-" : "") + (e.metaKey ? "D-" : "");
  if (special) return `<${mods}${e.shiftKey ? "S-" : ""}${special}>`;

  if (!mods) return e.key === "<" ? "<lt>" : e.key;
  // Shift is already part of the character, except that Ctrl ignores case.
  if (ctrl && e.shiftKey && /^[a-z]$/i.test(e.key)) return `<${mods}S-${e.key.toLowerCase()}>`;
  const name = e.key === "<" ? "lt" : e.key === "\\" ? "Bslash" : e.key === " " ? "Space" : e.key;
  return `<${mods}${name}>`;
}

export class NvimView {
  running = false;
  onExit?: () => void;

  /** Ids of our Neovim and of the last one that quit, which may be an older one. */
  private id: number | null = null;
  private exited: number | null = null;
  private canvas = h("canvas");
  private keys = h("textarea", { class: "nvim-keys", "aria-label": "Neovim", autocomplete: "off", spellcheck: false });
  private ctx = this.canvas.getContext("2d")!;
  private cols = 0;
  private rows = 0;
  private grid: Cell[][] = [];
  private dirty = new Set<number>();
  private hls = new Map<number, Hl>();
  private fg = 0xc0caf5;
  private bg = 0x1a1b26;
  private sp = 0xff5555;
  private cursor = { row: 0, col: 0 };
  private drawnCursorRow = 0;
  private busy = false;
  private modes: ModeInfo[] = [];
  private mode = 0;
  private cellW = 8;
  private cellH = 19;
  private resizeTimer = 0;
  private wheel = { x: 0, y: 0 };
  private button: string | null = null;
  private mouseCell = "";
  private queue: { cmd: string; args: Record<string, any> }[] = [];
  private sending = false;

  constructor(private container: HTMLElement) {
    container.classList.add("nvim-view");
    container.tabIndex = -1;
    container.append(this.canvas, this.keys);

    new ResizeObserver(() => this.onResize()).observe(container);
    // Also fires when the window moves to a screen with another scale.
    window.addEventListener("resize", () => this.onResize());
    on<unknown[]>("nvim-redraw", (events) => this.redraw(events));
    on<{ id: number }>("nvim-exit", ({ id }) => {
      this.exited = id;
      this.checkExit();
    });
    this.listenKeys();
    this.listenMouse();
  }

  async start(cwd?: string | null) {
    if (this.running) return;
    await document.fonts.load(this.font()).catch(() => {});
    this.grid = [];
    this.hls.clear();
    this.busy = false;
    this.setupCanvas();
    this.running = true;
    this.id = null;
    try {
      this.id = await call<number>("nvim.start", { ...this.fit(), cwd: cwd ?? null });
    } catch (err) {
      this.running = false;
      throw err;
    }
    this.onResize();
    this.checkExit();
  }

  private checkExit() {
    if (!this.running || this.id === null || this.id !== this.exited) return;
    this.running = false;
    this.queue = [];
    this.onExit?.();
  }

  /** Open a file; line and col start at 1. */
  async open(path: string, line?: number, col?: number) {
    await call("nvim.open", { path, line: line ?? null, col: col ?? null });
  }

  /** Run an Ex command. */
  async command(command: string) {
    await call("nvim.command", { command });
  }

  focus() {
    this.keys.focus({ preventScroll: true });
  }

  // ---------- input ----------

  /** One call at a time, so keys can't overtake each other. */
  private async send(cmd: string, args: Record<string, any>) {
    if (!this.running) return;
    const last = this.queue[this.queue.length - 1];
    if (last?.cmd === cmd && cmd === "nvim.input") last.args.keys += args.keys;
    else if (last?.cmd === cmd && args.action === "drag" && last.args.action === "drag") last.args = args;
    else this.queue.push({ cmd, args });
    if (this.sending) return;
    this.sending = true;
    for (let next; (next = this.queue.shift()); ) {
      await call(next.cmd, next.args).catch((err) => console.error(next!.cmd, err));
    }
    this.sending = false;
  }

  private listenKeys() {
    this.container.addEventListener("focus", () => this.focus());
    this.keys.addEventListener("focus", () => this.focusChanged());
    this.keys.addEventListener("blur", () => this.focusChanged());
    this.keys.addEventListener("keydown", (e) => {
      if (!this.running || e.isComposing || e.defaultPrevented) return;
      // Ctrl+` switches to the terminal. The other two cause a paste event.
      if (e.ctrlKey && e.code === "Backquote" && !e.getModifierState("AltGraph")) return;
      if ((e.ctrlKey && e.shiftKey && e.code === "KeyV") || (e.shiftKey && !e.ctrlKey && e.key === "Insert")) return;
      const keys = toNvimKey(e);
      if (!keys) return;
      e.preventDefault();
      this.send("nvim.input", { keys });
    });
    // Text from dead keys and input methods; plain keys were handled above.
    this.keys.addEventListener("compositionend", (e) => {
      if (e.data) this.send("nvim.input", { keys: e.data.replace(/</g, "<lt>") });
    });
    this.keys.addEventListener("input", (e) => {
      const { isComposing, inputType, data } = e as InputEvent;
      if (isComposing) return;
      this.keys.value = "";
      // Some input methods insert text without composing it first.
      if (inputType === "insertText" && data) this.send("nvim.input", { keys: data.replace(/</g, "<lt>") });
    });
    this.keys.addEventListener("paste", (e) => {
      e.preventDefault();
      const text = e.clipboardData?.getData("text/plain");
      if (text) this.send("nvim.paste", { text });
    });
  }

  private focusChanged() {
    this.dirty.add(this.cursor.row);
    this.render();
  }

  private mouse(e: MouseEvent, button: string, action: string) {
    const box = this.canvas.getBoundingClientRect();
    const cell = (pos: number, size: number, count: number) =>
      Math.max(0, Math.min(count - 1, Math.floor(pos / size)));
    const row = cell(e.clientY - box.top, this.cellH, this.rows);
    const col = cell(e.clientX - box.left, this.cellW, this.cols);
    const moved = this.mouseCell !== `${row},${col}`;
    this.mouseCell = `${row},${col}`;
    if (action === "drag" && !moved) return;
    const modifier = (e.ctrlKey ? "C" : "") + (e.shiftKey ? "S" : "") + (e.altKey ? "A" : "");
    this.send("nvim.mouse", { button, action, modifier, row, col });
  }

  private listenMouse() {
    const c = this.canvas;
    c.addEventListener("pointerdown", (e) => {
      e.preventDefault();
      this.focus();
      if (this.button || !BUTTONS[e.button]) return;
      this.button = BUTTONS[e.button];
      c.setPointerCapture(e.pointerId);
      this.mouse(e, this.button, "press");
    });
    c.addEventListener("pointermove", (e) => {
      if (this.button) this.mouse(e, this.button, "drag");
    });
    const release = (e: PointerEvent) => {
      if (!this.button || (e.type === "pointerup" && BUTTONS[e.button] !== this.button)) return;
      this.mouse(e, this.button, "release");
      this.button = null;
    };
    c.addEventListener("pointerup", release);
    c.addEventListener("pointercancel", release);
    // Keeps the focus here, and stops middle-click from pasting twice.
    c.addEventListener("mousedown", (e) => e.preventDefault());
    c.addEventListener("auxclick", (e) => e.preventDefault());
    c.addEventListener("contextmenu", (e) => e.preventDefault());
    c.addEventListener("wheel", (e) => {
      e.preventDefault();
      // Neovim scrolls 3 lines per wheel event; touchpads send tiny steps.
      const step = 3 * this.cellH;
      const unit = e.deltaMode === 1 ? this.cellH : e.deltaMode === 2 ? this.rows * this.cellH : 1;
      const turn = (axis: "x" | "y", delta: number, back: string, forward: string) => {
        if (delta * this.wheel[axis] < 0) this.wheel[axis] = 0;
        this.wheel[axis] += delta * unit;
        const n = Math.trunc(this.wheel[axis] / step);
        this.wheel[axis] -= n * step;
        for (let i = 0; i < Math.min(Math.abs(n), 10); i++) this.mouse(e, "wheel", n < 0 ? back : forward);
      };
      turn("y", e.deltaY, "up", "down");
      turn("x", e.deltaX, "left", "right");
    }, { passive: false });
  }

  // ---------- sizing ----------

  private font(a: Hl = {}) {
    return `${a.italic ? "italic " : ""}${a.bold ? "bold " : ""}${FONT_SIZE}px ${FONT_FAMILY}`;
  }

  private setupCanvas() {
    const dpr = window.devicePixelRatio || 1;
    const { clientWidth: w, clientHeight: height } = this.container;
    this.canvas.width = Math.floor(w * dpr);
    this.canvas.height = Math.floor(height * dpr);
    this.canvas.style.width = `${this.canvas.width / dpr}px`;
    this.canvas.style.height = `${this.canvas.height / dpr}px`;
    this.ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    this.ctx.font = this.font();
    this.ctx.textBaseline = "middle";
    // Whole device pixels, so there are no seams between cells.
    this.cellW = Math.max(1, Math.round(this.ctx.measureText("M").width * dpr)) / dpr;
    this.cellH = Math.round(FONT_SIZE * 1.35 * dpr) / dpr;
    this.ctx.fillStyle = hex(this.bg);
    this.ctx.fillRect(0, 0, w, height);
    this.allDirty();
  }

  private fit() {
    return {
      cols: Math.max(20, Math.floor(this.container.clientWidth / this.cellW)),
      rows: Math.max(5, Math.floor(this.container.clientHeight / this.cellH)),
    };
  }

  private onResize() {
    if (!this.running || !this.container.clientWidth || !this.container.clientHeight) return;
    this.setupCanvas();
    this.render();
    clearTimeout(this.resizeTimer);
    this.resizeTimer = window.setTimeout(() => {
      const size = this.fit();
      if (this.running && (size.cols !== this.cols || size.rows !== this.rows)) {
        call("nvim.resize", size).catch(console.error);
      }
    }, 50);
  }

  // ---------- redraw events ----------

  private redraw(events: unknown[]) {
    if (!this.running) return;
    for (const [name, ...calls] of events as [string, ...any[][]][]) {
      for (const args of calls) this.apply(name, args);
    }
  }

  private allDirty() {
    for (let r = 0; r < this.rows; r++) this.dirty.add(r);
  }

  private clear() {
    this.grid = Array.from({ length: this.rows }, () => new Array<Cell>(this.cols).fill(BLANK));
    this.allDirty();
  }

  private apply(name: string, a: any[]) {
    switch (name) {
      case "grid_resize":
        [, this.cols, this.rows] = a;
        this.clear();
        break;
      case "grid_clear":
        this.clear();
        break;
      case "grid_line": {
        const [, row, colStart, cells] = a;
        const line = this.grid[row];
        if (!line) break;
        let col = colStart;
        let hl = 0;
        for (const [text, hlId, repeat] of cells as [string, number?, number?][]) {
          if (hlId !== undefined) hl = hlId;
          const cell = { text, hl };
          for (let i = repeat ?? 1; i > 0 && col < this.cols; i--) line[col++] = cell;
        }
        this.dirty.add(row);
        break;
      }
      case "grid_cursor_goto":
        this.cursor = { row: a[1], col: a[2] };
        break;
      case "grid_scroll": {
        const [, top, bot, left, right, by] = a as number[];
        const copy = (to: number, from: number) => {
          for (let c = left; c < right; c++) this.grid[to][c] = this.grid[from][c];
          this.dirty.add(to);
        };
        if (by > 0) for (let r = top; r < bot - by; r++) copy(r, r + by);
        else for (let r = bot - 1; r >= top - by; r--) copy(r, r + by);
        break;
      }
      case "default_colors_set": {
        const [fg, bg, sp] = a as number[];
        if (fg >= 0) this.fg = fg;
        if (bg >= 0) this.bg = bg;
        if (sp >= 0) this.sp = sp;
        // The strip beside the last column and row has no cells of its own.
        this.container.style.background = hex(this.bg);
        this.setupCanvas();
        break;
      }
      case "hl_attr_define":
        if (this.hls.has(a[0])) this.allDirty();
        this.hls.set(a[0], a[1]);
        break;
      case "mode_info_set":
        this.modes = a[1];
        break;
      case "mode_change":
        this.mode = a[1];
        break;
      case "busy_start":
      case "busy_stop":
        this.busy = name === "busy_start";
        break;
      case "flush":
        this.render();
        break;
    }
  }

  // ---------- drawing ----------

  private colors(hl: number) {
    const a = this.hls.get(hl) ?? {};
    let fg = a.foreground ?? this.fg;
    let bg = a.background ?? this.bg;
    if (a.reverse) [fg, bg] = [bg, fg];
    return { fg, bg, a };
  }

  private render() {
    this.dirty.add(this.drawnCursorRow).add(this.cursor.row);
    for (const r of this.dirty) if (this.grid[r]) this.drawRow(r);
    this.dirty.clear();
    this.drawCursor();
    this.drawnCursorRow = this.cursor.row;
  }

  private drawRow(r: number) {
    const { ctx, cellW: cw, cellH: ch } = this;
    const line = this.grid[r];
    const y = r * ch;
    ctx.save();
    // Tall glyphs must not leave traces in rows that aren't redrawn.
    ctx.beginPath();
    ctx.rect(0, y, this.canvas.width, ch);
    ctx.clip();
    ctx.fillStyle = hex(this.bg);
    ctx.fillRect(0, y, this.canvas.width, ch);
    // Backgrounds first, so wide icons aren't cut off by the next cell.
    for (let c = 0; c < line.length; ) {
      const { hl } = line[c];
      const start = c;
      while (c < line.length && line[c].hl === hl) c++;
      const { bg } = this.colors(hl);
      if (bg === this.bg) continue;
      ctx.fillStyle = hex(bg);
      ctx.fillRect(start * cw, y, (c - start) * cw, ch);
    }
    let font = "";
    for (let c = 0; c < line.length; c++) {
      const { text, hl } = line[c];
      const { fg, a } = this.colors(hl);
      const x = c * cw;
      if (text.trim()) {
        const f = this.font(a);
        if (f !== font) ctx.font = font = f;
        ctx.fillStyle = hex(fg);
        ctx.fillText(text, x, y + ch / 2);
      }
      if (a.strikethrough) {
        ctx.fillStyle = hex(fg);
        ctx.fillRect(x, y + ch / 2, cw, 1);
      }
      if (a.underline || a.undercurl || a.underdouble || a.underdotted || a.underdashed) {
        ctx.fillStyle = hex(a.special ?? (a.undercurl ? this.sp : fg));
        if (a.undercurl || a.underdotted || a.underdashed) {
          ctx.fillRect(x, y + ch - 2, cw / 2, 1);
          if (a.undercurl) ctx.fillRect(x + cw / 2, y + ch - 3, cw / 2, 1);
        } else ctx.fillRect(x, y + ch - 2, cw, 1);
        if (a.underdouble) ctx.fillRect(x, y + ch - 4, cw, 1);
      }
    }
    ctx.restore();
  }

  private drawCursor() {
    const { row, col } = this.cursor;
    const cell = this.grid[row]?.[col];
    if (!cell || this.busy || !this.running) return;
    const { ctx, cellH: ch } = this;
    const info = this.modes[this.mode] ?? {};
    const part = (info.cell_percentage || 100) / 100;
    const cw = this.cellW * (this.grid[row][col + 1]?.text === "" ? 2 : 1);
    const x = col * this.cellW;
    const y = row * ch;
    const { fg, bg, a } = this.colors(cell.hl);
    const own = info.attr_id ? this.colors(info.attr_id) : { fg: bg, bg: fg };
    // Put an input method's window next to the cursor.
    this.keys.style.transform = `translate(${x}px, ${y}px)`;

    ctx.fillStyle = ctx.strokeStyle = hex(own.bg);
    if (document.activeElement !== this.keys) {
      ctx.lineWidth = 1;
      ctx.strokeRect(x + 0.5, y + 0.5, cw - 1, ch - 1);
    } else if (info.cursor_shape === "vertical") {
      ctx.fillRect(x, y, Math.max(1, this.cellW * part), ch);
    } else if (info.cursor_shape === "horizontal") {
      const height = Math.max(1, ch * part);
      ctx.fillRect(x, y + ch - height, cw, height);
    } else {
      ctx.fillRect(x, y, cw, ch);
      ctx.font = this.font(a);
      ctx.fillStyle = hex(own.fg);
      ctx.fillText(cell.text, x, y + ch / 2);
    }
  }
}
