// Draws a plugin's panel from the data it sends. Texts are only ever texts; Markdown
// goes through the renderer that cleans what files and notebooks bring too.

import { fields, items, label } from "./plugin-host";
import { h } from "./types";

type Press = (run: string, values: Record<string, string | boolean>) => void;
type Field = HTMLInputElement | HTMLSelectElement;

const LONG = 20_000;

/** Put the elements in the panel. Throws, and leaves the panel as it is, when they aren't valid. */
export function drawPanel(panel: HTMLElement, content: unknown, press: Press) {
  const old = new Map([...panel.querySelectorAll<Field>("[data-field]")].map((el) => [el.dataset.field!, el]));
  const values = () => Object.fromEntries([...panel.querySelectorAll<Field>("[data-field]")].map((el) => [el.dataset.field!, el instanceof HTMLInputElement && el.type === "checkbox" ? el.checked : el.value]));
  const run = (key: unknown) => (typeof key === "string" && key.startsWith("press:") ? () => press(key, values()) : null);
  const shown = items(content, "The content", 1000).map((e) => draw(fields(e), run, old));
  const focused = document.activeElement as HTMLElement | null;
  const place = focused && panel.contains(focused) ? [...panel.querySelectorAll("button, input, select")].indexOf(focused) : -1;
  const top = panel.scrollTop;
  panel.replaceChildren(...shown);
  panel.scrollTop = top;
  if (place >= 0) panel.querySelectorAll<HTMLElement>("button, input, select")[place]?.focus();
}

function draw(e: Record<string, unknown>, run: (key: unknown) => (() => void) | null, old: Map<string, Field>): HTMLElement {
  switch (e.type) {
    case "heading":
      return h("h3", {}, label(e.text, "The text of a heading"));
    case "text":
      return h("p", { class: e.muted === true ? "muted" : "" }, label(e.text, "A text", LONG));
    case "markdown": {
      const source = label(e.text, "The Markdown", 200_000);
      const box = h("div", {});
      import("./markdown-render").then((m) => box.replaceChildren(m.renderMarkdown(source, false)), () => (box.textContent = source));
      return box;
    }
    case "list":
      return h("ul", {}, ...items(e.items, "A list", 5000).map(fields).map((item) => {
        const act = run(item.run);
        const parts = [h("span", {}, label(item.text, "The text of an item", 1000)), item.detail === undefined ? null : h("small", {}, label(item.detail, "detail"))];
        return h("li", {}, act ? h("button", { type: "button", class: "row", onclick: act }, ...parts) : h("div", { class: "row" }, ...parts));
      }));
    case "table": {
      const cells = (tag: "td" | "th", row: unknown) => h("tr", {}, ...items(row, "A row", 50).map((c) => h(tag, typeof c === "number" ? { class: "number" } : {}, label(c, "A cell", 1000))));
      return h("table", {}, h("thead", {}, cells("th", e.columns)), h("tbody", {}, ...items(e.rows, "The rows", 5000).map((r) => cells("td", r))));
    }
    case "button":
      return h("button", { type: "button", class: e.primary === true ? "primary" : "", onclick: run(e.run) }, label(e.text, "The text of a button", 80));
    case "input":
      return input(e, run(e.run), old);
    default:
      throw new Error(`A panel has no element of the type ${typeof e.type === "string" ? label(e.type, "type", 40) : "it was given"}.`);
  }
}

function input(e: Record<string, unknown>, act: (() => void) | null, old: Map<string, Field>): HTMLElement {
  const id = label(e.id, "The id of a field", 50);
  const name = label(e.label, "The label of a field");
  const before = old.get(id);
  let el: Field;
  if (e.kind === "checkbox") {
    el = h("input", { type: "checkbox", checked: e.value === undefined && before instanceof HTMLInputElement ? before.checked : e.value === true });
  } else {
    // What the user typed stays, unless the plugin sets something.
    const value = e.value === undefined ? before?.value ?? "" : label(e.value, "The value of a field", LONG);
    if (e.kind === "choice") {
      el = h("select", {}, ...items(e.options, "The options", 1000).map((o) => h("option", {}, label(o, "An option"))));
      if (value) el.value = value;
    } else el = h("input", { type: "text", value });
  }
  el.dataset.field = id;
  if (act) el.onchange = act;
  return h("label", { class: e.kind === "checkbox" ? "check" : "" }, el.type === "checkbox" ? el : h("span", {}, name), el.type === "checkbox" ? name : el);
}
