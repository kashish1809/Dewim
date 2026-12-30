// User settings: values, change listeners and the settings form.

import "./settings.css";
import { call } from "./api";
import { h, type App } from "./types";

type Listener = (key: string, value: unknown) => void;

let values: Record<string, unknown> = {};
const listeners = new Set<Listener>();
let app: App | null = null;
let loadError = "";

export function getSetting<T>(key: string, fallback: T): T {
  const v = values[key];
  // A hand-edited file may hold the wrong type.
  return v === undefined || v === null || (fallback != null && typeof v !== typeof fallback) ? fallback : (v as T);
}

/** Apply at once, then save. Failures are shown to the user. */
export async function setSetting(key: string, value: unknown): Promise<void> {
  values[key] = value;
  listeners.forEach((cb) => cb(key, value));
  try {
    await call("settings.set", { key, value });
  } catch (err) {
    app?.toast(`Setting not saved: ${(err as Error).message}`, "error");
  }
}

/** Called with the key and new value after each change. Returns a function that stops listening. */
export function onSetting(cb: Listener): () => void {
  listeners.add(cb);
  return () => void listeners.delete(cb);
}

/** Read the settings file. A broken file is reported, and defaults are used. */
export async function loadSettings(): Promise<void> {
  try {
    values = await call("settings.get");
    for (const [k, v] of Object.entries(values)) listeners.forEach((cb) => cb(k, v));
  } catch (err) {
    loadError = (err as Error).message;
    reportLoadError();
  }
}

function reportLoadError() {
  if (!app || !loadError) return;
  app.toast(loadError, "error");
  loadError = "";
}

/** How to get a dictionary: the one for American English, or another language's at the end. */
export const INSTALL_DICTIONARY = "sudo pacman -S --needed hunspell-en_us";

/** "en_US" as "English (United States)". */
function languageName(id: string): string {
  const [, code, rest] = /^([a-z]{2,3}(?:_[A-Z]{2})?)(.*)$/.exec(id) ?? [];
  if (!code) return id;
  const name = new Intl.DisplayNames(["en"], { type: "language", languageDisplay: "standard" }).of(code.replace("_", "-")) ?? id;
  return rest ? `${name}, ${rest.replace(/^[-_]/, "")}` : name;
}

/** What makes the rows of the form, for features that add their own. */
export interface Rows {
  row(label: string, input: HTMLElement, hint?: string): HTMLElement;
  group(title: string, ...rows: HTMLElement[]): HTMLElement;
  text(key: string, fallback: string, placeholder: string): HTMLElement;
  number(key: string, fallback: number, min: number, max: number): HTMLElement;
  check(key: string, fallback: boolean): HTMLElement;
  choice(key: string, fallback: string, options: [string, string][]): HTMLElement;
}
/** More groups for the form, asked for each time it opens. */
export const settingsSections: ((rows: Rows) => HTMLElement[])[] = [];

function form(): HTMLElement {
  // A label, with an optional line under it, and its control on the right.
  const row = (label: string, input: HTMLElement, hint = ""): HTMLElement =>
    // Only a field goes in a label: a label would also press the first of a row of buttons.
    h(input instanceof HTMLInputElement ? "label" : "div", { class: "settings-row" },
      h("span", { class: "settings-label" }, label, hint ? h("small", {}, hint) : null),
      input);
  const group = (title: string, ...rows: HTMLElement[]) =>
    h("section", { class: "settings-group" }, h("h3", {}, title), h("div", { class: "settings-card" }, ...rows));
  // Keeps a control in step when the value is changed elsewhere, such as from the command palette.
  const follow = (el: HTMLElement, key: string, show: (v: unknown) => void) => {
    const stop = onSetting((k, v) => {
      if (k !== key) return;
      if (!el.isConnected) return stop();
      show(v);
    });
  };
  const text = (key: string, fallback: string, placeholder: string) => {
    const el = h("input", { type: "text", value: getSetting(key, fallback), placeholder, spellcheck: false });
    el.onchange = () => setSetting(key, el.value.trim() || fallback);
    return el;
  };
  const number = (key: string, fallback: number, min: number, max: number) => {
    const el = h("input", { type: "number", class: "settings-number", min: String(min), max: String(max), value: String(getSetting(key, fallback)) });
    el.onchange = () => {
      const given = el.value === "" ? fallback : Math.round(Number(el.value));
      const n = Math.min(max, Math.max(min, given));
      el.value = String(n);
      setSetting(key, n);
    };
    return el;
  };
  const check = (key: string, fallback: boolean) => {
    const el = h("input", { type: "checkbox", role: "switch", checked: getSetting(key, fallback) });
    el.onchange = () => setSetting(key, el.checked);
    follow(el, key, (v) => (el.checked = v === true));
    return el;
  };
  const choice = (key: string, fallback: string, options: [string, string][]) => {
    const el = h("div", { class: "settings-choice", role: "radiogroup" });
    const show = (value: unknown) => {
      for (const b of el.children) b.setAttribute("aria-checked", String((b as HTMLElement).dataset.value === value));
    };
    for (const [value, text] of options) {
      el.append(h("button", { type: "button", role: "radio", "data-value": value, onclick: () => setSetting(key, value) }, text));
    }
    show(getSetting(key, fallback));
    follow(el, key, show);
    return el;
  };

  // Which languages there are depends on the dictionaries that are installed.
  const spelling = h("div", { class: "settings-card" }, row("Check spelling", check("spellCheck", true), "In LaTeX, Markdown and text"));
  call<{ installed: string[]; preferred: string | null }>("spell.languages").then(({ installed, preferred }) => {
    if (!preferred) return spelling.append(h("p", { class: "settings-row settings-note" }, "No dictionary is installed. Install the one for your language, for example: ", h("code", {}, INSTALL_DICTIONARY)));
    const chosen = getSetting("spellLanguage", "");
    const el = h("select", { "aria-label": "Spelling language" }, ...installed.map((id) => h("option", { value: id }, languageName(id))));
    el.value = installed.includes(chosen) ? chosen : preferred;
    el.onchange = () => setSetting("spellLanguage", el.value);
    spelling.append(row("Language", el), row("Check comments in code", check("spellComments", false)));
  }, (err) => spelling.append(h("p", { class: "settings-row settings-note" }, (err as Error).message)));

  // Options and shortcuts an import from VS Code added, which have no fields of their own.
  const imported = () => {
    const n = (key: string) => {
      const v = values[key];
      return Array.isArray(v) ? v.length : v && typeof v === "object" ? Object.keys(v).length : 0;
    };
    const options = n("editorOptions");
    const keys = n("keys") + n("editorKeys");
    const many = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
    return options || keys ? `${many(options, "editor option")} and ${many(keys, "shortcut")} imported` : "";
  };
  const vscode = h("div", { class: "settings-buttons" });
  const showImport = () => {
    const hint = imported();
    vscode.replaceChildren(...[
      hint ? h("button", { type: "button", class: "flat", title: "Remove the imported editor options and shortcuts", onclick: async () => {
        for (const key of ["editorOptions", "keys", "editorKeys"]) if (key in values) await setSetting(key, key === "editorKeys" ? [] : {});
        app?.toast("Removed. Editor options already in use stay until Dewim starts again.");
        showImport();
      } }, "Remove") : null,
      h("button", { type: "button", onclick: () => app?.runCommand("settings.import_vscode") }, "Import…"),
    ].filter((b) => b !== null));
    vscodeHint.textContent = hint || "Settings, theme, shortcuts and snippets";
  };
  const vscodeHint = h("small", {});
  const file = h("p", { class: "settings-file" });
  call<string>("settings.path").then((p) => (file.textContent = p), () => {});
  showImport();
  return h("form", { class: "settings", tabIndex: -1, onsubmit: (e: Event) => e.preventDefault() },
    group("Appearance",
      row("Theme", choice("theme", "dark", [["dark", "Dark"], ["light", "Light"]])),
      row("Code colours", check("codeColors", true)),
      row("Status bar meters", check("meters", true), "Processor and memory use"),
    ),
    group("Editor",
      row("Font", text("fontFamily", "", "JetBrains Mono")),
      row("Font size", number("fontSize", 14, 6, 60)),
      row("Tab size", number("tabSize", 4, 1, 16)),
      row("Word wrap", check("wordWrap", false)),
      row("Minimap", check("minimap", true)),
      row("Auto save", choice("autoSave", "off", [["off", "Off"], ["pause", "After a pause"], ["leave", "On leaving"]]), "Leaving means going to another file or window"),
      row("Start in Neovim", check("neovim", false), "Open files in Neovim instead of the built-in editor"),
    ),
    h("section", { class: "settings-group" }, h("h3", {}, "Spelling"), spelling),
    group("VS Code",
      h("div", { class: "settings-row" }, h("span", { class: "settings-label" }, "Import from VS Code", vscodeHint), vscode),
    ),
    group("Plugins",
      row("Plugins", h("button", { type: "button", onclick: () => app?.runCommand("plugins.show") }, "Manage…"), "Small programs that add to Dewim"),
    ),
    ...settingsSections.flatMap((section) => section({ row, group, text, number, check, choice })),
    file,
  );
}

export function init(a: App): void {
  app = a;
  reportLoadError();
  a.addCommand({
    id: "settings.open",
    title: "Open settings",
    keys: "Ctrl+,",
    run() {
      const el = form();
      a.setPreview("Settings", el);
      // Tab then starts at the first setting.
      el.focus();
    },
  });
  a.addCommand({
    id: "settings.import_vscode",
    title: "Import settings, shortcuts and snippets from VS Code",
    run: async () => (await import("./vscode")).show(a),
  });
}
