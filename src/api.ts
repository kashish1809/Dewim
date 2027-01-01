// The only link to the backend. Inside the app it goes through Tauri; in a
// normal browser it talks to core/examples/devserver.rs instead.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open, save } from "@tauri-apps/plugin-dialog";
import { askText } from "./dialog";
import { clean } from "./paths";

export const inTauri = "__TAURI_INTERNALS__" in window;

/** Run a backend command such as "git.status". Rejects with an Error. */
export async function call<T = any>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (inTauri) {
    try {
      return JSON.parse(await invoke<string>("core_call", { cmd, args: JSON.stringify(args) }));
    } catch (err) {
      throw err instanceof Error ? err : new Error(String(err));
    }
  }
  const res = await fetch("/call", {
    method: "POST",
    headers: { "X-Dewim": "1" },
    body: JSON.stringify({ cmd, args }),
  });
  const out = await res.json();
  if ("error" in out) throw new Error(out.error);
  return out.ok;
}

const handlers = new Map<string, Set<(payload: any) => void>>();
let source: EventSource | null = null;

/** Listen to a backend event. Returns a function that stops listening. */
export function on<T = any>(event: string, cb: (payload: T) => void): () => void {
  let set = handlers.get(event);
  if (!set) {
    handlers.set(event, (set = new Set()));
    if (inTauri) listen<string>(event, (e) => fire(event, JSON.parse(e.payload)));
  }
  if (!inTauri && !source) {
    source = new EventSource("/events");
    source.onmessage = (m) => fire(...(JSON.parse(m.data) as [string, unknown]));
  }
  set.add(cb);
  return () => set!.delete(cb);
}

function fire(event: string, payload: unknown) {
  handlers.get(event)?.forEach((cb) => cb(payload));
}

export async function pickFolder(): Promise<string | null> {
  if (!inTauri) return askText("Folder path:", "", "Open");
  const dir = await open({ directory: true, multiple: false });
  return typeof dir === "string" ? clean(dir) : null;
}

/** Choose where to save a file, in the desktop's own dialog. */
export const pickSave = async (path: string): Promise<string | null> => {
  const chosen = await save({ defaultPath: path });
  return chosen && clean(chosen);
};

/** Show T3 Code's page in its own window. It may not be framed, and has no access to Dewim. */
export async function openT3Window(url: string): Promise<void> {
  if (inTauri) await invoke("open_t3code", { url });
  else window.open(url);
}
