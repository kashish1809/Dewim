// The Markdown preview. Rendering lives in markdown-render.ts, which loads with
// the first preview or notebook, as its libraries are big.

import "./markdown.css";
import type * as Render from "./markdown-render";
import { onResults, resultsFor } from "./results";
import { h, type App } from "./types";

let app: App | null = null;
let loading: Promise<typeof Render> | undefined;

export function loadRenderer(): Promise<typeof Render> {
  return (loading ??= import("./markdown-render").then((mod) => {
    if (app) mod.useApp(app);
    return mod;
  }));
}

const isMarkdown = (path: string | null): path is string => !!path && /\.(md|markdown|mdown|mkd)$/i.test(path);
const dirname = (path: string) => path.replace(/[\\/][^\\/]*$/, "") || "/";

// ---------- Preview ----------

export function init(a: App): void {
  app = a;
  const pane = h("div", { class: "markdown-preview", tabIndex: 0 });
  let open = false;
  let shown: string | null = null;
  let timer = 0;
  let render: typeof Render | null = null;

  let updates = 0;

  const update = async () => {
    const mine = ++updates;
    const path = a.activePath();
    const text = a.activeText();
    if (!open || !render || !isMarkdown(path) || text === null) return;
    const results = text.includes("{{") ? await resultsFor(a, path).catch(() => null) : null;
    if (mine !== updates || !open) return;
    const top = path === shown ? pane.scrollTop : 0;
    pane.replaceChildren(render.renderMarkdown(text, dirname(path), results));
    pane.scrollTop = top;
    shown = path;
  };
  const later = () => {
    clearTimeout(timer);
    timer = window.setTimeout(update, 150);
  };

  a.addCommand({
    id: "markdown.preview",
    title: "Markdown: toggle preview",
    keys: "Ctrl+Shift+V",
    async run() {
      if (open) return a.setPreview("Preview", null);
      if (!isMarkdown(a.activePath())) return a.toast("Open a Markdown file to preview it.");
      render = await loadRenderer();
      render.clearImages();
      a.setPreview("Preview", pane, () => { open = false; });
      open = true;
      shown = null;
      await update();
    },
  });
  onResults(() => {
    if (!open) return;
    render?.clearImages();
    later();
  });
  a.on("change", later);
  a.on("active", later);
}
