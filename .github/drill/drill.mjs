// Updates whole programs on this machine, as a person would: a host, a laptop and
// a pc, each with a folder of its own. With versions that work, one that does not
// start, one that starts but never connects, and a power cut in the middle.
// node drill.mjs keys <folder>    makes a throwaway key
// node drill.mjs run <folder>     with the programs that build.sh has put there
// With DRILL_PLAIN set, nothing needs a yes from the person at a Mac in use: the host
// is not started by the system, and the machines talk without using the network.
// With CHROME set, the person's part is done by pressing the buttons on the page.
import { execFileSync, spawn } from "node:child_process";
import { createHash, generateKeyPairSync } from "node:crypto";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [mode, dir] = process.argv.slice(2);
const windows = process.platform === "win32";
const exe = windows ? ".exe" : "";
const sha = (d) => createHash("sha256").update(d).digest();
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

if (mode === "keys") {
  const make = () => {
    const { publicKey, privateKey } = generateKeyPairSync("ed25519");
    const [pub, secret] = [publicKey.export({ format: "jwk" }).x, privateKey.export({ format: "jwk" }).d].map((t) => Buffer.from(t, "base64url"));
    const raw = Buffer.concat([secret, sha(Buffer.concat([Buffer.from("masterbrain key\n"), secret])).subarray(0, 3)]);
    const bits = [...raw].map((b) => b.toString(2).padStart(8, "0")).join("");
    return [pub.toString("hex"), "MBKEY-" + bits.match(/.{1,5}/g).map((b) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567"[parseInt(b.padEnd(5, "0"), 2)]).join("")];
  };
  const [main, spare] = [make(), make()];
  writeFileSync(join(dir, "public.txt"), `${main[0]}\n${spare[0]}\n`);
  writeFileSync(join(dir, "secret.txt"), main[1]);
  process.exit(0);
}

async function until(what, ok, seconds = 60) {
  let last;
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(400)) {
    try {
      if ((last = await ok())) return last;
    } catch (e) {
      last = e.message;
    }
  }
  throw new Error(`waited too long for ${what}: ${JSON.stringify(last)}`);
}

// ---- The download page ----
const site = {};
const platform = { win32: "windows-x86_64", darwin: "macos", linux: "linux-x86_64" }[process.platform];
createServer((q, r) => {
  const body = site[q.url];
  r.writeHead(body ? 200 : 404).end(body);
}).listen(47999, "127.0.0.1");
function publish(version) {
  const file = readFileSync(join(dir, version));
  const part = { name: "masterbrain-test", size: file.length, sha256: sha(file).toString("hex") };
  site["/latest/download/release.json"] = JSON.stringify({ version, at: Math.floor(Date.now() / 1000), oldest: "0.4.0", zh: "- 測試", en: "- a test", files: { [platform]: part } });
  site[`/download/v${version}/masterbrain-test`] = file;
}

// ---- Chrome, over its own debugging protocol ----
let chrome;
async function openPage(url) {
  const profile = join(root, "chrome");
  chrome ??= spawn(process.env.CHROME, ["--headless=new", "--remote-debugging-port=0", "--no-first-run", "--window-size=1000,1100", `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
  const port = await until("Chrome", () => readFileSync(join(profile, "DevToolsActivePort"), "utf8").split("\n")[0]);
  const t = await (await fetch(`http://127.0.0.1:${port}/json/new?${encodeURIComponent(url)}`, { method: "PUT" })).json();
  const ws = new WebSocket(t.webSocketDebuggerUrl);
  await new Promise((r) => (ws.onopen = r));
  const waiting = new Map(), wrong = [];
  let n = 0;
  ws.onmessage = (m) => {
    const d = JSON.parse(m.data);
    if (d.method === "Runtime.exceptionThrown") wrong.push(d.params.exceptionDetails.exception?.description);
    waiting.get(d.id)?.(d.result);
  };
  const send = (method, params = {}) => new Promise((r) => { waiting.set(++n, r); ws.send(JSON.stringify({ id: n, method, params })); });
  await send("Runtime.enable");
  const js = async (code) => {
    const r = await send("Runtime.evaluate", { expression: `(() => { ${code} })()`, awaitPromise: true, returnByValue: true });
    if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description);
    return r.result.value;
  };
  return {
    wrong, js,
    text: (where = "body") => js(`return document.querySelector(${JSON.stringify(where)}).innerText`),
    sees: (text, seconds) => until("the page to say " + text, () => js(`return document.body.innerText.includes(${JSON.stringify(text)})`), seconds),
    press: (label) => until("the button " + label, () => js(`const b = [...document.querySelectorAll("button")].find((b) => b.textContent === ${JSON.stringify(label)} && !b.disabled); b?.click(); return !!b;`)),
    type: async (where, nth, text) => {
      await until(where, () => js(`const i = document.querySelectorAll(${JSON.stringify(where)})[${nth}]; i?.focus(); i?.select(); return !!i;`));
      await send("Input.insertText", { text });
    },
  };
}

// ---- The machines ----
const root = mkdtempSync(join(tmpdir(), "drill-"));
class Machine {
  constructor(name, program = "0.4.0") {
    this.name = name;
    // Such as a small disk, to try that out by hand.
    this.home = process.env["DRILL_" + name.toUpperCase()] || join(root, name);
    mkdirSync(this.home, { recursive: true });
    // What the person downloaded, once, long ago.
    this.download = join(root, name + "-download" + exe);
    if (process.platform === "darwin" && name === "host" && !process.env.DRILL_PLAIN) {
      // Here it is an app, and is started by the system at sign-in.
      const app = join(root, "masterbrain.app");
      mkdirSync(join(app, "Contents", "MacOS"), { recursive: true });
      this.download = join(app, "Contents", "MacOS", "masterbrain");
      const plist = (body) => `<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict>${body}</dict></plist>`;
      writeFileSync(join(app, "Contents", "Info.plist"), plist("<key>CFBundleIdentifier</key><string>masterbrain.drill</string><key>CFBundleExecutable</key><string>masterbrain</string><key>CFBundlePackageType</key><string>APPL</string>"));
      this.agent = join(root, "masterbrain.drill.plist");
      writeFileSync(this.agent, plist(`<key>Label</key><string>masterbrain.drill</string><key>ProgramArguments</key><array><string>${this.download}</string><string>up</string></array><key>RunAtLoad</key><true/><key>EnvironmentVariables</key><dict><key>MASTERBRAIN_HOME</key><string>${this.home}</string><key>MASTERBRAIN_LANG</key><string>en</string></dict>`));
      this.app_folder = app;
    }
    copyFileSync(join(dir, program), this.download);
    chmodSync(this.download, 0o755);
    if (this.app_folder) execFileSync("codesign", ["--force", "--sign", "-", this.app_folder]);
  }
  begin() {
    if (this.agent) execFileSync("launchctl", ["bootstrap", `gui/${process.getuid()}`, this.agent]);
    else this.run("start");
  }
  run(...args) {
    return execFileSync(this.download, args, { env: { ...process.env, MASTERBRAIN_HOME: this.home, MASTERBRAIN_LANG: "en" }, encoding: "utf8", timeout: 60000, stdio: ["ignore", "pipe", "pipe"] });
  }
  async ask(op, args = {}) {
    const door = JSON.parse(readFileSync(join(this.home, "door.json")));
    const r = await fetch(`http://127.0.0.1:${door.port}/api`, { method: "POST", headers: { "Content-Type": "application/json", "X-Masterbrain": door.token }, body: JSON.stringify({ op, ...args }), signal: AbortSignal.timeout(20000) });
    const v = await r.json();
    if (!r.ok) throw new Error(`${this.name}: ${op}: ${v.error}`);
    return v;
  }
  app() {
    return JSON.parse(readFileSync(join(this.home, "app", "state.json")));
  }
  processes() {
    const out = windows
      ? execFileSync("powershell", ["-NoProfile", "-Command", "Get-CimInstance Win32_Process | ForEach-Object { \"$($_.ProcessId) $($_.ExecutablePath)\" }"], { encoding: "utf8" })
      : execFileSync("ps", ["-axww", "-o", "pid=,command="], { encoding: "utf8" });
    return out.split("\n").filter((l) => l.includes(join(this.home, "app"))).map((l) => parseInt(l.trim()));
  }
}
const all = ["host", "laptop", "pc"].map((n) => new Machine(n));
const [host, laptop, pc] = all;
// If there is one, a machine on a version from before all this.
const old = existsSync(join(dir, "old")) ? new Machine("old", "old") : null;
const key = readFileSync(join(dir, "secret.txt"), "utf8");

async function pair(m, owner) {
  const { code } = await until("a code", async () => { const c = await host.ask("pair_open"); return c; });
  const joined = m.ask("join", { code, name: m.name, relay: "off" });
  // Why it could not join says more than that the number never came.
  let why = "";
  joined.catch((e) => (why = e.message));
  const check = await until("the number", async () => (await m.ask("state")).joining?.check).catch((e) => { throw new Error(`${e.message}; ${m.name} says: ${why || "nothing"}`); });
  const p = await until("the other number", async () => (await host.ask("pair_pending")).pending.find((p) => p.check === check));
  await m.ask("join_confirm", { yes: true });
  await host.ask("pair_answer", { id: p.id, yes: true, owner, check: p.check });
  await joined;
}

let page;
async function look(where = "") {
  const { ticket } = await laptop.ask("ticket");
  const { port } = JSON.parse(readFileSync(join(laptop.home, "door.json")));
  page = await openPage(`http://127.0.0.1:${port}/#${ticket}${where}`);
}

/** Someone who keeps opening the program while it changes over. */
async function impatient(m, seconds) {
  const env = { ...process.env, MASTERBRAIN_HOME: m.home, MASTERBRAIN_LANG: "en" };
  const all = [];
  for (const end = Date.now() + seconds * 1000; Date.now() < end; await sleep(700))
    for (const words of [["start"], ["up"]]) all.push(spawn(m.download, words, { env, stdio: "ignore", detached: !windows, windowsHide: true }));
  return all.length;
}

/** What the person does for each new version. */
async function release(version) {
  publish(version);
  if (process.env.CHROME) {
    await look("/publish");
    await page.sees(`${version} is on the download page and waits for your signature`);
    await page.type("#tosign input", 0, key);
    await page.press("Sign");
    await page.sees(`Version ${version} is out`);
    console.log((await page.text("#updates")).replace(/^/gm, "   | "));
    await page.press("Update all");
    await page.sees(`Going to ${version}`);
    await sleep(2500);
    console.log((await page.text("#updates")).replace(/^/gm, "   | "));
    return void console.log(`-- ${version}: signed and agreed to on the page`);
  }
  // It may be changing over once more just then, to try the version before again.
  const steady = (op, args) => until(`the laptop: ${op}`, async () => ({ said: await laptop.ask(op, args) }));
  await steady("update_look");
  const { draft } = (await steady("state")).said.updates;
  if (draft?.version !== version) throw new Error("the version to sign is not shown");
  await steady("publisher_sign", { key, number: draft.number });
  await steady("update_all", { version });
  console.log(`-- ${version}: signed and agreed to`);
}
async function everyoneOn(version, seconds) {
  for (const m of all) {
    await until(`${m.name} on ${version}`, async () => (await m.ask("state")).version === version && !m.app().trial, seconds);
    console.log(`   ${m.name} is on ${version}`);
  }
  await until("all to be connected", async () => {
    const o = (await laptop.ask("state")).overview;
    return o.machines.length === devices.length && o.machines.every((x) => x.online && (x.resources.version === version || x.name === "old"));
  });
}

let ok = false;
let devices, host_id;
try {
  for (const m of [...all, old]) m?.begin();
  for (const m of all) await until(`${m.name} to start`, () => m.ask("state"));
  await host.ask("setup_host", { name: "host", relay: "off" });
  await pair(laptop, true);
  await pair(pc, false);
  if (old) await pair(old, false);
  await laptop.ask("publisher", { on: true });
  ({ devices, host_id } = await laptop.ask("state"));
  if (devices.length !== (old ? 4 : 3)) throw new Error("not all are paired");
  await laptop.ask("device", { id: host_id, owner: false, submit: false });
  console.log("-- three machines on 0.4.0, and the host may not decide anything");

  if (process.env.CHROME) {
    // The usual page says nothing about publishing.
    await look();
    for (const tab of ["Work", "Computers", "Projects", "Settings"]) {
      await page.press(tab);
      if (/publish/i.test(await page.text())) throw new Error(tab + " says something about publishing");
    }
    await page.sees("This computer");
    if ((await page.js("return document.querySelector('#publisher').childNodes.length + document.querySelector('#tosign').childNodes.length"))) throw new Error("the usual page shows the publisher's part");
    // Making keys: they have to be put back in before the public halves are shown.
    await look("/publish");
    await until("the publisher's part", () => page.js("const d = document.querySelector('#publisher details'); if (d) d.open = true; return !!d"));
    await page.press("Make two publishing keys");
    const [main, spare] = await until("the keys", () => page.js("const c = [...document.querySelectorAll('#publisher .code')].map((c) => c.textContent); return c.length === 2 && c"));
    await page.type("#publisher input", 0, main);
    await page.type("#publisher input", 1, main);
    await page.press("Both are safe");
    await page.sees("They are not the same as above");
    await page.type("#publisher input", 0, main);
    await page.type("#publisher input", 1, spare.toLowerCase());
    await page.press("Both are safe");
    const halves = await until("the public halves", () => page.js("return document.querySelector('#publisher pre')?.textContent"));
    if (!/^[0-9a-f]{64}\n[0-9a-f]{64}$/.test(halves) || (await page.text()).includes(main)) throw new Error("the wrong halves are shown");
    await page.press("Done");
    console.log("-- keys are made on the page");
  }

  // An AI tool that stays open all the time, and so keeps the first program in use.
  const tool = spawn(pc.download, ["mcp"], { env: { ...process.env, MASTERBRAIN_HOME: pc.home, MASTERBRAIN_LANG: "en" }, stdio: ["pipe", "pipe", "ignore"] });
  let said = "";
  tool.stdout.on("data", (d) => (said += d));
  // Asked again now and then: just while a machine changes over, the answer is that it is not there.
  const asks = async (nth) => {
    let id = nth * 1000;
    await until("the AI tool to answer", async () => {
      tool.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: ++id, method: "tools/call", params: { name: "list_machines", arguments: {} } }) + "\n");
      await sleep(2500);
      return said.split("\n").some((l) => l.includes(`"id":${id}`) && l.includes("laptop"));
    });
  };
  // It keeps up with updates by itself. Asking for something is what makes it look.
  const speaks = async (nth, version) => {
    let id = nth * 1000 + 500;
    await until(`the AI tool to be ${version}`, async () => {
      for (const method of ["ping", "initialize"]) tool.stdin.write(JSON.stringify({ jsonrpc: "2.0", id: ++id, method, params: { capabilities: {} } }) + "\n");
      await sleep(2500);
      return said.split("\n").some((l) => l.includes(`"id":${id}`) && l.includes(`"version":"${version}"`));
    }, 100);
    console.log(`-- the AI tool that was open all along is ${version}`);
  };
  await speaks(1, "0.4.0");
  await asks(1);

  const began = Date.now();
  await release("0.4.1");
  impatient(pc, 8);
  await everyoneOn("0.4.1", 90);
  console.log(`   after ${Math.round((Date.now() - began) / 1000)} s`);

  await asks(2);
  await speaks(2, "0.4.1");
  if (!said.includes("notifications/tools/list_changed")) throw new Error("the AI tool did not say that its tools may have changed");
  if (page) {
    await page.sees("Open masterbrain again");
    if (page.wrong.length) throw new Error("the page reported: " + page.wrong.join("; "));
  }
  if (host.agent && host.app().installed !== host.download) throw new Error("the Mac app is not what others are pointed at");
  for (const m of all) if (!readFileSync(m.app().installed).equals(readFileSync(m.download))) throw new Error("the copy that was installed by hand was changed");

  // The old download is still lying around, and is opened again.
  for (const m of all) m.run("start");
  if (!pc.run("--version").includes("0.4.0")) throw new Error("the first download was changed");
  if (!pc.run("machines").includes("host")) throw new Error("the old copy does not hand over");
  await everyoneOn("0.4.1");
  console.log("-- opening the first download again changes nothing");

  await release("0.4.2");
  console.log(`   the pc is opened ${await impatient(pc, 12)} times meanwhile`);
  for (const m of all) {
    const u = await until(`${m.name} to go back`, async () => { const s = await m.ask("state"); return s.version === "0.4.1" && s.updates.mine.state === "failed" && s.updates.mine.error.startsWith("0.4.2") && s.updates.mine; }, 120);
    console.log(`   ${m.name}: ${u.error}`);
  }
  await everyoneOn("0.4.1");
  console.log("-- 0.4.2 does not start: everyone is back on 0.4.1");

  await release("0.4.3");
  for (const m of all) {
    const u = await until(`${m.name} to go back`, async () => { const s = await m.ask("state"); return s.version === "0.4.1" && s.updates.mine.state === "failed" && s.updates.mine.error.startsWith("0.4.3") && s.updates.mine; }, 180);
    console.log(`   ${m.name}: ${u.error}`);
  }
  console.log("-- 0.4.3 starts but never connects: everyone went back to 0.4.1");

  await asks(3);
  await speaks(3, "0.4.1");
  tool.kill();

  // Its page is gone each time the laptop tries 0.4.3 again, so nobody signs there before
  // it has given up. Where there is no page, release() waits that out instead.
  if (process.env.CHROME) await until("the laptop to give up on 0.4.3", async () => {
    const { trouble } = JSON.parse(readFileSync(join(laptop.home, "updates.json")));
    return trouble.tries >= 3 && !laptop.app().trial && (await laptop.ask("state")).version === "0.4.1";
  }, 240);

  // The power goes on the pc just as it changes over.
  await release("0.4.4");
  await until("the pc to change over", async () => pc.app().trial?.from, 120);
  let n = 0;
  // Finding out which are the pc's takes too long on Windows, so there it goes everywhere.
  for (const end = Date.now() + 1500; Date.now() < end; await sleep(50))
    if (windows) try { execFileSync("taskkill", ["/F", "/IM", "masterbrain.exe"], { stdio: "ignore" }); n++; } catch {}
    else for (const p of pc.processes()) try { process.kill(p, "SIGKILL"); n++; } catch {}
  if (!n || pc.processes().length) throw new Error("the pc is still running");
  console.log(`-- power cut on the pc: ${JSON.stringify(pc.app().trial)}`);
  for (const m of windows ? all : [pc]) m.run("start");
  await everyoneOn("0.4.4", 120);
  console.log("-- everyone is on 0.4.4, the pc as well");

  const { entries } = await laptop.ask("host", { request: { op: "audit", last: 200 } });
  for (const a of ["update", "updated", "update_failed"]) if (!entries.some((e) => e.action === a)) throw new Error(`${a} is not in the log`);
  for (const m of all) if (existsSync(join(m.home, "updates.json")) && readFileSync(join(m.home, "updates.json"), "utf8").includes(key.slice(6, 40))) throw new Error("the key was written down");
  ok = true;
} catch (e) {
  console.error(e);
  for (const m of all) {
    console.error(`==== ${m.name}`);
    for (const f of ["app/state.json", "updates.json", "masterbrain.log", "masterbrain.failed.log"]) try { console.error(`-- ${f}\n${readFileSync(join(m.home, f), "utf8").slice(-1500)}`); } catch {}
  }
}
for (const m of [...all, old]) try { m?.run("stop"); } catch {}
if (host.agent) try { execFileSync("launchctl", ["bootout", `gui/${process.getuid()}/masterbrain.drill`]); } catch {}
chrome?.kill();
await sleep(1500);
try { rmSync(root, { recursive: true, force: true }); } catch {}
process.exit(ok ? 0 : 1);
