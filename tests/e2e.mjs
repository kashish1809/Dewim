// Drives the built app in Chrome with the real backend, Monaco and Neovim.
//   npm run build && node tests/e2e.mjs
import { spawn, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { basename, delimiter, join, resolve } from "node:path";
import { chromium } from "playwright-core";

const windows = process.platform === "win32";
// Its real path: Windows may give the folder for temporary files in the short form, with RUNNER~1.
const dir = mkdtempSync(join(realpathSync.native(tmpdir()), "dewim-e2e-"));
const file = (name) => join(dir, name);
/** A path as the page has it, with / on every system. */
const inPage = (path) => (windows ? path.replaceAll("\\", "/") : path);
const root = inPage(dir);
/** Whether a program is installed. On Windows many are .cmd files, which need a shell. */
const has = (name) => (windows ? spawnSync(`${name} --version`, { shell: true }) : spawnSync(name, ["--version"])).status === 0;
writeFileSync(file("a.py"), "x = 1\n");
writeFileSync(file("b.txt"), "second\n");
writeFileSync(file("notes.md"), "# Title\n\nMath $x^2$\n\n<img src=x onerror=\"document.title='bad'\">\n");
writeFileSync(file("nb.ipynb"), JSON.stringify({
  cells: [{ cell_type: "code", execution_count: null, metadata: {}, outputs: [], source: ["6 * 7"] }],
  metadata: {}, nbformat: 4, nbformat_minor: 5,
}));

// VS Code's own files, written the way it writes them, for the import.
const vscode = join(dir, ".config", "Code", "User");
mkdirSync(vscode, { recursive: true });
writeFileSync(join(vscode, "settings.json"), `{
  // comments and a trailing comma, as VS Code allows
  "editor.fontSize": 15,
  "editor.renderWhitespace": "all",
  "editor.minimap": { "side": "left" },
  "files.autoSave": "afterDelay",
  "[python]": { "editor.tabSize": 2 },
}`);
writeFileSync(join(vscode, "keybindings.json"), `[
  { "key": "ctrl+alt+p", "command": "workbench.action.quickOpen" },
  { "key": "ctrl+shift+k", "command": "editor.action.deleteLines", "when": "editorTextFocus" },
  { "key": "ctrl+k ctrl+s", "command": "workbench.action.openGlobalKeybindings" },
]`);

mkdirSync(join(vscode, "snippets"));
writeFileSync(join(vscode, "snippets", "python.json"), `{
  "Main": { "prefix": "main", "body": ["if __name__ == '__main__':", "\\t$0"], },
  "Guard": { "prefix": "other", "body": "not this one" }
}`);
// The user's own snippets.
const own = join(dir, ".config", "dewim");
mkdirSync(join(own, "snippets"), { recursive: true });
writeFileSync(join(own, "snippets", "python.json"), `{
  // mine
  "Guard": { "prefix": "pyguard", "body": ["assert \${1:value} == 'guarded'", "$0"] }
}`);
writeFileSync(join(own, "snippets", "all.code-snippets"), '{ "Everywhere": { "prefix": "allguard", "body": "everywhere_$TM_FILENAME_BASE" } }');

// Plugins: two examples, and one that tries to get out.
for (const name of ["word-count", "sort-lines"]) cpSync(`examples/plugins/${name}`, join(own, "plugins", name), { recursive: true });
mkdirSync(join(own, "plugins", "escape"));
writeFileSync(join(own, "plugins", "escape", "plugin.json"), JSON.stringify({ id: "escape", name: "Escape", version: "1", dewim: 1, commands: [{ id: "spin", title: "Spin" }] }));
writeFileSync(join(own, "plugins", "escape", "main.js"), `
  function Object() { fetch("/hoisted"); }
  const found = ["fetch", "XMLHttpRequest", "WebSocket", "Worker", "indexedDB", "navigator", "postMessage", "eval"].filter((name) => name in globalThis);
  dewim.commands.register({ id: "spin" }, () => { for (;;); });
  dewim.status.set("Found " + found.length);
`);

// Stand-ins, found before the real programs: an agent, and GitHub's command line, which must not be called for real.
const programs = mkdtempSync(join(tmpdir(), "dewim-bin-"));
const program = (name, code) => {
  const script = `const { appendFileSync, writeFileSync } = require("node:fs");\nconst args = process.argv.slice(2);\n${code}\n`;
  if (!windows) return writeFileSync(join(programs, name), `#!${process.execPath}\n${script}`, { mode: 0o755 });
  // Windows starts no scripts by themselves.
  writeFileSync(join(programs, `${name}.cjs`), script);
  writeFileSync(join(programs, `${name}.cmd`), `@"${process.execPath}" "%~dp0${name}.cjs" %*\r\n`);
};
// T3 Code asks it for its version and more, which doesn't count.
program("claude", `if (args[0]?.startsWith("What")) {
  writeFileSync(${JSON.stringify(join(programs, "asked"))}, args[0]);
  console.log("agent started");
  process.stdin.resume();
}`);
const pull = { number: 7, title: "A pull request", author: { login: "ada" }, state: "OPEN", createdAt: "2026-01-02T03:04:05Z", updatedAt: "2026-01-02T03:04:05Z", labels: [], isDraft: false, reviewDecision: "", headRefName: "topic" };
const pullDetails = {
  ...pull, body: "Fixes **it**", url: "https://github.com/me/app/pull/7", comments: [], baseRefName: "main", headRefOid: "a".repeat(40), headRepositoryOwner: { login: "ada" },
  isCrossRepository: false, mergeable: "MERGEABLE", mergeStateStatus: "CLEAN", reviews: [], statusCheckRollup: [], additions: 1, deletions: 0, changedFiles: 1,
};
const answers = {
  "auth status": { hosts: { "github.com": [{ state: "success", active: true, login: "me" }] } },
  "repo view": { isFork: false, parent: null, defaultBranchRef: { name: "main" }, mergeCommitAllowed: true, viewerDefaultMergeMethod: "MERGE", viewerPermission: "WRITE" },
  "pr list": [pull],
  "pr view": pullDetails,
};
program("gh", `appendFileSync(${JSON.stringify(join(programs, "gh-calls"))}, args.join(" ") + "\\n");
const answer = args[0] === "api" ? [] : ${JSON.stringify(answers)}[args.slice(0, 2).join(" ")];
if (answer) console.log(JSON.stringify(answer));`);

// Stands in for Crossref and arXiv; tests/papers_online.rs in core asks the real ones.
const papers = createServer((req, res) => {
  const name = req.url.startsWith("/api.crossref.org/works?") ? "crossref-works.json" : req.url.startsWith("/export.arxiv.org/") ? "arxiv.xml" : null;
  res.statusCode = name ? 200 : 404;
  res.end(name ? readFileSync(`core/tests/papers/${name}`) : "");
});
await new Promise((ready) => papers.listen(0, "127.0.0.1", ready));

// On Windows, VS Code keeps its settings in APPDATA.
const env = { ...process.env, ...(windows && { APPDATA: join(dir, ".config") }), XDG_CONFIG_HOME: join(dir, ".config"), XDG_STATE_HOME: join(dir, ".state"), PATH: `${programs}${delimiter}${process.env.PATH}`, DEWIM_TEST_PAPERS: `http://127.0.0.1:${papers.address().port}` };
const server = spawn("cargo", ["run", "-q", "--manifest-path", "core/Cargo.toml", "--example", "devserver", "--", "dist", "1421"], {
  stdio: ["ignore", "pipe", "inherit"],
  env,
});
await new Promise((ready) => server.stdout.once("data", ready));

const browser = await chromium.launch({ channel: process.env.DEWIM_BROWSER || "chrome" }); // DEWIM_BROWSER=chromium: Playwright's own
const page = await browser.newPage({ viewport: { width: 1300, height: 800 } });
page.setDefaultTimeout(10000);
const problems = [];
// Monaco rejects work it drops when a file closes with "Canceled"; that is normal.
page.on("pageerror", (e) => e.message !== "Canceled" && problems.push(e.message + (e.stack ?? "").split("\n").slice(1, 6).join(" ")));

let failed = 0;
async function check(name, run) {
  try {
    await run();
    console.log(`ok    ${name}`);
  } catch (err) {
    failed++;
    const text = String(err.message ?? err).split("\n").slice(0, 4).join(" ").replace(/\x1b\[\d+m/g, "");
    console.log(`::error title=${name}::${text}`);
  }
}
const skip = (name, why) => console.log(`skip  ${name} (${why})`);
async function until(what, test) {
  for (let i = 0; i < 100; i++) {
    if (await test()) return;
    await page.waitForTimeout(100);
  }
  throw new Error(`Timed out waiting for ${what}`);
}
const node = (name) => page.locator(`.files .node[title="${inPage(file(name))}"]`);
const onDisk = (name) => readFileSync(file(name), "utf8");

await page.goto("http://127.0.0.1:1421/");
await page.evaluate((root) => (localStorage.session = JSON.stringify({ root, files: [] })), root);
await page.reload();

await check("A new folder asks whether to trust it", async () => {
  const dialog = page.locator("dialog.trust");
  await dialog.getByText(basename(dir), { exact: true }).waitFor();
  await dialog.locator("button[value=no]").click();
  await dialog.waitFor({ state: "detached" });
  await page.locator("#status-trust", { hasText: "Restricted" }).waitFor();
});

await check("Monaco edits and saves", async () => {
  await node("a.py").click();
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("y = 2");
  await page.locator(".tab.dirty").waitFor();
  await page.keyboard.press("Control+s");
  await until("the save", () => onDisk("a.py").includes("y = 2"));
});

await check("Command palette opens over Monaco", async () => {
  await page.keyboard.press("Control+Shift+p");
  await page.keyboard.type("settings");
  await page.keyboard.press("Enter");
  await page.locator("#preview .settings-choice").first().waitFor();
  await page.locator("#preview-close").click();
});

await check("Markdown preview is clean", async () => {
  await node("notes.md").click();
  await page.locator(".tab.active", { hasText: "notes.md" }).waitFor();
  await page.keyboard.press("Control+Shift+v");
  await page.locator("#preview .katex").first().waitFor();
  if ((await page.title()) === "bad") throw new Error("a script in the file ran");
  await page.locator("#preview-close").click();
});

await check("Notebook runs Python", async () => {
  await node("nb.ipynb").click();
  await page.locator("#content .view-line:visible").first().click();
  await page.keyboard.press("Shift+Enter");
  await until("the result", async () => /\b42\b/.test(await page.locator("#content").innerText()));
  await page.locator(".notebook-count small").first().waitFor(); // how long it took
});

await check("Snippets are offered beside other completions", async () => {
  const text = async () => (await page.locator("#editor .view-lines").innerText()).replace(/\u00a0/g, " ");
  const pick = async (name, prefix, expected) => {
    writeFileSync(file(name), "\n");
    await node(name).click();
    await page.locator(".tab.active", { hasText: name }).waitFor();
    await page.locator("#editor .view-line").first().click();
    await page.keyboard.type(prefix.slice(0, -1), { delay: 40 });
    await page.locator(".suggest-widget.visible .monaco-list-row", { hasText: prefix }).first().waitFor();
    await page.keyboard.press("Tab");
    await until(`${prefix} in ${name}`, async () => (await text()).includes(expected));
    await page.keyboard.press("Control+s");
    await page.locator(".tab.active.dirty").waitFor({ state: "detached" });
    await page.locator(".tab.active .close").click();
  };
  await pick("snip.py", "pyguard", "assert value == 'guarded'");
  await pick("snip.ts", "allguard", "everywhere_snip"); // Monaco has completions of its own for TypeScript
  await pick("snip.md", "allguard", "everywhere_snip");
});

if (existsSync("/usr/share/hunspell/en_US.dic")) {
  await check("Spell check underlines a mistake and fixes it", async () => {
    writeFileSync(file("spell.md"), "We recieve `letrs` often.\n");
    await node("spell.md").click();
    await page.locator(".tab.active", { hasText: "spell.md" }).waitFor();
    const marks = page.locator("#editor .squiggly-info");
    await until("the underline", async () => (await marks.count()) === 1);
    const fix = async (title) => {
      await page.keyboard.press("Control+.");
      const item = page.locator(".action-widget").getByText(title, { exact: true });
      await item.waitFor();
      await page.mouse.move(5, 5); // Monaco shields its menu from clicks until the mouse moves.
      await page.mouse.move(6, 6);
      await item.click();
    };
    await page.locator("#editor .view-line").first().click();
    await page.keyboard.press("Home");
    await page.keyboard.press("Control+ArrowRight");
    await page.keyboard.press("Control+ArrowRight"); // behind "recieve"
    await fix("receive");
    await until("no underline", async () => (await marks.count()) === 0);
    await page.keyboard.press("End");
    await page.keyboard.type(" Dewimish");
    await until("the new underline", async () => (await marks.count()) === 1);
    await fix('Add "Dewimish" to your dictionary');
    await until("no underline again", async () => (await marks.count()) === 0);
    await page.keyboard.press("Control+s");
    await until("the save", () => onDisk("spell.md") === "We receive `letrs` often. Dewimish\n");
    if (readFileSync(join(own, "dictionary.txt"), "utf8") !== "Dewimish\n") throw new Error("the word isn't in the dictionary file");
    await page.locator(".tab.active .close").click();
  });
} else skip("Spell check", "hunspell-en-us isn't installed");

await check("Notebook widgets and the variable table", async () => {
  // tests/widgets.mjs has the real ipywidgets; this one needs no packages.
  writeFileSync(file("widgets.ipynb"), JSON.stringify({
    cells: [`import sys; sys.path.insert(0, ${JSON.stringify(resolve("tests/standin"))})
import ipywidgets as w
data = {"list": [1, 2, 3]}
@w.interact(n=5)
def show(n): global last; last = n * 111; print("n is", n)`].map((source) => ({ cell_type: "code", execution_count: null, metadata: {}, outputs: [], source })),
    metadata: {}, nbformat: 4, nbformat_minor: 4,
  }));
  await node("widgets.ipynb").click();
  await page.locator(".tab.active", { hasText: "widgets.ipynb" }).waitFor();
  const book = page.locator(".notebook:visible");
  await book.locator(".view-line").first().click();
  await page.keyboard.press("Control+Enter");
  const shown = book.locator(".widget-output");
  await until("the first output", async () => (await shown.count()) === 1 && (await shown.innerText()).includes("n is 5"));
  await book.getByRole("button", { name: "Variables" }).click();
  const value = (name) => book.locator(".notebook-vars tbody tr", { has: page.locator(`[data-key="${name}"]`) }).locator(".value");
  await until("the variables", async () => (await value("data").count()) === 1 && (await value("last").innerText()) === "555");
  await book.locator(".widget-track input").focus();
  await page.keyboard.press("ArrowRight");
  await until("the new output", async () => (await shown.innerText()).trim() === "n is 6");
  await until("the new value", async () => (await value("last").innerText()) === "666");
  await book.locator('.notebook-vars [data-key="data"]').click();
  await book.locator(".notebook-vars-parts .row", { hasText: "'list'" }).click();
  await until("the parts of the list", async () => (await book.locator(".notebook-vars-parts .row").count()) === 4);
  await page.keyboard.press("Control+s");
  await until("the save", () => onDisk("widgets.ipynb").includes("widget-view+json"));
  await page.locator(".tab.active .close").click();
});

await check("Split editor shows one file on both sides", async () => {
  await node("b.txt").click();
  await page.locator(".tab.active", { hasText: "b.txt" }).waitFor();
  await page.keyboard.press("Control+Backslash");
  const right = page.locator(".group").nth(1);
  await right.locator(".view-line", { hasText: "second" }).waitFor();
  await page.keyboard.press("Control+w");
  await right.waitFor({ state: "hidden" });
  if (await page.locator("dialog.ask").count()) throw new Error("closing one of two views asked about changes");
});

await check("Folder trust is remembered", async () => {
  await page.locator("#status-trust").click();
  await page.locator("dialog.trust button[value=yes]").click();
  await page.locator("#status-trust").waitFor({ state: "hidden" });
  const trusted = await page.evaluate((root) =>
    fetch("/call", { method: "POST", headers: { "X-Dewim": "1" }, body: JSON.stringify({ cmd: "trust.get", args: { root } }) }).then((r) => r.json()), root);
  if (trusted.ok !== true) throw new Error(JSON.stringify(trusted));
});

await check("Code has colours, which can be turned off", async () => {
  const BLUE = "rgb(108, 182, 255)"; // "function" in src/theme.ts
  const YELLOW = "rgb(242, 204, 107)"; // "type"
  const samples = {
    "colour.c": '#include <stdio.h>\n#define LIMIT 10\n// note\nint main(void) {\n  for (int i = 0; i < LIMIT; i++) printf("hi", i);\n  return 0;\n}\n',
    "colour.py": "import math\n# note\ndef area(r: int):\n    if (r > 1): return pow(r, 2)\n    return 'none'\n",
    "colour.js": "// note\nfunction area(r) { return Math.pow(r, 2) + 'x'; }\n",
    "colour.ts": "const area = (r: number): number => Math.pow(r, 2); // note\n",
    "colour.rs": 'fn area(r: f64) -> f64 { if (r > 1.0) { return pow(r, 2); } r } // note\nconst S: &str = "x";\n',
    "colour.go": 'package main\nfunc area(r int) string { return pow(r, 2) + "x" } // note\n',
    "colour.java": 'class Main { static int area(int r) { return pow(r, 2); } } // note "x"\n',
    "colour.sh": '#!/bin/bash\n# note\nif [ 1 ]; then echo "$HOME"; fi\n',
  };
  for (const [name, text] of Object.entries(samples)) writeFileSync(file(name), text);
  /** The colour of each word on screen. */
  const words = () => page.evaluate(() => Object.fromEntries(
    [...document.querySelectorAll("#editor .view-line span")].filter((s) => !s.children.length && s.textContent.trim())
      .map((s) => [s.textContent.replace(/\u00a0/g, " ").trim(), getComputedStyle(s).color])));
  const wrong = [];
  const count = async () => new Set(Object.values(await words())).size;
  for (const name of Object.keys(samples)) {
    await node(name).click();
    await page.locator(".tab.active", { hasText: name }).waitFor();
    const problem = (seen) => {
      const f = ["main", "area", "pow", "printf"].find((f) => new RegExp(`\\b${f}\\(`).test(samples[name]) && seen[f] !== BLUE);
      if (f) return `${f} isn't blue`;
      if (seen.if === BLUE || seen.for === BLUE) return "a keyword looks like a function";
      if (/\bint\b/.test(samples[name]) && seen.int !== YELLOW) return "int isn't yellow";
      return new Set(Object.values(seen)).size < 5 ? "too few colours" : null;
    };
    // The colours of a language load when its first file opens.
    await until("colours", async () => !problem(await words())).catch(() => {});
    const seen = await words();
    console.log(`      ${name}: ${await count()} colours`);
    if (problem(seen)) wrong.push(`${name}: ${problem(seen)}: ${JSON.stringify(seen)}`);
  }
  if (wrong.length) throw new Error(wrong.join("; "));
  await page.locator(".tab-tools button[title='Turn code colours off']").click();
  await until("plain code", async () => (await count()) <= 2); // the text, and grey comments
  await page.locator(".tab-tools button[title='Turn code colours on']").click();
  await until("the colours again", async () => (await count()) >= 4);
  for (const name of Object.keys(samples)) await page.locator(".tab", { hasText: name }).locator(".close").click();
});

await check("F5 runs a file and measures it", async () => {
  await node("a.py").click();
  await page.locator(".tab.active", { hasText: "a.py" }).waitFor();
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+a");
  await page.keyboard.type("import time; data = bytearray(80 << 20); time.sleep(0.5); print('made', len(data))");
  await page.keyboard.press("F5");
  await page.locator(".run-result", { hasText: "Finished" }).waitFor();
  const text = (await page.locator(".run-result").innerText()).replace(/\s+/g, " ");
  const [, seconds, mb] = text.match(/Time ?([\d.]+) (?:ms|s).*memory ?([\d.]+) MB/) ?? [];
  if (!(seconds >= 0.5) || !(mb >= 80 && mb < 200)) throw new Error(`it says: ${text}`);
  await until("its output", async () => (await page.locator(".xterm-rows").innerText()).includes("made 83886080"));
  await page.locator(".terminal-tab .icon-button").click();
  await page.locator("#bottom-close").click();
});

await check("Status bar shows processor and memory use", async () => {
  await until("the numbers", async () => /CPU\s*\d+%\s*Memory\s*[\d.]+ GB/.test(await page.locator("#status-system").innerText()));
  await page.locator("#status-system").click();
  await page.locator(".system-card tfoot").waitFor();
  await page.keyboard.press("Escape");
  await page.locator(".system-card").waitFor({ state: "detached" });
});

await check("Terminal runs commands", async () => {
  await page.keyboard.press("Control+`");
  await page.locator(".xterm-screen").click();
  // Windows' shells calculate in other ways, and PowerShell may write two bytes for each letter.
  await page.keyboard.type(windows ? `echo answer > "${file("term.out")}"` : `echo $((6*7)) > ${file("term.out")}`);
  await page.keyboard.press("Enter");
  const written = () => (windows ? onDisk("term.out").replace(/[^a-z]/g, "") === "answer" : onDisk("term.out") === "42\n");
  await until("the command", () => { try { return written(); } catch { return false; } });
  await page.locator("#bottom-close").click();
});

await check("A closed terminal's number is used again", async () => {
  await page.keyboard.press("Control+`");
  const names = () => page.locator(".terminal-tab > button:not(.icon-button)").allInnerTexts();
  const add = page.locator(".terminal-tabs button[title='New terminal']");
  await until("Terminal 1", async () => (await names()).includes("Terminal 1"));
  await add.click();
  await add.click();
  await page.locator(".terminal-tab button[title='Close Terminal 2']").click();
  await add.click();
  const seen = await names();
  if (seen.join() !== "Terminal 1,Terminal 3,Terminal 2") throw new Error(`the tabs are ${seen.join(", ")}`);
  await page.locator(".terminal-tab button[title='Close Terminal 2']").click();
  await page.locator(".terminal-tab button[title='Close Terminal 3']").click();
  await page.locator("#bottom-close").click();
});

await check("Debugger stops at a breakpoint, shows variables and steps", async () => {
  writeFileSync(file("dbg.py"), "def add(a, b):\n    total = a + b\n    return total\n\nprint('sum', add(2, 3))\n");
  await node("dbg.py").click();
  await page.locator(".tab.active", { hasText: "dbg.py" }).waitFor();
  await page.locator("#editor .view-line").nth(1).click();
  await page.keyboard.press("F9");
  await page.locator("#editor .debug-breakpoint").waitFor();
  await page.keyboard.press("F6");
  const status = page.locator(".debug-status");
  const says = (re) => async () => re.test(await status.innerText());
  await until("the stop", says(/breakpoint in add, dbg\.py line 2/));
  await until("the variables", () => page.evaluate(() => [...document.querySelectorAll(".debug-var")].some((r) =>
    r.querySelector(".debug-var-name")?.textContent === "a" && r.querySelector(".debug-var-value")?.textContent === "2")));
  await page.locator(".debug-input").fill("a * 10 + b");
  await page.locator(".debug-input").press("Enter");
  await page.locator(".debug-line.result", { hasText: "23" }).waitFor();
  await page.keyboard.press("F10");
  await until("the step", says(/line 3/));
  await page.keyboard.press("F5");
  await until("the end", says(/ended with exit code 0/));
  if (!(await page.locator(".debug-output").innerText()).includes("sum 5")) throw new Error("the program's output is missing");
  await page.locator("#editor .view-line").nth(1).click();
  await page.keyboard.press("F9"); // takes the breakpoint away again
  await page.locator("#editor .debug-breakpoint").waitFor({ state: "detached" });
  await page.locator("#bottom-close").click();
  await page.locator("#rail button[data-panel='files']").click();
});

await check("A breakpoint with a condition stops only when it is true", async () => {
  writeFileSync(file("cond.py"), "for i in range(20):\n    x = i * 2\n    y = x\n");
  await node("cond.py").click();
  await page.locator(".tab.active", { hasText: "cond.py" }).waitFor();
  await page.locator("#editor .view-line").nth(1).click();
  await page.keyboard.press("F9");
  await page.locator("#editor .debug-breakpoint").click({ button: "right" });
  const dialog = page.locator("dialog.ask");
  await dialog.locator("input").first().fill("i == 7");
  await dialog.locator("button[value=ok]").click();
  await page.locator("#editor .debug-breakpoint.conditional").waitFor();
  await page.keyboard.press("F6");
  const status = page.locator(".debug-status");
  await until("the stop", async () => /cond\.py line 2/.test(await status.innerText()));
  await until("i = 7", () => page.evaluate(() => [...document.querySelectorAll(".debug-var")].some((r) =>
    r.querySelector(".debug-var-name")?.textContent === "i" && r.querySelector(".debug-var-value")?.textContent === "7")));
  await page.keyboard.press("F5");
  await until("the end", async () => /ended with exit code 0/.test(await status.innerText()));
  await page.locator("#editor .debug-breakpoint").click(); // takes it away again
  await page.locator("#editor .debug-breakpoint").waitFor({ state: "detached" });
  await page.locator("#bottom-close").click();
  await page.locator("#rail button[data-panel='files']").click();
});

await check("Tests are found, run and marked in the editor", async () => {
  writeFileSync(file("test_sum.py"), "import unittest\n\nclass Sums(unittest.TestCase):\n    def test_good(self):\n        self.assertEqual(1 + 1, 2)\n\n    def test_bad(self):\n        self.assertEqual(1 + 1, 3)\n");
  await page.locator("#rail button[data-panel='tests']").click();
  const row = (name) => page.locator(".tests-line", { has: page.locator(".tests-name", { hasText: name }) });
  await row("test_sum.py").waitFor({ timeout: 60000 });
  await row("test_sum.py").hover();
  await row("test_sum.py").locator("button[title^='Run']").click();
  await row("test_good").locator(".tests-sign.passed").waitFor({ timeout: 30000 });
  await row("test_bad").locator(".tests-sign.failed").waitFor();
  await page.locator(".tests-message", { hasText: "2 != 3" }).click();
  await page.locator(".tab.active", { hasText: "test_sum.py" }).waitFor();
  await page.locator("#editor .test-failure-text").first().waitFor();
  if (await page.locator("#editor .test-glyph").count() !== 3) throw new Error("not every test has its mark");
  // A breakpoint on the same line stands beside the mark.
  await page.locator("#editor .view-line").nth(3).click();
  await page.keyboard.press("F9");
  await page.locator("#editor .debug-breakpoint").waitFor();
  if (await page.locator("#editor .test-glyph").count() !== 3) throw new Error("the breakpoint hides the test's mark");
  await page.keyboard.press("F9");
  await page.locator("#editor .debug-breakpoint").waitFor({ state: "detached" });
  await page.locator("#editor .test-glyph.passed").click();
  await until("the second run", async () => !/to go/.test(await page.locator(".tests-summary").innerText()));
  await page.locator("#rail button[data-panel='files']").click();
});

await check("Commands are found and saved ones run", async () => {
  writeFileSync(file("Makefile"), "hello:\n\techo hi\n");
  await page.locator("#rail button[data-panel='commands']").click();
  await page.locator(".commands-name", { hasText: "hello" }).waitFor();
  await page.locator("button[title='New command']").click();
  const dialog = page.locator("dialog.ask");
  await dialog.locator("input").nth(0).fill("say");
  await dialog.locator("input").nth(1).fill(windows ? "echo 42 && echo done" : "echo $((6*7)) && echo done");
  await dialog.locator("button[value=ok]").click();
  await page.locator(".commands-row .row", { hasText: "say" }).click();
  await page.locator(".run-result", { hasText: "Finished" }).waitFor();
  await until("its output", async () => /42\s+done/.test(await page.locator(".terminal-screen:visible .xterm-rows").innerText()));
  if (JSON.parse(onDisk(".dewim/commands.json")).commands[0].name !== "say") throw new Error("it wasn't saved");
  await page.locator(".terminal-tab.active .icon-button").click();
  await page.locator("#bottom-close").click();
  await page.locator("#rail button[data-panel='files']").click();
});

await check("A program's results show in a Markdown report", async () => {
  writeFileSync(file("save.py"), 'import dewim\ndewim.value("accuracy", 0.93, "{:.1%}")\ndewim.table("scores", [{"model": "a_b", "f1": 0.5}])\n');
  writeFileSync(file("report.md"), "# Report\n\nIt is {{accuracy}} and {{nothing}}.\n\n{{scores}}\n");
  await node("save.py").click();
  await page.locator(".tab.active", { hasText: "save.py" }).waitFor();
  await page.keyboard.press("F5");
  await page.locator(".run-result", { hasText: "Finished" }).waitFor();
  await page.locator("#bottom-tabs button", { hasText: "Results" }).click();
  await page.locator(".results-row", { hasText: "93.0%" }).waitFor();
  await page.locator("#bottom-close").click();
  await node("report.md").click();
  await page.locator(".tab.active", { hasText: "report.md" }).waitFor();
  await page.keyboard.press("Control+Shift+v");
  const shown = page.locator("#preview .markdown");
  await shown.getByText("It is 93.0% and [no result: nothing].").waitFor();
  await shown.locator("td", { hasText: "a_b" }).waitFor();
  await page.locator("#preview-close").click();
});

await check("Inserts a result at the cursor", async () => {
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+End");
  await page.keyboard.press("Enter"); // a table needs a line of its own
  await page.keyboard.press("Control+Shift+p");
  await page.keyboard.type("insert result");
  await page.keyboard.press("Enter");
  await page.locator(".palette-item", { hasText: "accuracy" }).click();
  await page.keyboard.press("Control+s");
  await until("the save", () => onDisk("report.md").trimEnd().endsWith("{{scores}}\n\n{{accuracy}}"));
});

await check("Finds a paper, adds it to a .bib file and cites it", async () => {
  await page.keyboard.press("Control+Shift+p");
  await page.keyboard.type("find a paper");
  await page.keyboard.press("Enter");
  await page.locator(".palette-box input").fill("deep learning");
  await page.locator(".palette-item", { hasText: "LeCun, Bengio, Hinton" }).click();
  await page.locator("dialog.ask", { hasText: "no bibliography yet" }).getByRole("button", { name: "Create" }).click();
  await until("the entry", () => existsSync(file("references.bib")) && onDisk("references.bib").includes("@article{lecun2015deep,"));
  await page.keyboard.press("Control+s");
  await until("the citation", () => onDisk("report.md").includes("{{accuracy}}[@lecun2015deep]") && onDisk("report.md").startsWith("---\nbibliography: references.bib\n"));
});

if (has("pandoc")) {
  await check("Exports a report as HTML", async () => {
    await page.locator(".tab-tools button[title^='Export']").click();
    const dialog = page.locator("dialog.ask");
    await dialog.getByRole("radio", { name: "HTML" }).click();
    await dialog.getByRole("button", { name: "Export" }).click();
    await until("the file", () => existsSync(file("report.html")));
    const html = onDisk("report.html");
    for (const part of ["It is 93.0%", "[no result: nothing]", "a_b</td>", "LeCun"]) {
      if (!html.includes(part)) throw new Error(`${part} is missing: ${html.slice(html.indexOf("<table"), html.indexOf("<table") + 500)}`);
    }
  });
} else skip("Export", "Pandoc isn't installed");

// Notes: links in double brackets, the Notes panel, daily notes, the graph and canvases.
writeFileSync(file("Packing list.md"), "# Packing list\n\n- socks\n");
writeFileSync(file("Trip.md"), "# Trip\n\nSee [[Packing list]] and [[Nowhere]].\n\n> [!warning] Passport\n> Valid for six months\n\n- [ ] Book the train\n- [x] Ask for leave\n");
writeFileSync(file("Ideas.md"), "# Ideas\n\nThe packing list is too long.\n");
const openFile = async (name) => {
  await node(name).click();
  await page.locator(".tab.active", { hasText: name }).waitFor();
};
const runCommand = async (title) => {
  await page.keyboard.press("Control+Shift+p");
  await page.locator(".palette-box input").fill(title);
  await page.locator(".palette-item", { hasText: title }).first().click();
};
const editorText = async () => (await page.locator("#editor .view-lines").innerText()).replace(/\u00a0/g, " ");
const closeTab = (name) => page.locator(".tab", { hasText: name }).locator(".close").click();

await check("Typing [[ offers notes, and picking one writes the link", async () => {
  writeFileSync(file("Draft.md"), "# Draft\n\n");
  await openFile("Draft.md");
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("See [[", { delay: 40 });
  const offered = page.locator(".suggest-widget.visible .monaco-list-row", { hasText: "Packing list" });
  await offered.first().waitFor();
  await page.keyboard.type("pack", { delay: 40 });
  await page.locator(".suggest-widget.visible .monaco-list-row.focused", { hasText: "Packing list" }).waitFor();
  await page.keyboard.press("Tab");
  await until("the link", async () => (await editorText()).includes("[[Packing list]]"));
  await page.keyboard.press("Control+s");
  await until("the save", () => onDisk("Draft.md") !== "# Draft\n\n");
  if (onDisk("Draft.md") !== "# Draft\n\nSee [[Packing list]]") throw new Error(JSON.stringify(onDisk("Draft.md")));
  await closeTab("Draft.md");
});

await check("The preview shows links, a callout, and boxes that tick the note's tasks", async () => {
  await openFile("Trip.md");
  await page.keyboard.press("Control+Shift+v");
  const shown = page.locator("#preview .markdown");
  await until("the links", async () => (await shown.locator(".wikilink").allInnerTexts()).join() === "Packing list,Nowhere");
  await until("the mark on the missing one", async () => (await shown.locator(".wikilink.missing").allInnerTexts()).join() === "Nowhere");
  await shown.locator(".callout-warning .callout-title", { hasText: "Passport" }).waitFor();
  await shown.locator(".callout-warning .callout-content", { hasText: "Valid for six months" }).waitFor();
  await shown.locator("input[type=checkbox]").first().click();
  await until("the tick in the text", async () => (await editorText()).includes("- [x] Book the train"));
  await page.keyboard.press("Control+s");
  await until("the save", () => onDisk("Trip.md").endsWith("\n- [x] Book the train\n- [x] Ask for leave\n"));
  await shown.locator(".wikilink", { hasText: "Packing list" }).click();
  await page.locator(".tab.active", { hasText: "Packing list.md" }).waitFor();
  await page.locator("#preview-close").click();
});

await check("The Notes panel shows backlinks, and links a mention", async () => {
  await openFile("Packing list.md");
  await page.locator("#rail button[data-panel='notes']").click();
  // The headings are upper-case only through CSS, which hasText doesn't see.
  const section = (title) => page.locator(".notes-section", { has: page.locator("summary", { hasText: title }) });
  const backlink = (text) => section("Backlinks").locator(".notes-text", { hasText: text });
  await backlink("See [[Packing list]] and [[Nowhere]].").waitFor();
  await section("Unlinked mentions").locator("summary").first().click(); // it starts closed
  const mention = section("Unlinked mentions").locator(".notes-line", { hasText: "The packing list is too long." });
  await mention.getByRole("button", { name: "Link it" }).click();
  await until("the change on disk", () => onDisk("Ideas.md") !== "# Ideas\n\nThe packing list is too long.\n");
  if (onDisk("Ideas.md") !== "# Ideas\n\nThe [[Packing list|packing list]] is too long.\n") throw new Error(JSON.stringify(onDisk("Ideas.md")));
  await backlink("The [[Packing list|packing list]] is too long.").waitFor();
  await mention.waitFor({ state: "detached" });
  await page.locator("#rail button[data-panel='files']").click();
});

await check("Renaming a note changes the links to it", async () => {
  await openFile("Trip.md"); // open, but without unsaved changes
  await openFile("Packing list.md");
  await runCommand("Rename note…");
  const dialog = page.locator("dialog.ask");
  await dialog.locator("input").fill("Luggage");
  await dialog.locator("button[value=ok]").click();
  await until("the link on disk", () => onDisk("Trip.md").includes("See [[Luggage]] and [[Nowhere]]."));
  await page.locator(".tab.active", { hasText: "Luggage.md" }).waitFor();
  if (existsSync(file("Packing list.md")) || onDisk("Luggage.md") !== "# Packing list\n\n- socks\n") throw new Error("the note itself didn't move");
  await page.locator(".tab", { hasText: "Trip.md" }).click();
  await until("the link in the open tab", async () => (await editorText()).includes("See [[Luggage]] and [[Nowhere]]."));
  await closeTab("Trip.md");
  await closeTab("Luggage.md");
});

await check("Today's note is made from the template", async () => {
  mkdirSync(file("Templates"));
  writeFileSync(file("Templates/Daily.md"), "# {{title}}\n\nWritten on {{date}}\n");
  const today = () => new Date().toLocaleDateString("sv"); // the local date, like 2026-12-31
  const before = today();
  await runCommand("Open today's note");
  const tab = page.locator(".tab.active", { hasText: /^\d{4}-\d\d-\d\d\.md$/ });
  const day = (await tab.innerText()).trim().replace(".md", "");
  if (day !== before && day !== today()) throw new Error(`the note is for ${day}, but today is ${before}`); // unless midnight has just passed
  if (onDisk(`Daily/${day}.md`) !== `# ${day}\n\nWritten on ${day}\n`) throw new Error(JSON.stringify(onDisk(`Daily/${day}.md`)));
  await closeTab(`${day}.md`);
});

await check("The graph of notes is drawn", async () => {
  await runCommand("Show the graph of notes");
  await page.locator(".tab.active", { hasText: "Graph" }).waitFor();
  const graph = page.locator(".notes-graph");
  await until("notes and links", async () => /^\d+ notes, [1-9]\d* links?$/.test(await graph.locator(".notes-graph-note").getAttribute("title")));
  // It is see-through where nothing is drawn.
  await until("the drawing", () => graph.locator("canvas").evaluate((c) =>
    c.getContext("2d").getImageData(0, 0, c.width, c.height).data.some((v, i) => i % 4 === 3 && v > 0)));
  await closeTab("Graph");
});

await check("A canvas opens, takes a card and keeps fields it doesn't know", async () => {
  const first = { id: "one", type: "text", text: "First **card**", x: 0, y: 0, width: 250, height: 60, later: { kept: [1, 2] } };
  writeFileSync(file("board.canvas"), JSON.stringify({ nodes: [first], edges: [], madeBy: "another program" }));
  await openFile("board.canvas");
  await page.locator(".canvas-card", { hasText: "First card" }).waitFor();
  await page.locator(".canvas-bar button", { hasText: "Add card" }).click();
  await page.locator(".canvas-edit").fill("Second card");
  await page.keyboard.press("Escape");
  await page.locator(".canvas-card", { hasText: "Second card" }).waitFor();
  await page.keyboard.press("Control+s");
  await until("the save", () => onDisk("board.canvas").includes("Second card"));
  const saved = JSON.parse(onDisk("board.canvas"));
  const added = saved.nodes[1];
  if (JSON.stringify(saved.nodes[0]) !== JSON.stringify(first) || saved.madeBy !== "another program") throw new Error(`a field is lost: ${JSON.stringify(saved)}`);
  if (saved.nodes.length !== 2 || added.type !== "text" || !added.id || ![added.x, added.y, added.width, added.height].every(Number.isFinite)) throw new Error(JSON.stringify(added));
  await closeTab("board.canvas");
});

if (has("t3")) {
  await check("T3 Code opens signed in, with the folder as a project", async () => {
    const [popup] = await Promise.all([page.waitForEvent("popup", { timeout: 100000 }), page.keyboard.press("Control+Alt+a")]);
    // The first time, it shows its own set-up page before the project.
    const wanted = popup.getByText("Set up your agents").or(popup.getByText(basename(dir))).first();
    await wanted.waitFor({ timeout: 60000 }).catch(async (err) => {
      throw new Error(`${err.message.split("\n")[0]}; at ${popup.url().split("#")[0]}; page says: ${(await popup.locator("body").innerText()).slice(0, 300)}`);
    });
    if (popup.url().includes("/pair")) throw new Error("it still asks for a sign-in");
    // Opening it again joins the same server and must not start a second one.
    const again = await page.evaluate((root) =>
      fetch("/call", { method: "POST", headers: { "X-Dewim": "1" }, body: JSON.stringify({ cmd: "t3code.open", args: { root } }) }).then((r) => r.json()), root);
    if (new URL(again.ok?.url ?? "http://none").host !== new URL(popup.url()).host) throw new Error(`the second time: ${JSON.stringify(again).replace(/token=[^"]+/, "token=…")}`);
    const added = spawnSync("t3", ["project", "add", dir], { encoding: "utf8", timeout: 30000, shell: windows });
    console.log(`      adding the folder again says: ${(added.stdout + added.stderr).trim().split("\n").at(-1)}`);
    await popup.close();
  });

  await check("The T3 Code button shows its logo", async () => {
    const logo = page.locator("#rail-apps button[title*='T3 Code'] img");
    await until("the logo", () => logo.evaluate((i) => i.naturalWidth >= 32, null, { timeout: 1000 }).catch(() => false));
  });
} else skip("T3 Code", "t3 isn't installed");

if (windows && !has("nvim")) skip("Neovim edits and saves", "nvim isn't installed");
else await check("Neovim edits and saves", async () => {
  await page.keyboard.press("Control+Shift+n");
  await page.locator(".tab", { hasText: "Neovim" }).waitFor();
  await page.waitForTimeout(1000);
  await node("b.txt").click();
  await page.waitForTimeout(500);
  await page.keyboard.type("ofrom <nvim> é");
  await page.keyboard.press("Escape");
  await page.keyboard.type(":w");
  await page.keyboard.press("Enter");
  await until("the save", () => onDisk("b.txt") === "second\nfrom <nvim> é\n").catch(async (err) => {
    const focus = await page.evaluate(() => document.activeElement?.outerHTML.slice(0, 120));
    const toasts = await page.locator("#toasts").innerText();
    throw new Error(`${err.message}; file ${JSON.stringify(onDisk("b.txt"))}; focus ${focus}; messages ${toasts}`);
  });
  // Neovim moves to another file by itself; Run has to notice.
  writeFileSync(file("c.py"), "");
  await page.keyboard.type(":e c.py");
  await page.keyboard.press("Enter");
  await page.waitForTimeout(300);
  await page.keyboard.type("iprint('run from', 'neovim')");
  await page.keyboard.press("Escape");
  await page.waitForTimeout(300);
  await page.locator(".tab-tools button[title^=Run]").click();
  await page.locator(".run-result", { hasText: "Finished" }).waitFor();
  await until("its output", async () => (await page.locator(".terminal-screen:visible .xterm-rows").innerText()).includes("run from neovim"));
  await page.locator(".terminal-tab.active .icon-button").click();
  await page.locator(".tab", { hasText: "Neovim" }).click();
  await page.keyboard.type(":qa!");
  await page.keyboard.press("Enter");
  await page.locator(".tab", { hasText: "Neovim" }).waitFor({ state: "detached" });
});

const autoSave = async (name) => {
  await page.keyboard.press("Control+,");
  await page.locator("#preview .settings-choice button", { hasText: name }).click();
  await page.locator("#preview-close").click();
};

await check("Auto save writes after a pause", async () => {
  writeFileSync(file("auto.txt"), "first\n");
  await autoSave("After a pause");
  await node("auto.txt").click();
  await page.locator(".tab.active", { hasText: "auto.txt" }).waitFor();
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("typed");
  await until("the auto save", () => onDisk("auto.txt") === "first\ntyped");
  await page.locator(".tab.dirty").waitFor({ state: "detached" });
  await autoSave("Off");
});

await check("Replace in files shows, replaces and undoes", async () => {
  writeFileSync(file("rep1.txt"), "zebra one\r\nZebra two\r\n");
  writeFileSync(file("rep2.txt"), "zebra open\n");
  await node("rep2.txt").click();
  await page.locator(".tab.active", { hasText: "rep2.txt" }).waitFor();
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+End");
  await page.keyboard.type("zebra unsaved");
  await page.locator(".tab.dirty").waitFor();
  await page.keyboard.press("Control+Shift+h");
  await page.getByLabel("Search in files", { exact: true }).fill("(z)ebra (\\w+)");
  await page.getByLabel("Replace with").fill("$2 $1oo");
  await page.locator(".search-toggle", { hasText: ".*" }).click();
  await until("the preview", async () => (await page.locator(".search-change ins").allInnerTexts()).join() === "one zoo,two Zoo,open zoo,unsaved zoo");
  if (onDisk("rep1.txt") !== "zebra one\r\nZebra two\r\n") throw new Error("the preview changed a file");
  await page.locator(".search-all").click();
  await page.locator("dialog.ask button[value=ok]").click();
  await page.locator(".search-done", { hasText: "Replaced 4 results in 2 files" }).waitFor();
  if (onDisk("rep1.txt") !== "one zoo\r\ntwo Zoo\r\n") throw new Error(JSON.stringify(onDisk("rep1.txt")));
  if (onDisk("rep2.txt") !== "zebra open\n") throw new Error("it changed a file with unsaved changes on disk");
  const code = () => page.locator("#editor .view-lines").innerText().then((t) => t.replace(/\u00a0/g, " "));
  await until("the change in the editor", async () => /open zoo[^]*unsaved zoo/.test(await code()));
  await page.locator(".search-done button").click();
  await page.locator(".search-done", { hasText: "Undone in 2 files" }).waitFor();
  if (onDisk("rep1.txt") !== "zebra one\r\nZebra two\r\n") throw new Error("undo left a change");
  await until("the undo in the editor", async () => /zebra open[^]*zebra unsaved/.test(await code()));
  await page.keyboard.press("Control+Alt+s");
  await until("the save", () => onDisk("rep2.txt") === "zebra open\nzebra unsaved");
  await page.locator("#rail button[data-panel='files']").click();
});

await check("Unsaved text comes back after kill -9", async () => {
  // A second Dewim, started without cargo so that the kill reaches it.
  const start = async () => {
    const second = spawn(`core/target/debug/examples/devserver${windows ? ".exe" : ""}`, ["dist", "1422"], { stdio: ["ignore", "pipe", "inherit"], env });
    await new Promise((ready) => second.stdout.once("data", ready));
    return second;
  };
  writeFileSync(file("crash.txt"), "saved\n");
  writeFileSync(file("crash.ipynb"), '{"cells": [], "metadata": {}, "nbformat": 4, "nbformat_minor": 5}\n');
  let second = await start();
  const other = await browser.newPage();
  other.setDefaultTimeout(10000);
  other.on("dialog", (d) => d.accept());
  try {
    await other.goto("http://127.0.0.1:1422/");
    await other.evaluate((s) => (localStorage.session = JSON.stringify(s)), { root, files: [inPage(file("crash.txt"))] });
    await other.reload();
    await other.locator("#editor .view-line", { hasText: "saved" }).click();
    await other.keyboard.press("Control+End");
    await other.keyboard.type("not saved");
    const state = join(dir, ".state");
    const backup = () => {
      try {
        return readdirSync(state, { recursive: true }).some((name) => name.endsWith(".backup") && readFileSync(join(state, name), "utf8").includes("not saved"));
      } catch {
        return false; // not there yet, or removed just now
      }
    };
    await until("the backup", backup);
    const crash = async () => {
      second.kill("SIGKILL");
      await new Promise((gone) => second.once("exit", gone));
      second = await start();
      await other.reload();
    };
    await crash();
    await other.locator(".tab.dirty", { hasText: "crash.txt" }).waitFor();
    await other.locator("#editor .view-line", { hasText: /not.saved/ }).click();
    if (onDisk("crash.txt") !== "saved\n") throw new Error("the file changed by itself");
    await other.keyboard.press("Control+s");
    await until("the save", () => onDisk("crash.txt") === "saved\nnot saved");
    await until("the backup to go", () => !backup());

    // A notebook edited as text, which is no notebook as it stands.
    await other.locator(".files .node", { hasText: "crash.ipynb" }).click();
    await other.locator(".tab.active", { hasText: "crash.ipynb" }).waitFor();
    await other.keyboard.press("Control+Shift+p");
    await other.locator(".palette-box input").fill("Open as text");
    await other.locator(".palette-item", { hasText: "Open as text" }).click();
    await other.locator("#editor .view-line", { hasText: "nbformat" }).click();
    await other.keyboard.press("Control+End");
    await other.keyboard.type("not saved");
    await until("the second backup", backup);
    await crash();
    await other.locator(".tab.dirty", { hasText: "crash.ipynb" }).waitFor();
    await other.locator("#editor .view-line", { hasText: /not.saved/ }).waitFor();
  } finally {
    await other.close();
    second.kill("SIGKILL");
  }
});

await check("Imports VS Code settings, shortcuts and snippets", async () => {
  await page.keyboard.press("Control+Shift+p");
  await page.keyboard.type("import settings");
  await page.keyboard.press("Enter");
  const preview = page.locator("#preview .vscode-import");
  await preview.getByText("Font size").waitFor();
  await preview.getByText("Shortcuts for commands that Dewim doesn't have").waitFor();
  await preview.getByRole("button", { name: "Import" }).click();
  await preview.locator(".vscode-done", { hasText: "Imported" }).waitFor();
  const saved = JSON.parse(readFileSync(join(dir, ".config", "dewim", "settings.json"), "utf8"));
  if (saved.autoSave !== "pause") throw new Error(`auto save is ${saved.autoSave}`);
  if (saved.fontSize !== 15) throw new Error(`font size is ${saved.fontSize}`);
  if (saved.editorOptions?.renderWhitespace !== "all" || saved.editorOptions?.minimap?.side !== "left") throw new Error(JSON.stringify(saved.editorOptions));
  if (saved.keys?.["palette.files"] !== "Ctrl+Alt+P") throw new Error(JSON.stringify(saved.keys));
  const snippets = readFileSync(join(own, "snippets", "python.json"), "utf8");
  if (!snippets.includes('"Main"') || !snippets.includes("// mine") || snippets.includes("not this one")) throw new Error(snippets);
  if (saved.editorKeys?.[0]?.command !== "editor.action.deleteLines") throw new Error(JSON.stringify(saved.editorKeys));
  await page.locator("#preview-close").click();
  await page.keyboard.press("Control+Alt+p");
  await page.locator(".palette-back input[placeholder^='Search files']").waitFor();
  await page.keyboard.press("Escape");
});

await check("Plugins ask first, change text in Monaco, and are stopped when they hang", async () => {
  const plugin = (id) => page.locator(`.plugin[data-id="${id}"]`);
  const command = async (text) => {
    await page.keyboard.press("Control+Shift+p");
    await page.keyboard.type(text);
    await page.keyboard.press("Enter");
  };
  await command("Plugins");
  for (const id of ["word-count", "sort-lines", "escape"]) {
    await plugin(id).getByText("Look at it…").click();
    await page.locator("dialog.ask button.primary").click();
    await plugin(id).getByText("Turn off").waitFor();
  }
  writeFileSync(file("lines.txt"), "b 10\nb 9\na\n");
  await node("lines.txt").click();
  await page.locator(".tab.active", { hasText: "lines.txt" }).waitFor();
  const status = page.locator(".plugin-status");
  await status.filter({ hasText: "5 words" }).waitFor();
  await page.locator("#editor .view-line").first().click();
  await page.keyboard.press("Control+Alt+l");
  await until("sorted lines", async () => /^a\s+b.9\s+b.10/.test((await page.locator("#editor .view-lines").innerText()).trim()));
  await page.keyboard.press("Control+a");
  await status.filter({ hasText: "5 words selected" }).waitFor();
  await page.keyboard.press("Control+s");
  await until("the save", () => onDisk("lines.txt") === "a\nb 9\nb 10\n");

  await command("Plugins");
  await plugin("escape").getByText("Start now").click();
  // Its own "Object" breaks only itself.
  const failure = page.locator(".plugin-failure");
  await failure.first().waitFor();
  await failure.getByText("Turn off").click();
  await until("a clean status bar", async () => (await status.filter({ hasText: "Found" }).count()) === 0);
  const main = join(own, "plugins", "escape", "main.js");
  writeFileSync(main, readFileSync(main, "utf8").replace(/function Object.*/, ""));
  await page.locator(".plugins button[title='Look again']").click();
  await plugin("escape").getByText("Look at the change…").click();
  await page.locator("dialog.ask button.primary").click();
  await plugin("escape").getByText("Turn off").waitFor(); // before that, the palette doesn't have its command
  await command("Escape: Spin");
  await status.filter({ hasText: "Found 0" }).waitFor();
  await failure.filter({ hasText: "stopped answering" }).waitFor({ timeout: 20000 });
  await failure.getByText("Turn off").click();
  await plugin("escape").getByText("Turn on").waitFor();
});

await check("The commit graph shows branches, and a commit's diff", async () => {
  const git = (...args) => {
    const r = spawnSync("git", ["-C", dir, "-c", "user.name=Test", "-c", "user.email=test@example.com", "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", ...args], { encoding: "utf8" });
    if (r.status !== 0) throw new Error(r.stderr);
  };
  git("init", "-q", "-b", "main");
  writeFileSync(file("graph.txt"), "before\n");
  git("add", "graph.txt");
  git("commit", "-q", "-m", "Start here");
  git("switch", "-q", "-c", "topic");
  writeFileSync(file("graph.txt"), "after\n");
  git("commit", "-q", "-am", "On the topic");
  git("switch", "-q", "main");
  git("commit", "-q", "--allow-empty", "-m", "On main");
  git("merge", "-q", "--no-ff", "-m", "Merge topic", "topic");
  await page.keyboard.press("Control+Alt+g");
  await until("four commits", async () => (await page.locator(".graph-row").count()) === 4);
  await page.locator(".graph-ref.current", { hasText: "main" }).waitFor();
  await page.locator(".graph-row", { hasText: "On the topic" }).click();
  await page.locator(".graph-details .git-open", { hasText: "graph.txt" }).click();
  await page.locator("#preview .git-diff .view-line", { hasText: "after" }).first().waitFor();
  await page.locator("#preview-close").click();
});

await check("Pull requests come from gh", async () => {
  spawnSync("git", ["-C", dir, "remote", "add", "origin", "https://github.com/me/app.git"]);
  await page.keyboard.press("Control+Alt+h");
  await page.locator(".github .row", { hasText: "A pull request" }).click();
  await page.locator(".gh-page strong", { hasText: "it" }).waitFor();
  await page.locator(".gh-page button", { hasText: "Merge…" }).waitFor();
  if (/ (comment|review|merge|create) /.test(readFileSync(join(programs, "gh-calls"), "utf8"))) throw new Error("something was sent without being asked for");
});

// The question has several lines, and a .cmd file, as the stand-in is on Windows, can't be given those.
if (windows) skip("Asks an agent about selected code from Monaco's menu", "the stand-in for the agent can't run here");
else await check("Asks an agent about selected code from Monaco's menu", async () => {
  await page.locator("#rail button[title=Files]").click();
  await node("b.txt").click();
  await page.locator(".tab.active", { hasText: "b.txt" }).waitFor();
  const line = page.locator("#editor .view-line", { hasText: "second" });
  await line.click();
  await page.keyboard.press("Control+a");
  await line.click({ button: "right" });
  await page.getByText("Ask an agent…").waitFor();
  await page.waitForTimeout(300); // Monaco ignores a click right after its menu opens.
  await page.getByText("Ask an agent…").click().catch(async (err) => {
    const menu = await page.evaluate(() => [...document.querySelectorAll(".shadow-root-host")].map((e) => [...e.shadowRoot.querySelectorAll(".action-label")].map((l) => l.outerHTML.slice(0, 160))));
    throw new Error(`${err.message.split("\n")[0]}; menus ${JSON.stringify(menu)}; focus ${await page.evaluate(() => document.activeElement?.className)}; at ${JSON.stringify(await line.boundingBox())}`);
  });
  const box = page.locator("dialog.ask");
  await box.locator("select").selectOption("claude");
  await box.locator("textarea").fill("What is this?");
  await box.locator("button[value=ok]").click();
  await until("the agent", () => existsSync(join(programs, "asked")) && readFileSync(join(programs, "asked"), "utf8") !== "");
  const asked = readFileSync(join(programs, "asked"), "utf8");
  if (!asked.startsWith("What is this?\n\nFile: b.txt, line") || !asked.includes("second")) throw new Error(asked);
});

if (windows) skip("An SSH address can't be an option for ssh", "folders over SSH need sshfs, which Windows doesn't have");
else await check("An SSH address can't be an option for ssh", async () => {
  await page.keyboard.press("Control+Shift+p");
  await page.keyboard.type("folder over ssh");
  await page.keyboard.press("Enter");
  await page.locator("dialog.ask input").fill("-oProxyCommand=id");
  await page.keyboard.press("Enter");
  await page.locator(".toast", { hasText: "isn't an address" }).waitFor();
});

await check("No script errors", async () => {
  if (problems.length) throw new Error([...new Set(problems)].join(" | "));
});

await browser.close();
server.kill();
papers.close();
process.exit(failed ? 1 : 0);
