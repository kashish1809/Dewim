// Crash recovery: keeps a copy of unsaved text while you type, and brings it
// back when Dewim or the computer stopped before it was saved.

import { call } from "./api";
import { askWhich } from "./dialog";
import { basename, same } from "./paths";
import { shownPath } from "./remote";
import type { App } from "./types";

const PAUSE = 1000;
/** Longer texts would make typing stutter, so they are left out. */
const MAX_LENGTH = 10_000_000;

interface Backup {
  id: string;
  timer?: number;
  /** One request after the other, so a late backup can't come back after its removal. */
  work: Promise<void>;
  /** Milliseconds between backups: longer for big files. */
  pause: number;
  tooBig?: boolean;
}

interface Found {
  /** `state`: whether the file on disk is still the "same" as when it was opened, "changed" or "gone". */
  files: { id: string; path: string; kind: string; text: string; state: "same" | "changed" | "gone" }[];
  /** Backups that can't be read, and where they are kept. */
  damaged: string[];
  /** Folders with unsaved work of their own. */
  elsewhere: string[];
}

let app: App;
const backups = new Map<string, Backup>();
/** Every id this page has made or been given. */
const known = new Set<string>();
const told = new Set<string>();
/** Backups that failed are reported once, until one works again. */
let failing = false;

const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** Names this page. It stays the same when the page reloads. */
const session = (() => {
  try {
    return (sessionStorage.recovery ??= crypto.randomUUID()) as string;
  } catch {
    return crypto.randomUUID();
  }
})();

const remove = (id: string) => call("recovery.remove", { session, id });

function track(path: string, id: string = crypto.randomUUID()): Backup {
  const backup = { id, work: Promise.resolve(), pause: PAUSE };
  known.add(id);
  backups.set(path, backup);
  return backup;
}

/** The file changed: back it up a moment later, or drop its backup when nothing is unsaved. */
function changed(path: string) {
  const backup = backups.get(path) ?? track(path);
  if (backup.tooBig) return;
  backup.timer ??= window.setTimeout(() => {
    backup.timer = undefined;
    const file = app.openFiles().find((f) => f.path === path);
    if (!file?.dirty) return void drop(path);
    const text = file.text();
    if (text.length > MAX_LENGTH) {
      backup.tooBig = true;
      return app.toast(`${basename(path)} is too big for crash recovery. Save it often.`);
    }
    const { kind } = file;
    const mtime = file.mtime();
    backup.work = backup.work.then(async () => {
      const start = performance.now();
      try {
        await call("recovery.write", { session, id: backup.id, path, kind, mtime, text });
        failing = false;
      } catch (err) {
        if (!failing) app.toast(`Unsaved changes can't be kept for after a crash: ${message(err)}`, "error");
        failing = true;
      }
      backup.pause = Math.max(PAUSE, 20 * (performance.now() - start));
    });
  }, backup.pause);
}

function drop(path: string): Promise<void> {
  const backup = backups.get(path);
  if (!backup) return Promise.resolve();
  clearTimeout(backup.timer);
  backups.delete(path);
  // One that stays behind only brings back what was thrown away.
  return backup.work.then(() => remove(backup.id)).catch(() => {});
}

/** The user chose to quit without saving. */
export async function discardAll(): Promise<void> {
  await Promise.all([...backups.keys()].map(drop));
}

/** Dewim goes on after all, such as when an update couldn't be installed: keep what is unsaved again. */
export const keepAgain = () => app.openFiles().filter((f) => f.dirty).forEach((f) => changed(f.path));

let running: Promise<void> = Promise.resolve();

/** Bring back unsaved work that belongs to the open folder. One call at a time, as it may ask something. */
export function recover(): Promise<void> {
  return (running = running.then(find).catch((err) => app.toast(`Couldn't look for unsaved work: ${message(err)}`, "error")));
}

async function find() {
  const found = await call<Found>("recovery.find", { session, root: app.root(), known: [...known] });
  found.files = found.files.filter((f) => !known.has(f.id)); // made here while the backend was looking
  found.files.forEach((f) => known.add(f.id));
  const back: string[] = [];
  for (const f of found.files) {
    try {
      if (await bringBack(f)) back.push(basename(f.path));
    } catch (err) {
      app.toast(`Couldn't bring back your unsaved changes in ${basename(f.path)}: ${message(err)} Dewim keeps them and tries again at the next start.`, "error");
    }
  }
  if (back.length) {
    const more = back.length > 4 ? ` and ${back.length - 3} more` : "";
    app.toast(`Brought back unsaved changes in ${back.slice(0, more ? 3 : 4).join(", ")}${more}. Save them to keep them.`);
  }
  for (const path of found.damaged) app.toast(`A backup of unsaved work is damaged. It is kept in ${path}`, "error");
  for (const folder of found.elsewhere) {
    if (told.has(folder)) continue;
    told.add(folder);
    app.toast(`There is unsaved work from ${shownPath(folder)}. Open that folder to bring it back.`);
  }
}

/** True when the text is back in an unsaved tab. */
async function bringBack({ id, path, kind, text, state }: Found["files"][number]): Promise<boolean> {
  const open = app.openFiles().find((f) => same(f.path, path) && f.dirty);
  if (open?.text() === text) return remove(id).then(() => false);
  if (open || state === "changed") {
    const [why, disk, mine] = open
      ? [`${basename(path)} has unsaved changes here, and other unsaved text from before Dewim stopped.`, "This one", "Earlier one"]
      : [`${basename(path)} changed on disk after your last unsaved edits.`, "File on disk", "My text"];
    const answer = await askWhich(`${why} Which one do you want to keep? Keeping both puts the unsaved text from before in a file beside it.`,
      [["disk", disk], ["mine", mine], ["both", "Both"]], "Decide later");
    if (!answer) return false;
    if (answer === "both") {
      const copy = await call<string>("recovery.copy", { path, text });
      await remove(id);
      await app.openFile(path);
      await app.openFile(copy);
      window.dispatchEvent(new Event("files-changed"));
      return false;
    }
    if (answer === "disk") return remove(id).then(() => false);
  }
  // From here on the tab looks after this backup, unless it already has one.
  const mine = backups.has(path) ? null : track(path, id);
  try {
    await app.openUnsaved(path, text, kind);
  } catch (err) {
    if (mine) backups.delete(path);
    throw err;
  }
  if (!mine) await remove(id);
  return true;
}

export function init(a: App): void {
  app = a;
  app.on("edit", changed);
  app.on("save", (path) => {
    if (!path || !backups.has(path)) return;
    // More may have been typed while it was saving.
    if (app.openFiles().some((f) => f.path === path && f.dirty)) changed(path);
    else void drop(path);
  });
  app.on("close", drop);
}
