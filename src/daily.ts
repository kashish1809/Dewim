// Daily notes and new notes from templates, with their settings.

import { call } from "./api";
import { askText } from "./dialog";
import { pick } from "./palette";
import { settingsSections } from "./settings";
import type { App } from "./types";

const dirname = (path: string) => path.replace(/[\\/][^\\/]*$/, "") || "/";
const trimSlash = (path: string) => path.replace(/\/+$/, "");

/** The folder a new note goes in: the active note's, when it is inside the open folder. */
function folderFor(app: App, root: string): string {
  const active = app.activePath();
  const base = trimSlash(root);
  return active && active.startsWith(`${base}/`) ? dirname(active) : base;
}

export function init(app: App): void {
  const needRoot = (): string | null => {
    const root = app.root();
    if (!root) app.toast("Open a folder first");
    return root;
  };

  const daily = async (offset: number) => {
    const root = needRoot();
    if (!root) return;
    try {
      const { path } = await call<{ path: string; created: boolean }>("notes.daily", { root, offset });
      await app.openFile(path);
    } catch (err) {
      app.toast((err as Error).message, "error");
    }
  };

  const fromTemplate = async (root: string, template: string) => {
    const title = (await askText("Note title", "", "Create"))?.trim();
    if (!title) return;
    if (/[\\/]/.test(title)) return app.toast("A title can't contain a slash.", "error");
    const path = `${folderFor(app, root)}/${title.replace(/\.md$/i, "")}.md`;
    try {
      const text = await call<string>("notes.apply_template", { root, template, title });
      await call("files.create_file", { path });
      await call("files.write", { path, text });
      await app.openFile(path);
    } catch (err) {
      app.toast((err as Error).message, "error");
    }
  };

  app.addCommand({ id: "notes.today", title: "Open today's note", keys: "Ctrl+Alt+D", run: () => daily(0) });
  app.addCommand({ id: "notes.yesterday", title: "Open yesterday's note", run: () => daily(-1) });
  app.addCommand({ id: "notes.tomorrow", title: "Open tomorrow's note", run: () => daily(1) });
  app.addCommand({
    id: "notes.from_template",
    title: "New note from a template…",
    run() {
      const root = needRoot();
      if (!root) return;
      pick("Pick a template", "No templates in the templates folder",
        call<{ name: string; path: string }[]>("notes.templates", { root }).then((list) =>
          list.map((t) => ({ label: t.name, run: () => fromTemplate(root, t.path) }))).catch((err) => {
          app.toast((err as Error).message, "error");
          return [];
        }));
    },
  });

  settingsSections.push((rows) => [
    rows.group("Notes",
      rows.row("Daily notes folder", rows.text("notesDailyFolder", "Daily", "Daily")),
      rows.row("Daily note name", rows.text("notesDailyFormat", "YYYY-MM-DD", "YYYY-MM-DD")),
      rows.row("Templates folder", rows.text("notesTemplatesFolder", "Templates", "Templates")),
      rows.row("Attachments folder", rows.text("notesAttachments", "attachments", "attachments")),
    ),
  ]);
}
