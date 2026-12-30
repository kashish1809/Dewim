// What a feature module can use. main.ts implements App.

/** Something shown in a tab in the main area. */
export interface View {
  el: HTMLElement;
  /** Shown in the status bar, e.g. "PDF". */
  kind: string;
  isDirty?(): boolean;
  save?(): Promise<void>;
  focus?(): void;
  dispose?(): void;
  /** Set by the app. Call it when the dirty state changes. */
  onChange?: () => void;
}

export interface Command {
  id: string;
  title: string;
  /** e.g. "Ctrl+Shift+B". Shown in the palette and bound globally. */
  keys?: string;
  run(): unknown;
}

export interface App {
  /** The open folder, or null. */
  root(): string | null;
  activePath(): string | null;
  /** Unsaved text of the active Monaco tab, or null for other views. */
  activeText(): string | null;
  /** Cursor in the active Monaco tab, starting at 1, or null for other views. */
  cursor(): { line: number; col: number } | null;
  /** Whether the active tab is Neovim, which has its own text and cursor. */
  inNeovim(): boolean;
  /** Put text in place of the selection of the active tab, or at its cursor. */
  insert(text: string): Promise<void>;
  /** Whether the user trusts the open folder, so programs may run code from it. */
  trusted(): boolean;
  /** Ask whether to trust the open folder, unless it already is; `why` says what waits for it. */
  askTrust(why?: string): Promise<boolean>;
  /** Open a file in a tab; line and col start at 1. */
  openFile(path: string, line?: number, col?: number): Promise<void>;
  /** Save the active tab. */
  save(): Promise<void>;
  /** Save every changed tab. */
  saveAll(): Promise<void>;
  toast(message: string, kind?: "info" | "error"): void;
  status(text: string): void;

  addCommand(command: Command): void;
  runCommand(id: string): Promise<void>;
  commands(): Command[];

  /** Open files that match with a custom view instead of Monaco. First match wins. */
  addViewer(matches: (path: string) => boolean, create: (path: string) => Promise<View>): void;
  /** Add a panel under the editor (terminal, problems…) or in the left sidebar (git, search…). */
  addPanel(where: "bottom" | "side", id: string, title: string, el: HTMLElement, onShow?: () => void): void;
  showPanel(id: string): void;
  /** Change the text on a bottom panel's tab, e.g. to show a count. */
  setPanelTitle(id: string, title: string): void;
  /** Show an element beside the editor (PDF, Markdown preview), or null to close it. */
  setPreview(title: string, el: HTMLElement | null, onClose?: () => void): void;

  on(event: "open" | "active" | "save" | "change", cb: (path: string | null) => void): void;
  on(event: "folder" | "trust", cb: (root: string) => void): void;
}

/** Create an element: h("div", { class: "x", onclick: f }, "text", child). Text is never parsed as HTML. */
export function h<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  props: Record<string, unknown> = {},
  ...children: (Node | string | null)[]
): HTMLElementTagNameMap[K] {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === "class") el.className = String(v);
    else if (k.startsWith("on") || k in el) (el as any)[k] = v;
    else el.setAttribute(k, String(v));
  }
  el.append(...children.filter((c) => c !== null));
  return el;
}
