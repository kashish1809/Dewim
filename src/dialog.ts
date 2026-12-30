// Questions to the user. Tauri's dialog plugin replaces window.confirm with an
// async version whose result is always truthy, so Dewim uses its own.

import { h } from "./types";

function show<T>(message: string, body: HTMLElement | null, okLabel: string, result: () => T, cancelled: T): Promise<T> {
  return new Promise((resolve) => {
    const before = document.activeElement as HTMLElement | null;
    const dialog = h(
      "dialog",
      { class: "ask", "aria-label": message },
      h("form", { method: "dialog" },
        h("p", {}, message),
        body,
        h("footer", {},
          h("button", { type: "button", class: "flat", onclick: () => dialog.close("") }, "Cancel"),
          h("button", { class: "primary", value: "ok" }, okLabel))),
    );
    // Keep shortcuts and editor keys out of the dialog.
    dialog.addEventListener("keydown", (e) => e.stopPropagation());
    dialog.onclose = () => {
      dialog.remove();
      before?.focus();
      resolve(dialog.returnValue === "ok" ? result() : cancelled);
    };
    document.body.append(dialog);
    dialog.showModal();
    const first = body?.matches("input") ? body : body?.querySelector<HTMLElement>("input");
    (first ?? dialog.querySelector<HTMLElement>("button[value=ok]")!).focus();
  });
}

/** Ask a yes/no question. */
export const ask = (message: string, okLabel = "OK") => show(message, null, okLabel, () => true, false);

/** Ask for a line of text; null when cancelled. */
export function askText(message: string, initial = "", okLabel = "OK"): Promise<string | null> {
  const input = h("input", { value: initial });
  input.select();
  return show<string | null>(message, input, okLabel, () => input.value.trim(), null);
}

/** Ask for several things at once; `body` holds the fields. Null when cancelled. */
export const askForm = <T>(title: string, body: HTMLElement, okLabel: string, read: () => T) => show<T | null>(title, body, okLabel, read, null);

/** A field for askForm, with its name above and a hint below. */
export const field = (name: string, input: HTMLElement, hint = "") =>
  h("label", { class: "ask-field" }, h("span", {}, name), input, hint ? h("small", {}, hint) : null);
