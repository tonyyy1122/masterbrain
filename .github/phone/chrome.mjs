// Real masterbrains and their real pages in Chrome, for page.mjs and pair.mjs.
import { execFileSync, spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
export async function until(what, ok, seconds = 40) {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(300)) {
    const v = await ok();
    if (v) return v;
  }
  throw new Error("waited too long for " + what);
}

// ---- Chrome, over its own debugging protocol ----
export let pictures = "pictures";
export function picturesTo(dir) { mkdirSync(dir, { recursive: true }); pictures = dir; }
const profile = mkdtempSync(join(tmpdir(), "chrome-"));
const chrome = spawn(process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  ["--headless=new", ...(process.getuid?.() === 0 ? ["--no-sandbox"] : []), "--remote-debugging-port=0", "--no-first-run", "--hide-scrollbars", "--window-size=1000,1100", "--force-device-scale-factor=2", `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
const port = await until("Chrome", () => { try { return readFileSync(join(profile, "DevToolsActivePort"), "utf8").split("\n")[0]; } catch { return null; } });

export async function open(url) {
  const t = await (await fetch(`http://127.0.0.1:${port}/json/new?${encodeURIComponent(url)}`, { method: "PUT" })).json();
  const ws = new WebSocket(t.webSocketDebuggerUrl);
  await new Promise((r) => (ws.onopen = r));
  const waiting = new Map();
  const wrong = [];
  let n = 0;
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    if (d.method === "Runtime.exceptionThrown") wrong.push(d.params.exceptionDetails.exception?.description);
    if (d.method === "Log.entryAdded" && d.params.entry.level === "error") wrong.push(d.params.entry.text + " " + (d.params.entry.url || ""));
    waiting.get(d.id)?.(d.result);
  };
  const send = (method, params = {}) => new Promise((r) => { waiting.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  await send("Runtime.enable");
  await send("Log.enable");
  const js = async (code) => {
    const r = await send("Runtime.evaluate", { expression: `(() => { ${code} })()`, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description);
    return r.result.value;
  };
  const page = {
    wrong, js,
    text: () => js("return document.body.innerText"),
    sees: (text, seconds) => until(text, async () => (await page.text()).includes(text), seconds),
    press: (label) => until("the button " + label, () => js(`const b = [...document.querySelectorAll("button")].find((b) => b.textContent === ${JSON.stringify(label)} && !b.disabled); b?.click(); return !!b;`)),
    type: async (where, text) => {
      await until(where, () => js(`const i = document.querySelector(${JSON.stringify(where)}); i?.focus(); i?.select(); return !!i;`));
      await send("Input.insertText", { text });
    },
    picture: async (name, where) => {
      const clip = await js(`const e = document.querySelector(${JSON.stringify(where)}); e.scrollIntoView(); const b = e.getBoundingClientRect(); return { x: b.x + scrollX, y: b.y + scrollY, width: b.width, height: b.height, scale: 1 };`);
      const { data } = await send("Page.captureScreenshot", { clip, captureBeyondViewport: true });
      const path = join(pictures, name + ".png");
      writeFileSync(path, Buffer.from(data, "base64"));
      return path;
    },
  };
  return page;
}

// ---- masterbrain, as often as a test needs it ----
const all = [];
export async function machine(name, lang = "zh") {
  const home = mkdtempSync(join(tmpdir(), name + "-"));
  const env = { ...process.env, MASTERBRAIN_HOME: home, MASTERBRAIN_LANG: lang };
  const run = (...args) => execFileSync(process.argv[2], args, { env, encoding: "utf8", timeout: 60000, stdio: ["ignore", "pipe", "pipe"] });
  run("start");
  const door = JSON.parse(readFileSync(join(home, "door.json")));
  const ask = async (op, args = {}) => (await fetch(`http://127.0.0.1:${door.port}/api`, { method: "POST", headers: { "Content-Type": "application/json", "X-Masterbrain": door.token }, body: JSON.stringify({ op, ...args }) })).json();
  const { ticket } = await ask("ticket");
  const m = { home, run, ask, page: await open(`http://127.0.0.1:${door.port}/#${ticket}`) };
  all.push(m);
  return m;
}

/** Runs the steps, then says what went wrong, if anything did, and stops everything. */
export async function play(steps) {
  let ok = false;
  try {
    await steps();
    for (const m of all) {
      // Some errors are answers that a step asks for on purpose, and a browser looks for an icon.
      const wrong = m.page.wrong.filter((w) => !/status of 400|favicon\.ico/.test(w));
      if (wrong.length) throw new Error("the page reported: " + wrong.join("; "));
    }
    ok = true;
  } catch (e) {
    console.error(e);
    for (const m of all) console.error("----\n" + (await m.page.text().catch(() => "")).slice(0, 1500));
  }
  for (const m of all) try { m.run("stop"); } catch {}
  chrome.kill();
  if (!ok) for (const m of all) try { console.error(readFileSync(join(m.home, "masterbrain.log"), "utf8").slice(-1500)); } catch {}
  process.exit(ok ? 0 : 1);
}
