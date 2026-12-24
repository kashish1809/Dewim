// Checks Dewim against the real ONLYOFFICE programs, with the app in Chrome.
//   npm run build
//   xvfb-run -a node tests/office.mjs desktop    needs ONLYOFFICE's desktop app and xdotool
//   node tests/office.mjs editor                 needs Docker, downloads the document server
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { crc32 } from "node:zlib";
import { chromium } from "playwright-core";

const part = process.argv[2];
if (!["desktop", "editor"].includes(part)) throw new Error("say which part: desktop or editor");
const PORT = 1431;
const dir = mkdtempSync(join(tmpdir(), "dewim-office-"));
const shots = process.env.SHOTS ?? join(dir, "shots");
mkdirSync(shots, { recursive: true });
const file = (name) => join(dir, name);
const run = (cmd, ...args) => {
  try {
    return execFileSync(cmd, args, { encoding: "utf8", stdio: ["ignore", "pipe", "pipe"] });
  } catch (err) {
    return err.stdout ?? "";
  }
};

// ---- Sample documents ----

/** A zip archive without compression. */
function zip(files) {
  const parts = [];
  const list = [];
  let at = 0;
  for (const [name, text] of Object.entries(files)) {
    const data = Buffer.from(text);
    const about = Buffer.alloc(26);
    about.writeUInt16LE(20, 0);
    about.writeUInt16LE(0x21, 8); // 1 January 1980
    about.writeUInt32LE(crc32(data), 10);
    about.writeUInt32LE(data.length, 14);
    about.writeUInt32LE(data.length, 18);
    about.writeUInt16LE(name.length, 22);
    const rest = Buffer.alloc(14);
    rest.writeUInt32LE(at, 10);
    list.push(Buffer.from("PK\x01\x02\x14\x00", "latin1"), about, rest, Buffer.from(name));
    const local = [Buffer.from("PK\x03\x04", "latin1"), about, Buffer.from(name), data];
    parts.push(...local);
    at += Buffer.concat(local).length;
  }
  const dirs = Buffer.concat(list);
  const end = Buffer.alloc(22);
  end.write("PK\x05\x06", "latin1");
  end.writeUInt16LE(Object.keys(files).length, 8);
  end.writeUInt16LE(Object.keys(files).length, 10);
  end.writeUInt32LE(dirs.length, 12);
  end.writeUInt32LE(at, 16);
  return Buffer.concat([...parts, dirs, end]);
}

const XML = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n';
const docx = (text) => zip({
  "[Content_Types].xml": `${XML}<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>`,
  "_rels/.rels": `${XML}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>`,
  "word/document.xml": `${XML}<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>${text}</w:t></w:r></w:p></w:body></w:document>`,
});
/** The words in a document on disk. One word may be split over several elements. */
const words = (name) => run("unzip", "-p", file(name), "word/document.xml").replace(/<[^>]+>/g, "");

// ---- Dewim, and checking ----

const server = spawn("cargo", ["run", "-q", "--manifest-path", "core/Cargo.toml", "--example", "devserver", "--", process.env.DIST ?? "dist", String(PORT)], {
  stdio: ["ignore", "pipe", "inherit"],
  env: { ...process.env, XDG_CONFIG_HOME: join(dir, ".config") },
});
await new Promise((ready) => server.stdout.once("data", ready));
const stopped = new Promise((done) => server.once("exit", done));

async function call(cmd, args = {}) {
  const res = await fetch(`http://127.0.0.1:${PORT}/call`, { method: "POST", headers: { "X-Dewim": "1" }, body: JSON.stringify({ cmd, args }) });
  const out = await res.json();
  if ("error" in out) throw new Error(out.error);
  return out.ok;
}

const browser = await chromium.launch({ channel: "chrome" });
const page = await browser.newPage({ viewport: { width: 1300, height: 800 } });
page.setDefaultTimeout(15000);
const problems = [];
page.on("pageerror", (e) => problems.push(e.message));
/** Errors on the console of the page and of ONLYOFFICE's frames. */
const logged = [];
page.on("console", (m) => m.type() === "error" && logged.push(m.text().slice(0, 300)));
page.on("dialog", (d) => d.accept());
// What the editor's page tells Dewim.
await page.addInitScript(() => {
  if (window !== top) return;
  window.told = [];
  window.addEventListener("message", (e) => e.data?.source === "dewim-office" && window.told.push(e.data));
});

const escape = (text) => text.replace(/%/g, "%25").replace(/\r?\n/g, "%0A");
let failed = 0;
async function check(name, test) {
  const start = Date.now();
  try {
    await test();
    console.log(`ok    ${name} (${Math.round((Date.now() - start) / 1000)} s)`);
    return true;
  } catch (err) {
    failed++;
    const text = String(err.message ?? err).split("\n").slice(0, 24).join(" ").replace(/\x1b\[\d+m/g, "");
    const said = await page.locator(".office:visible .office-text, #toasts").allInnerTexts().catch(() => []);
    const told = await page.evaluate(() => JSON.stringify(window.told.slice(-6))).catch(() => "");
    console.log(`::error title=${name}::${escape(`${text} | on screen: ${said.join(" / ")} | editor: ${told}`)}`);
    return false;
  } finally {
    await page.screenshot({ path: join(shots, `${part}-${name.replace(/\W+/g, "-")}.png`) }).catch(() => {});
  }
}
async function until(what, seconds, test) {
  for (const end = Date.now() + seconds * 1000; ; ) {
    const value = await test();
    if (value) return value;
    if (Date.now() > end) throw new Error(`Timed out waiting for ${typeof what === "function" ? await what() : what}`);
    await sleep(200);
  }
}
const node = (name) => page.locator(`.files .node[title="${file(name)}"]`);
const tab = (name) => page.locator(".tab", { hasText: name });

async function openFolder() {
  await page.goto(`http://127.0.0.1:${PORT}/`);
  await page.evaluate((root) => (localStorage.session = JSON.stringify({ root, files: [] })), dir);
  await page.reload();
}

// ---- The desktop app ----

const NAME = "Quarterly report é.docx";

/** Processes that have the document's path among their arguments. */
function holders() {
  return readdirSync("/proc").filter((p) => /^\d+$/.test(p)).flatMap((pid) => {
    try {
      const args = readFileSync(`/proc/${pid}/cmdline`, "utf8").split("\0");
      return args.includes(file(NAME)) ? [{ pid: Number(pid), args }] : [];
    } catch {
      return []; // it ended meanwhile
    }
  });
}
const titles = () => run("xdotool", "search", "--onlyvisible", "--name", ".").split("\n").filter(Boolean)
  .map((id) => run("xdotool", "getwindowname", id).trim()).filter(Boolean);
const screen = (name) => run("import", "-window", "root", join(shots, `${name}.png`));

async function desktop() {
  writeFileSync(file(NAME), docx("Hello from Dewim"));
  await openFolder();

  await check("Dewim finds the installed program and its icon", async () => {
    const s = await call("onlyoffice.status");
    const files = run("sh", "-c", "dpkg -L onlyoffice-desktopeditors | grep -E '^/usr/(bin|share/(icons|pixmaps|applications))/.*\\.?[a-z]+$'").split("\n").join(" ");
    if (!s.installed) throw new Error(`the program was not found; the package has ${files}`);
    if (!/^data:image\/(png|svg\+xml);base64,.{100}/.test(s.icon ?? "")) throw new Error(`no icon; the package has ${files}`);
  });

  const button = page.locator("#rail .rail-app[aria-label=ONLYOFFICE]");
  await check("The rail button and the document's button show the icon", async () => {
    await node(NAME).click();
    await tab(NAME).waitFor();
    for (const b of [button, page.locator(".office:visible .app-button")]) {
      await until("the icon to load", 10, () => b.locator("img").evaluate((i) => i.naturalWidth > 0).catch(() => false));
    }
    if ((await button.innerText()).trim()) throw new Error("the rail button shows its name beside the icon");
    if ((await button.getAttribute("aria-label")) !== "ONLYOFFICE") throw new Error("the rail button has no name");
  });

  let app = [];
  await check("The rail button opens the document in ONLYOFFICE", async () => {
    await button.click();
    app = await until("a process with the document's path", 20, () => holders().length && holders()).catch((err) => {
      // Dewim lets the app run on its own, so its messages are only seen this way.
      const alone = spawnSync("onlyoffice-desktopeditors", [file(NAME)], { encoding: "utf8", timeout: 15000 });
      const libs = run("sh", "-c", "ldd /opt/onlyoffice/desktopeditors/DesktopEditors | grep 'not found'");
      throw new Error(`${err.message}. Started by hand: exit ${alone.status} ${alone.signal ?? ""}; ${(alone.stdout + alone.stderr).trim().split("\n").slice(-6).join(" / ")}; missing libraries: ${libs.trim() || "none"}; running: ${run("sh", "-c", "ps -eo args | grep -i [d]esktopeditors").trim().slice(0, 400) || "nothing"}`);
    });
    await until(() => `a window. Windows: ${JSON.stringify(titles())}; processes: ${JSON.stringify(holders())}`, 90, () =>
      titles().some((t) => /onlyoffice|Quarterly report/i.test(t)));
    await sleep(10000); // long enough to load the document, or to crash
    screen("desktop-open");
    app = holders();
    if (!app.length) throw new Error("the program ended soon after it started");
    console.log(`::notice title=ONLYOFFICE windows::${escape(`${JSON.stringify(titles())}; files beside the document: ${readdirSync(dir).join(", ")}; program: ${app.map((p) => p.args[0]).join(", ")}`)}`);
  });

  await check("ONLYOFFICE stays open when Dewim stops", async () => {
    if (!app.length) throw new Error("it never started");
    server.kill();
    await stopped;
    await sleep(5000);
    screen("desktop-after");
    const left = holders().map((p) => p.pid);
    if (!app.some((p) => left.includes(p.pid))) throw new Error("it closed together with Dewim");
    if (!titles().some((t) => /onlyoffice|Quarterly report/i.test(t))) throw new Error(`its window is gone; windows: ${JSON.stringify(titles())}`);
  });
  for (const { pid } of holders()) process.kill(pid);
}

// ---- The editor inside Dewim ----

async function editor() {
  writeFileSync(file("letter.docx"), docx("Hello from Dewim"));
  await openFolder();

  const wrapper = page.locator("iframe.office-frame:visible");
  const inside = page.frameLocator("iframe.office-frame:visible").frameLocator("iframe");
  const told = (type) => page.evaluate((t) => window.told.some((m) => m.type === t), type);
  const dirty = async (name) => ((await tab(name).getAttribute("class")) ?? "").includes("dirty");

  /** Wait until the document can be edited, and click into it. */
  async function enter(seconds = 120) {
    await until("the editor to load the document", seconds, () => told("ready"));
    const canvas = inside.locator("#editor_sdk");
    await canvas.waitFor();
    // Its loading cover goes shortly after the document is ready.
    await inside.locator("#loading-mask, .asc-loadmask").first().waitFor({ state: "hidden", timeout: 30000 }).catch(() => {});
    await sleep(2000);
    const box = await canvas.boundingBox();
    await page.mouse.click(box.x + box.width / 2, box.y + box.height / 3);
    await sleep(500);
  }
  /** What is on top of the document, and what has the focus. */
  const describe = () => inside.locator("body").evaluate((body) => {
    const about = (e) => (e ? `${e.tagName}#${e.id}.${String(e.className).slice(0, 60)}` : "nothing");
    const box = document.querySelector("#editor_sdk").getBoundingClientRect();
    const seen = (e) => e.offsetParent !== null || getComputedStyle(e).position === "fixed";
    const windows = [...body.querySelectorAll(".asc-window, .modal, .synch-tip-root, .asc-synchronizetip, [role=dialog], [role=alert]")].filter(seen);
    return JSON.stringify({
      top: about(document.elementFromPoint(box.x + box.width / 2, box.y + box.height / 3)),
      focus: about(document.activeElement),
      windows: windows.map((w) => `${about(w)}: ${w.innerText.replace(/\s+/g, " ").slice(0, 200)}`),
      header: document.querySelector("#toolbar, .toolbar")?.innerText.replace(/\s+/g, " ").slice(0, 150),
    });
  }).catch((err) => `can't look inside: ${err.message.split("\n")[0]}`);
  const saved = (name, word, seconds = 40) =>
    until(() => `"${word}" in ${name}, which has: ${words(name).slice(0, 200)}`, seconds, () => words(name).includes(word));
  const clean = (name) => until("the unsaved mark to go", 40, async () => !(await dirty(name)));

  const up = await check("Set up editing with the buttons", async () => {
    await node("letter.docx").click();
    await page.getByRole("button", { name: "Edit inside Dewim (experimental)" }).click();
    const download = page.getByRole("button", { name: "Download and start" });
    await download.or(wrapper).first().waitFor({ timeout: 60000 });
    if (await download.isVisible()) await download.click();
    const again = page.getByRole("button", { name: "Try again" });
    await wrapper.or(again).first().waitFor({ timeout: 900000 });
    if (await again.isVisible()) throw new Error("setting up failed");
  });
  const real = up && (await check("The editor opens the document", () => enter()));
  if (real) {
    await check("Typing and Ctrl+S change the file", async () => {
      // The editor says it is ready a little before it takes keys, so try again until it does.
      for (let i = 1; ; i++) {
        await page.keyboard.press("Control+Home");
        await page.keyboard.type("Zanzibar ", { delay: 40 });
        try {
          await until("the unsaved mark", 8, () => dirty("letter.docx"));
          break;
        } catch (err) {
          if (i === 5) {
            const log = run("sh", "-c", "docker logs dewim-onlyoffice 2>&1 | tail -5; docker exec dewim-onlyoffice sh -c 'grep -hiE \"error|warn\" /var/log/onlyoffice/documentserver/*/*.log | tail -8'");
            throw new Error(`${err.message}; ${await describe()}; console: ${logged.slice(-6).join(" ~ ")}; server: ${log.slice(-1800)}`);
          }
          const box = await inside.locator("#editor_sdk").boundingBox();
          await page.mouse.click(box.x + box.width / 2, box.y + box.height / 3);
        }
      }
      await page.keyboard.press("Control+s");
      await saved("letter.docx", "Zanzibar");
      await clean("letter.docx");
      if (!words("letter.docx").includes("Hello from Dewim")) throw new Error(`the old text is gone: ${words("letter.docx").slice(0, 200)}`);
    });
  } else {
    console.log(`::error title=Document server log::${escape(run("docker", "logs", "--tail", "25", "dewim-onlyoffice").slice(-1500) || "none")}`);
  }

  await check("No script errors", async () => {
    if (problems.length) throw new Error([...new Set(problems)].join(" | "));
  });
}

await (part === "desktop" ? desktop() : editor());
await browser.close();
if (server.exitCode === null && !server.killed) server.kill();
await stopped;
// It was made with this test's secret, so Dewim itself couldn't use it.
if (part === "editor") run("docker", "rm", "-f", "dewim-onlyoffice");
process.exit(failed ? 1 : 0);
