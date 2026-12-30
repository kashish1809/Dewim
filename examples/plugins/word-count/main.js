/// <reference path="../../../docs/dewim-plugin.d.ts" />

// Intl.Segmenter also finds the words of languages without spaces between them.
const segmenter = new Intl.Segmenter(undefined, { granularity: "word" });

function count(text) {
  let words = 0;
  for (const part of segmenter.segment(text)) if (part.isWordLike) words++;
  return { words, characters: [...text].length, lines: text ? text.split("\n").length : 0 };
}

const many = (n, one) => `${n.toLocaleString("en")} ${one}${n === 1 ? "" : "s"}`;

let latest = 0;

async function show() {
  const mine = ++latest;
  const selection = await dewim.editor.selection();
  const selected = Boolean(selection?.text);
  const text = selected ? selection.text : (await dewim.editor.document())?.text;
  const characters = await dewim.settings.get("characters");
  if (mine !== latest) return; // something newer is on its way
  if (text === undefined) return dewim.status.set("");
  const c = count(text);
  const parts = [many(c.words, "word"), ...(characters ? [many(c.characters, "character")] : [])];
  await dewim.status.set(parts.join(", ") + (selected ? " selected" : ""), { title: "Count words", command: "details" });
}

for (const event of ["active", "change", "selection", "setting"]) dewim.on(event, show);
show();

dewim.commands.register({ id: "details" }, async () => {
  const doc = await dewim.editor.document();
  if (!doc) return dewim.ui.notify("Open a text file first.");
  const selection = await dewim.editor.selection();
  const rows = [["File", count(doc.text)], ...(selection?.text ? [["Selection", count(selection.text)]] : [])];
  await dewim.panel.show({
    title: doc.name,
    content: [{ type: "table", columns: ["", "Words", "Characters", "Lines"], rows: rows.map(([name, c]) => [name, c.words, c.characters, c.lines]) }],
  });
});
