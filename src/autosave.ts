// Auto save: writes changed files by itself, after a pause in typing or when
// you leave them. It never asks anything, so it leaves a file alone when saving
// needs a decision, and says so once.

import { basename } from "./paths";
import { getSetting, onSetting } from "./settings";
import type { App, OpenFile } from "./types";

const PAUSE = 1000;

let app: App;
/** The last problem of each file, so that it isn't reported at every pause. */
const told = new Map<string, string>();

const mode = () => getSetting("autoSave", "off");

async function save(file: OpenFile) {
  try {
    await file.autoSave();
  } catch (err) {
    const why = (err as Error).message;
    if (told.get(file.path) === why) return;
    told.set(file.path, why);
    app.toast(`Auto save left ${basename(file.path)} alone: ${why}`, "error");
  }
}

const saveAll = (which: (path: string) => boolean) =>
  Promise.all(app.openFiles().filter((f) => f.dirty && which(f.path)).map(save));

/** Save now what auto save would save soon: one file, or all of them. */
export async function flush(path?: string): Promise<void> {
  if (mode() !== "off") await saveAll((p) => path === undefined || p === path);
}

export function init(a: App): void {
  app = a;
  const timers = new Map<string, number>();
  app.on("edit", (path) => {
    clearTimeout(timers.get(path));
    if (mode() !== "pause") return;
    timers.set(path, window.setTimeout(() => {
      timers.delete(path);
      void saveAll((p) => p === path);
    }, PAUSE));
  });
  app.on("save", (path) => path && told.delete(path));
  app.on("close", (path) => {
    clearTimeout(timers.get(path));
    told.delete(path);
  });
  // A moment later, so that a table cell or a dialog can finish with the focus it loses.
  const leave = (which: (path: string) => boolean) => {
    if (mode() === "leave") setTimeout(() => void saveAll(which));
  };
  app.on("active", () => leave((path) => path !== app.activePath()));
  window.addEventListener("blur", () => leave(() => true));
  onSetting((key) => {
    if (key !== "autoSave") return;
    if (mode() === "pause") void flush();
    else leave((path) => path !== app.activePath());
  });
}
