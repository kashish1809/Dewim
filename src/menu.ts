// A small menu at a point on the page, such as for a right-click.

import { h } from "./types";

/** What an entry says, its keys if it has any, and what it does. */
export type MenuItem = [label: string, keys: string, act: () => unknown];

/** Show a menu. `back` puts the focus where it was before an entry acts, so that dialogs return it there. */
export function showMenu(label: string, items: MenuItem[], x: number, y: number, back: () => void) {
  const close = () => {
    box.remove();
    window.removeEventListener("pointerdown", outside, true);
    window.removeEventListener("blur", close);
  };
  const outside = (e: Event) => box.contains(e.target as Node) || close();
  const end = () => {
    close();
    back();
  };
  const buttons = items.map(([text, keys, act]) =>
    h("button", { role: "menuitem", tabIndex: -1, onclick: () => (end(), act()) }, text, keys ? h("span", { class: "keys" }, keys) : null));
  const box = h("div", { class: "files-menu", role: "menu", "aria-label": label }, ...buttons);
  box.oncontextmenu = (e) => e.preventDefault();
  box.onkeydown = (e) => {
    e.stopPropagation();
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: -1 }[e.key];
    if (to !== undefined) buttons.at(to % buttons.length)!.focus();
    else if (e.key === "Escape" || e.key === "Tab") end();
    else return;
    e.preventDefault();
  };
  document.querySelector(".files-menu")?.remove();
  document.body.append(box);
  box.style.left = `${Math.max(0, Math.min(x, innerWidth - box.offsetWidth - 4))}px`;
  box.style.top = `${Math.max(0, Math.min(y, innerHeight - box.offsetHeight - 4))}px`;
  window.addEventListener("pointerdown", outside, true);
  window.addEventListener("blur", close);
  buttons[0].focus();
}
