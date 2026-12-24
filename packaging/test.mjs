// Starts the installed Dewim through tauri-driver and checks the command line,
// the shared window and the remembered size.
//   xvfb-run -a node packaging/test.mjs      (close Dewim first)
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const dir = mkdtempSync(join(tmpdir(), "dewim-package-"));
mkdirSync(join(dir, "run"));
chmodSync(join(dir, "run"), 0o700);
mkdirSync(join(dir, "folder"));
for (const name of ["a.py", "b é.txt", "folder/c.txt"]) writeFileSync(join(dir, name), "one\ntwo\nthree\n");
const env = {
  ...process.env,
  XDG_RUNTIME_DIR: join(dir, "run"),
  XDG_CONFIG_HOME: join(dir, "config"),
  XDG_DATA_HOME: join(dir, "data"),
  XDG_CACHE_HOME: join(dir, "cache"),
  WEBKIT_DISABLE_DMABUF_RENDERER: "1", // no graphics card here
};
const socket = join(dir, "run/dewim.sock");
const saved = join(dir, "config/dewim/window.json");

const driver = spawn("tauri-driver", [], { stdio: "inherit", env });
const base = "http://127.0.0.1:4444/session";
async function send(method, path, body) {
  const res = await fetch(base + path, { method, headers: { "Content-Type": "application/json" }, body: body && JSON.stringify(body) });
  const { value } = await res.json();
  if (value?.error) throw new Error(`${value.error}: ${value.message}`);
  return value;
}

let failed = 0;
let id;
const js = (script, ...args) => send("POST", `/${id}/execute/sync`, { script, args });
async function until(what, test) {
  for (let i = 0; i < 100; i++) {
    if (await test()) return;
    await sleep(150);
  }
  throw new Error(`Timed out waiting for ${what}. ${id ? `On screen: ${(await js("return document.body.innerText")).slice(0, 400)}` : ""}`);
}
async function check(name, run) {
  try {
    await run();
    console.log(`ok    ${name}`);
  } catch (err) {
    failed++;
    console.log(`::error title=${name}::${String(err.message ?? err).replace(/\n/g, " | ")}`);
  }
}
async function open(...args) {
  const caps = { alwaysMatch: { browserName: "wry", "tauri:options": { application: "/usr/bin/dewim", args } } };
  id = (await send("POST", "", { capabilities: caps })).sessionId;
}
const activeTab = (name) => until(`the tab ${name}`, () => js("return !!document.querySelector('.tab.active')?.innerText.includes(arguments[0])", name));
/** Runs `dewim` a second time, which must hand its arguments over and stop. */
function again(...args) {
  const r = spawnSync("dewim", args, { env, cwd: dir, encoding: "utf8", timeout: 20000 });
  if (r.status !== 0 || r.stderr) throw new Error(`the second start ended with ${r.status ?? r.signal}: ${r.stderr}`);
}

await check("The version matches the package", () => {
  const app = execFileSync("dewim", ["--version"], { encoding: "utf8" }).trim();
  const [, version] = execFileSync("pacman", ["-Q", "dewim"], { encoding: "utf8" }).trim().split(" ");
  if (app !== `dewim ${version.replace(/-\d+$/, "")}`) throw new Error(`${app}, but the package is ${version}`);
});

await sleep(2000);
await check("A file from the command line opens at its line", async () => {
  await open(`${join(dir, "a.py")}:2:3`);
  await activeTab("a.py");
  await until("the cursor", () => js("return document.querySelector('#status-pos').textContent === 'Line 2, column 3'"));
});
if (id) {
  await check("A second start opens its file in the same window", async () => {
    again("b é.txt");
    await activeTab("b é.txt");
    if (!(await js("return document.querySelector('#tabs').innerText.includes('a.py')"))) throw new Error("the first tab is gone");
  });
  await check("A file:// address and a folder open", async () => {
    again("folder", `file://${encodeURI(join(dir, "folder/c.txt"))}`);
    await activeTab("c.txt");
    await until("the folder", () => js("return !!document.querySelector('.files .node[title$=\"folder/c.txt\"]')"));
  });
  await check("The window's size is saved", async () => {
    const [window] = execFileSync("xdotool", ["search", "--onlyvisible", "--name", "^Dewim$"], { encoding: "utf8" }).split("\n");
    execFileSync("xdotool", ["windowsize", "--sync", window, "900", "610"]);
    await until("window.json", () => existsSync(saved) && JSON.parse(readFileSync(saved, "utf8")).width === 900);
  });
  await send("DELETE", `/${id}`).catch(() => {});
  id = undefined;
  await check("Another start has the same size", async () => {
    // WebDriver may kill the app, which leaves its socket behind.
    await until("Dewim to close", () => spawnSync("pgrep", ["-x", "dewim"]).status !== 0);
    console.log(`the old socket is ${existsSync(socket) ? "still there" : "gone"}`);
    await open();
    await until("the page", () => js("return !!document.querySelector('#rail button')"));
    const size = await js("return [innerWidth, innerHeight].join('x')");
    if (size !== "900x610") throw new Error(`the page is ${size}`);
  });
  if (id) await send("DELETE", `/${id}`).catch(() => {});
}
driver.kill();
process.exit(failed ? 1 : 0);
