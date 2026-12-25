// Office documents: a read-only PDF view made by LibreOffice. Editing happens
// in the ONLYOFFICE desktop app, and the view follows the file when it's saved.

import "./office.css";
import { call } from "./api";
import { onlyofficeButton } from "./onlyoffice";
import { createPdfView } from "./pdf";
import { h, type App, type View } from "./types";
import { whenChanged } from "./watch";

const OFFICE = /\.(docx|xlsx|pptx|odt|ods|odp|doc|xls|ppt|rtf)$/i;
const baseName = (path: string) => path.slice(path.lastIndexOf("/") + 1);
const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

export function init(app: App): void {
  app.addViewer((path) => OFFICE.test(path), (path) => createOfficeView(path));

  // CSV files open as text; this shows one as a sheet, on request only.
  app.addCommand({
    id: "office.csv",
    title: "Office: open this CSV as a spreadsheet",
    run: async () => {
      const path = app.activePath();
      if (!path || !/\.csv$/i.test(path)) return app.toast("Open a CSV file first.");
      const view = await createOfficeView(path);
      app.setPreview(baseName(path), view.el, () => view.dispose?.());
    },
  });
}

async function createOfficeView(path: string): Promise<View> {
  const text = h("span", { class: "office-text", role: "status" }, "Read-only view");
  const bar = h("div", { class: "bar office-bar" }, text, h("span", {}, onlyofficeButton(() => path, "Open in ONLYOFFICE")));
  const body = h("div", { class: "office-body" }, h("div", { class: "office-note" }, "Preparing a preview…"));
  const el = h("div", { class: "office" }, bar, body);

  let pdf: View | null = null;
  let closed = false;
  let shown: number | null = null;
  const mtime = () => call<number | null>("files.mtime", { path }).catch(() => null);

  const view: View = {
    el,
    kind: "Office (read-only)",
    focus: () => pdf?.focus?.(),
    dispose: () => {
      closed = true;
      unwatch();
      pdf?.dispose?.();
      el.remove();
    },
  };

  async function show() {
    shown = await mtime();
    try {
      const out = await call<{ pdf: string }>("office.preview", { path });
      const made = await createPdfView(out.pdf);
      if (closed) return made.dispose?.();
      pdf?.dispose?.();
      pdf = made;
      body.replaceChildren(made.el);
    } catch (err) {
      if (!closed) body.replaceChildren(h("div", { class: "office-note" }, message(err)));
    }
  }

  // Saved in ONLYOFFICE or elsewhere: show the new version.
  const unwatch = whenChanged(path, async () => {
    const now = await mtime();
    if (!closed && now !== null && now !== shown) await show();
  });

  void show();
  return view;
}
