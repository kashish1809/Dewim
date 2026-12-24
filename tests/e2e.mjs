// Drives the built app in Chrome with the real backend, Monaco and Neovim.
//   npm run build && node tests/e2e.mjs
import { spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import { chromium } from "playwright-core";

const dir = mkdtempSync(join(tmpdir(), "dewim-e2e-"));
const file = (name) => join(dir, name);
writeFileSync(file("a.py"), "x = 1\n");
writeFileSync(file("b.txt"), "second\n");
writeFileSync(file("notes.md"), "# Title\n\nMath $x^2$\n\n<img src=x onerror=\"document.title='bad'\">\n");
writeFileSync(file("nb.ipynb"), JSON.stringify({
  cells: [{ cell_type: "code", execution_count: null, metadata: {}, outputs: [], source: ["6 * 7"] }],
  metadata: {}, nbformat: 4, nbformat_minor: 5,
}));

const server = spawn("cargo", ["run", "-q", "--manifest-path", "core/Cargo.toml", "--example", "devserver", "--", "dist", "1421"], {
  stdio: ["ignore", "pipe", "inherit"],
  env: { ...process.env, XDG_CONFIG_HOME: join(dir, ".config") },
});
await new Promise((ready) => server.stdout.once("data", ready));

const browser = await chromium.launch({ channel: "chrome" });
const page = await browser.newPage({ viewport: { width: 1300, height: 800 } });
page.setDefaultTimeout(10000);
const problems = [];
// Monaco rejects work it drops when a file closes with "Canceled"; that is normal.
page.on("pageerror", (e) => e.message !== "Canceled" && problems.push(e.message));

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
async function until(what, test) {
  for (let i = 0; i < 100; i++) {
    if (await test()) return;
    await page.waitForTimeout(100);
  }
  throw new Error(`Timed out waiting for ${what}`);
}
const node = (name) => page.locator(`.files .node[title="${file(name)}"]`);
const onDisk = (name) => readFileSync(file(name), "utf8");

await page.goto("http://127.0.0.1:1421/");
await page.evaluate((root) => (localStorage.session = JSON.stringify({ root, files: [] })), dir);
await page.reload();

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
  await page.locator("#preview select").first().waitFor();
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
  await page.locator("#notice button", { hasText: "Trust folder" }).click();
  await page.locator("#notice").waitFor({ state: "hidden" });
  const trusted = await page.evaluate((root) =>
    fetch("/call", { method: "POST", headers: { "X-Dewim": "1" }, body: JSON.stringify({ cmd: "trust.get", args: { root } }) }).then((r) => r.json()), dir);
  if (trusted.ok !== true) throw new Error(JSON.stringify(trusted));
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
  await page.keyboard.type(`echo $((6*7)) > ${file("term.out")}`);
  await page.keyboard.press("Enter");
  await until("the command", () => { try { return onDisk("term.out") === "42\n"; } catch { return false; } });
  await page.locator("#bottom-close").click();
});

if (spawnSync("t3", ["--version"]).status === 0) {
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
      fetch("/call", { method: "POST", headers: { "X-Dewim": "1" }, body: JSON.stringify({ cmd: "t3code.open", args: { root } }) }).then((r) => r.json()), dir);
    if (new URL(again.ok?.url ?? "http://none").host !== new URL(popup.url()).host) throw new Error(`the second time: ${JSON.stringify(again).replace(/token=[^"]+/, "token=…")}`);
    const added = spawnSync("t3", ["project", "add", dir], { encoding: "utf8", timeout: 30000 });
    console.log(`      adding the folder again says: ${(added.stdout + added.stderr).trim().split("\n").at(-1)}`);
    await popup.close();
  });
} else console.log("skip  T3 Code (t3 isn't installed)");

await check("Neovim edits and saves", async () => {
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

await check("No script errors", async () => {
  if (problems.length) throw new Error([...new Set(problems)].join(" | "));
});

await browser.close();
server.kill();
process.exit(failed ? 1 : 0);
