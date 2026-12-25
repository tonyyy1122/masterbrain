// Sets a host up with "a phone" and adds a laptop, by pressing the buttons on the
// real pages in Chrome. Both run on this Mac, but find each other as they would
// from two places: by the host's key, over the public lookup and relays.
// node page.mjs <masterbrain> <read, compiled from read.swift, or -> <folder for pictures>
// With "-" the pictures are not read, and what they show is taken from the page.
import { execFileSync, spawn } from "node:child_process";
import { createHmac } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [program, read, pictures] = process.argv.slice(2);
mkdirSync(pictures, { recursive: true });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function until(what, ok, seconds = 40) {
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(300)) {
    const v = await ok();
    if (v) return v;
  }
  throw new Error("waited too long for " + what);
}

// ---- Chrome, over its own debugging protocol ----
const profile = mkdtempSync(join(tmpdir(), "chrome-"));
const chrome = spawn(process.env.CHROME || "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  ["--headless=new", "--remote-debugging-port=0", "--no-first-run", "--window-size=1000,1100", "--force-device-scale-factor=2", `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
const port = await until("Chrome", () => { try { return readFileSync(join(profile, "DevToolsActivePort"), "utf8").split("\n")[0]; } catch { return null; } });

async function open(url) {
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

// ---- masterbrain, once as the host and once as the laptop ----
async function machine(name) {
  const home = mkdtempSync(join(tmpdir(), name + "-"));
  const env = { ...process.env, MASTERBRAIN_HOME: home, MASTERBRAIN_LANG: "zh" };
  const run = (...args) => execFileSync(program, args, { env, encoding: "utf8" });
  run("start");
  const door = JSON.parse(readFileSync(join(home, "door.json")));
  const ask = async (op, args = {}) => (await fetch(`http://127.0.0.1:${door.port}/api`, { method: "POST", headers: { "Content-Type": "application/json", "X-Masterbrain": door.token }, body: JSON.stringify({ op, ...args }) })).json();
  const { ticket } = await ask("ticket");
  return { home, run, ask, page: await open(`http://127.0.0.1:${door.port}/#${ticket}`) };
}
const all = [];
let ok = false;
try {
  const host = await machine("host");
  all.push(host);
  await host.page.press("设为主机");
  await host.page.sees("用手机设定，回家再加笔电");
  await host.page.press("开始");
  await until("the QR code", () => host.page.js("return !!document.querySelector('.qr')"));

  // The phone's camera, and what an authenticator app does with it.
  const qr = await host.page.picture("1-qr", "#phone");
  const typed = await host.page.js("return document.querySelector('#phone .code').textContent.replaceAll(' ', '')");
  const link = new URL(read === "-" ? `otpauth://totp/masterbrain:typed?issuer=masterbrain&secret=${typed}` : execFileSync(read, ["qr", qr], { encoding: "utf8" }).trim());
  if (link.searchParams.get("secret") !== typed) throw new Error("the QR code and the key to type differ");
  console.log("QR code read:", link.protocol, link.host, decodeURIComponent(link.pathname));
  if (link.protocol !== "otpauth:" || link.searchParams.get("issuer") !== "masterbrain") throw new Error("not an authenticator link");
  const bits = [...link.searchParams.get("secret")].map((c) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(c).toString(2).padStart(5, "0")).join("");
  const secret = Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2)));
  const app = () => {
    const at = Buffer.alloc(8);
    at.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30000)));
    const h = createHmac("sha1", secret).update(at).digest();
    return String((h.readUInt32BE(h[19] & 15) & 0x7fffffff) % 1000000).padStart(6, "0");
  };

  await host.page.type("#phone input.digits", "000000");
  await host.page.press("下一步");
  await host.page.sees("数字不对");
  const used = app();
  await host.page.type("#phone input.digits", used);
  await host.page.press("下一步");
  await until("the 8 lines", () => host.page.js("return !!document.querySelector('.lines')"));
  await host.page.sees("从别的网络连得到这台主机", 60);
  const shown = await host.page.js("return document.querySelector('.lines').innerText");
  const picture = await host.page.picture("2-code", "#phone");
  const seen = read === "-" ? shown : execFileSync(read, ["text", picture], { encoding: "utf8" });
  const digits = (s) => s.replace(/[^0-9]/g, "");
  console.log("Text in the picture is exactly the code:", digits(seen).includes(digits(shown)));
  // What a person copies: the lines of the code, not the text around it. The
  // reader sometimes gives one line in two pieces, and a person sees that.
  const lines = [];
  for (const piece of seen.split("\n").filter((l) => /^\d[\d\s]*$/.test(l.trim()))) {
    const last = lines.at(-1);
    if (last && digits(last).length < 16) lines[lines.length - 1] = `${last} ${piece}`;
    else lines.push(piece);
  }
  console.log("Lines read:", lines.length);
  await host.page.press("拍好了");
  await host.page.sees("入口开着，等你的笔电加入");
  await host.page.picture("3-waiting", "#phone");

  const laptop = await machine("laptop");
  all.push(laptop);
  await laptop.page.type("#setup textarea", lines.join("\n"));
  await laptop.page.press("加入");
  await laptop.page.sees("连上主机", 60);
  await laptop.page.picture("4-digits", "#joining");
  await laptop.page.type("#joining input.digits", "000000");
  await laptop.page.js("document.querySelector('#joining button').click()");
  await laptop.page.sees("还能试 9 次");
  // The digits that were typed at the host do not count again.
  const next = await until("the next digits", () => app() !== used && app(), 40);
  await laptop.page.type("#joining input.digits", next);
  await laptop.page.js("document.querySelector('#joining button').click()");
  await laptop.page.sees("还有一步：让主机不能核准", 60);
  await laptop.page.picture("5-last", "#last");
  await host.page.sees("已经加入");
  const { phone } = await host.ask("state");
  if (phone.open || phone.past.why !== "used") throw new Error("the way in is still open");

  await laptop.page.press("让主机不能核准");
  await until("the host to stop deciding", async () => (await laptop.ask("state")).devices.find((d) => d.owner === false));
  await until("the card to go", () => laptop.page.js("return !document.querySelector('#last').childNodes.length"));
  if (!(await host.ask("phone_start")).error) throw new Error("the host could open it again");
  // Kept by both, and by nothing that can be read afterwards.
  const kept = ["phone.json", "audit.log", "masterbrain.log"].map((f) => { try { return readFileSync(join(host.home, f), "utf8"); } catch { return ""; } }).join();
  if (kept.includes(link.searchParams.get("secret")) || digits(kept).includes(digits(shown).slice(-16))) throw new Error("a secret was written down");
  for (const m of all) {
    // Asking with wrong digits is answered with an error on purpose, and a browser looks for an icon.
    const wrong = m.page.wrong.filter((w) => !/status of 400|favicon\.ico/.test(w));
    if (wrong.length) throw new Error("the page reported: " + wrong.join("; "));
  }
  ok = true;
  console.log("The whole way worked: QR code, digits, picture, laptop, owner device, closed again.");
} catch (e) {
  console.error(e);
  for (const m of all) console.error("----\n" + (await m.page.text().catch(() => "")).slice(0, 1500));
}
for (const m of all) try { m.run("stop"); } catch {}
chrome.kill();
if (!ok) for (const m of all) try { console.error(readFileSync(join(m.home, "masterbrain.log"), "utf8").slice(-1500)); } catch {}
process.exit(ok ? 0 : 1);
