// Questions to the user. Tauri's dialog plugin replaces window.confirm with an
// async version whose result is always truthy, so Dewim uses its own.

import { h } from "./types";

/** Ask with fields of your own in `body`. */
export function askWith<T>(message: string, body: HTMLElement | null, okLabel: string, result: () => T, cancelled: T): Promise<T> {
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
    const field = body?.matches("input") ? body : body?.querySelector<HTMLElement>("input, button");
    (field ?? dialog.querySelector<HTMLElement>("button[value=ok]")!).focus();
  });
}

/** Ask a yes/no question. */
export const ask = (message: string, okLabel = "OK") => askWith(message, null, okLabel, () => true, false);

/** Ask for a line of text; null when cancelled. */
export function askText(message: string, initial = "", okLabel = "OK"): Promise<string | null> {
  const input = h("input", { value: initial });
  input.select();
  return askWith<string | null>(message, input, okLabel, () => input.value.trim(), null);
}
