// What runs in a plugin's worker before the plugin does: it takes everything out of the
// worker that reaches the network, storage, other workers or the page, and puts `dewim`
// in. The host (plugin-host.ts) still checks all that comes from here, because the
// plugin's own code can change anything in this worker, except what is no longer there.

/** Used as text, so it can't refer to anything outside itself. */
function runtime(this: any, info: { id: string; keep: string[] }) {
  const G = this;

  // ---------- Nothing leads out ----------

  // The plugin is in the same script, so its function declarations are already in place
  // and may carry any global's name. Until this part is done, use only what literals
  // lead to, and call nothing by its global name: that would run the plugin's code early.
  const O = ({} as any).constructor;
  const source = (() => {}).toString;
  const builtIn = /\[native code\]\s*\}\s*$/;
  const { postMessage, addEventListener, setTimeout, setInterval } = G;
  for (let from = G; from && from !== O.prototype; from = O.getPrototypeOf(from)) {
    for (const key of [...O.getOwnPropertyNames(from), ...O.getOwnPropertySymbols(from)]) {
      if (info.keep.includes(key)) continue;
      const own = O.getOwnPropertyDescriptor(from, key);
      if (own.configurable) {
        delete from[key];
        continue;
      }
      const value = own.get ?? own.set ?? own.value;
      // The plugin's own functions and variables can stay, and so can plain numbers.
      const mine = from === G && typeof value === "function" && !builtIn.test(source.call(value));
      if (!mine && (typeof value === "function" || typeof value === "object")) throw `Plugins can't run here: ${typeof key === "symbol" ? "something" : key} can't be taken away.`;
    }
  }
  // The security policy forbids making code from text as well.
  const noCode = () => {
    throw "A plugin can't make code from text.";
  };
  for (const f of [function () {}, async function () {}, function* () {}, async function* () {}]) {
    O.defineProperty(O.getPrototypeOf(f), "constructor", { value: noCode, writable: false, configurable: false });
  }

  // ---------- Messages ----------

  // From here on the plugin could at worst confuse itself.
  const set = (name: string, value: unknown) => O.defineProperty(G, name, { value, writable: true, configurable: true, enumerable: true });
  const timer = (start: any) => (run: unknown, ms?: number, ...args: unknown[]) => {
    if (typeof run !== "function") throw new TypeError("A timer needs a function.");
    return start.call(G, run, ms, ...args);
  };
  set("setTimeout", timer(setTimeout));
  set("setInterval", timer(setInterval));
  delete (URL as any).createObjectURL;
  delete (URL as any).revokeObjectURL;

  const send = (message: unknown) => postMessage.call(G, JSON.stringify(message));

  const words = (value: unknown): string => {
    if (typeof value === "string") return value;
    if (value instanceof Error) return value.stack?.includes(value.message) ? value.stack : `${value.name}: ${value.message}\n${value.stack ?? ""}`;
    try {
      return JSON.stringify(value) ?? String(value);
    } catch {
      return String(value);
    }
  };
  let second = 0;
  let logged = 0;
  const log = (level: string, ...values: unknown[]) => {
    const now = Math.floor(Date.now() / 1000);
    if (now !== second) [second, logged] = [now, 0];
    if (++logged > 50) return;
    send({ log: logged === 50 ? "warn" : level, text: logged === 50 ? "More was printed at once than the log keeps." : values.map(words).join(" ").slice(0, 4000) });
  };
  set("console", Object.fromEntries([["log", "info"], ["info", "info"], ["debug", "info"], ["warn", "warn"], ["error", "error"]].map(([name, level]) => [name, (...values: unknown[]) => log(level, ...values)])));

  let next = 0;
  let underWay = 0;
  const queue: (() => void)[] = [];
  const waiting = new Map<number, { done(value: unknown): void; failed(err: Error): void }>();
  const call = (name: string, ...args: unknown[]) =>
    new Promise<any>((done, failed) => {
      const start = () => {
        underWay++;
        const id = ++next;
        waiting.set(id, { done, failed });
        try {
          send({ call: name, id, args });
        } catch (err) {
          waiting.delete(id);
          underWay--;
          failed(err as Error);
        }
      };
      if (underWay < 32) start();
      else queue.push(start);
    });

  /** What the host can run: "command:<id>", "complete:<n>", "format:<n>" or "press:<n>". */
  const handlers = new Map<string, (...args: any[]) => unknown>();
  const events = new Map<string, ((data: any) => unknown)[]>();
  let made = 0;
  const handler = (kind: string, run: unknown) => {
    if (typeof run !== "function") throw new TypeError("This needs a function.");
    const key = `${kind}:${++made}`;
    handlers.set(key, run as () => unknown);
    return key;
  };

  addEventListener.call(G, "message", async ({ data }: MessageEvent<string>) => {
    const m = JSON.parse(data);
    if (m.ping) send({ pong: m.ping });
    else if (m.event) {
      for (const run of events.get(m.event) ?? []) {
        (async () => run(m.data))().catch((err) => log("error", err));
      }
    } else if (m.run) {
      try {
        const run = handlers.get(m.run);
        if (!run) throw new Error(m.run.startsWith("press:") ? "This button is out of date." : `Nothing is registered for ${m.run}.`);
        send({ answer: m.id, value: (await run(...m.args)) ?? null });
      } catch (err) {
        log("error", err);
        send({ answer: m.id, error: err instanceof Error ? err.message : String(err) });
      }
    } else {
      const { done, failed } = waiting.get(m.answer)!;
      waiting.delete(m.answer);
      underWay--;
      queue.shift()?.();
      if ("error" in m) failed(new Error(m.error));
      else done(m.value);
    }
  });
  addEventListener.call(G, "unhandledrejection", (e: PromiseRejectionEvent) => log("error", e.reason));

  // ---------- dewim ----------

  /** Panel data can't hold functions, so each becomes a number that the host gives back. Those of older content are forgotten. */
  const content = (elements: unknown) => {
    for (const key of handlers.keys()) if (key.startsWith("press:")) handlers.delete(key);
    return JSON.parse(JSON.stringify(elements ?? [], (_, value) => (typeof value === "function" ? handler("press", value) : value)));
  };
  const several = (names: string[], prefix: string) => Object.fromEntries(names.map((name) => [name, (...args: unknown[]) => call(`${prefix}.${name}`, ...args)]));
  const dewim = {
    version: 1,
    id: info.id,
    folder: () => call("folder"),
    on(event: string, run: () => unknown) {
      if (typeof run !== "function") throw new TypeError("dewim.on needs a function.");
      if (!events.has(event)) call("on", event).catch((err) => log("error", err));
      events.set(event, [...(events.get(event) ?? []), run]);
    },
    commands: {
      register(command: { id: string }, run: () => unknown) {
        if (typeof run !== "function") throw new TypeError("A command needs a function.");
        handlers.set(`command:${command.id}`, run);
        return call("commands.register", command);
      },
    },
    editor: several(["document", "selection", "setText", "setSelection", "insert", "highlight", "problems"], "editor"),
    status: several(["set"], "status"),
    ui: several(["notify", "ask", "askText", "pick"], "ui"),
    panel: {
      show: (panel: { title?: string; content: unknown }) => call("panel.show", { title: panel.title, content: content(panel.content) }),
      update: (elements: unknown) => call("panel.update", content(elements)),
      close: () => call("panel.close"),
    },
    completions: { register: async (options: object, run: unknown) => call("completions.register", options, handler("complete", run)) },
    formatters: { register: async (options: object, run: unknown) => call("formatters.register", options, handler("format", run)) },
    settings: several(["get"], "settings"),
    storage: several(["get", "set", "delete", "keys"], "storage"),
    files: several(["list", "read", "write", "open"], "files"),
    run: (...args: unknown[]) => call("run", ...args),
    fetch: (url: unknown, options?: unknown) => call("fetch", String(url), options),
    clipboard: several(["read", "write"], "clipboard"),
  };
  for (const part of Object.values(dewim)) if (typeof part === "object") Object.freeze(part);
  O.defineProperty(G, "dewim", { value: Object.freeze(dewim), enumerable: true });
}

/** The language itself, and what computes but reaches nothing. Everything else goes, whatever the browser adds. */
const KEEP = `Object Array Map Set WeakMap WeakSet WeakRef FinalizationRegistry String Number Boolean Symbol BigInt Math Date JSON RegExp
Promise Proxy Reflect Iterator Intl Temporal ArrayBuffer DataView Int8Array Uint8Array Uint8ClampedArray Int16Array Uint16Array Int32Array
Uint32Array BigInt64Array BigUint64Array Float16Array Float32Array Float64Array Error AggregateError EvalError RangeError ReferenceError
SyntaxError TypeError URIError SuppressedError parseInt parseFloat isNaN isFinite encodeURI encodeURIComponent decodeURI decodeURIComponent
escape unescape Infinity NaN undefined globalThis self setTimeout clearTimeout setInterval clearInterval queueMicrotask structuredClone
atob btoa TextEncoder TextDecoder URL URLSearchParams crypto console`.split(/\s+/);

/**
 * import() is part of the language and can't be taken away. The policy lets it load nothing but
 * Dewim's own scripts; a plugin has no use for those. The word can't be written in any other way.
 */
const IMPORT = /\bimport\s*(?:\(|\/\/|\/\*|<!--|-->|\.\s*(?:defer|source|\/\/|\/\*|<!--|-->))/;

/** The script for a plugin's worker, and how many lines come before the plugin's own. */
export function workerScript(id: string, code: string): { script: string; before: number } {
  if (IMPORT.test(code)) throw new Error("A plugin can't use import(). It has to be one file.");
  const start = `(function () { "use strict"; return ${runtime} })().call(this, ${JSON.stringify({ id, keep: KEEP })});\n`;
  return { script: `${start}${code}\n`, before: start.split("\n").length - 1 };
}
