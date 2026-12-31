// Line icons from Lucide (https://lucide.dev), on a 24 by 24 grid. "|" separates shapes.
// ISC License, Copyright (c) Lucide Contributors. Parts are from Feather,
// MIT License, Copyright (c) 2013-2022 Cole Bemis.

const PATHS = {
  files: "M20 7h-3a2 2 0 0 1-2-2V2|M9 18a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h7l4 4v10a2 2 0 0 1-2 2Z|M3 7.6v12.8A1.6 1.6 0 0 0 4.6 22h9.8",
  search: "M3 11a8 8 0 1 0 16 0a8 8 0 1 0 -16 0|m21 21-4.3-4.3",
  git: "M6 3L6 15|M15 6a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M3 18a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M18 9a9 9 0 0 1-9 9",
  outline: "M21 12h-8|M21 6H8|M21 18h-8|M3 6v4c0 1.1.9 2 2 2h3|M3 10v6c0 1.1.9 2 2 2h3",
  settings: "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z|M9 12a3 3 0 1 0 6 0a3 3 0 1 0 -6 0",
  terminal: "m7 11 2-2-2-2|M11 13h4|M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z",
  agent: "M12 8V4H8|M6 8h12a2 2 0 0 1 2 2v8a2 2 0 0 1 -2 2h-12a2 2 0 0 1 -2 -2v-8a2 2 0 0 1 2 -2z|M2 14h2|M20 14h2|M15 13v2|M9 13v2",
  document: "m18 5-2.414-2.414A2 2 0 0 0 14.172 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2|M21.378 12.626a1 1 0 0 0-3.004-3.004l-4.01 4.012a2 2 0 0 0-.506.854l-.837 2.87a.5.5 0 0 0 .62.62l2.87-.837a2 2 0 0 0 .854-.506z|M8 18h1",
  chevron: "m9 18 6-6-6-6",
  folder: "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
  "folder-open": "m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2",
  file: "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z|M14 2v4a2 2 0 0 0 2 2h4",
  "file-code": "M10 12.5 8 15l2 2.5|m14 12.5 2 2.5-2 2.5|M14 2v4a2 2 0 0 0 2 2h4|M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7z",
  "file-text": "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z|M14 2v4a2 2 0 0 0 2 2h4|M10 9H8|M16 13H8|M16 17H8",
  image: "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z|M7 9a2 2 0 1 0 4 0a2 2 0 1 0 -4 0|m21 15-3.086-3.086a2 2 0 0 0-2.828 0L6 21",
  table: "M9 3H5a2 2 0 0 0-2 2v4m6-6h10a2 2 0 0 1 2 2v4M9 3v18m0 0h10a2 2 0 0 0 2-2V9M9 21H5a2 2 0 0 1-2-2V9m0 0h18",
  notebook: "M2 6h4|M2 10h4|M2 14h4|M2 18h4|M6 2h12a2 2 0 0 1 2 2v16a2 2 0 0 1 -2 2h-12a2 2 0 0 1 -2 -2v-16a2 2 0 0 1 2 -2z|M9.5 8h5|M9.5 12H16|M9.5 16H14",
  notes: "M16 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V8Z|M15 3v4a2 2 0 0 0 2 2h4",
  braces: "M8 3H7a2 2 0 0 0-2 2v5a2 2 0 0 1-2 2 2 2 0 0 1 2 2v5c0 1.1.9 2 2 2h1|M16 21h1a2 2 0 0 0 2-2v-5c0-1.1.9-2 2-2a2 2 0 0 1-2-2V5a2 2 0 0 0-2-2h-1",
  lock: "M5 11h14a2 2 0 0 1 2 2v7a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-7a2 2 0 0 1 2 -2z|M7 11V7a5 5 0 0 1 10 0v4",
  tex: "M18 7V5a1 1 0 0 0-1-1H6.5a.5.5 0 0 0-.4.8l4.5 6a2 2 0 0 1 0 2.4l-4.5 6a.5.5 0 0 0 .4.8H17a1 1 0 0 0 1-1v-2",
  database: "M3 5a9 3 0 1 0 18 0a9 3 0 1 0 -18 0|M3 5V19A9 3 0 0 0 21 19V5|M3 12A9 3 0 0 0 21 12",
  plus: "M5 12h14|M12 5v14",
  minus: "M5 12h14",
  x: "M18 6 6 18|m6 6 12 12",
  check: "M20 6 9 17l-5-5",
  refresh: "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8|M21 3v5h-5|M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16|M8 16H3v5",
  undo: "M9 14 4 9l5-5|M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11",
  redo: "m15 14 5-5-5-5|M20 9H9.5A5.5 5.5 0 0 0 4 14.5A5.5 5.5 0 0 0 9.5 20H13",
  up: "m5 12 7-7 7 7|M12 19V5",
  down: "M12 5v14|m19 12-7 7-7-7",
  play: "M6 3L20 12L6 21L6 3z",
  pause: "M15 4h3a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1h-3a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1z|M6 4h3a1 1 0 0 1 1 1v14a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V5a1 1 0 0 1 1-1z",
  bug: "m8 2 1.88 1.88|M14.12 3.88 16 2|M9 7.13v-1a3.003 3.003 0 1 1 6 0v1|M12 20c-3.3 0-6-2.7-6-6v-3a4 4 0 0 1 4-4h4a4 4 0 0 1 4 4v3c0 3.3-2.7 6-6 6|M12 20v-9|M6.53 9C4.6 8.8 3 7.1 3 5|M6 13H2|M3 21c0-2.1 1.7-3.9 3.8-4|M20.97 5c0 2.1-1.6 3.8-3.5 4|M22 13h-4|M17.2 17c2.1.1 3.8 1.9 3.8 4",
  "step-over": "M10 16a1 1 0 1 0 2 0a1 1 0 1 0 -2 0|M21 7v6h-6|M3 17a9 9 0 0 1 9-9 9 9 0 0 1 6 2.3l3 2.7",
  "step-into": "M12 2v14|m19 9-7 7-7-7|M11 21a1 1 0 1 0 2 0a1 1 0 1 0 -2 0",
  "step-out": "m5 9 7-7 7 7|M12 16V2|M11 21a1 1 0 1 0 2 0a1 1 0 1 0 -2 0",
  "play-all": "M12 12H3|M16 6H3|M12 18H3|m16 12 5 3-5 3v-6Z",
  stop: "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z",
  restart: "M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8|M3 3v5h5",
  trash: "M3 6h18|M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6|M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2|M10 11L10 17|M14 11L14 17",
  "file-plus": "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z|M14 2v4a2 2 0 0 0 2 2h4|M9 15h6|M12 18v-6",
  "folder-plus": "M12 10v6|M9 13h6|M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
  split: "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z|M12 3v18",
  server: "M4 2h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2z|M4 14h16a2 2 0 0 1 2 2v4a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-4a2 2 0 0 1 2-2z|M6 6h.01|M6 18h.01",
  shield: "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z|M9.1 9a3 3 0 0 1 5.82 1c0 2-3 3-3 3|M12 17h.01",
  "zoom-in": "M3 11a8 8 0 1 0 16 0a8 8 0 1 0 -16 0|M21 21L16.65 16.65|M11 8L11 14|M8 11L14 11",
  "zoom-out": "M3 11a8 8 0 1 0 16 0a8 8 0 1 0 -16 0|M21 21L16.65 16.65|M8 11L14 11",
  width: "m18 8 4 4-4 4|M2 12h20|m6 8-4 4 4 4",
  command: "M15 6v12a3 3 0 1 0 3-3H6a3 3 0 1 0 3 3V6a3 3 0 1 0-3 3h12a3 3 0 1 0-3-3",
  code: "M16 18L22 12L16 6|M8 6L2 12L8 18",
  text: "M4 7L4 4L20 4L20 7|M9 20L15 20|M12 4L12 20",
  neovim: "M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7|M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z",
  swap: "M8 3 4 7l4 4|M4 7h16|m16 21 4-4-4-4|M20 17H4",
  palette: "M13 6.5a0.5 0.5 0 1 0 1 0a0.5 0.5 0 1 0 -1 0|M17 10.5a0.5 0.5 0 1 0 1 0a0.5 0.5 0 1 0 -1 0|M8 7.5a0.5 0.5 0 1 0 1 0a0.5 0.5 0 1 0 -1 0|M6 12.5a0.5 0.5 0 1 0 1 0a0.5 0.5 0 1 0 -1 0|M12 2C6.5 2 2 6.5 2 12s4.5 10 10 10c.926 0 1.648-.746 1.648-1.688 0-.437-.18-.835-.437-1.125-.29-.289-.438-.652-.438-1.125a1.64 1.64 0 0 1 1.668-1.668h1.996c3.051 0 5.555-2.503 5.555-5.554C21.965 6.012 17.461 2 12 2z",
  pull: "M12 17V3|m6 11 6 6 6-6|M19 21H5",
  push: "m18 9-6-6-6 6|M12 3v14|M5 21h14",
  graph: "M2 6a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M5 9v6|M2 18a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M12 3v18|M16 6a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M16 15.7A9 9 0 0 0 19 9",
  tag: "M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z|M7 7.5a0.5 0.5 0 1 0 1 0a0.5 0.5 0 1 0 -1 0",
  pr: "M15 18a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M3 6a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M13 6h3a2 2 0 0 1 2 2v7|M6 9L6 21",
  merge: "M15 18a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M3 6a3 3 0 1 0 6 0a3 3 0 1 0 -6 0|M6 21V9a9 9 0 0 0 9 9",
  issue: "M2 12a10 10 0 1 0 20 0a10 10 0 1 0 -20 0|M11 12a1 1 0 1 0 2 0a1 1 0 1 0 -2 0",
  copy: "M10 8h10a2 2 0 0 1 2 2v10a2 2 0 0 1 -2 2h-10a2 2 0 0 1 -2 -2v-10a2 2 0 0 1 2 -2z|M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2",
  edit: "M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z|m15 5 4 4",
  tests: "M10 2v7.527a2 2 0 0 1-.211.896L4.72 20.55a1 1 0 0 0 .9 1.45h12.76a1 1 0 0 0 .9-1.45l-5.069-10.127A2 2 0 0 1 14 9.527V2|M8.5 2h7|M7 16h10",
  commands: "M5 3h14a2 2 0 0 1 2 2v14a2 2 0 0 1 -2 2h-14a2 2 0 0 1 -2 -2v-14a2 2 0 0 1 2 -2z|m10 8 4 4-4 4",
  error: "M2 12a10 10 0 1 0 20 0a10 10 0 1 0 -20 0|m15 9-6 6|m9 9 6 6",
  skip: "M2 12a10 10 0 1 0 20 0a10 10 0 1 0 -20 0|M9 15L15 9",
  dot: "M2 12a10 10 0 1 0 20 0a10 10 0 1 0 -20 0",
  export: "M14 2v4a2 2 0 0 0 2 2h4|M4 7V4a2 2 0 0 1 2-2 2 2 0 0 0-2 2|M4.063 20.999a2 2 0 0 0 2 1L18 22a2 2 0 0 0 2-2V7l-5-5H6|m5 11-3 3|m5 17-3-3h10",
  plugin: "M12 22v-5|M9 8V2|M15 8V2|M18 8v5a4 4 0 0 1-4 4h-4a4 4 0 0 1-4-4V8Z",
} as const;

export type IconName = keyof typeof PATHS;

export function icon(name: IconName, size = 16): SVGSVGElement {
  const ns = "http://www.w3.org/2000/svg";
  const svg = document.createElementNS(ns, "svg");
  const attrs = { viewBox: "0 0 24 24", width: size, height: size, class: `icon icon-${name}`, "aria-hidden": "true" };
  for (const [k, v] of Object.entries(attrs)) svg.setAttribute(k, String(v));
  for (const d of PATHS[name].split("|")) {
    const path = document.createElementNS(ns, "path");
    path.setAttribute("d", d);
    svg.append(path);
  }
  return svg;
}

/** A button that shows only an icon. */
export function iconButton(name: IconName, title: string, run: (e: MouseEvent) => unknown, className = ""): HTMLButtonElement {
  const b = document.createElement("button");
  b.className = `icon-button ${className}`.trim();
  b.title = title;
  b.setAttribute("aria-label", title);
  b.onclick = run;
  b.append(icon(name));
  return b;
}

const TYPES: [RegExp, IconName][] = [
  [/\.(tex|sty|cls|ltx|bib)$/i, "tex"],
  [/\.ipynb$/i, "notebook"],
  [/\.(png|jpe?g|gif|webp|bmp|ico|avif|svg)$/i, "image"],
  [/\.(csv|tsv|xlsx?|ods)$/i, "table"],
  [/\.(json|ya?ml|toml|ini|conf|env)$/i, "braces"],
  [/\.(sql|db|sqlite3?)$/i, "database"],
  [/(\.lock|lock\.json|lock\.yaml)$/i, "lock"],
  [/\.(md|txt|rst|pdf|docx?|odt|rtf|pptx?|odp|log)$/i, "file-text"],
  [/\.(rs|py|js|mjs|ts|tsx|jsx|c|h|cc|cpp|hpp|go|java|kt|rb|php|lua|zig|sh|bash|fish|zsh|html?|css|scss|vue|svelte|swift|cs|vim|r|jl)$/i, "file-code"],
];

/** The icon for a file, by its name. */
export const fileIcon = (name: string, size = 16) => icon(TYPES.find(([re]) => re.test(name))?.[1] ?? "file", size);
