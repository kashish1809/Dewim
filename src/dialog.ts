// Questions to the user. Tauri's dialog plugin replaces window.confirm with an
// async version whose result is always truthy, so Dewim uses its own.

import { h } from "./types";

/** After a dialog: the focus goes back, unless it's somewhere by now. "close" comes a moment later, when the user may be typing in the palette. */
export function giveBack(before: HTMLElement | null) {
  if (!document.activeElement || document.activeElement === document.body) before?.focus();
}

/** Each answer is a value and its button; the last one is the main one. Resolves to "" when cancelled. */
function show(message: string, body: HTMLElement | null, answers: [value: string, text: string][], cancel = "Cancel"): Promise<string> {
  return new Promise((resolve) => {
    const before = document.activeElement as HTMLElement | null;
    const main = answers.length - 1;
    const dialog = h(
      "dialog",
      { class: "ask", "aria-label": message },
      h("form", { method: "dialog" },
        h("p", {}, message),
        body,
        h("footer", {},
          h("button", { type: "button", class: "flat", onclick: () => dialog.close("") }, cancel),
          ...answers.map(([value, text], i) => h("button", { class: i === main ? "primary" : "", value }, text)))),
    );
    // Keep shortcuts and editor keys out of the dialog.
    dialog.addEventListener("keydown", (e) => {
      e.stopPropagation();
      if (e.key === "Enter" && e.ctrlKey) dialog.querySelector<HTMLElement>("button.primary")!.click();
    });
    dialog.onclose = () => {
      dialog.remove();
      giveBack(before);
      resolve(dialog.returnValue);
    };
    document.body.append(dialog);
    dialog.showModal();
    dialog.querySelector<HTMLElement>("input:not([type=radio]), input:checked, textarea, select, button.primary")!.focus();
  });
}

/** Ask a yes/no question. */
export const ask = async (message: string, okLabel = "OK") => (await show(message, null, [["ok", okLabel]])) === "ok";

/** Ask which of several answers it is; "" when the question is put off with `later`. */
export const askWhich = (message: string, answers: [value: string, text: string][], later: string) => show(message, null, answers, later);

/** Ask with fields of your own; null when cancelled. Ctrl+Enter answers too, for fields with several lines. */
export const askForm = async <T>(message: string, fields: HTMLElement, okLabel: string, result: () => T): Promise<T | null> =>
  (await show(message, fields, [["ok", okLabel]])) === "ok" ? result() : null;

/** A field for askForm, with its name above and a hint below. */
export const field = (name: string, input: HTMLElement, hint = "") =>
  h("label", { class: "ask-field" }, h("span", {}, name), input, hint ? h("small", {}, hint) : null);

/**
 * Ask for a line of text; null when cancelled. `check` says what is wrong with the text, or "",
 * and while someone is `typing` only what can't get right any more, which shows at once.
 */
export async function askText(message: string, initial = "", okLabel = "OK", check?: (text: string, typing?: boolean) => string): Promise<string | null> {
  const input = h("input", { value: initial });
  if (check) {
    input.oninput = () => {
      const text = input.value.trim();
      input.setCustomValidity(check(text));
      if (check(text, true)) input.reportValidity();
    };
  }
  input.select();
  return (await show(message, input, [["ok", okLabel]])) === "ok" ? input.value.trim() : null;
}
