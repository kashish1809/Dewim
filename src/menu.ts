// Right-click menus.

import { h } from "./types";

/** Label, the keys shown beside it, and what it does. */
export type MenuItem = [string, string, () => unknown];

/** Show a menu at a place on screen. `back` returns the focus, before an item runs too. */
export function showMenu(items: MenuItem[], x: number, y: number, name: string, back: () => void): void {
  const close = () => {
    box.remove();
    window.removeEventListener("pointerdown", outside, true);
    window.removeEventListener("blur", close);
  };
  const outside = (e: Event) => box.contains(e.target as Node) || close();
  const leave = () => {
    close();
    back();
  };
  const buttons = items.map(([label, keys, act]) =>
    h("button", { role: "menuitem", tabIndex: -1, onclick: () => (leave(), act()) }, label, keys ? h("span", { class: "keys" }, keys) : null));
  const box = h("div", { class: "menu", role: "menu", "aria-label": name }, ...buttons);
  box.oncontextmenu = (e) => e.preventDefault();
  box.onkeydown = (e) => {
    e.stopPropagation();
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: -1 }[e.key];
    if (to !== undefined) buttons.at(to % buttons.length)!.focus();
    else if (e.key === "Escape" || e.key === "Tab") leave();
    else return;
    e.preventDefault();
  };
  document.querySelector(".menu")?.remove();
  document.body.append(box);
  box.style.left = `${Math.max(0, Math.min(x, innerWidth - box.offsetWidth - 4))}px`;
  box.style.top = `${Math.max(0, Math.min(y, innerHeight - box.offsetHeight - 4))}px`;
  window.addEventListener("pointerdown", outside, true);
  window.addEventListener("blur", close);
  buttons[0].focus();
}
