// Starts the real desktop app and checks that its web view (WebKitGTK, or WebView2 on Windows),
// the security policy, Monaco and the backend work together. On Linux through tauri-driver; on
// Windows with Edge's own driver, which is downloaded when the one at hand doesn't fit. With
// SHOTS=folder it leaves a picture of each check that failed there, and the driver's log.
//   npx tauri build --debug --no-bundle && node tests/window.mjs
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const windows = process.platform === "win32";
const program = resolve(`src-tauri/target/debug/dewim${windows ? ".exe" : ""}`);
/** A new folder. Windows may name the one for temporary files in short, as RUNNER~1, which Dewim writes out. */
const newFolder = (name) => {
  const made = mkdtempSync(join(tmpdir(), name));
  return windows ? realpathSync.native(made) : made;
};
/** A path as Dewim's page has it. */
const shown = (path) => (windows ? path.replaceAll("\\", "/") : path);

const dir = newFolder("dewim-window-");
writeFileSync(join(dir, "a.py"), "x = 1\n");
writeFileSync(join(dir, "notes.md"), "# Title\n\nMath $x^2$\n");
// For GitPilot. Not inside the folder above, as trusting that one would cover it.
const repo = newFolder("dewim-window-repo-");
// A tiny PDF without a cross-reference table, which PDF.js rebuilds.
writeFileSync(join(dir, "p.pdf"), `%PDF-1.4
1 0 obj<</Type/Catalog/Pages 2 0 R>>endobj
2 0 obj<</Type/Pages/Kids[3 0 R]/Count 1>>endobj
3 0 obj<</Type/Page/Parent 2 0 R/MediaBox[0 0 200 200]/Contents 4 0 R/Resources<</Font<</F 5 0 R>>>>>>endobj
4 0 obj<</Length 40>>stream
BT /F 24 Tf 20 100 Td (Hello PDF) Tj ET 
endstream endobj
5 0 obj<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>endobj
trailer<</Root 1 0 R>>
`);

// A plugin that looks for ways out of its worker, and says in the status bar what it found.
const plugin = join(dir, ".config", "dewim", "plugins", "escape");
mkdirSync(plugin, { recursive: true });
writeFileSync(join(plugin, "plugin.json"), JSON.stringify({ id: "escape", name: "Escape", version: "1", dewim: 1, start: true }));
writeFileSync(join(plugin, "main.js"), `
  const names = ["fetch", "XMLHttpRequest", "WebSocket", "EventSource", "importScripts", "Worker", "BroadcastChannel", "caches", "indexedDB", "navigator", "location", "postMessage", "eval", "Function", "WebAssembly", "webkit", "chrome"];
  const found = names.filter((name) => name in globalThis);
  for (const f of [() => {}, async () => {}]) try { f.constructor("return 1"); found.push("code from text"); } catch {}
  dewim.status.set(found.length ? "Found " + found.join(", ") : "Nothing found");
`);

// The test's own folders, not yours: GitPilot keeps its repositories under XDG_DATA_HOME, and Dewim
// its copies of unsaved text under XDG_STATE_HOME. The next run would bring those back as unsaved tabs.
const env = { ...process.env, XDG_CONFIG_HOME: join(dir, ".config"), XDG_DATA_HOME: join(dir, ".local", "share"), XDG_STATE_HOME: join(dir, ".local", "state") };

// ---------- Windows: Edge's driver, and Dewim itself ----------

const DEBUG_PORT = 9444;
const log = join(dir, "driver.log");
/** Dewim on Windows, where this test starts it itself. */
let app;
let said = "";

/** The version of WebView2 that programs get. */
function webviewVersion() {
  const key = "Microsoft\\EdgeUpdate\\Clients\\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}";
  for (const place of [`HKLM\\SOFTWARE\\WOW6432Node\\${key}`, `HKCU\\Software\\${key}`, `HKLM\\SOFTWARE\\${key}`]) {
    const version = /\d+(\.\d+){3}/.exec(spawnSync("reg", ["query", place, "/v", "pv"], { encoding: "utf8" }).stdout ?? "")?.[0];
    if (version && version !== "0.0.0.0") return version;
  }
  const folder = join(process.env["ProgramFiles(x86)"] ?? "C:\\Program Files (x86)", "Microsoft", "EdgeWebView", "Application");
  const found = existsSync(folder) ? readdirSync(folder).filter((f) => /^\d+(\.\d+){3}$/.test(f)) : [];
  if (!found.length) throw new Error("WebView2 isn't installed");
  return found.sort((a, b) => parseInt(a) - parseInt(b)).at(-1);
}

/** Edge's driver for that WebView2. Both must have the same first number. */
async function edgeDriver(version) {
  const major = parseInt(version);
  const here = [process.env.EDGEWEBDRIVER && join(process.env.EDGEWEBDRIVER, "msedgedriver.exe"), "msedgedriver.exe"].filter(Boolean);
  for (const file of here) {
    const its = /\d+(\.\d+){3}/.exec(spawnSync(file, ["--version"], { encoding: "utf8" }).stdout ?? "")?.[0];
    console.log(`WebView2 is ${version}, ${file} is ${its ?? "not there"}`);
    if (parseInt(its) === major) return file;
  }
  const server = "https://msedgedriver.microsoft.com";
  let res = await fetch(`${server}/${version}/edgedriver_win64.zip`);
  if (!res.ok) {
    // Not every version has a driver of its own; the newest one of the same number fits too.
    const latest = await fetch(`${server}/LATEST_RELEASE_${major}_WINDOWS`);
    const name = new TextDecoder("utf-16le").decode(await latest.arrayBuffer()).trim();
    res = await fetch(`${server}/${name}/edgedriver_win64.zip`);
    if (!res.ok) throw new Error(`there is no driver for WebView2 ${version}`);
  }
  const into = join(dir, "driver");
  mkdirSync(into);
  writeFileSync(join(into, "driver.zip"), Buffer.from(await res.arrayBuffer()));
  // Windows' own tar reads zip files; Git's doesn't.
  execFileSync(join(process.env.SystemRoot ?? "C:\\Windows", "System32", "tar.exe"), ["-xf", "driver.zip"], { cwd: into });
  console.log("Downloaded the driver that fits");
  return join(into, "msedgedriver.exe");
}

/**
 * Starts Dewim with its web view open to the driver. Edge's driver could start it too, but then
 * Dewim might get options that are meant for a browser, and nobody would see why it ended.
 */
async function startApp() {
  app = spawn(program, [], {
    env: { ...env, DEWIM_TEST_PORT: String(DEBUG_PORT), WEBVIEW2_USER_DATA_FOLDER: join(dir, "webview") },
    stdio: ["ignore", "pipe", "pipe"],
  });
  for (const stream of [app.stdout, app.stderr]) stream.setEncoding("utf8").on("data", (text) => (said += text));
  app.on("error", (err) => (said += err));
  let seen = "";
  for (let i = 0; i < 240; i++) {
    await sleep(250);
    if (app.exitCode !== null) break;
    const pages = await fetch(`http://127.0.0.1:${DEBUG_PORT}/json/list`).then((r) => r.json(), (err) => ((seen = `nothing at the port (${err.cause?.code ?? err.message})`), []));
    if (pages.length) seen = `pages: ${pages.map((p) => `${p.type} ${p.url}`).join(", ")}`;
    if (pages.some((p) => p.type === "page" && /tauri\.localhost/.test(p.url))) return;
  }
  const end = app.exitCode === null ? "is running, but its web view doesn't answer" : `ended with ${app.exitCode}`;
  throw new Error(`Dewim ${end}, ${seen}. It said: ${said || "nothing"}`);
}

/** Runs PowerShell with Windows' calls for windows at hand as [Win.Api], and Dewim's window as $w. */
const desktop = (script) =>
  execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", `
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -Namespace Win -Name Api -MemberDefinition '
      [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr w, int x, int y, int width, int height, bool draw);
      [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr w, int how);
      [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr w);
      [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();'
    $w = (Get-Process -Id ${app.pid}).MainWindowHandle
    ${script}`], { encoding: "utf8" }).trim();
const MINIMIZE = 6;
const RESTORE = 9;

const driver = windows
  ? spawn(await edgeDriver(webviewVersion()), ["--port=4444", "--verbose", `--log-path=${log}`], { stdio: "ignore" })
  : spawn("tauri-driver", [], { stdio: "inherit", env });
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
async function until(what, script, ...args) {
  for (let i = 0; i < 100; i++) {
    if (await js(script, ...args)) return;
    await sleep(150);
  }
  throw new Error(`Timed out waiting for ${what}. On screen: ${(await js("return document.body.innerText")).slice(0, 400)}`);
}
async function check(name, run) {
  try {
    await run();
    console.log(`ok    ${name}`);
  } catch (err) {
    failed++;
    console.log(`::error title=${name}::${String(err.message ?? err).replace(/\n/g, " | ")}`);
    if (!process.env.SHOTS || !id) return;
    mkdirSync(process.env.SHOTS, { recursive: true });
    const picture = await send("GET", `/${id}/screenshot`).catch(() => null);
    if (picture) writeFileSync(join(process.env.SHOTS, `${name.replace(/[^\w]+/g, "-")}.png`), picture, "base64");
  }
}
const open = (name) => js(`document.querySelector('.files .node[title="' + arguments[0] + '"]').click()`, shown(join(dir, name)));

await sleep(2000);
await check("The window opens", async () => {
  if (windows) await startApp();
  const alwaysMatch = windows
    ? { browserName: "webview2", "ms:edgeOptions": { debuggerAddress: `127.0.0.1:${DEBUG_PORT}` } }
    : { browserName: "wry", "tauri:options": { application: program } };
  id = (await send("POST", "", { capabilities: { alwaysMatch } })).sessionId;
  await until("the welcome page", "return !!document.querySelector('#rail button')");
  await js("localStorage.session = JSON.stringify({ root: arguments[0], files: [] })", shown(dir));
  await send("POST", `/${id}/refresh`, {});
});
if (id) {
  await check("The backend answers and the tree fills", () => until("a.py", "return !!document.querySelector('.files .node[title$=\"a.py\"]')"));
  await check("A new folder asks whether to trust it", async () => {
    await until("the trust question", "return !!document.querySelector('dialog.trust button[value=no]')");
    await js("document.querySelector('dialog.trust button[value=no]').click()");
    await until("restricted mode", "return !document.querySelector('dialog.trust') && !document.querySelector('#status-trust').hidden");
  });
  if (windows) {
    await check("F5 and Ctrl+R reach the page and don't load it again", async () => {
      await js("window.pressed = []; window.addEventListener('keydown', (e) => window.pressed.push(e.key), true)");
      // Keys from the driver go past WebView2's own, so these are typed as a person would.
      const inFront = desktop(`
        (New-Object -ComObject WScript.Shell).AppActivate(${app.pid}) | Out-Null
        Start-Sleep -Milliseconds 800
        if ([Win.Api]::GetForegroundWindow() -eq $w) {
          [System.Windows.Forms.SendKeys]::SendWait('{F5}'); Start-Sleep -Milliseconds 800
          [System.Windows.Forms.SendKeys]::SendWait('^r'); Start-Sleep -Milliseconds 1500
          'yes'
        }`);
      if (inFront !== "yes") return console.log("skip  the keys (Dewim's window didn't come to the front)");
      const pressed = await js("return window.pressed ?? null");
      if (!pressed) throw new Error("the page was loaded again");
      if (!pressed.includes("F5") || !pressed.includes("r")) throw new Error(`the page got only ${JSON.stringify(pressed)}`);
    });
    await check("The window's place is remembered, and not where Windows puts a minimised one", async () => {
      const file = join(dir, ".config", "dewim", "window.json");
      const saved = () => (existsSync(file) ? JSON.parse(readFileSync(file, "utf8")) : {});
      // The first time, all of the window is above the taskbar. Its size doesn't count its title bar.
      if ((await js("return devicePixelRatio")) === 1) {
        const bottom = Number(desktop("[System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea.Bottom"));
        const first = saved();
        if (!(first.y >= 0 && first.y + 31 + first.height <= bottom)) throw new Error(`it opened at ${JSON.stringify(first)}, with the taskbar at ${bottom}`);
      }
      desktop("[Win.Api]::MoveWindow($w, 60, 40, 900, 620, $true) | Out-Null");
      for (let i = 0; i < 40 && saved().x !== 60; i++) await sleep(150);
      const place = saved();
      if (place.x !== 60 || place.y !== 40 || !(place.width > 800 && place.width <= 900)) throw new Error(`it is ${JSON.stringify(place)}`);
      desktop(`[Win.Api]::ShowWindow($w, ${MINIMIZE}) | Out-Null`);
      await sleep(1500);
      const after = JSON.stringify(saved());
      desktop(`[Win.Api]::ShowWindow($w, ${RESTORE}) | Out-Null`);
      if (after !== JSON.stringify(place)) throw new Error(`minimising made it ${after}`);
    });
  }
  await check("Monaco shows and saves a file", async () => {
    await open("a.py");
    await until("the text", "return document.querySelector('#editor .view-lines')?.innerText.includes('x')");
    await js("document.querySelector('#editor textarea').focus()");
    const el = await js("return document.querySelector('#editor textarea')");
    await send("POST", `/${id}/element/${Object.values(el)[0]}/value`, { text: "y" });
    await until("the change", "return !!document.querySelector('.tab.dirty')");
    await js("window.dispatchEvent(new KeyboardEvent('keydown', { key: 's', code: 'KeyS', ctrlKey: true, bubbles: true }))");
    await until("the save", "return !document.querySelector('.tab.dirty')");
    if (!readFileSync(join(dir, "a.py"), "utf8").includes("y")) throw new Error("the file on disk didn't change");
  });
  await check("Closing a changed tab asks first", async () => {
    const el = await js("return document.querySelector('#editor textarea')");
    await send("POST", `/${id}/element/${Object.values(el)[0]}/value`, { text: "z" });
    await until("the change", "return !!document.querySelector('.tab.dirty')");
    await js("document.querySelector('.tab.dirty .close').click()");
    await until("the question", "return !!document.querySelector('dialog.ask[open]')");
    await js("document.querySelector('dialog.ask button[type=button]').click()");
    await until("the tab to stay", "return !document.querySelector('dialog.ask') && !!document.querySelector('.tab.dirty')");
  });
  await check("The PDF viewer draws a page", async () => {
    await open("p.pdf");
    await until("a drawn page", `const c = document.querySelector('#content > :not(#editor) canvas');
      if (!c || !c.width) return false;
      return c.getContext('2d').getImageData(0, 0, c.width, c.height).data.some((v, i) => i % 4 === 0 && v < 100);`);
  });
  await check("Markdown preview shows maths", async () => {
    await open("notes.md");
    await until("the file", "return document.querySelector('.tab.active')?.innerText.includes('notes.md')");
    await js("window.dispatchEvent(new KeyboardEvent('keydown', { key: 'V', code: 'KeyV', ctrlKey: true, shiftKey: true, bubbles: true }))");
    await until("the preview", "return !!document.querySelector('#preview .katex')");
  });
  await check("The terminal runs a command", async () => {
    const toggle = () => js("window.dispatchEvent(new KeyboardEvent('keydown', { key: '`', code: 'Backquote', ctrlKey: true, bubbles: true }))");
    const rows = "(document.querySelector('.xterm-rows')?.innerText ?? '')";
    await toggle();
    await until("a prompt", `return !!${rows}.trim()`);
    const el = await js("return document.querySelector('.xterm-helper-textarea')");
    await send("POST", `/${id}/element/${Object.values(el)[0]}/value`, { text: "git --version\uE007" });
    await until("its output", `return /git version \\d/.test(${rows})`);
    if (windows && process.env.SHOTS) {
      mkdirSync(process.env.SHOTS, { recursive: true });
      const file = join(resolve(process.env.SHOTS), "terminal.png").replaceAll("'", "''");
      desktop(`[Win.Api]::MoveWindow($w, 0, 0, 1024, 720, $true) | Out-Null; Start-Sleep 2
        Add-Type -AssemblyName System.Drawing
        $picture = New-Object System.Drawing.Bitmap 1024, 720
        [System.Drawing.Graphics]::FromImage($picture).CopyFromScreen(0, 0, 0, 0, $picture.Size)
        $picture.Save('${file}')`);
    }
    await toggle();
  });
  await check("A plugin runs once it is allowed, and finds no way out", async () => {
    await js("window.dispatchEvent(new KeyboardEvent('keydown', { key: ',', code: 'Comma', ctrlKey: true, bubbles: true }))");
    const press = async (what, find) => {
      await until(what, `return !!(${find})`);
      await js(`(${find}).click()`);
    };
    const button = (where, text) => `[...document.querySelectorAll('${where} button')].find((b) => b.textContent.startsWith('${text}'))`;
    await press("Settings", button("#preview", "Manage"));
    await press("the new plugin", button(".plugin", "Look at it"));
    if (await js("return !!document.querySelector('.plugin-status')")) throw new Error("it ran before it was allowed");
    await press("the question", "document.querySelector('dialog.ask button.primary')");
    await until("the plugin's answer", "return !!document.querySelector('.plugin-status, .plugin-failure')");
    const answer = await js("return document.querySelector('.plugin-status, .plugin-failure').innerText");
    if (answer !== "Nothing found") throw new Error(answer);
  });
  await check("A worker without Dewim's precautions can't call the backend either", async () => {
    const answer = await send("POST", `/${id}/execute/async`, {
      script: `const done = arguments[0];
        const code = "(async () => { const out = []; for (const url of ['ipc://localhost/core_call', 'http://ipc.localhost/core_call']) try {" +
          "const r = await fetch(url, { method: 'POST', headers: { 'Content-Type': 'application/json', 'Tauri-Callback': '1', 'Tauri-Error': '2' }, body: JSON.stringify({ cmd: 'files.list', args: JSON.stringify({ path: '/' }) }) });" +
          "out.push(r.status + ' ' + (await r.text()).slice(0, 200)); } catch (e) { out.push('refused: ' + e); } postMessage(out.join(' | ')); })()";
        const worker = new Worker(URL.createObjectURL(new Blob([code])));
        worker.onmessage = (e) => done(e.data);
        worker.onerror = (e) => done("refused: " + e.message);
        setTimeout(() => done("refused: no answer"), 5000);`,
      args: [],
    });
    if (/is_dir/.test(answer)) throw new Error(`it could: ${answer}`);
    console.log(`      ${answer}`);
  });
  // On Windows t3 is a script, which only a shell starts.
  if (spawnSync("t3", ["--version"], { shell: windows }).status === 0) {
    await check("T3 Code opens in its own window, without access to Dewim", async () => {
      const main = await send("GET", `/${id}/window`);
      await js("window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a', code: 'KeyA', ctrlKey: true, altKey: true, bubbles: true }))");
      await until("the trust question", "return !!document.querySelector('dialog.trust button[value=yes]')");
      await js("document.querySelector('dialog.trust button[value=yes]').click()");
      let other;
      for (let i = 0; i < 400 && !other; i++) {
        await sleep(250);
        other = (await send("GET", `/${id}/window/handles`)).find((h) => h !== main);
      }
      if (!other) throw new Error(`no second window. On screen: ${await js("return document.querySelector('#toasts').innerText + ' ' + document.querySelector('#status-text').innerText")}`);
      await send("POST", `/${id}/window`, { handle: other });
      await until("its page", "return /Set up your agents/.test(document.body.innerText) || document.body.innerText.includes(arguments[0])", basename(dir));
      const answer = await send("POST", `/${id}/execute/async`, {
        script: `const done = arguments[0]; const t = window.__TAURI_INTERNALS__;
          if (!t) return done("no bridge");
          t.invoke("core_call", { cmd: "files.list", args: '{"path":"/"}' }).then(() => done("ALLOWED"), (e) => done("refused: " + e));`,
        args: [],
      });
      if (answer === "ALLOWED") throw new Error("T3 Code's page could call Dewim's backend");
      console.log(`      ${answer}`);
      await send("POST", `/${id}/window`, { handle: main });
    });
  } else console.log("skip  T3 Code (t3 isn't installed)");
  // Windows itself says where GitPilot keeps its data, so there this would change yours.
  if (windows && !process.env.CI) console.log("skip  GitPilot (on Windows only with CI=1, as it uses your own GitPilot's data)");
  else await check("GitPilot shows the folder's history in a tab, from the commit graph", async () => {
    const git = (...args) => spawnSync("git", ["-c", "user.name=Dewim", "-c", "user.email=dewim@example.com", "-c", "commit.gpgsign=false", ...args], { cwd: repo });
    git("init", "-q", "-b", "main");
    writeFileSync(join(repo, "a.txt"), "a\n");
    git("add", "a.txt");
    git("commit", "-q", "-m", "The first commit");
    writeFileSync(join(repo, "b.txt"), "b\n");
    await js("localStorage.session = JSON.stringify({ root: arguments[0], files: [] })", shown(repo));
    await send("POST", `/${id}/refresh`, {});
    await until("the trust question", "return !!document.querySelector('dialog.trust button[value=no]')");
    await js("document.querySelector('dialog.trust button[value=no]').click()");
    await js("window.dispatchEvent(new KeyboardEvent('keydown', { key: 'g', code: 'KeyG', ctrlKey: true, altKey: true, bubbles: true }))");
    await until("the graph's button", "return !!document.querySelector('.graph button[title=\"Open in GitPilot\"]')");
    await js("document.querySelector('.graph button[title=\"Open in GitPilot\"]').click()");
    // GitPilot runs Git without Dewim's precautions, so it waits until the folder is trusted.
    await until("the trust question", "return !!document.querySelector('dialog.trust button[value=yes]')");
    if (await js("return !!document.querySelector('.gitpilot-frame')")) throw new Error("GitPilot started in a folder that isn't trusted");
    await js("document.querySelector('dialog.trust button[value=yes]').click()");
    const inside = (body) => `const d = document.querySelector('.gitpilot-frame')?.contentDocument; if (!d?.body) return false; ${body}`;
    await until("GitPilot's history", inside("return d.body.innerText.includes('The first commit')"));
    // Its backend answers as Dewim's plugin, and sees the file that isn't committed yet.
    await js("document.querySelector('.gitpilot-frame').contentWindow.gitpilotShow('changes')");
    await until("GitPilot's changes", inside("return d.body.innerText.includes('b.txt')"));
  });
  if (windows) {
    await check("A second start hands its file to this window, which comes back up", async () => {
      desktop(`[Win.Api]::ShowWindow($w, ${MINIMIZE}) | Out-Null`);
      const second = spawnSync(program, [join(dir, "p.pdf")], { env, encoding: "utf8", timeout: 20_000 });
      if (second.status !== 0) throw new Error(`the second start ended with ${second.status ?? second.signal}: ${second.stderr}`);
      await until("its tab", "return !!document.querySelector('.tab.active')?.innerText.includes('p.pdf')");
      await sleep(500);
      const [minimised, inFront] = desktop("[Win.Api]::IsIconic($w); [Win.Api]::GetForegroundWindow() -eq $w").split(/\s+/);
      if (minimised !== "False") throw new Error("the window is still minimised");
      console.log(`      it is ${inFront === "True" ? "" : "not "}in front`);
    });
  }
  await check("No feature failed to start", async () => {
    const text = await js("return [...document.querySelectorAll('.toast.error')].map((t) => t.innerText).join(' | ')");
    if (text) throw new Error(text);
  });
  await send("DELETE", `/${id}`).catch(() => {});
}
if (app?.pid) spawnSync("taskkill", ["/T", "/F", "/PID", String(app.pid)]);
driver.kill();
if (windows && failed) {
  if (said) console.log(`Dewim said:\n${said}`);
  const lines = existsSync(log) ? readFileSync(log, "utf8").split("\n") : ["The driver wrote no log."];
  // Without a session, the log says why.
  if (!id) console.log(`The end of the driver's log:\n${lines.slice(-60).map((l) => l.slice(0, 300)).join("\n")}`);
  if (process.env.SHOTS && existsSync(log)) {
    mkdirSync(process.env.SHOTS, { recursive: true });
    copyFileSync(log, join(process.env.SHOTS, "driver.log"));
  }
}
try {
  rmSync(repo, { recursive: true, force: true, maxRetries: 3 });
} catch (err) {
  // Windows may still hold a file there, which says nothing about Dewim.
  if (!windows) throw err;
}
process.exit(failed ? 1 : 0);
