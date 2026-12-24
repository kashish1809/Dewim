// Draws an embedded Neovim's screen on a canvas and sends it keyboard input.
// Implements the "linegrid" UI protocol: see `:help ui-linegrid` in Neovim.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

const FONT_SIZE = 14;
// A Nerd Font shows the icons LazyVim and other plugins use.
const FONT_FAMILY = '"JetBrainsMono Nerd Font", "JetBrains Mono", monospace';

interface Hl {
  foreground?: number;
  background?: number;
  special?: number;
  reverse?: boolean;
  bold?: boolean;
  italic?: boolean;
  underline?: boolean;
  undercurl?: boolean;
  strikethrough?: boolean;
}

interface Cell {
  text: string;
  hl: number;
}

interface ModeInfo {
  cursor_shape?: "block" | "horizontal" | "vertical";
  cell_percentage?: number;
}

const hex = (n: number) => "#" + n.toString(16).padStart(6, "0");

const SPECIAL_KEYS: Record<string, string> = {
  Enter: "CR", Escape: "Esc", Backspace: "BS", Tab: "Tab", Delete: "Del",
  ArrowUp: "Up", ArrowDown: "Down", ArrowLeft: "Left", ArrowRight: "Right",
  Home: "Home", End: "End", PageUp: "PageUp", PageDown: "PageDown", Insert: "Insert",
};

/** Browser key event -> Neovim key notation, or null to ignore it. */
function toNvimKey(e: KeyboardEvent): string | null {
  if (["Shift", "Control", "Alt", "Meta", "CapsLock", "Dead"].includes(e.key)) return null;
  let mods = (e.ctrlKey ? "C-" : "") + (e.altKey ? "A-" : "") + (e.metaKey ? "D-" : "");

  const special = SPECIAL_KEYS[e.key] ?? (/^F\d{1,2}$/.test(e.key) ? e.key : null);
  if (special) return `<${e.shiftKey ? "S-" : ""}${mods}${special}>`;

  if (e.key.length !== 1) return null;
  const ch = e.key === "<" ? "lt" : e.key === "\\" ? "Bslash" : e.key === " " && mods ? "Space" : e.key;
  if (!mods) return ch === "lt" ? "<lt>" : ch === "Bslash" ? "\\" : ch;
  return `<${mods}${ch}>`;
}

export class NvimView {
  onExit?: () => void;

  private canvas: HTMLCanvasElement;
  private ctx: CanvasRenderingContext2D;
  private cols = 0;
  private rows = 0;
  private grid: Cell[][] = [];
  private hls = new Map<number, Hl>();
  private fg = 0xc0caf5;
  private bg = 0x1a1b26;
  private sp = 0xff5555;
  private cursor = { row: 0, col: 0 };
  private modes: ModeInfo[] = [];
  private mode = 0;
  private cellW = 8;
  private cellH = 18;
  private started = false;
  private resizeTimer = 0;

  constructor(private container: HTMLElement) {
    this.canvas = container.querySelector("canvas")!;
    this.ctx = this.canvas.getContext("2d")!;
    new ResizeObserver(() => this.onResize()).observe(container);
    listen<unknown[]>("nvim-redraw", (e) => this.handle(e.payload));
    listen("nvim-exit", () => {
      this.started = false;
      this.onExit?.();
    });
    this.canvas.addEventListener("wheel", (e) => {
      e.preventDefault();
      if (this.started) invoke("nvim_input", { keys: e.deltaY < 0 ? "<ScrollWheelUp>" : "<ScrollWheelDown>" });
    });
  }

  async start() {
    if (this.started) return;
    await document.fonts.ready;
    this.setupCanvas();
    const { cols, rows } = this.fit();
    this.started = true;
    try {
      await invoke("nvim_start", { cols, rows });
    } catch (err) {
      this.started = false;
      throw err;
    }
  }

  command(cmd: string) {
    if (this.started) invoke("nvim_command", { command: cmd }).catch(console.error);
  }

  sendKey(e: KeyboardEvent) {
    if (!this.started || e.isComposing) return;
    const keys = toNvimKey(e);
    if (!keys) return;
    e.preventDefault();
    invoke("nvim_input", { keys }).catch(console.error);
  }

  // ---------- sizing ----------

  private font(bold = false, italic = false) {
    return `${italic ? "italic " : ""}${bold ? "bold " : ""}${FONT_SIZE}px ${FONT_FAMILY}`;
  }

  private setupCanvas() {
    const dpr = window.devicePixelRatio || 1;
    const { clientWidth: w, clientHeight: h } = this.container;
    this.canvas.width = Math.floor(w * dpr);
    this.canvas.height = Math.floor(h * dpr);
    this.ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    this.ctx.font = this.font();
    this.cellW = this.ctx.measureText("M").width;
    this.cellH = Math.ceil(FONT_SIZE * 1.35);
  }

  private fit() {
    return {
      cols: Math.max(20, Math.floor(this.container.clientWidth / this.cellW)),
      rows: Math.max(5, Math.floor(this.container.clientHeight / this.cellH)),
    };
  }

  private onResize() {
    if (this.container.hidden || this.container.clientWidth === 0) return;
    this.setupCanvas();
    this.render();
    if (!this.started) return;
    clearTimeout(this.resizeTimer);
    this.resizeTimer = window.setTimeout(() => {
      const { cols, rows } = this.fit();
      if (cols !== this.cols || rows !== this.rows) invoke("nvim_resize", { cols, rows });
    }, 50);
  }

  // ---------- redraw events ----------

  private handle(events: unknown[]) {
    for (const ev of events as unknown[][]) {
      const [name, ...calls] = ev as [string, ...unknown[][]];
      for (const args of calls) this.apply(name, args);
    }
  }

  private blankRow(): Cell[] {
    return Array.from({ length: this.cols }, () => ({ text: " ", hl: 0 }));
  }

  private apply(name: string, a: any[]) {
    switch (name) {
      case "grid_resize": {
        const [, w, h] = a;
        this.cols = w;
        this.rows = h;
        this.grid = Array.from({ length: h }, () => this.blankRow());
        break;
      }
      case "grid_clear":
        this.grid = Array.from({ length: this.rows }, () => this.blankRow());
        break;
      case "grid_line": {
        const [, row, colStart, cells] = a;
        const line = this.grid[row];
        if (!line) break;
        let col = colStart;
        let hl = 0;
        for (const [text, hlId, repeat] of cells as [string, number?, number?][]) {
          if (hlId !== undefined) hl = hlId;
          for (let i = 0; i < (repeat ?? 1); i++) {
            if (col < this.cols) line[col] = { text, hl };
            col++;
          }
        }
        break;
      }
      case "grid_cursor_goto":
        this.cursor = { row: a[1], col: a[2] };
        break;
      case "grid_scroll": {
        const [, top, bot, left, right, rows] = a as number[];
        const copy = (to: number, from: number) => {
          for (let c = left; c < right; c++) this.grid[to][c] = this.grid[from][c];
        };
        if (rows > 0) for (let r = top; r < bot - rows; r++) copy(r, r + rows);
        else for (let r = bot - 1; r >= top - rows; r--) copy(r, r + rows);
        break;
      }
      case "default_colors_set": {
        const [fg, bg, sp] = a as number[];
        if (fg >= 0) this.fg = fg;
        if (bg >= 0) this.bg = bg;
        if (sp >= 0) this.sp = sp;
        this.container.style.background = hex(this.bg);
        break;
      }
      case "hl_attr_define":
        this.hls.set(a[0], a[1]);
        break;
      case "mode_info_set":
        this.modes = a[1];
        break;
      case "mode_change":
        this.mode = a[1];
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
    const ctx = this.ctx;
    const { cellW: cw, cellH: ch } = this;
    ctx.fillStyle = hex(this.bg);
    ctx.fillRect(0, 0, this.container.clientWidth, this.container.clientHeight);
    ctx.textBaseline = "middle";

    for (let r = 0; r < this.grid.length; r++) {
      const y = r * ch;
      for (let c = 0; c < this.grid[r].length; c++) {
        const cell = this.grid[r][c];
        const { fg, bg, a } = this.colors(cell.hl);
        const x = c * cw;
        if (bg !== this.bg) {
          ctx.fillStyle = hex(bg);
          ctx.fillRect(x, y, Math.ceil(cw), ch);
        }
        if (cell.text && cell.text !== " ") {
          ctx.font = this.font(a.bold, a.italic);
          ctx.fillStyle = hex(fg);
          ctx.fillText(cell.text, x, y + ch / 2);
        }
        if (a.underline || a.undercurl || a.strikethrough) {
          ctx.fillStyle = hex(a.undercurl ? (a.special ?? this.sp) : fg);
          ctx.fillRect(x, a.strikethrough ? y + ch / 2 : y + ch - 2, Math.ceil(cw), 1);
        }
      }
    }
    this.drawCursor();
  }

  private drawCursor() {
    const { row, col } = this.cursor;
    const cell = this.grid[row]?.[col];
    if (!cell) return;
    const info = this.modes[this.mode] ?? {};
    const pct = (info.cell_percentage || 100) / 100;
    const x = col * this.cellW;
    const y = row * this.cellH;
    const { fg, bg, a } = this.colors(cell.hl);
    const ctx = this.ctx;
    ctx.fillStyle = hex(fg);

    if (info.cursor_shape === "vertical") {
      ctx.fillRect(x, y, Math.max(1, this.cellW * pct), this.cellH);
    } else if (info.cursor_shape === "horizontal") {
      const h = Math.max(1, this.cellH * pct);
      ctx.fillRect(x, y + this.cellH - h, this.cellW, h);
    } else {
      ctx.fillRect(x, y, this.cellW, this.cellH);
      ctx.font = this.font(a.bold, a.italic);
      ctx.fillStyle = hex(bg);
      ctx.fillText(cell.text, x, y + this.cellH / 2);
    }
  }
}
