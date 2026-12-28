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

function form(): HTMLElement {
  // A label, with an optional line under it, and its control on the right.
  const row = (label: string, input: HTMLElement, hint = "") =>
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
      const n = Math.min(max, Math.max(min, Math.round(Number(el.value)) || fallback));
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

  const file = h("p", { class: "settings-file" });
  call<string>("settings.path").then((p) => (file.textContent = p), () => {});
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
      row("Start in Neovim", check("neovim", false), "Open files in Neovim instead of the built-in editor"),
    ),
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
}
