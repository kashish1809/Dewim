// Processor and memory use in the status bar, with a card for the details.

import "./system.css";
import { call } from "./api";
import { remoteOf } from "./remote";
import { size } from "./run";
import { getSetting, onSetting } from "./settings";
import { h, type App } from "./types";

interface Usage {
  cpu: number;
  cores: number;
  memory: number;
  memory_total: number;
  disk?: number;
  disk_total?: number;
  parts?: { name: string; cpu: number; memory: number; count: number }[];
}

const EVERY = 2000;

/** A thin bar; turns amber and then red when nearly full. */
function bar(share: number): HTMLElement {
  const fill = h("i", { style: `width: ${Math.min(100, Math.max(0, share))}%` });
  return h("span", { class: `meter${share >= 95 ? " full" : share >= 80 ? " high" : ""}` }, fill);
}

const share = (part = 0, all = 0) => (all ? (part * 100) / all : 0);

export function init(app: App): void {
  let card: HTMLElement | null = null;
  let timer = 0;
  let asking = false;
  let shown = "";

  const button = h("button", { id: "status-system", title: "Processor and memory use of this computer", "aria-haspopup": "dialog", "aria-expanded": "false", onclick: () => (card ? close() : open()) });
  document.getElementById("status")!.append(button);

  function draw(u: Usage) {
    // Drawing costs more than looking, so the bar is only drawn again when what it shows changes.
    const now = `${Math.round(u.cpu)} ${Math.round(share(u.memory, u.memory_total))} ${size(u.memory)}`;
    if (now !== shown) {
      shown = now;
      button.replaceChildren(
        h("span", {}, "CPU"), bar(u.cpu), h("b", {}, `${Math.round(u.cpu)}%`),
        h("span", {}, "Memory"), bar(share(u.memory, u.memory_total)), h("b", {}, size(u.memory)),
      );
    }
    if (!card || !u.parts) return;
    const stat = (name: string, value: string, of: string, part: number) =>
      h("div", { class: "system-stat" }, h("span", {}, name), h("p", {}, h("b", {}, value), ` ${of}`), bar(part));
    const top = u.parts.slice(0, 8);
    const sum = (key: "cpu" | "memory") => u.parts!.reduce((n, p) => n + p[key], 0);
    const row = (name: string, cpu: number, memory: number) =>
      h("tr", {}, h("td", {}, name), h("td", {}, `${cpu.toFixed(cpu < 10 ? 1 : 0)}%`), h("td", {}, size(memory)));
    card.replaceChildren(
      h("div", { class: "system-stats" },
        stat("CPU", `${Math.round(u.cpu)}%`, `of ${u.cores} ${u.cores === 1 ? "core" : "cores"}`, u.cpu),
        stat("Memory", size(u.memory), `of ${size(u.memory_total)}`, share(u.memory, u.memory_total)),
        u.disk_total ? stat("Disk", size(u.disk ?? 0), `of ${size(u.disk_total)}`, share(u.disk, u.disk_total)) : null),
      h("table", {},
        h("thead", {}, h("tr", {}, h("th", {}, "Dewim and what it runs"), h("th", {}, "CPU"), h("th", {}, "Memory"))),
        h("tbody", {}, ...top.map((p) => row(p.count > 1 ? `${p.name} (${p.count})` : p.name, p.cpu, p.memory))),
        h("tfoot", {}, row("Together", sum("cpu"), sum("memory")))),
    );
  }

  async function update() {
    clearTimeout(timer);
    const on = getSetting("meters", true);
    button.hidden = !on;
    if (!on) return close();
    // Nobody looks at a hidden window, so it shouldn't cost anything. While another
    // window has the focus, the meters wait, after a first look.
    const away = document.hidden || (shown !== "" && !document.hasFocus() && !card);
    if (away) return;
    if (!asking) {
      asking = true;
      try {
        draw(await call<Usage>("system.usage", { path: remoteOf(app.root()) ? "/" : app.root() ?? "/", detail: card !== null }));
      } catch {
        button.hidden = true; // this system can't tell
        return;
      } finally {
        asking = false;
      }
    }
    timer = window.setTimeout(update, EVERY);
  }

  const outside = (e: Event) => card?.contains(e.target as Node) || button.contains(e.target as Node) || close();
  const escape = (e: KeyboardEvent) => {
    if (e.key !== "Escape") return;
    close();
    button.focus();
  };

  function open() {
    card = h("div", { class: "system-card", role: "dialog", "aria-label": "Processor, memory and disk use" });
    document.body.append(card);
    button.setAttribute("aria-expanded", "true");
    window.addEventListener("pointerdown", outside, true);
    window.addEventListener("keydown", escape, true);
    // Shares of processes need two looks, so take the second one soon.
    update().then(() => setTimeout(update, 500));
  }

  function close() {
    card?.remove();
    card = null;
    button.setAttribute("aria-expanded", "false");
    window.removeEventListener("pointerdown", outside, true);
    window.removeEventListener("keydown", escape, true);
  }

  document.addEventListener("visibilitychange", () => document.hidden || update());
  window.addEventListener("focus", () => update());
  onSetting((key) => key === "meters" && update());
  app.addCommand({ id: "system.usage", title: "Show processor and memory use", run: () => card || open() });
  update();
}
