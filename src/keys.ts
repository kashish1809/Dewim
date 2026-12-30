// Shortcuts written as Dewim writes them, such as "Ctrl+Shift+P".

// By place on the keyboard, so Shift (Ctrl+Shift+1 gives "!") doesn't change the name.
const CODES: Record<string, string> = {
  Backquote: "`", Comma: ",", Period: ".", Slash: "/", Backslash: "\\", Minus: "-", Equal: "=",
  BracketLeft: "[", BracketRight: "]", Semicolon: ";", Quote: "'", Space: "Space",
};

/** Whether a pressed key can be a shortcut: it needs Ctrl or Alt, unless it's F1 to F12. */
export const canBeShortcut = (e: KeyboardEvent) => (e.ctrlKey || e.metaKey || e.altKey || /^F\d+$/.test(e.key)) && !e.getModifierState("AltGraph");

export function combo(e: KeyboardEvent): string {
  const key = /^[a-z]$/i.test(e.key) ? e.key.toUpperCase() : /^Digit\d$/.test(e.code) ? e.code[5] : CODES[e.code] ?? e.key;
  return `${e.ctrlKey || e.metaKey ? "Ctrl+" : ""}${e.altKey ? "Alt+" : ""}${e.shiftKey ? "Shift+" : ""}${key}`;
}

/** The same shortcut with its parts in Dewim's order. */
export const normal = (keys: string) => {
  const parts = keys.split("+");
  const has = (m: string) => (parts.includes(m) ? `${m}+` : "");
  return has("Ctrl") + has("Alt") + has("Shift") + parts[parts.length - 1];
};
