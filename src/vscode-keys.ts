// Shortcuts written the way VS Code's keybindings.json writes them ("ctrl+shift+k",
// "ctrl+k ctrl+c"), turned into Dewim's form and into Monaco's. Small, because it
// runs at start; the import itself is in vscode.ts.

import type * as Monaco from "monaco-editor";

/** A shortcut for the code editor, kept as VS Code wrote it. */
export interface EditorKey {
  key: string;
  command: string;
  when?: string;
  args?: unknown;
}

const NAMES: Record<string, string> = {
  left: "ArrowLeft", right: "ArrowRight", up: "ArrowUp", down: "ArrowDown",
  pageup: "PageUp", pagedown: "PageDown", home: "Home", end: "End", insert: "Insert", delete: "Delete",
  enter: "Enter", escape: "Escape", tab: "Tab", backspace: "Backspace", space: "Space",
};

/** VS Code also writes keys by their place on the keyboard: "[KeyA]", "[Minus]". */
const PLACES: Record<string, string> = {
  Backquote: "`", Minus: "-", Equal: "=", BracketLeft: "[", BracketRight: "]", Backslash: "\\",
  Semicolon: ";", Quote: "'", Comma: ",", Period: ".", Slash: "/",
  ArrowLeft: "left", ArrowRight: "right", ArrowUp: "up", ArrowDown: "down",
};

interface Part {
  ctrl: boolean; // ctrl or cmd, which Dewim treats alike
  meta: boolean; // cmd on a Mac, or the Windows key
  macCtrl: boolean;
  alt: boolean;
  shift: boolean;
  /** Lower case, as VS Code writes it: "a", "f5", "pagedown", "[". */
  key: string;
}

const MAC = /Mac/.test(navigator.platform);

function parsePart(text: string): Part | null {
  const p: Part = { ctrl: false, meta: false, macCtrl: false, alt: false, shift: false, key: "" };
  // "+" itself can be the key: "ctrl++".
  const bits = text.toLowerCase().replace(/\+\+$/, "+plus").split("+");
  const last = bits.pop()!;
  for (const m of bits) {
    if (m === "ctrl") (MAC ? (p.macCtrl = true) : (p.ctrl = true));
    else if (m === "cmd" || m === "meta" || m === "win") (MAC ? (p.ctrl = p.meta = true) : (p.meta = true));
    else if (m === "alt" || m === "option") p.alt = true;
    else if (m === "shift") p.shift = true;
    else return null;
  }
  const place = /^\[(\w+)\]$/.exec(text.split("+").pop()!);
  if (place) {
    const code = place[1];
    p.key = /^Key[A-Z]$/.test(code) ? code[3].toLowerCase() : /^Digit\d$/.test(code) ? code[5] : (PLACES[code] ?? code.toLowerCase());
  } else p.key = last === "plus" ? "=" : last;
  return p.key ? p : null;
}

export function parseKey(text: string): Part[] | null {
  const parts = text.trim().split(/\s+/).map(parsePart);
  return parts.length && parts.length <= 2 && parts.every(Boolean) ? (parts as Part[]) : null;
}

/** The key in Dewim's form ("Ctrl+Shift+K"), or null if Dewim can't listen for it. */
export function dewimCombo(p: Part): string | null {
  let key: string;
  if (/^[a-z]$/.test(p.key)) key = p.key.toUpperCase();
  else if (/^f\d{1,2}$/.test(p.key)) key = p.key.toUpperCase();
  else if (p.key in NAMES) key = NAMES[p.key];
  else if (/^[0-9`\-=[\]\\;',./]$/.test(p.key)) key = p.key;
  else return null;
  // The Windows key and Ctrl on a Mac go to the window manager or the system.
  if (p.meta && !MAC) return null;
  return `${p.ctrl || p.macCtrl ? "Ctrl+" : ""}${p.alt ? "Alt+" : ""}${p.shift ? "Shift+" : ""}${key}`;
}

const CODES: Record<string, string> = {
  left: "LeftArrow", right: "RightArrow", up: "UpArrow", down: "DownArrow", pageup: "PageUp", pagedown: "PageDown",
  home: "Home", end: "End", insert: "Insert", delete: "Delete", enter: "Enter", escape: "Escape", tab: "Tab",
  backspace: "Backspace", space: "Space", capslock: "CapsLock", pausebreak: "PauseBreak", contextmenu: "ContextMenu",
  "`": "Backquote", "-": "Minus", "=": "Equal", "[": "BracketLeft", "]": "BracketRight", "\\": "Backslash",
  ";": "Semicolon", "'": "Quote", ",": "Comma", ".": "Period", "/": "Slash",
  numpad_add: "NumpadAdd", numpad_subtract: "NumpadSubtract", numpad_multiply: "NumpadMultiply",
  numpad_divide: "NumpadDivide", numpad_decimal: "NumpadDecimal", numpad_separator: "NumpadSeparator",
};

function monacoCode(M: typeof Monaco, p: Part): number | null {
  const name = /^[a-z]$/.test(p.key) ? `Key${p.key.toUpperCase()}`
    : /^\d$/.test(p.key) ? `Digit${p.key}`
    : /^numpad\d$/.test(p.key) ? `Numpad${p.key.slice(6)}`
    : /^f\d{1,2}$/.test(p.key) ? p.key.toUpperCase()
    : CODES[p.key];
  const code = name ? (M.KeyCode as unknown as Record<string, number>)[name] : undefined;
  if (code === undefined) return null;
  const { KeyMod } = M;
  return code | (p.ctrl ? KeyMod.CtrlCmd : 0) | (p.shift ? KeyMod.Shift : 0) | (p.alt ? KeyMod.Alt : 0)
    | (p.macCtrl || (p.meta && !MAC) ? KeyMod.WinCtrl : 0);
}

/** Monaco's number for a shortcut, chords included, or null for a key it has no name for. */
export function monacoKey(M: typeof Monaco, text: string): number | null {
  const parts = parseKey(text);
  const codes = parts?.map((p) => monacoCode(M, p));
  if (!codes || codes.some((c) => c === null)) return null;
  return codes.length === 2 ? M.KeyMod.chord(codes[0]!, codes[1]!) : codes[0]!;
}

/** Hand the shortcuts to Monaco. Returns what takes them back again. */
export function addEditorKeys(M: typeof Monaco, keys: EditorKey[]): Monaco.IDisposable {
  const rules: Monaco.editor.IKeybindingRule[] = [];
  for (const k of keys) {
    const keybinding = typeof k.key === "string" && typeof k.command === "string" ? monacoKey(M, k.key) : null;
    if (keybinding !== null) rules.push({ keybinding, command: k.command, commandArgs: k.args, when: typeof k.when === "string" ? k.when : null });
  }
  return M.editor.addKeybindingRules(rules);
}

/** The first key of each editor shortcut in Dewim's form, which Dewim then leaves to the editor. */
export function editorCombos(keys: EditorKey[]): Set<string> {
  const out = new Set<string>();
  for (const k of keys) {
    if (typeof k.key !== "string" || typeof k.command !== "string" || k.command.startsWith("-")) continue;
    const first = parseKey(k.key)?.[0];
    const combo = first && dewimCombo(first);
    if (combo) out.add(combo);
  }
  return out;
}
