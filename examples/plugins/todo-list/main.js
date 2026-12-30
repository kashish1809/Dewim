/// <reference path="../../../docs/dewim-plugin.d.ts" />

const TEXT = /\.(c|cc|cpp|css|go|h|hpp|html|java|js|jsx|kt|lua|md|mjs|php|py|r|rb|rs|scss|sh|sql|swift|tex|toml|ts|tsx|vue|ya?ml|zig)$/i;
const MAX_FILES = 2000;

/** What was found, by file. */
const found = new Map();
let note = "";
let scanning = false;
let shown = false;

async function pattern() {
  const words = String(await dewim.settings.get("words")).split(",").map((w) => w.trim()).filter(Boolean);
  const safe = words.map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  return new RegExp(`(?<![\\p{L}\\p{N}_])(${safe.join("|") || "TODO"})(?![\\p{L}\\p{N}_])(.*)`, "u");
}

async function scan(path, look) {
  found.delete(path);
  const text = await dewim.files.read(path).catch(() => ""); // gone, too large or not text
  const hits = [];
  text.split("\n").forEach((line, i) => {
    const m = look.exec(line);
    if (m) hits.push({ line: i + 1, col: m.index + 1, text: `${m[1]}${m[2].replace(/(\*\/|-->)\s*$/, "")}`.trim().slice(0, 200) });
  });
  if (hits.length) found.set(path, hits);
}

async function scanAll() {
  if (scanning) return;
  scanning = true;
  try {
    const look = await pattern();
    const files = (await dewim.files.list()).filter((f) => TEXT.test(f));
    note = files.length > MAX_FILES ? `Only the first ${MAX_FILES} of ${files.length} files were read.` : "";
    found.clear();
    await Promise.all(files.slice(0, MAX_FILES).map((f) => scan(f, look)));
  } finally {
    scanning = false;
  }
}

/** @returns {DewimElement[]} */
function content() {
  const files = [...found.keys()].sort();
  const total = files.reduce((n, f) => n + found.get(f).length, 0);
  return [
    { type: "text", muted: true, text: total ? `${total} in ${files.length} ${files.length === 1 ? "file" : "files"}` : "Nothing to do here." },
    ...(note ? [{ type: "text", text: note, muted: true }] : []),
    { type: "button", text: "Look again", run: async () => { await scanAll(); await update(); } },
    ...files.slice(0, 200).flatMap((f) => [
      { type: "heading", text: f },
      { type: "list", items: found.get(f).slice(0, 100).map((t) => ({ text: t.text, detail: `line ${t.line}`, run: () => dewim.files.open(f, t.line, t.col) })) },
    ]),
  ];
}

const update = async () => { shown = await dewim.panel.update(content()); };

dewim.commands.register({ id: "show" }, async () => {
  await dewim.panel.show({ content: [{ type: "text", text: "Reading the folder…", muted: true }] });
  await scanAll();
  await dewim.panel.show({ content: content() });
  shown = true;
});

dewim.on("save", async (file) => {
  if (!shown || !file?.path || !TEXT.test(file.path)) return;
  await scan(file.path, await pattern());
  await update();
});
dewim.on("setting", async () => {
  if (!shown) return;
  await scanAll();
  await update();
});
