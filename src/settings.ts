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
  const row = (label: string, input: HTMLElement) => h("label", { class: "settings-row" }, h("span", {}, label), input);
  const text = (key: string, fallback: string, placeholder: string) => {
    const el = h("input", { type: "text", value: getSetting(key, fallback), placeholder, spellcheck: false });
    el.onchange = () => setSetting(key, el.value.trim() || fallback);
    return el;
  };
  const number = (key: string, fallback: number, min: number, max: number) => {
    const el = h("input", { type: "number", min: String(min), max: String(max), value: String(getSetting(key, fallback)) });
    el.onchange = () => {
      const n = Math.min(max, Math.max(min, Math.round(Number(el.value)) || fallback));
      el.value = String(n);
      setSetting(key, n);
    };
    return el;
  };
  const check = (key: string, fallback: boolean) => {
    const el = h("input", { type: "checkbox", checked: getSetting(key, fallback) });
    el.onchange = () => setSetting(key, el.checked);
    // It can also be changed elsewhere while this page is open.
    const stop = onSetting((k, v) => {
      if (k !== key) return;
      el.checked = v === true;
      if (!el.isConnected) stop();
    });
    return el;
  };
  const theme = h("select", {}, h("option", { value: "dark" }, "Dark"), h("option", { value: "light" }, "Light"));
  theme.value = getSetting("theme", "dark");
  theme.onchange = () => setSetting("theme", theme.value);

  const file = h("p", { class: "settings-file" });
  call<string>("settings.path").then((p) => (file.textContent = `Saved in ${p}`), () => {});
  return h("form", { class: "settings", onsubmit: (e: Event) => e.preventDefault() },
    row("Code font", text("fontFamily", "", "JetBrains Mono")),
    row("Font size", number("fontSize", 14, 6, 60)),
    row("Tab size", number("tabSize", 4, 1, 16)),
    row("Word wrap", check("wordWrap", false)),
    row("Minimap", check("minimap", true)),
    row("Theme", theme),
    row("Code colours", check("codeColors", true)),
    row("Processor and memory use in the status bar", check("meters", true)),
    row("Start in Neovim mode", check("neovim", false)),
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
      el.querySelector("input")?.focus();
    },
  });
}
