// Starts the real desktop app through tauri-driver and checks that WebKitGTK,
// the security policy, Monaco and the backend work together.
//   npx tauri build --debug --no-bundle && node tests/window.mjs
import { spawn, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, join, resolve } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const dir = mkdtempSync(join(tmpdir(), "dewim-window-"));
writeFileSync(join(dir, "a.py"), "x = 1\n");
writeFileSync(join(dir, "notes.md"), "# Title\n\nMath $x^2$\n");
// For GitPilot. Not inside the folder above, as trusting that one would cover it.
const repo = mkdtempSync(join(tmpdir(), "dewim-window-repo-"));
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
  const names = ["fetch", "XMLHttpRequest", "WebSocket", "EventSource", "importScripts", "Worker", "BroadcastChannel", "caches", "indexedDB", "navigator", "location", "postMessage", "eval", "Function", "WebAssembly", "webkit"];
  const found = names.filter((name) => name in globalThis);
  for (const f of [() => {}, async () => {}]) try { f.constructor("return 1"); found.push("code from text"); } catch {}
  dewim.status.set(found.length ? "Found " + found.join(", ") : "Nothing found");
`);

const driver = spawn("tauri-driver", [], {
  stdio: "inherit",
  // The test's own folders, not yours: GitPilot keeps its repositories under XDG_DATA_HOME, and Dewim
  // its copies of unsaved text under XDG_STATE_HOME. The next run would bring those back as unsaved tabs.
  env: { ...process.env, XDG_CONFIG_HOME: join(dir, ".config"), XDG_DATA_HOME: join(dir, ".local", "share"), XDG_STATE_HOME: join(dir, ".local", "state") },
});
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
  }
}
const open = (name) => js(`document.querySelector('.files .node[title="' + arguments[0] + '"]').click()`, join(dir, name));

await sleep(2000);
await check("The window opens", async () => {
  const caps = { alwaysMatch: { browserName: "wry", "tauri:options": { application: resolve("src-tauri/target/debug/dewim") } } };
  id = (await send("POST", "", { capabilities: caps })).sessionId;
  await until("the welcome page", "return !!document.querySelector('#rail button')");
  await js("localStorage.session = JSON.stringify({ root: arguments[0], files: [] })", dir);
  await send("POST", `/${id}/refresh`, {});
});
if (id) {
  await check("The backend answers and the tree fills", () => until("a.py", "return !!document.querySelector('.files .node[title$=\"a.py\"]')"));
  await check("A new folder asks whether to trust it", async () => {
    await until("the trust question", "return !!document.querySelector('dialog.trust button[value=no]')");
    await js("document.querySelector('dialog.trust button[value=no]').click()");
    await until("restricted mode", "return !document.querySelector('dialog.trust') && !document.querySelector('#status-trust').hidden");
  });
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
  if (spawnSync("t3", ["--version"]).status === 0) {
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
  await check("GitPilot shows the folder's history in a tab, from the commit graph", async () => {
    const git = (...args) => spawnSync("git", ["-c", "user.name=Dewim", "-c", "user.email=dewim@example.com", "-c", "commit.gpgsign=false", ...args], { cwd: repo });
    git("init", "-q", "-b", "main");
    writeFileSync(join(repo, "a.txt"), "a\n");
    git("add", "a.txt");
    git("commit", "-q", "-m", "The first commit");
    writeFileSync(join(repo, "b.txt"), "b\n");
    await js("localStorage.session = JSON.stringify({ root: arguments[0], files: [] })", repo);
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
  await check("No feature failed to start", async () => {
    const text = await js("return [...document.querySelectorAll('.toast.error')].map((t) => t.innerText).join(' | ')");
    if (text) throw new Error(text);
  });
  await send("DELETE", `/${id}`).catch(() => {});
}
driver.kill();
rmSync(repo, { recursive: true, force: true, maxRetries: 3 });
process.exit(failed ? 1 : 0);
