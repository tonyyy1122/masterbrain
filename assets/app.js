"use strict";
// Text from machines and build tools is only ever put in as text, never as HTML.

let key = sessionStorage.getItem("key") || "";
// The address holds a ticket that works once. The key itself is never in it.
let ticket = location.hash.slice(1);
// "masterbrain publish" opens this other page, and nothing on the usual one leads to it.
if (ticket) sessionStorage.setItem("publish", ticket.endsWith("/publish") ? "1" : "");
const publishing = sessionStorage.getItem("publish") === "1";
ticket = ticket.split("/")[0];
if (ticket) history.replaceState(null, "", "/");
async function enter() {
  const body = JSON.stringify({ ticket });
  ticket = "";
  const r = await fetch("/enter", { method: "POST", headers: { "Content-Type": "application/json" }, body }).catch(() => null);
  if (r?.ok) sessionStorage.setItem("key", (key = (await r.json()).key));
}
let S = null;
let zh = true;
const T = (a, b) => (zh ? a : b);
const $ = (id) => document.getElementById(id);

function el(tag, props = {}, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props)) {
    if (k === "class") e.className = v;
    else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (k in e && k !== "list") e[k] = v;
    else e.setAttribute(k, v);
  }
  e.append(...kids.flat(9).filter((k) => k !== null && k !== undefined && k !== false && k !== ""));
  return e;
}
const p = (...k) => el("p", {}, ...k);
const dim = (...k) => el("div", { class: "dim small" }, ...k);

async function ask(op, args = {}) {
  let r;
  try {
    r = await fetch("/api", { method: "POST", headers: { "Content-Type": "application/json", "X-Masterbrain": key }, body: JSON.stringify({ op, ...args }) });
  } catch {
    throw new Error(T("masterbrain 沒有在執行", "masterbrain is not running"));
  }
  const v = await r.json();
  if (!r.ok) throw new Error(v.error || r.statusText);
  return v;
}
const host = (op, args = {}) => ask("host", { request: { op, ...args } });

let quiet = 0;
/** At the bottom of the window, so that it is seen wherever the button was. */
function say(text, bad) {
  const m = $("message");
  clearTimeout(quiet);
  m.className = bad ? "red" : "";
  if (!text) return m.replaceChildren();
  const close = el("button", { type: "button", "aria-label": T("關閉", "Close") }, "×");
  close.addEventListener("click", () => say(""));
  m.replaceChildren(el("span", { class: "grow" }, text), close);
  // What went wrong stays until it is closed.
  if (!bad) quiet = setTimeout(() => say(""), 20000);
}

// ---- Pages ----

const PAGES = { work: ["工作", "Work"], computers: ["電腦群", "Computers"], files: ["檔案", "Files"], projects: ["專案", "Projects"], settings: ["設定", "Settings"] };
let page = sessionStorage.getItem("page");
if (!Object.hasOwn(PAGES, page)) page = "work";

function go(to) {
  sessionStorage.setItem("page", (page = to));
  scrollTo({ top: 0 });
  draw();
}

const unapproved = () => (S.approvals || []).filter((a) => !a.approved);

function nav() {
  const n = unapproved().length;
  return Object.keys(PAGES).map((k) => {
    const b = el("button", { type: "button" }, pick(PAGES, k), k === "work" && n > 0 && el("span", { class: "count", "aria-label": T(`${n} 個等你核准`, `${n} waiting for your approval`) }, n));
    if (k === page) b.setAttribute("aria-current", "page");
    b.addEventListener("click", () => go(k));
    return b;
  });
}

/** What a computer is doing, in a word and its colour. */
function doing(m) {
  if (!m.online) return ["dim", T("離線", "offline")];
  const busy = (S.overview?.jobs || []).some((j) => j.machine === m.id && (j.state === "running" || j.state === "kept"));
  return busy ? ["blue", T("工作中", "working")] : ["green", T("閒著", "idle")];
}

/** Each computer in a word, whatever page is open. */
function state() {
  return (S.overview?.machines || []).map((m) => {
    const [color, text] = doing(m);
    return el("span", { class: "state " + color }, el("i", { class: m.online ? "on" : "" }), `${m.name} ${text}`);
  });
}

/** A button that shows it is working and reports what went wrong. */
function button(label, act, kind = "") {
  const b = el("button", { class: kind, type: "button" }, label);
  b.addEventListener("click", async () => {
    // A part is not redrawn while someone types in it. Pressing a button ends that,
    // also where the browser leaves the cursor in the field.
    if (/INPUT|TEXTAREA/.test(document.activeElement?.tagName)) document.activeElement.blur();
    b.disabled = true;
    try {
      const said = await act(b);
      say(typeof said === "string" ? said : "");
    } catch (e) {
      say(e.message, true);
    }
    b.disabled = false;
    await refresh(true);
  });
  return b;
}

/** Asks "sure?" in place, for things that are hard to take back. */
function careful(label, sure, act) {
  const box = el("span", { class: "row" });
  const first = el("button", { type: "button", class: "danger" }, label);
  first.addEventListener("click", () => {
    const no = el("button", { type: "button" }, T("不要", "No"));
    no.addEventListener("click", () => box.replaceChildren(first));
    box.replaceChildren(el("span", {}, sure), button(label, act, "danger"), no);
  });
  box.append(first);
  return box;
}

const shown = {};
/** Redraws a part only when what it shows has changed, and never while someone is typing in it. */
function part(id, data, draw) {
  const now = JSON.stringify([zh, data]);
  if (shown[id] === now) return;
  const box = $(id);
  if (box.dataset.busy || (box.contains(document.activeElement) && /INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName) && !/checkbox|radio/.test(document.activeElement.type))) return;
  shown[id] = now;
  let kids;
  try {
    kids = draw();
  } catch (e) {
    // One part that cannot be drawn must not take the others with it.
    console.error(id, e);
    kids = el("div", { class: "card red" }, T("這一塊顯示不出來：", "This part cannot be shown: ") + e.message);
  }
  box.replaceChildren(...(Array.isArray(kids) ? kids.flat().filter(Boolean) : kids ? [kids] : []));
}

const list = (a) => a.join(zh ? "、" : ", ");
const gb = (mb) => (mb / 1024).toFixed(1) + " GB";
/** "C:" rather than "C:\\", as people say it. */
const diskName = (path) => path.replace(/^([A-Z]:)\\$/i, "$1");
const osName = (o) => ({ windows: "Windows", macos: "Mac", linux: "Linux" })[o] || o;
function ago(s) {
  s = Math.max(0, Math.round(s));
  if (s < 60) return T(`${s} 秒`, `${s} s`);
  if (s < 3600) return T(`${Math.floor(s / 60)} 分鐘`, `${Math.floor(s / 60)} min`);
  if (s < 86400) return T(`${Math.floor(s / 3600)} 小時`, `${Math.floor(s / 3600)} h`);
  return T(`${Math.floor(s / 86400)} 天`, `${Math.floor(s / 86400)} days`);
}
const STAGE = {
  waiting: ["等待", "Waiting", "amber"], developing: ["開發中", "Developing", "blue"], building: ["編譯中", "Building", "blue"], testing: ["測試中", "Testing", "blue"],
  ready_to_merge: ["可以合併", "Ready to merge", "green"], merged: ["已合併", "Merged", "green"], done: ["完成", "Done", "green"],
  failed: ["失敗", "Failed", "red"], interrupted: ["中斷", "Interrupted", "amber"], cancelled: ["已取消", "Cancelled", "dim"],
};
const JOB = {
  needs_approval: ["等你核准", "Needs your approval"], waiting: ["等前一步", "Waiting for the step before"], queued: ["排隊", "Queued"], running: ["進行中", "Running"], kept: ["虛擬機留著", "VM left on"],
  succeeded: ["通過", "Passed"], failed: ["失敗", "Failed"], interrupted: ["中斷", "Interrupted"], cancelled: ["已取消", "Cancelled"],
};
const KIND = { build: ["編譯", "Build"], test: ["測試", "Test"], vmtest: ["虛擬機測試", "VM test"], develop: ["用 Claude Code 開發", "Develop with Claude Code"] };
const pick = (m, k) => (m[k] ? m[k][zh ? 0 : 1] : k);

function meter(used, total, limit) {
  const pc = (x) => Math.min(100, (100 * x) / Math.max(1, total)) + "%";
  const i = el("i"), b = limit === undefined ? null : el("b");
  i.style.width = pc(used);
  if (b) b.style.left = `calc(${pc(limit)} - 1px)`;
  return el("div", { class: "bar", role: "img", "aria-label": `${Math.round((100 * used) / Math.max(1, total))}%` }, i, b || "");
}

// ---- Parts ----

/** Asks to join, with whatever says where: a code found nearby, or what was typed. */
async function join(code) {
  const byPhone = !/MB2-/i.test(code) && code.replace(/[\s-]/g, "").length > 15;
  const remote = $("join-remote").checked;
  const r = await ask("join", { code, name: $("join-name").value, relay: $("join-relay").value, remote });
  return T(`已加入 ${r.host}。`, `Joined ${r.host}.`) + (byPhone ? "" : remote ? T("它可以做什麼，在指揮電腦上選就好，或在這裡的「電腦群」選。", " Choose what it may do on the control computer, or here under Computers.") : T("接著到「電腦群」選這台電腦可以做什麼。", " Next, choose under Computers what this computer may do."));
}

/** Whether this computer lets a control computer choose what it does. */
function letSetUp(id) {
  return el("label", { class: "check top" }, el("input", { type: "checkbox", id, checked: true }), el("span", {}, T("之後可以從指揮電腦設定這台", "Let a control computer set this one up from now on"),
    dim(T("例如能做什麼工作、最多用多少、工作放哪顆硬碟、裝它缺的編譯工具。之後可以在這台關掉。", "Such as what work it does, how much of it may be used, which disk the work goes on, and installing build tools that it lacks. You can turn this off here later."))));
}

function setup() {
  if (S.role !== "new" || S.joining) return null;
  const name = el("input", { type: "text", value: S.name });
  const code = el("textarea", { rows: 2, class: "short", spellcheck: false, placeholder: "482 913 057" });
  return [
    el("h2", {}, T("這台電腦要當什麼？", "What is this computer for?")),
    el("div", { class: "two" },
      el("div", { class: "card" },
        el("h3", {}, T("加入已經設定好的電腦", "Join your other computers")),
        p(T("在指揮電腦或主機的頁面按「加一台電腦」，它就會出現在這裡。", "Press “Add a computer” on the page of a control computer or the host, and it shows up here.")),
        el("div", { id: "near" }),
        el("label", {}, T("這台電腦的名稱", "Name of this computer"), el("input", { type: "text", id: "join-name", value: S.name })),
        letSetUp("join-remote"),
        el("details", {}, el("summary", {}, T("不在同一個網路，或這裡找不到它？", "On another network, or not found here?")),
          el("label", {}, T("輸入那台電腦顯示的 9 位數", "Type the 9 digits that the other computer shows"), code),
          dim(T("也可以貼上長的配對碼，或用手機設定主機時照片裡的 8 行數字。", "The long pairing code works too, and so do the 8 lines of digits from the picture if you set up the host with your phone.")),
          el("details", {}, el("summary", { class: "dim small" }, T("主機用自己架的中繼站？", "Does the host use a relay of its own?")),
            el("label", {}, T("中繼站位址", "Relay address"), el("input", { type: "text", id: "join-relay", placeholder: "https://..." }))),
          button(T("加入", "Join"), () => join(code.value), "main"))),
      el("div", { class: "card" },
        el("h3", {}, T("第一台：設為主機", "The first one: make it the host")),
        p(T("主機把工作分給有空的電腦，自己也可以工作。選一台能一直開著的電腦，Windows 或 Mac 都可以，放家裡或辦公室都行。", "The host hands work to whichever computer has room, and can do work itself. Choose one that can stay on; Windows or Mac, at home or at the office.")),
        el("label", {}, T("這台電腦的名稱", "Name of this computer"), name),
        letSetUp("host-remote"),
        button(T("設為主機", "Make it the host"), () => ask("setup_host", { name: name.value, relay: "", remote: $("host-remote").checked })))),
  ];
}

/** On a new computer: who around here is taking in a new one. */
function near() {
  const all = S.near || [];
  if (!all.length) return el("div", { class: "found dim" }, el("span", { class: "dot" }), T("正在同一個網路裡找…", "Looking on this network…"));
  return all.map((o) => el("div", { class: "found row" },
    el("div", { class: "grow" }, el("b", {}, o.by), dim(o.by === o.host ? T("主機", "host") : T(`主機是 ${o.host}`, `its host is ${o.host}`))),
    button(T("加入", "Join"), () => join(o.code), "main")));
}

/** A field for the six digits of an authenticator. */
function digitsField(label, act) {
  const i = el("input", { type: "text", class: "digits", inputmode: "numeric", autocomplete: "one-time-code", maxlength: 7, placeholder: "000000" });
  const go = button(label, () => { const d = i.value; i.value = ""; return act(d); }, "main");
  i.addEventListener("keydown", (e) => { if (e.key === "Enter") { i.blur(); go.click(); } });
  return [el("label", {}, T("手機上的 6 位數", "The 6 digits on your phone"), el("div", { class: "row" }, i, go))];
}

/** On the new computer, from the press on "Join" until it is in. */
function joining() {
  if (!S.joining) return null;
  const j = S.joining.phone;
  if (!j) {
    const { check, by, confirmed } = S.joining;
    const there = by || T("另一台電腦", "the other computer");
    const stop = (label) => button(label, () => ask("join_confirm", { yes: false }), check ? "danger" : "");
    if (!check) return el("div", { class: "card ask" }, p(by ? T(`正在連 ${by}…`, `Reaching ${by}…`) : T("正在連線…", "Connecting…")), stop(T("取消", "Cancel")));
    return el("div", { class: "card ask" },
      el("h3", {}, confirmed ? T(`好，現在到 ${there} 選這個數字`, `Good. Now pick this number on ${there}`) : T(`${there} 上有這個數字嗎？`, `Does ${there} show this number?`)),
      el("div", { class: "number" }, check),
      confirmed
        ? [p(T("那邊選好，這台就加入了。", "Once it is picked there, this computer is in.")), stop(T("停止", "Stop"))]
        : [p(T(`看 ${there} 的 masterbrain 頁面，那邊會列出數字。`, `Look at the masterbrain page on ${there}. The numbers are listed there.`)),
          el("div", { class: "row" }, button(T("有，一樣", "Yes, it is there"), () => ask("join_confirm", { yes: true }), "main"), stop(T("沒有，停止", "No, stop")))]);
  }
  const off = Math.round(Math.abs(j.ahead) / 60);
  return el("div", { class: "card ask" },
    el("h3", {}, T(`連上主機 ${j.host} 了`, `Connected to the host ${j.host}`)),
    j.busy ? p(T("正在核對…", "Checking…")) : [
      p(T("打開手機上的 Authenticator，輸入 masterbrain 現在的 6 位數。", "Open the authenticator on your phone and type the 6 digits it shows for masterbrain now.")),
      j.said && el("div", { class: "red" }, j.said),
      ...digitsField(T("加入", "Join"), async (d) => {
        if (!d.trim()) throw new Error(T("請輸入手機上的 6 位數", "Type the 6 digits on your phone"));
        await ask("phone_digits", { digits: d });
      }),
      dim(T(`還能試 ${j.left} 次。用完就要到主機上重新開。`, `${j.left} tries left. After that it has to be opened again at the host.`)),
      off >= 1 && el("div", { class: "amber small" }, T(`主機和這台電腦的時間差了約 ${off} 分鐘。數字一直不對的話，可能是主機的時間不準。`, `The clocks of the host and this computer differ by about ${off} minutes. If the digits are never right, the host’s clock may be wrong.`)),
      button(T("不加入了", "Stop"), () => ask("phone_digits", { digits: "" }))]);
}

/** What it means that a host without a say does work. */
const HOST_WORK = () => T("它可以編譯和測試，但它做出來的東西別台不會接著用，也不在它上面改程式碼。通過與否，只能相信主機說的。", "It may build and test, but no other computer goes on with what it made, and no code is edited on it. Whether something passed there is only the host’s word.");

const NO_CODE = () => T("主機不能核准，所以不在它上面改程式碼", "The host may not approve, so no code is edited on it");

/** On a new control computer: the one thing left to do. */
function last() {
  const host = S.devices?.find((d) => d.id === S.host_id);
  if (!host?.owner || S.is_host || localStorage.getItem("host-may-decide") === host.id) return null;
  return el("div", { class: "card ask" },
    el("h3", {}, T("還有一步：讓主機不能核准", "One more step: take approving from the host")),
    p(T("主機整天開著，不常有人看著。現在它還能核准任何任務，也能加指揮電腦。拿掉之後，就算它被入侵，也不能叫其他電腦執行你沒核准過的東西。", "The host is on all day with nobody watching. For now it may still approve any task and add control computers. Without that, someone who breaks into it cannot make your computers run anything you have not approved.")),
    p(T("代價是：之後這台電腦若遺失，又沒有別的指揮電腦，主機也幫不上忙，要全部重新設定。", "The price: if this computer is then lost and there is no other control computer, the host cannot help, and everything has to be set up again.")),
    el("label", { class: "check top" }, el("input", { type: "checkbox", id: "host-works", checked: true }), el("span", {}, T("讓主機繼續做工作", "Let the host go on doing work"), dim(HOST_WORK()))),
    el("div", { class: "row" },
      button(T("讓主機不能核准", "Take approving from the host"), () => ask("device", { id: host.id, owner: false, submit: false, work: $("host-works").checked }), "main"),
      button(T("先不要", "Not now"), () => { localStorage.setItem("host-may-decide", host.id); shown.last = ""; })));
}

/** Rows of a QR code as a picture. Black on white in dark mode too, or phones cannot read it. */
function qrPicture(rows) {
  const make = (tag, props, ...kids) => {
    const e = document.createElementNS("http://www.w3.org/2000/svg", tag);
    for (const [k, v] of Object.entries(props)) e.setAttribute(k, v);
    e.append(...kids);
    return e;
  };
  const n = rows.length + 8;
  const dots = rows.flatMap((r, y) => [...r].map((c, x) => (c === "1" ? `M${x + 4} ${y + 4}h1v1h-1z` : ""))).join("");
  return make("svg", { viewBox: `0 0 ${n} ${n}`, class: "qr", role: "img", "aria-label": T("給 Authenticator 掃的 QR 碼", "QR code for the authenticator"), "shape-rendering": "crispEdges" },
    make("rect", { width: n, height: n, fill: "#fff" }), make("path", { d: dots, fill: "#000" }));
}

/** What is on show while someone sets the host up with a phone. Kept here only, never in the state. */
let wizard = null;

/** At the host: a way in for the first laptop, with only a phone here. */
function phone() {
  const host = S.devices?.find((d) => d.id === S.me);
  if (!S.is_host || !S.phone || !host?.owner) return null;
  const { open, past } = S.phone;
  if (!open && wizard?.lines) wizard = null;
  const date = (s) => new Date(s * 1000).toLocaleString();
  const title = el("h3", {}, T("用手機設定，回家再加筆電", "Set up with your phone, add the laptop from home"));
  const stop = button(T("取消", "Cancel"), () => { wizard = null; });
  const start = (label, kind) => button(label, async () => { wizard = await ask("phone_start"); }, kind);
  if (wizard?.qr) {
    return el("div", { class: "card ask" }, title,
      p(T("1. 打開手機上的 Authenticator（Google 或 Microsoft 的都行），按 + 新增，掃這個 QR 碼。只用 Authenticator 掃，不要拍照。", "1. Open the authenticator on your phone (Google’s or Microsoft’s will do), press + to add an account and scan this QR code. Only scan it with the app; do not take a picture of it.")),
      qrPicture(wizard.qr),
      el("details", {}, el("summary", { class: "dim small" }, T("掃不到？改用輸入的", "Cannot scan it? Type it instead")), el("div", { class: "code" }, wizard.key), dim(T("類型選以時間計算的那種（time-based）。", "Choose “time-based”."))),
      p(T("2. 輸入手機上顯示的 6 位數，確認手機和這台電腦對得上。", "2. Type the 6 digits that the phone shows, to be sure that the two agree.")),
      ...digitsField(T("下一步", "Next"), async (digits) => { wizard = await ask("phone_check", { digits }); }), stop);
  }
  if (wizard?.lines) {
    const line = (ok, text) => el("li", {}, el("span", { class: ok ? "green" : "amber" }, ok ? "✓ " : "– "), text);
    const auto = el("input", { type: "checkbox", checked: S.autostart });
    auto.addEventListener("change", async () => { try { await ask("autostart", { on: auto.checked }); } catch (e) { say(e.message, true); } refresh(true); });
    return el("div", { class: "card ask" }, title,
      p(T("3. 用手機拍下這 8 行數字，這是主機的身分碼。", "3. Take a picture of these 8 lines. They are the host’s code.")),
      el("div", { class: "lines" }, wizard.lines.join("\n")),
      wizard.relay && p(T("也拍下中繼站位址：", "And of the relay address: "), el("b", {}, wizard.relay)),
      dim(T("照片不要傳給別人。只有照片加入不了，但可以故意輸錯 10 次，把入口鎖掉。筆電加好後可以刪掉。", "Do not pass the picture on. It is not enough to get in, but someone who has it could type wrong digits until this is locked. Delete it once the laptop is in.")),
      p(T("離開之前看一下：", "Before you leave:")),
      el("ul", { class: "plain" },
        line(S.reachable, S.reachable ? T("從別的網路連得到這台主機", "This host can be reached from other networks") : T("現在從別的網路還連不到這台主機。請先看網路，等這裡變成打勾再走。", "This host cannot be reached from other networks yet. Look at its network, and wait for a tick here before you leave.")),
        line(true, T("接著電源，蓋子打開，螢幕鎖定。不要登出。", "It is on power with the lid open, and the screen is locked. Do not sign out.")),
        el("li", {}, el("label", { class: "check" }, auto, T("開機登入後自動執行", "Start when you sign in to this computer"))),
        line(false, T("如果它重新開機，要有人登入一次才會再連上。", "If it restarts, someone has to sign in once before it can be reached again."))),
      p(T("回家後：在筆電打開 masterbrain，展開「不在同一個網路，或這裡找不到它？」，貼上這 8 行數字，再輸入手機上的 6 位數。", "At home: open masterbrain on the laptop, open “On another network, or not found here?”, paste these 8 lines, and type the 6 digits on your phone.")),
      button(T("拍好了", "I have the picture"), () => { wizard = null; }, "main"));
  }
  const said = !open && past && {
    used: T(`${past.name} 已經加入（${date(past.at)}），入口關掉了。不是你的電腦，就到「電腦群」移除它。`, `${past.name} has joined (${date(past.at)}), so this is closed. If that is not your computer, remove it under Computers.`),
    locked: T(`輸錯太多次，入口關掉了（${date(past.at)}）。`, `Closed after too many wrong digits (${date(past.at)}).`),
    expired: T("入口過期了。", "This has expired."),
    closed: T("入口關掉了。", "This is closed."),
  }[past.why];
  return el("div", { class: "card" + (open ? " ask" : "") }, title,
    open
      ? [p(T(`入口開著，等你的筆電加入。${date(open.until)} 前有效，還能輸錯 ${open.left} 次。`, `Open, and waiting for your laptop. Until ${date(open.until)}; ${open.left} tries left.`)),
        !S.reachable && el("div", { class: "amber" }, T("現在從別的網路連不到這台主機。", "This host cannot be reached from other networks just now.")),
        el("div", { class: "row" },
          button(T("再看一次身分碼", "Show the code again"), async () => { wizard = await ask("phone_code"); }),
          careful(T("重新來過", "Start over"), T("新的確認之後，舊的照片和 Authenticator 裡的那一筆就失效。", "Once the new one is confirmed, the old picture and the entry in the authenticator stop working."), async () => { wizard = await ask("phone_start"); }),
          careful(T("關掉入口", "Close it"), T("照片會失效。", "The picture stops working."), () => ask("phone_close")))]
      : [p(T("筆電不在身邊時用這個：現在用手機掃碼、拍照，回家再用手機上的 6 位數把筆電加成指揮電腦。不用另外裝 App，有 Authenticator 就行。", "For when the laptop is not here: scan and take a picture with your phone now, and at home use the 6 digits on the phone to make the laptop a control computer. All it needs is an authenticator app.")),
        said && dim(said), start(past ? T("重新開一次", "Open it again") : T("開始", "Start"), S.devices.length === 1 ? "main" : "")]);
}

function notice() {
  const out = [];
  if (S.trouble) out.push(el("div", { class: "card red" }, T("網路沒有啟動成功：", "The network did not start: ") + S.trouble));
  if (S.host && !S.host.connected && !S.is_host) {
    const when = S.host.last_ok ? T(`，最後一次連上是 ${ago(Date.now() / 1000 - S.host.last_ok)}前`, `, last reached ${ago(Date.now() / 1000 - S.host.last_ok)} ago`) : "";
    out.push(el("div", { class: "card amber" }, el("b", {}, T("連不到主機", "The host cannot be reached")), when, dim(S.host.error)));
  }
  if (S.overview?.stopped) {
    out.push(el("div", { class: "card amber row" }, el("b", {}, T("已全部停止，不會派新工作。", "Everything is stopped; no new work is handed out.")), el("span", { class: "grow" }), S.overview.owner && button(T("恢復", "Resume"), () => host("resume"))));
  }
  return out;
}

function pending() {
  return (S.pending || []).map((d) => {
    const role = (value, checked, title, why) => el("label", { class: "check top" }, el("input", { type: "radio", name: "role-" + d.id, value, checked }), el("span", {}, el("b", {}, title), dim(why)));
    const box = el("div", { class: "card ask" },
      el("h3", {}, T(`${d.name}（${osName(d.os)}）想加入`, `${d.name} (${osName(d.os)}) wants to join`)),
      p(T("1. 它要當什麼？之後可以改。", "1. What is it for? You can change this later.")),
      role("work", true, T("工作電腦", "Work computer"), T("幫忙編譯和測試。", "Builds and tests for you.")),
      role("control", false, T("指揮電腦", "Control computer"), T("你坐在前面用的那台，例如隨身的筆電。能下指令、按同意、加減電腦。", "The one you sit at, such as the laptop you carry. It gives orders, agrees to things, and adds and removes computers.")),
      p(T(`2. 按下 ${d.name} 現在顯示的數字，它就加入。`, `2. Press the number that ${d.name} shows now, and it is in.`)),
      el("div", { class: "row" }, d.choices.map((n) => button(n, () => ask("pair_answer", { id: d.id, yes: true, owner: box.querySelector("input:checked").value === "control", check: n }), "pick"))),
      el("div", { class: "row acts" }, button(T("都不是，或不是我在加電腦", "None of these, or I am not adding a computer"), () => ask("pair_answer", { id: d.id, yes: false, owner: false }), "danger")));
    return box;
  });
}

/** On a control computer: taking in a new one. */
function adding() {
  const a = S.adding;
  if (!S.devices || S.pending?.length) return null;
  const start = (kind) => button(T("加一台電腦", "Add a computer"), () => ask("pair_open"), kind);
  if (!a && S.left) {
    return el("div", { class: "card ask" }, el("h3", {}, T(`${S.left} 連上又離開了，沒有加入`, `${S.left} connected and left again; it is not in`)),
      p(T("可能是那邊按了停止，或網路斷了。要加它的話，再按一次「加一台電腦」。", "Someone may have pressed Stop there, or the network failed. To add it, press “Add a computer” again.")),
      p(T("不認得這個名稱的話，可能是同一個網路裡的別人。它什麼都沒拿到，再加一次就好。", "If you do not know that name, it may be someone else on your network. They got nothing; just start again.")),
      el("div", { class: "row" }, start("main"), button(T("不用了", "Not now"), () => ask("pair_close"))));
  }
  if (!a) {
    if (S.devices.length > 1) return null;
    return el("div", { class: "card ask" }, el("h3", {}, T("接著，加上你的其他電腦", "Next, add your other computers")),
      p(T("在這裡按「加一台電腦」，再到另一台電腦打開 masterbrain。", "Press “Add a computer” here, then open masterbrain on the other one.")), start("main"));
  }
  const left = Math.max(1, Math.ceil((a.expires - Date.now() / 1000) / 60));
  return el("div", { class: "card ask" },
    el("h3", {}, T("等新電腦加入…", "Waiting for the new computer…")),
    p(T("在新電腦上打開 masterbrain：", "Open masterbrain on the new computer:")),
    el("ul", {},
      el("li", {}, el("b", {}, T("同一個網路：", "On the same network: ")), T(`它會自己找到「${S.name}」，按旁邊的「加入」。`, `it finds “${S.name}” by itself. Press Join next to it.`)),
      el("li", {}, el("b", {}, T("不同的網路：", "On another network: ")),
        a.number ? T("在那邊輸入這個數字", "type this number there") : a.wait ? T("數字準備中…", "getting a number ready…") : T("中繼站關掉了，所以連不到", "not possible, because relays are off"),
        a.number && el("div", { class: "number" }, a.number),
        a.number && S.relay && dim(T(`也要在那邊填中繼站位址：${S.relay}`, `Also type the relay address there: ${S.relay}`)))),
    p(T("連上之後，兩邊會顯示數字給你核對。", "Once it is connected, both show a number for you to compare.")),
    el("details", {}, el("summary", { class: "dim small" }, T("新電腦還是 0.4 版？用長的配對碼", "Is the new computer still on 0.4? Use the long pairing code")),
      el("pre", { class: "code" }, a.code),
      button(T("複製", "Copy"), () => navigator.clipboard.writeText(a.code).then(() => T("已複製", "Copied")))),
    el("div", { class: "row acts" }, dim(T(`還有 ${left} 分鐘，只能加一台`, `${left} min left, for one computer`)), el("span", { class: "grow" }), button(T("取消", "Cancel"), () => ask("pair_close"))));
}

function taskText(t) {
  const out = [];
  const need = [];
  if (t.needs.os) need.push(osName(t.needs.os));
  if (t.needs.memory_mb) need.push(gb(t.needs.memory_mb));
  if (t.needs.cpus) need.push(T(`${t.needs.cpus} 核心`, `${t.needs.cpus} cores`));
  if (t.needs.machine) need.push(t.needs.machine);
  if (t.needs.disk_mb) need.push(T(`硬碟 ${gb(t.needs.disk_mb)}`, `${gb(t.needs.disk_mb)} of disk`));
  if (t.needs.gpu_mb) need.push(T(`顯示卡 ${gb(t.needs.gpu_mb)}`, `${gb(t.needs.gpu_mb)} on a graphics card`));
  if (t.needs.tools?.length) need.push(...t.needs.tools);
  if (need.length) out.push(dim(T("需要：", "Needs: ") + list(need)));
  if (t.kind === "develop") {
    out.push(p(T(`開一個 Claude Code session 改程式碼。它只能讀和改這個任務的檔案，不能跑命令，最多 ${t.develop?.max_turns || 50} 輪。會用到那台電腦上登入的 Claude 帳號的用量。`, `Opens a Claude Code session to edit the code. It can only read and change this task’s files, cannot run commands, and stops after ${t.develop?.max_turns || 50} turns. It uses the plan of the Claude account signed in on that computer.`)));
  }
  const word = (a) => (/^[^\s"']+$/.test(a) ? a : JSON.stringify(a));
  for (const s of t.steps || []) {
    const env = Object.entries(s.env || {}).map(([k, v]) => `${k}=${word(v)}\n`).join("");
    out.push(dim(s.name), el("pre", {}, env + (s.dir ? s.dir + "> " : "") + s.run.map(word).join(" ")));
  }
  // Everything that is approved is shown, not only the commands.
  const copies = (l) => l.map((c) => `${c.from} → ${c.to}`);
  if (t.outputs?.length) out.push(dim(T("帶回：", "Brings back: ") + list(t.outputs)));
  if (t.reuse?.length) out.push(dim(T("沿用上次留下的：", "Uses again what the last run left in: ") + list(t.reuse)));
  if (t.vm?.copy_in?.length) out.push(dim(T("放進虛擬機：", "Into the VM: ") + list(copies(t.vm.copy_in))));
  if (t.vm?.copy_out?.length) out.push(dim(T("從虛擬機取出：", "Out of the VM: ") + list(copies(t.vm.copy_out))));
  if (t.vm?.screenshot) out.push(dim(T("結束時截圖", "Takes a picture at the end")));
  if (t.vm?.interactive) out.push(dim(T("在虛擬機的桌面上執行", "Runs on the VM’s desktop")));
  out.push(dim(T(`最多 ${t.timeout_minutes || 60} 分鐘`, `At most ${t.timeout_minutes || 60} minutes`) + (t.develop?.max_budget_usd ? `, $${t.develop.max_budget_usd}` : "")));
  if (t.develop?.model) out.push(dim(T("模型：", "Model: ") + t.develop.model));
  if (t.vm) out.push(dim(T(`先還原測試虛擬機${t.vm.name ? "「" + t.vm.name + "」" : ""}的快照，再在裡面跑。`, `Reverts the test VM${t.vm.name ? " “" + t.vm.name + "”" : ""} to its snapshot, then runs inside it.`)));
  return out;
}

/** Everything in a task that is set, by where it is. Nothing is picked out, so a field that is new later shows too. */
function leaves(v, at = "", out = new Map()) {
  const quote = (x) => (typeof x === "string" && !/^[^\s"']+$/.test(x) ? JSON.stringify(x) : String(x));
  if (Array.isArray(v) && v.every((x) => x === null || typeof x !== "object")) {
    if (v.length) out.set(at, v.map(quote));
  } else if (v && typeof v === "object") {
    for (const [k, x] of Object.entries(v)) leaves(x, at ? `${at}.${k}` : k, out);
  } else if (v) out.set(at, [quote(v)]);
  return out;
}

const FIELD = {
  kind: ["種類", "Kind"], "needs.os": ["系統", "System"], "needs.memory_mb": ["記憶體（MB）", "Memory (MB)"], "needs.cpus": ["核心", "Cores"], "needs.disk_mb": ["硬碟（MB）", "Disk (MB)"], "needs.gpu_mb": ["顯示記憶體（MB）", "Graphics memory (MB)"],
  "needs.tools": ["工具", "Tools"], "needs.machine": ["只在這台", "Only on"], outputs: ["帶回", "Brings back"], reuse: ["沿用上次留下的", "Uses again"], timeout_minutes: ["最多幾分鐘", "At most, minutes"],
};
const PART = { name: ["名稱", "name"], run: ["命令", "command"], dir: ["資料夾", "folder"] };
function fieldName(at) {
  const [, n, rest] = /^steps\.(\d+)\.(.+)$/.exec(at) || [];
  if (!rest) return pick(FIELD, at);
  return T(`第 ${+n + 1} 步的`, `Step ${+n + 1}, `) + (rest.startsWith("env.") ? T("環境變數 ", "variable ") + rest.slice(4) : pick(PART, rest));
}

/** The words of both, with those only in one of them marked. */
function wordChanges(a, b) {
  // same[i][j]: how many words the rest of a from i and the rest of b from j have in common, in order.
  const same = Array.from({ length: a.length + 1 }, () => new Array(b.length + 1).fill(0));
  for (let i = a.length - 1; i >= 0; i--) for (let j = b.length - 1; j >= 0; j--) same[i][j] = a[i] === b[j] ? same[i + 1][j + 1] + 1 : Math.max(same[i + 1][j], same[i][j + 1]);
  const out = [];
  for (let i = 0, j = 0; i < a.length || j < b.length; ) {
    if (i < a.length && j < b.length && a[i] === b[j]) out.push(a[i++], " "), j++;
    else if (j >= b.length || (i < a.length && same[i + 1][j] >= same[i][j + 1])) out.push(el("del", {}, a[i++]), " ");
    else out.push(el("ins", {}, b[j++]), " ");
  }
  return out;
}

/** What is different from the task of this name that was approved last. */
function changes(old, now) {
  const [a, b] = [leaves(old), leaves(now)];
  const text = (m, k) => JSON.stringify(m.get(k));
  return [...new Set([...a.keys(), ...b.keys()])].filter((k) => text(a, k) !== text(b, k)).flatMap((k) => [
    el("div", { class: "dim small" }, fieldName(k)),
    el("div", { class: "code" }, a.has(k) && b.has(k) ? wordChanges(a.get(k), b.get(k)) : a.has(k) ? el("del", {}, a.get(k).join(" ")) : [T("新增 ", "new "), el("ins", {}, b.get(k).join(" "))]),
  ]);
}

/** Who has sent work that waits for this. */
function sentBy(key) {
  const jobs = new Set((S.overview?.jobs || []).filter((j) => j.approval === key).map((j) => j.work));
  return (S.overview?.works || []).filter((w) => jobs.has(w.id)).map((w) => [w.submitter_name, w.created]);
}

/** The whole task the first time, and later what has changed, with the whole a click away. */
function toApprove(a) {
  const before = (S.approvals || []).filter((o) => o.approved && o.task && o.project === a.project && o.name === a.name).sort((x, y) => y.approved - x.approved)[0];
  const diff = before ? changes(before.task, a.task) : [];
  if (!diff.length) return taskText(a.task);
  return [
    dim(T(`和 ${new Date(before.approved * 1000).toLocaleString()} 核准的那一版比，改了這些：`, `Changed since the version approved on ${new Date(before.approved * 1000).toLocaleString()}:`)),
    el("div", { class: "diff" }, diff),
    el("details", {}, el("summary", {}, T("看完整內容", "Show all of it")), taskText(a.task)),
  ];
}

function approvals() {
  const waiting = unapproved();
  if (!waiting.length) return null;
  return [
    el("h2", {}, T("等你核准", "Waiting for your approval")),
    ...waiting.map((a) => el("div", { class: "card ask" },
      el("h3", {}, `${a.project} / ${a.name} (${pick(KIND, a.task.kind)})`),
      sentBy(a.key).slice(0, 3).map(([who, at]) => dim(T(`${who} 在 ${new Date(at * 1000).toLocaleString()} 送出`, `Sent by ${who}, ${new Date(at * 1000).toLocaleString()}`))),
      ...toApprove(a),
      dim(T("核准後，以後跑同樣的任務不會再問；內容一改就要重新核准。命令會執行專案裡的程式，所以只核准你自己的專案。", "Once approved, the same task is not asked about again; any change asks again. These commands run code from the project, so approve only projects of your own.")),
      el("div", { class: "row" },
        button(T("核准", "Approve"), () => ask("approve", { key: a.key }), "main"),
        button(T("不核准", "Do not approve"), () => ask("unapprove", { key: a.key }), "danger")))),
  ];
}

/** What is approved already, with a way to take it back. */
function approved() {
  const list = (S.approvals || []).filter((a) => a.approved).sort((a, b) => b.approved - a.approved);
  if (!list.length) return null;
  return [
    el("h2", {}, T("已核准的任務", "Approved tasks")),
    el("details", { class: "card" },
      el("summary", {}, T(`${list.length} 個。有不認得的就取消核准。`, `${list.length}. Take back any that you do not recognise.`)),
      list.map((a) => el("div", { class: "vm" },
        el("div", { class: "row" }, el("b", {}, `${a.project} / ${a.name}`), dim(`${new Date(a.approved * 1000).toLocaleDateString()} · ${a.by}`), el("span", { class: "grow" }),
          careful(T("取消核准", "Take back"), T("之後要重新核准才能跑。", "It has to be approved again to run."), () => ask("unapprove", { key: a.key }))),
        a.task && taskText(a.task)))),
  ];
}

const openTasks = new Set();
/** Which finished tasks are listed. */
const filter = { project: "", failed: false, most: 10 };
const logs = {};

function jobView(j, now) {
  const bits = [el("b", {}, j.name), " ", pick(JOB, j.state)];
  if (j.machine_name) bits.push(" · ", j.machine_name + (j.vm ? " / " + j.vm : ""));
  if (j.started) bits.push(" · ", ago((j.finished || now) - j.started));
  const out = [el("div", {}, ...bits)];
  if (j.state === "running" || j.state === "kept") {
    out.push(el("div", {}, T(`第 ${j.step_index}/${j.step_total} 步：${j.step}`, `Step ${j.step_index}/${j.step_total}: ${j.step}`)));
    out.push(dim(T(`記憶體用 ${gb(j.mem_mb)}，預留 ${gb(j.reserved_mb)}`, `Memory: ${gb(j.mem_mb)} used, ${gb(j.reserved_mb)} reserved`)));
    if (j.lost) out.push(el("div", { class: "amber small" }, T("暫時聯絡不到那台電腦，工作可能還在跑", "That computer cannot be reached right now; the job may still be going")));
    if (j.last_line) out.push(el("div", { class: "code dim" }, j.last_line));
  }
  if (j.reason) out.push(el("div", {}, j.reason));
  if (j.why?.length) out.push(el("ul", { class: "small" }, j.why.map((w) => el("li", {}, w))));
  if (j.error) out.push(el("div", { class: "red" }, j.error));
  if (j.state === "failed" && j.summary?.length) out.push(el("pre", {}, j.summary.join("\n")));
  if (j.state === "succeeded" && j.task.kind === "develop" && j.summary?.length) out.push(el("pre", {}, j.summary.join("\n")));
  if (j.advice) out.push(dim(j.advice));
  return out;
}

function mergeBox(w) {
  const box = el("div", { class: "merge" });
  const look = button(T("看改動並合併", "Review and merge"), async () => {
    const v = await ask("merge_look", { work: w.id });
    $("tasks").dataset.busy = "1";
    const done = () => { delete $("tasks").dataset.busy; shown.tasks = ""; };
    const no = el("button", { type: "button" }, T("先不要", "Not now"));
    no.addEventListener("click", () => { done(); refresh(true); });
    box.replaceChildren(el("div", { class: "card ask" },
      el("pre", {}, v.files.join("\n") || T("沒有改動", "No changes")),
      v.by_host && el("div", { class: "amber" }, T("有些步驟是在主機上跑的。主機不能核准，所以「通過」只有它自己的說法。", "Some of the steps ran on the host. It may not approve, so that they passed is only its own word.")),
      v.behind > 0 && el("div", { class: "amber" }, T(`${v.into} 在這期間多了 ${v.behind} 個提交，合併後的結果還沒整體測過。`, `${v.into} has ${v.behind} newer commits, so the merged result has not been tested as a whole.`)),
      el("div", { class: "row" }, button(T(`合併到 ${v.into}`, `Merge into ${v.into}`), async () => {
        try {
          const r = await ask("merge", { work: w.id });
          return r.merged ? T(`已合併到 ${r.into}`, `Merged into ${r.into}`) : r.note;
        } finally {
          done();
        }
      }, "main"), no)));
  }, "main");
  box.append(look);
  return box;
}

function tasks() {
  const o = S.overview;
  if (!o) return null;
  const now = Date.now() / 1000;
  const jobs = Object.fromEntries(o.jobs.map((j) => [j.id, j]));
  const jobsOf = (w) => w.jobs.map((i) => jobs[i]).filter(Boolean);
  const isGoing = (w) => jobsOf(w).some((j) => !["succeeded", "failed", "interrupted", "cancelled"].includes(j.state));
  const card = (w) => {
    const list = jobsOf(w);
    const [a, b, color] = STAGE[w.stage] || [w.stage, w.stage, "dim"];
    const going = isGoing(w);
    const open = openTasks.has(w.id) || going || w.stage === "failed" || w.stage === "interrupted";
    const mine = w.submitter === S.me;
    const acts = [];
    if (w.stage === "ready_to_merge") acts.push(mine ? mergeBox(w) : dim(T(`在 ${w.submitter_name} 上合併`, `Merge it on ${w.submitter_name}`)));
    if (going) acts.push(button(list.some((j) => j.state === "kept") ? T("用完了，關掉虛擬機", "Done, turn the VM off") : T("取消", "Cancel"), () => host("cancel", { id: w.id })));
    if (["failed", "interrupted", "cancelled"].includes(w.stage) && list.length) acts.push(button(T("原樣再跑一次", "Run again as it was"), () => host("retry", { id: w.id })));
    if (mine && w.branch && ["developing", "failed", "interrupted", "ready_to_merge", "cancelled"].includes(w.stage) && !going && S.tasks_here[w.id]) acts.push(button(T("用現在的程式碼跑編譯和測試", "Build and test the code as it is now"), () => ask("run", { target: w.id }).then(sent)));
    if (list.some((j) => j.outputs > 0 && j.state === "succeeded" && j.task.kind !== "develop")) acts.push(button(T("取回檔案", "Fetch files"), () => ask("fetch", { id: w.id }).then((r) => T(`${r.files} 個檔案在 ${r.folder}`, `${r.files} files in ${r.folder}`) + (r.by_host ? T("。這是主機做的，主機不能核准，打開前先想想你信不信任它。", ". The host made these and may not approve, so think about whether you trust it before you open them.") : ""))));
    if (list.some((j) => j.started)) {
      acts.push(button(logs[w.id] === undefined ? T("看完整輸出", "Show all output") : T("收起輸出", "Hide output"), async () => {
        if (logs[w.id] !== undefined) return void delete logs[w.id];
        openTasks.add(w.id);
        let text = "";
        for (const j of list.filter((j) => j.started)) {
          text += `== ${j.name}\n`;
          for (let at = 0; ;) {
            const r = await host("log", { id: j.id, offset: at });
            if (!r.text) break;
            text += r.text;
            at = r.next;
          }
        }
        logs[w.id] = text.slice(-200000);
      }));
    }
    const head = el("div", { class: "row" },
      el("span", { class: "badge " + color }, zh ? a : b),
      el("b", {}, w.title),
      el("span", { class: "grow" }),
      dim(`${w.project} · ${w.submitter_name} · ${ago(now - w.created)}${T("前", " ago")}`));
    const body = open ? [
      ...list.map((j) => el("div", { class: "job" }, ...jobView(j, now))),
      w.note && el("div", { class: "amber" }, w.note),
      mine && w.branch && S.tasks_here[w.id] && !w.merged && dim(T("資料夾：", "Folder: ") + S.tasks_here[w.id].folder),
      logs[w.id] !== undefined && el("pre", {}, logs[w.id] || T("沒有輸出", "No output")),
    ] : [];
    const more = !going && !["failed", "interrupted"].includes(w.stage) && button(open ? T("收起", "Less") : T("詳細資料", "Details"), () => { open ? openTasks.delete(w.id) : openTasks.add(w.id); });
    return el("div", { class: "card" }, head, ...body.filter(Boolean), (acts.length || more) && el("div", { class: "row acts" }, ...acts, more));
  };
  const going = o.works.filter(isGoing), rest = o.works.filter((w) => !isGoing(w));
  const names = [...new Set(rest.map((w) => w.project))].sort();
  if (!names.includes(filter.project)) filter.project = "";
  const found = rest.filter((w) => (!filter.project || w.project === filter.project) && (!filter.failed || w.stage === "failed" || w.stage === "interrupted"));
  // Blurred first, as a part is not redrawn while a list in it is in use.
  const project = el("select", { class: "short", "aria-label": T("專案", "Project") }, el("option", { value: "" }, T("全部專案", "All projects")), names.map((n) => el("option", { value: n, selected: n === filter.project }, n)));
  project.addEventListener("change", () => { filter.project = project.value; project.blur(); draw(); });
  const failed = el("input", { type: "checkbox", checked: filter.failed });
  failed.addEventListener("change", () => { filter.failed = failed.checked; draw(); });
  return [
    el("div", { class: "row" }, el("h2", {}, T("任務", "Tasks")), el("span", { class: "grow" }), o.owner && !o.stopped && careful(T("全部停止", "Stop everything"), T("取消所有工作？", "Cancel all work?"), () => host("stop_all"))),
    going.length > 0 && el("h3", {}, T("進行中", "Going on")),
    going.map(card),
    rest.length > 0 && el("div", { class: "row pickers" }, el("h3", {}, T("最近", "Recent")), el("span", { class: "grow" }), names.length > 1 && project, el("label", { class: "check" }, failed, T("只看失敗", "Failed only"))),
    found.slice(0, filter.most).map(card),
    rest.length > 0 && !found.length && dim(T("沒有符合的任務。", "No tasks like that.")),
    found.length > filter.most && button(T(`再顯示一些（還有 ${found.length - filter.most} 個）`, `Show more (${found.length - filter.most} left)`), () => { filter.most += 20; }),
    ...(o.works.length ? [] : [dim(T("還沒有任務。加入專案後，在 Claude 裡說「用 masterbrain 編譯」，或到「專案」按「編譯和測試」。", "No tasks yet. Add a project, then tell Claude “build this with masterbrain”, or press “Build and test” under Projects."))]),
  ];
}

function sent(r) {
  const held = r.held_back?.length ? T(` 沒有傳送這些像密碼或資料庫的檔案：${r.held_back.slice(0, 5).join("、")}`, ` Not sent, because they look like secrets or databases: ${r.held_back.slice(0, 5).join(", ")}`) : "";
  const left = r.left_out?.length ? T(` 有 ${r.left_out.length} 個在 git 裡的檔案沒有傳，因為 .gitignore 有列：${r.left_out.slice(0, 5).join("、")}`, ` Not sent although in git, because .gitignore names them (${r.left_out.length}): ${r.left_out.slice(0, 5).join(", ")}`) : "";
  return T(`已送出 ${r.files} 個檔案，新傳 ${r.files_sent} 個。`, `Sent: ${r.files} files, ${r.files_sent} of them new.`) + held + left;
}

function vmLine(v) {
  return el("div", { class: "vm small" }, `${v.name}: ${gb(v.memory_mb)}, ${v.running ? T("開著", "on") : T("關著", "off")}${v.test ? T("（測試用）", ", for testing") : ""}`);
}

/** This one first, then those that have reported and those that are only paired. */
function group() {
  const all = [...(S.overview?.machines || [])];
  for (const d of S.devices || []) if (!all.some((m) => m.id === d.id)) all.push({ id: d.id, name: d.name, os: d.os });
  if (S.me && !all.some((m) => m.id === S.me)) all.push({ id: S.me, name: S.name, online: true });
  return all.sort((a, b) => (b.id === S.me) - (a.id === S.me));
}

let chosen = sessionStorage.getItem("machine");

/** The computer that the right side is about. */
function picked() {
  const all = group();
  return all.find((m) => m.id === chosen) || all[0];
}

function choose(id) {
  sessionStorage.setItem("machine", (chosen = id));
  draw();
  $("machines").querySelector("[aria-current]")?.focus({ preventScroll: true });
  // On a phone the settings are below the list.
  if (matchMedia("(max-width: 820px)").matches) $("one").scrollIntoView({ behavior: "smooth" });
}

const isHost = (m) => m.id === S.host_id || (S.is_host && m.id === S.me);

/** The left side: every computer, to choose one. */
function machines() {
  const on = picked();
  return [
    ...group().map((m) => {
      const [color, text] = doing(m), r = m.online && m.resources;
      const os = osName(m.resources?.os || m.os || "");
      const b = el("button", { type: "button", class: "machine" },
        el("div", { class: "row" }, el("b", { class: "grow" }, m.name), el("span", { class: "state " + color }, el("i", { class: m.online ? "on" : "" }), text)),
        dim([os, isHost(m) && T("主機", "host"), m.id === S.me && T("你在這台", "you are here")].filter(Boolean).join(" · ")),
        r && el("div", { class: "gauge small" }, T("記憶體", "Memory"), meter(r.total_mb - r.free_mb, r.total_mb, m.limit_mb), T("處理器", "Processor"), meter(r.cpu_busy, 1, r.grants.cpu_percent / 100)));
      if (m.id === on?.id) b.setAttribute("aria-current", "true");
      b.addEventListener("click", () => choose(m.id));
      return b;
    }),
    S.devices?.length > 1 && !S.adding && !S.left && button(T("加一台電腦", "Add a computer"), async () => { await ask("pair_open"); scrollTo({ top: 0, behavior: "smooth" }); }, "main"),
  ];
}

/** The right side begins with how the chosen one is doing now. */
function machine() {
  const m = picked();
  if (!m) return null;
  const r = m.resources, [color, text] = doing(m), d = S.devices?.find((x) => x.id === m.id);
  const head = el("div", { class: "row title" }, el("h2", {}, m.name), el("span", { class: "state " + color }, el("i", { class: m.online ? "on" : "" }), text),
    d?.owner && el("span", { class: "badge blue" }, T("指揮電腦", "Control computer")), isHost(m) && el("span", { class: "badge" }, T("主機", "Host")),
    r && dim([r.os_version || osName(r.os), r.version && T(`版本 ${r.version}`, `version ${r.version}`)].filter(Boolean).join(" · ")));
  if (!m.online) return [head, el("div", { class: "card" }, el("div", { class: "amber" }, T("離線，可能在休眠或關機", "Offline, perhaps asleep or switched off")), m.last_seen > 0 && dim(T(`最後出現：${ago(Date.now() / 1000 - m.last_seen)}前`, `Last seen ${ago(Date.now() / 1000 - m.last_seen)} ago`)))];
  if (!r) return [head];
  const g = r.grants, can = Object.keys(KIND).filter((k) => g[k]).map((k) => pick(KIND, k));
  const jobs = S.overview.jobs.filter((j) => j.machine === m.id && (j.state === "running" || j.state === "kept"));
  return [head, el("div", { class: "card" },
    el("div", { class: "two wide" },
      el("div", {},
        el("div", { class: "small" }, T(`記憶體：已用 ${gb(r.total_mb - r.free_mb)} / ${gb(r.total_mb)}，上限 ${g.memory_percent}%`, `Memory: ${gb(r.total_mb - r.free_mb)} of ${gb(r.total_mb)} used, limit ${g.memory_percent}%`)),
        meter(r.total_mb - r.free_mb, r.total_mb, m.limit_mb),
        el("div", { class: "small" }, T(`還能派 ${gb(m.available_mb)}`, `${gb(m.available_mb)} left to hand out`), m.jobs_mb ? T(`，工作預留 ${gb(m.jobs_mb)}`, `, ${gb(m.jobs_mb)} reserved by jobs`) : ""),
        el("div", { class: "small later" }, T(`處理器：${Math.round(r.cpu_busy * 100)}%（${r.cpus} 核心），上限 ${g.cpu_percent}%`, `Processor: ${Math.round(r.cpu_busy * 100)}% of ${r.cpus} cores, limit ${g.cpu_percent}%`)),
        meter(r.cpu_busy, 1, g.cpu_percent / 100),
        (r.gpus || []).map((c) => [
          el("div", { class: "small later" }, c.name),
          el("div", { class: "small" }, T(`顯示記憶體：已用 ${gb(c.used_mb)} / ${gb(c.total_mb)}，`, `Graphics memory: ${gb(c.used_mb)} of ${gb(c.total_mb)} used, `),
            g.gpu_percent ? T(`上限 ${g.gpu_percent}%`, `limit ${g.gpu_percent}%`) : T("不給工作用", "not for jobs"), T(`，忙碌 ${Math.round(c.busy * 100)}%`, `, ${Math.round(c.busy * 100)}% busy`)),
          meter(c.used_mb, c.total_mb, (c.total_mb * g.gpu_percent) / 100)])),
      r.disks?.length > 0 && el("div", {}, r.disks.map((k) => [
        el("div", { class: "small" }, T(`${diskName(k.path)} 剩 ${gb(k.free_mb)}，共 ${gb(k.total_mb)}`, `${diskName(k.path)} ${gb(k.free_mb)} free of ${gb(k.total_mb)}`), k.work && r.disks.length > 1 && T("（放工作）", " (for work)")),
        meter(k.total_mb - k.free_mb, k.total_mb)]))),
    jobs.map((j) => el("div", { class: "blue small" }, T("正在做：", "Working on: ") + `${j.project} / ${j.name}` + (j.step ? ` (${j.step})` : ""))),
    dim(can.length ? T("可以做：", "May do: ") + list(can) : T("還沒允許它做任何工作", "Not allowed to do any work yet")),
    (r.vms || []).filter((v) => v.running || v.test).map(vmLine),
    screenOf(m))];
}

/** Opening the screen of another computer, or why that does not work yet. */
function screenOf(m) {
  const r = m.resources, d = r.desktop;
  if (m.id === S.me || !S.overview?.owner || r.os !== "windows") return null;
  const why = !d?.known ? T("這台或主機更新後，才能從這裡打開它的畫面。", "Its screen can be opened from here once it and the host are updated.")
    : d.state === "home" ? T("這台是 Windows 家用版，不能用遠端桌面連進去。", "This computer has a Home edition of Windows, which cannot be reached with Remote Desktop.")
    : d.state === "policy" ? T("那台的 Windows 被原則設定成不准遠端桌面，要由設定原則的人改。", "A policy on that computer forbids Remote Desktop. Whoever set the policy has to change it.")
    : !d.on ? T("要在這裡打開它的畫面，先到那台自己的頁面，在「電腦群」點它自己，打開「遠端桌面」。", "To open its screen here, first go to its own page, choose it under Computers and turn on Remote Desktop.")
    : d.state !== "ready" ? T("那台的 Windows 還沒打開遠端桌面。它自己的頁面寫了怎麼打開。", "Remote Desktop is off in Windows on that computer. Its own page says how to turn it on.") : "";
  if (why) return dim(why);
  return el("div", { class: "row acts" }, button(T("遠端桌面", "Remote Desktop"), async () => {
    const v = await ask("desktop_open", { machine: m.id });
    return v.shown ? T(`正在打開 ${m.name} 的畫面。請用那台的 Windows 帳號和密碼登入，PIN 碼不能用。`, `Opening the screen of ${m.name}. Sign in with the Windows account and password of that computer; a PIN does not work.`)
      : T(`通道開好了。用這台的遠端桌面程式連到 ${v.at}`, `The way is open. Connect to ${v.at} with a Remote Desktop program on this computer.`);
  }, "main"), dim(T("用完直接關視窗，不要在裡面登出，不然那台的 masterbrain 會停下來。", "When done, just close the window. Signing out in it would end masterbrain on that computer.")));
}

/** Whether a control computer may open the screen of this one. Only set here. */
function screen() {
  const state = S.check.desktop?.state, on = S.desktop?.on, by = S.desktop?.by || [];
  if (S.check.os !== "windows" || !S.desktop) return null;
  return el("div", { class: "card" },
    el("h3", {}, T("遠端桌面", "Remote Desktop")),
    state === "home" ? p(T("這台是 Windows 家用版，不能讓別台打開它的畫面。它可以打開別台的。", "This computer has a Home edition of Windows, so others cannot open its screen. It can open theirs.")) : [
      p(on ? T("指揮電腦可以打開這台的畫面。每次還是要輸入這台的 Windows 帳號和密碼。", "A control computer can open the screen of this one. It still takes the Windows account and password of this computer each time.")
        : T("現在別台不能打開這台的畫面。打開後，指揮電腦可以，但還是要輸入這台的 Windows 帳號和密碼。", "Others cannot open the screen of this computer now. Once this is on, a control computer can, with the Windows account and password of this one.")),
      by.length > 0 && el("div", { class: "blue" }, T(`現在連著：${list(by.map(nameOf))}`, `Connected now: ${list(by.map(nameOf))}`)),
      el("div", { class: "row acts" }, on ? button(T("關掉", "Turn off"), () => ask("desktop_set", { on: false })) : button(T("讓指揮電腦打開這台的畫面", "Let a control computer open this screen"), () => ask("desktop_set", { on: true }), "main")),
      state === "policy" && el("div", { class: "amber" }, T("這台的 Windows 被原則設定成不准遠端桌面，要由設定原則的人（通常是公司的資訊人員）改。", "A policy on this computer forbids Remote Desktop. Whoever set the policy, usually the company’s IT staff, has to change it.")),
      on && state === "shut" && el("div", { class: "found" },
        el("div", { class: "amber" }, T("還差一步：Windows 自己的遠端桌面是關的，或它的服務沒在執行。", "One more step: Windows’ own Remote Desktop is off, or its service is not running.")),
        p(T("在開始功能表找 PowerShell，按右鍵選「以系統管理員身分執行」，貼上這一行，再按上面的「重新檢查」。", "Find PowerShell in the Start menu, right-click it and choose “Run as administrator”, paste this line, then press “Check again” above.")),
        command("Set-ItemProperty 'HKLM:\\SYSTEM\\CurrentControlSet\\Control\\Terminal Server' fDenyTSConnections 0; Set-Service TermService -StartupType Automatic; Start-Service TermService"),
        dim(T("這一行不會動防火牆，所以平常只有 masterbrain 連得到。如果在 Windows 設定裡打開，同一個網路的電腦也能連。", "It leaves the firewall as it is, so usually only masterbrain can reach it. If you turn it on in Windows Settings instead, computers on the same network can too."))),
      dim(T("只能在這一頁改。Claude 沒有改這裡的工具。", "This can only be changed on this page. Claude has no tool for it."))]);
}

/** Build tools that a computer lacks, and putting them there. */
function missing(r, send, asked) {
  // What it is called and which terms it has comes from this computer, not from the one that lacks it.
  const own = S.kits || [], now = r.install || {};
  const kits = own.filter((k) => (r.kits || []).some((h) => h.name === k.name));
  const title = own.find((k) => k.name === now.name)?.title || now.name;
  const going = ["loading", "installing", "asking"].includes(now.state);
  const said = {
    loading: ["blue", T(`正在下載 ${title}…`, `Downloading ${title}…`)],
    installing: ["blue", T(`正在安裝 ${title}…`, `Installing ${title}…`)],
    asking: ["amber", T(`到那台電腦的畫面按「是」，才會開始裝 ${title}。之後要裝一陣子。`, `Press Yes on that computer’s screen to begin installing ${title}. It then takes a while.`)],
    failed: ["red", T(`${title} 沒有裝好：`, `${title} was not installed: `) + now.error],
    done: ["green", T(`裝好 ${title} 了`, `${title} is in`)],
  }[now.state];
  if (!kits.length && !said) return null;
  return el("details", { class: "small", open: going || now.state === "failed" }, el("summary", {}, T("還沒裝的工具", "Tools that are not there")),
    said && el("div", { class: said[0] }, said[1]),
    kits.map((k) => el("div", { class: "row" }, el("span", { class: "grow" }, k.title, " ", el("a", { href: k.terms, target: "_blank", rel: "noreferrer" }, T("授權條款", "terms")), k.asks && dim(T("Windows 會在那台電腦上問一次，要有人在那裡按「是」。會用掉好幾 GB。", "Windows asks once on that computer, and someone has to press Yes there. It takes several GB."))),
      !going && !asked && careful(T("安裝", "Install"), T(`安裝就代表你同意 ${k.title} 的授權條款。`, `Installing means that you agree to the terms of ${k.title}.`), () => send({ install: k.name })))));
}

/** The ticks and limits of one computer, this one or another. `send` takes what has changed. */
function mayDo(g, r, send, said) {
  const tools = Object.keys(r.tools || {});
  const box = (k, text, why) => {
    const i = el("input", { type: "checkbox", checked: g[k], disabled: !!why && !g[k] });
    i.addEventListener("change", () => send({ [k]: i.checked }));
    return el("label", { class: "check top" }, i, el("span", {}, text, why && dim(why)));
  };
  const num = (k, name) => {
    const i = el("input", { type: "number", min: k === "gpu_percent" ? 0 : 10, max: k === "memory_percent" ? 95 : 100, value: g[k], "aria-label": name });
    i.addEventListener("change", () => { i.blur(); send({ [k]: Number(i.value) }); });
    return i;
  };
  const memory = T("總記憶體最多用到", "Total memory in use, at most"), cpu = T("處理器最多用到", "Processor in use, at most"), gpu = T("顯示記憶體最多用到", "Graphics memory in use, at most");
  return el("div", { class: "two wide" }, el("div", {},
    box("build", T("編譯", "Builds")), box("test", T("測試", "Tests")),
    box("vmtest", T("在虛擬機裡測試", "Tests in a VM"), !r.vmware && !r.hyperv ? (r.os === "windows" ? T("這台沒有 VMware，也沒有打開 Hyper-V", "There is no VMware here, and Hyper-V is not turned on") : T("這台沒有 VMware", "There is no VMware here")) : r.hyperv?.looking ? T("還在看有哪些虛擬機", "still looking which VMs there are") : !r.vmware && !r.hyperv.ready ? T("這個帳號還不能用 Hyper-V", "Hyper-V cannot be used yet") : !(r.vms || []).some((v) => v.test) ? said.vm : ""),
    box("develop", T("用這台的 Claude Code 改程式碼", "Editing code with the Claude Code on this computer"), said.develop || (tools.includes("claude") ? "" : T("這台沒找到 Claude Code", "Claude Code was not found here"))),
    said.claude), el("div", {},
    el("div", { class: "row" }, memory, num("memory_percent", memory), "%"),
    el("div", { class: "row" }, cpu, num("cpu_percent", cpu), "%"),
    r.gpus?.length > 0 && el("div", { class: "row" }, gpu, num("gpu_percent", gpu), "%", dim(T("0 是不給工作用", "0 keeps jobs off the card"))),
    said.disk,
    missing(r, send, said.asked)));
}

/** On a control computer: setting up another one from here. */
function setMachine() {
  const m = picked();
  if (!S.overview?.owner || !m?.resources || m.id === S.me) return null;
  const r = m.resources, s = S.setting?.[m.id];
  const body = () => {
    const hub = S.overview.machines.find((x) => x.id === S.host_id);
    if (newer("0.5.0", hub?.resources.version)) return dim(T("主機更新到 0.5 版之後，才能從這裡設定。", "This works once the host is on version 0.5."));
    if (newer("0.5.0", r.version)) return dim(T("它更新到 0.5 版之後，才能從這裡設定。", "It can be set up from here once it is on version 0.5."));
    if (!r.remote?.on) return dim(T(`${m.name} 還沒允許。到它自己的 masterbrain 頁面，在「設定」的「其他」勾選「可以從指揮電腦設定這台」。只要勾一次。`, `${m.name} has not allowed this yet. On its own masterbrain page, in Settings under Other, tick “A control computer may set this one up”. Once is enough.`));
    const going = s && !s.over ? s.set : {};
    const g = { ...r.grants, ...going }, on = going.work_disk ?? r.disks?.find((d) => d.work)?.path;
    const send = async (set) => {
      try { await ask("set_machine", { id: m.id, set }); say(""); } catch (e) { say(e.message, true); shown.set = ""; }
      refresh(true);
    };
    const disks = (r.disks || []).filter((d) => !d.no);
    const silent = m.id === S.host_id && !S.devices.find((d) => d.id === m.id)?.owner;
    return [
      s && (s.over ? el("div", { class: "red small" }, T("上次的設定沒有生效：", "The last change did not take effect: ") + (s.error || "?")) : el("div", { class: "blue small" }, T(`已送出，等 ${m.name} 收到…`, `Sent. Waiting for ${m.name} to take it in…`))),
      mayDo(g, r, send, { vm: T("要先在它自己的頁面標記測試虛擬機，因為要輸入密碼", "Mark a test VM on its own page first, because that takes a password"), develop: silent && NO_CODE(), asked: going.install, disk: disks.length > 1 && [
        el("div", { class: "later" }, T("工作放哪顆硬碟", "Which disk the work goes on")),
        disks.map((d) => {
          const i = el("input", { type: "radio", name: "disk-" + m.id, checked: d.path === on });
          i.addEventListener("change", () => send({ work_disk: d.path }));
          return el("label", { class: "check" }, i, el("span", {}, diskName(d.path), " ", el("span", { class: "dim small" }, T(`剩 ${gb(d.free_mb)}`, `${gb(d.free_mb)} free`))));
        })] }),
    ];
  };
  return el("div", { class: "card" }, el("h3", {}, T(`設定 ${m.name}`, `Set up ${m.name}`)), body());
}

function vmForm(file) {
  const [name, vmx] = file, hyper = vmx.startsWith("hyperv:");
  const box = el("div", { class: "vm" });
  const f = { name: el("input", { type: "text", value: name }), snap: el("select"), user: el("input", { type: "text", autocomplete: "off" }), pass: el("input", { type: "password", autocomplete: "new-password" }), vp: el("input", { type: "password", autocomplete: "new-password" }) };
  const start = button(T("標記為測試用", "Mark for testing"), async () => {
    const { snapshots } = await ask("snapshots", { vmx });
    if (!snapshots.length) throw new Error(hyper ? T("這個虛擬機還沒有檢查點。先在 Hyper-V 管理員裡建一個乾淨的檢查點。", "This VM has no checkpoint yet. Make a clean one in Hyper-V Manager first.") : T("這個虛擬機還沒有快照。先在 VMware 裡建一個乾淨的快照。", "This VM has no snapshot yet. Make a clean one in VMware first."));
    f.snap.replaceChildren(...snapshots.map((s) => el("option", { value: s }, s)));
    $("here").dataset.busy = "1";
    const close = () => { delete $("here").dataset.busy; shown.here = ""; };
    const no = el("button", { type: "button" }, T("取消", "Cancel"));
    no.addEventListener("click", () => { close(); refresh(true); });
    box.replaceChildren(
      el("div", { class: "amber" }, T("測試時會還原快照，快照之後的改動都會不見。請用專門複製出來測試的虛擬機，不要選平常在用的。", "Testing reverts it to the snapshot, and everything since is lost. Use a copy made for testing, not a VM you work in.")),
      el("label", {}, T("名稱", "Name"), f.name), el("label", {}, hyper ? T("要還原到的檢查點", "Checkpoint to go back to") : T("要還原到的快照", "Snapshot to revert to"), f.snap),
      el("label", {}, T("虛擬機裡的 Windows 帳號", "Windows user in the VM"), f.user), el("label", {}, T("它的密碼（用測試專用的密碼）", "Its password (use one made for testing)"), f.pass),
      !hyper && el("label", {}, T("虛擬機的加密密碼（沒有就留空）", "The VM’s encryption password (if any)"), f.vp),
      hyper && dim(T("虛擬機裡要是 Windows 10 或 Server 2016 以上。要在桌面上跑有視窗的程式的話，先把它的檢查點類型改成「標準」，在裡面登入這個帳號，再拍檢查點。", "It takes Windows 10 or Server 2016 or later in the VM. To run programs with windows on its desktop, set its checkpoint type to Standard and sign in there as this user before you make the checkpoint.")),
      el("div", { class: "row" }, button(T("確定，可以還原它", "Yes, it may be reverted"), async () => {
        await ask("vm_add", { name: f.name.value, vmx, snapshot: f.snap.value, user: f.user.value, password: f.pass.value, vm_password: f.vp.value });
        close();
      }, "main"), no));
  });
  box.append(el("div", { class: "row" }, name, start), dim(hyper ? "Hyper-V" : vmx));
  return box;
}

/** How the person lets their account use Hyper-V. This is for them to do, as it takes an administrator. */
function hyperVRight() {
  const who = (S.check.hyperv.account || "").replaceAll("'", "''");
  if (!who) return null;
  return el("li", {}, el("details", { class: "small" }, el("summary", {}, T("怎麼讓這個帳號用 Hyper-V？", "How do I let this account use Hyper-V?")),
    p(T("在開始功能表找 PowerShell，按右鍵選「以系統管理員身分執行」，貼上這一行。做完登出 Windows 再登入一次。", "Find PowerShell in the Start menu, right-click it and choose “Run as administrator”, then paste this line. Afterwards sign out of Windows and in again.")),
    command(`Add-LocalGroupMember -SID S-1-5-32-578 -Member '${who}'`),
    dim(T("這會讓這個帳號管理這台所有的虛擬機，權限很大，在這裡編譯的程式也用同一個帳號。只在你信得過的專案上用。", "This lets the account manage every VM on this computer, which is a lot, and builds here run under the same account. Do this only for projects you trust."))));
}

/** A command to paste into a terminal. */
function command(text) {
  return el("div", { class: "row" }, el("code", { class: "code grow" }, text), button(T("複製", "Copy"), () => navigator.clipboard.writeText(text).then(() => T("已複製", "Copied"))));
}

/** What is still missing before Claude Code can write code on this computer. */
function claudeHere(os) {
  const c = S.claude, win = os === "windows";
  const again = T("好了之後，按上面的「重新檢查」。", "Then press “Check again” above.");
  if (!c && S.check.tools.claude) return dim(T("正在看它的 Claude Code…", "Looking at its Claude Code…"));
  if (!c) {
    return el("details", { class: "small" }, el("summary", {}, T("怎麼讓它找到 Claude Code？", "How do I get Claude Code found?")),
      p(T("在這台裝了 Claude 桌面版的話，打開它的 Code 分頁用一次，讓它下載好。", "If Claude Desktop is on this computer, open its Code tab once so that it downloads what it needs.")),
      p(win ? T("或打開 PowerShell，貼上這一行：", "Or open PowerShell and paste this line:") : T("或打開終端機，貼上這一行：", "Or open a terminal and paste this line:")),
      command(win ? "irm https://claude.ai/install.ps1 | iex" : "curl -fsSL https://claude.ai/install.sh | bash"), p(again));
  }
  const said = [dim(c.desktop ? T(`找到 Claude 桌面版帶的 Claude Code，${c.version}`, `Found the Claude Code that comes with Claude Desktop, ${c.version}`) : T(`找到 Claude Code，${c.version}`, `Found Claude Code, ${c.version}`))];
  if (c.problem) said.push(el("div", { class: "amber small" }, c.problem));
  if (c.signed_in === false) {
    const plain = !/\s/.test(c.path);
    const run = !c.desktop ? "claude" : plain ? c.path : win ? `& "${c.path}"` : `"${c.path}"`;
    said.push(el("div", { class: "amber small" }, T("它在這台還沒登入，所以寫不了程式碼。打開 PowerShell 或終端機，貼上這一行，再照畫面登入：", "It is not signed in on this computer, so it cannot write code. Open PowerShell or a terminal, paste this line and follow what it says:")), command(`${run} auth login`), dim(again));
  }
  return said;
}

/** Every disk of this computer, and which one the work goes on. */
function disks() {
  const all = S.disks || [];
  if (!all.length) return null;
  const several = all.filter((d) => !d.no).length > 1;
  return el("div", { class: "card" },
    el("h3", {}, T("硬碟", "Disks")),
    dim(several ? T("選一顆放工作。編譯和測試時的檔案會放在那裡，做完就刪掉，只留下任務設定要沿用的。", "Choose the one for work. The files of builds and tests go there, and are deleted afterwards, except what a task is set to use again.") : T("編譯和測試時的檔案會放在這裡，做完就刪掉，只留下任務設定要沿用的。", "The files of builds and tests go here, and are deleted afterwards, except what a task is set to use again.")),
    !all.some((d) => d.work) && el("div", { class: "red" }, T(`放工作的硬碟不見了（${S.work_dir}），所以這台不接工作。接回來，或選另一顆。`, `The disk for work is gone (${S.work_dir}), so this computer takes no work. Connect it again, or choose another.`)),
    all.map((d) => {
      const i = el("input", { type: "radio", name: "work-disk", checked: d.work, disabled: !!d.no || !several && d.work });
      i.addEventListener("change", async () => {
        try {
          await ask("work_disk", { path: d.path });
          say(T(`新的工作會放在 ${diskName(d.path)}。正在跑的會在原來那顆做完。`, `New work goes on ${diskName(d.path)}. What is running now finishes where it is.`));
        } catch (e) { say(e.message, true); shown.here = ""; }
        refresh(true);
      });
      return el("label", { class: "check top disk" }, i, el("div", { class: "grow" },
        el("div", { class: "row" }, el("b", {}, diskName(d.path)), d.label && d.label !== d.path && el("span", {}, d.label), d.work && el("span", { class: "badge blue" }, T("工作放這裡", "Work goes here")), el("span", { class: "grow" }),
          el("span", { class: "small" + (d.free_mb < 10240 ? " amber" : "") }, T(`剩 ${gb(d.free_mb)}，共 ${gb(d.total_mb)}`, `${gb(d.free_mb)} free of ${gb(d.total_mb)}`))),
        meter(d.total_mb - d.free_mb, d.total_mb),
        d.no ? dim(T("不能放工作：", "Not for work: ") + d.no) : d.removable && dim(T("這顆可以拔掉。拔掉的時候，這台就不接工作。", "This one can be unplugged. While it is, this computer takes no work."))));
    }));
}

/** Giving orders from Claude, and what to say to it. */
function ai() {
  if (S.role === "new" || !S.check) return null;
  const project = Object.keys(S.projects)[0];
  const say2 = [
    T("用 masterbrain 看我每台電腦現在忙不忙", "Use masterbrain to see how busy my computers are"),
    project && T(`用 masterbrain 編譯 ${project}`, `Build ${project} with masterbrain`),
    project && T(`用 masterbrain 開一個任務，讓別台電腦修好 ${project} 的登入錯誤`, `Start a masterbrain task that has another computer fix the login error in ${project}`),
  ].filter(Boolean);
  return el("div", { class: "card" },
    el("h3", {}, T("用 Claude 下指令", "Give orders from Claude")),
    p(T("接上之後，在 Claude 裡用講的就好。它會把編譯和測試送到有空的電腦，做完告訴你結果。在你平常跟 Claude 說話的那台接就行，通常是指揮電腦。", "Once connected, just tell Claude. It sends builds and tests to a computer with room and tells you how they went. Connect it where you talk to Claude, usually the control computer.")),
    el("div", { class: "two" },
      el("div", {}, el("b", {}, T("Claude 桌面版", "Claude Desktop")), dim(T("在聊天視窗裡說。", "Say it in the chat window.")),
        button(T("接上 Claude 桌面版", "Connect Claude Desktop"), () => ask("connect_claude_desktop").then((r) => T(`Claude 桌面版會問你要不要安裝，按「安裝」。沒有跳出來的話，把這個檔案拖進 Claude 的視窗：${r.path}`, `Claude Desktop will ask whether to install it; press Install. If nothing opens, drag this file into Claude’s window: ${r.path}`)))),
      el("div", {}, el("b", {}, "Claude Code"), " ", S.claude?.connected && el("span", { class: "green small" }, T("✓ 已接上", "✓ Connected")), dim(T("在指令視窗打 claude 之後說，桌面版的 Code 分頁也是用這個。", "Say it after typing claude in a terminal. The Code tab of Claude Desktop uses this one too.")),
        button(S.claude?.connected ? T("再接一次", "Connect it again") : T("接上 Claude Code", "Connect Claude Code"), () => ask("connect_claude_code").then(() => T("已接上。重新打開 Claude Code 就能用。", "Connected. Open Claude Code again to use it."))))),
    p(T("接好後，這樣跟它說：", "Then tell it, for example:")),
    say2.map(command),
    !project && dim(T("要編譯或測試，先在上面加入專案。", "To build or test, add a project above first.")),
    dim(T("第一次跑某個任務時，指揮電腦的頁面會先給你看完整的命令，等你核准才開始。", "The first time a task runs, the page of a control computer shows you the whole commands and waits for your approval.")));
}

function here() {
  if (S.role === "new" || !S.check) return null;
  const c = S.check, v = c.vmware, h = c.hyperv;
  if (!c.total_mb) return dim(T("正在檢查…", "Having a look…"));
  const tools = Object.keys(c.tools || {});
  const line = (ok, text) => el("li", {}, el("span", { class: ok ? "green" : "amber" }, ok ? "✓ " : "– "), text);
  const send = async (set) => {
    try { await ask("set_machine", { id: S.me, set }); say(""); } catch (e) { say(e.message, true); shown.here = ""; }
    refresh(true);
  };
  const tests = S.test_vms || [];
  const marked = new Set(tests.map((t) => t.vmx));
  return [
    el("div", { class: "two" },
      el("div", { class: "card" },
        el("div", { class: "row" }, el("h3", {}, T("檢查結果", "What was found")), el("span", { class: "grow" }), button(T("重新檢查", "Check again"), () => ask("recheck"))),
        el("ul", { class: "plain" },
          line(true, `${c.os_version || osName(c.os)}, ${c.arch}`),
          line(c.total_mb >= 8000, T(`記憶體 ${gb(c.total_mb)}，現在剩 ${gb(c.free_mb)}`, `${gb(c.total_mb)} memory, ${gb(c.free_mb)} free now`)),
          line(true, T(`處理器 ${c.cpus} 核心`, `${c.cpus} processor cores`)),
          (c.gpus || []).map((g) => line(true, T(`${g.name}，顯示記憶體 ${gb(g.total_mb)}`, `${g.name}, ${gb(g.total_mb)} of its own`))),
          line(tools.length > 0, T("編譯工具：", "Build tools: ") + (list(tools) || T("沒找到", "none found"))),
          c.os === "windows" && !tools.includes("msbuild") && line(false, T("沒找到 MSBuild。舊版 .NET Framework 專案需要 Visual Studio 或 Build Tools。", "MSBuild was not found. Old .NET Framework projects need Visual Studio or its Build Tools.")),
          v && line(v.ready, `${v.product} ${v.version}` + (v.ready ? T(`，找到 ${c.vms.filter((x) => !x.hyperv).length} 個虛擬機`, `, ${c.vms.filter((x) => !x.hyperv).length} VMs found`) : "")),
          v && !v.ready && el("li", { class: "red" }, T("VMware 說：", "VMware says: ") + v.problem),
          h && line(h.ready, "Hyper-V" + (h.ready ? T(`，找到 ${c.vms.filter((x) => x.hyperv).length} 個虛擬機`, `, ${c.vms.filter((x) => x.hyperv).length} VMs found`) : T("：", ": ") + h.problem)),
          h && !h.ready && hyperVRight())),
      el("div", { class: "card" },
        el("h3", {}, T("它可以做什麼", "What it may do")),
        dim(T("沒勾的都不會派給它。", "Whatever is not ticked is never sent to it.")),
        S.host_id && dim(T("這台是指揮電腦。在這裡跑的編譯和測試，程式裡若有壞東西，就能拿到你的核准權。能讓別台跑，就別勾。", "This is a control computer. A bad program in a build or test that runs here could approve things as you. Leave these off if another computer can do it.")),
        mayDo(S.grants, c, send, { vm: T("先在下面標記測試虛擬機", "mark a test VM below first"), claude: claudeHere(c.os), develop: S.is_host && !S.host_id && NO_CODE() }),
        dim(T("包含系統、其他程式和開著的虛擬機。會超過的工作就排隊或換一台。", "Counts the system, other programs and VMs that are on. A job that would pass it waits or goes elsewhere.")))),
    (v || h?.ready || tests.length > 0) && el("div", { class: "card" },
      el("h3", {}, T("虛擬機", "Virtual machines")),
      tests.map((t) => el("div", { class: "vm" }, el("div", { class: "row" }, el("b", {}, t.name), dim(T(`測試用，快照：${t.snapshot}`, `for testing, snapshot: ${t.snapshot}`)), careful(T("取消標記", "Unmark"), "", () => ask("vm_remove", { name: t.name }))))),
      (S.vm_files || []).filter(([, f]) => !marked.has(f)).map(vmForm),
      !(S.vm_files || []).length && dim(T("沒有找到虛擬機。", "No virtual machines were found."))),
    disks(),
    screen(),
  ];
}

/** How the program itself behaves on this computer. */
function other() {
  if (S.role === "new" || !S.check) return null;
  const there = el("button", { type: "button" }, T("到電腦群設定", "Set that under Computers"));
  there.addEventListener("click", () => { chosen = S.me; sessionStorage.setItem("machine", S.me); go("computers"); });
  return [
    el("h2", {}, T("這台電腦", "This computer")),
    el("div", { class: "card row" }, el("span", { class: "grow" }, T("它可以做什麼、虛擬機和硬碟", "What it may do, its virtual machines and disks")), there),
    el("div", { class: "card" },
      el("h3", {}, T("其他", "Other")),
      (() => {
        const i = el("input", { type: "checkbox", checked: S.autostart });
        i.addEventListener("change", async () => { try { await ask("autostart", { on: i.checked }); } catch (e) { say(e.message, true); } refresh(true); });
        return el("label", { class: "check" }, i, T("開機登入後自動執行", "Start when you sign in to this computer"));
      })(),
      // The host does so by itself.
      !S.is_host && ["windows", "macos"].includes(S.check.os) && (() => {
        const i = el("input", { type: "checkbox", checked: S.awake_on_power });
        i.addEventListener("change", async () => { try { await ask("settings", { awake_on_power: i.checked }); } catch (e) { say(e.message, true); } refresh(true); });
        return el("label", { class: "check top" }, i, el("span", {}, T("接著電源時，不要自動休眠", "Do not fall asleep while on power"),
          dim(T("睡著就會離線，工作派不過來。螢幕還是可以自己關掉。用電池、合上蓋子或自己按休眠時，還是會睡。", "Asleep, it is offline and gets no work. The screen may still turn off. On battery, with the lid closed or when you put it to sleep yourself, it still sleeps."))));
      })(),
      (() => {
        const i = el("input", { type: "checkbox", checked: S.notify });
        i.addEventListener("change", async () => { try { await ask("settings", { notify: i.checked }); } catch (e) { say(e.message, true); } refresh(true); });
        return el("label", { class: "check top" }, i, el("span", {}, T("工作做完或失敗時通知我", "Tell me when work is done or failed"),
          dim(T("從這台送出的工作，頁面沒打開也會通知。一分鐘內就做完的不通知。", "For work sent from here, also while this page is closed. What is done within a minute is not mentioned."))));
      })(),
      (() => {
        const i = el("input", { type: "checkbox", checked: S.remote.on });
        i.addEventListener("change", async () => { try { await ask("settings", { remote: i.checked }); } catch (e) { say(e.message, true); } refresh(true); });
        return el("label", { class: "check top" }, i, el("span", {}, T("可以從指揮電腦設定這台", "A control computer may set this one up"),
          dim(T("包括能做什麼工作、最多用多少、工作放哪顆硬碟，和安裝它缺的編譯工具。密碼不會傳出去，虛擬機還是只能在這裡標記。", "That is what work it does, how much of it may be used, which disk the work goes on, and installing build tools that it lacks. No password is sent anywhere, and VMs can still only be marked here.")),
          S.remote.at > 0 && dim(T(`上次是 ${S.remote.by} 在 ${new Date(S.remote.at * 1000).toLocaleString()} 改的`, `Last changed by ${S.remote.by}, ${new Date(S.remote.at * 1000).toLocaleString()}`))));
      })(),
      updateSetting(),
      (() => {
        const i = el("input", { type: "text", value: S.relay, placeholder: T("留空：用公用中繼站（適合試用）", "Empty: free public relays (for trying out)") });
        return el("label", {}, T("中繼站位址（兩邊網路連不通時用；自己架的填這裡）", "Relay address (used when the two networks cannot connect directly; enter your own here)"), el("div", { class: "row" }, i, button(T("儲存", "Save"), () => ask("settings", { relay: i.value }))));
      })(),
      el("div", { class: "row" }, careful(T("結束 masterbrain", "Quit masterbrain"), T("這台電腦上的工作會停止。", "Work on this computer will stop."), () => ask("quit")), !S.is_host && careful(T("離開這個主機", "Leave this host"), "", () => ask("leave")))),
  ];
}

function projects() {
  if (S.role === "new") return null;
  const path = el("input", { type: "text", placeholder: T("例如 D:\\code\\erp", "for example D:\\code\\erp") });
  const box = el("div");
  const look = async () => {
    const r = await ask("project_look", { path: path.value });
    const text = el("textarea", { value: r.text, rows: 18, spellcheck: false });
    $("projects").dataset.busy = "1";
    const close = () => { delete $("projects").dataset.busy; shown.projects = ""; };
    const no = el("button", { type: "button" }, T("取消", "Cancel"));
    no.addEventListener("click", () => { close(); refresh(true); });
    const at = path.value;
    box.replaceChildren(
      p(r.exists ? T("已經有設定：", "It already has settings:") : T("會在資料夾裡建立 masterbrain.toml，先看看對不對：", "This will be saved in the folder as masterbrain.toml. Check it first:")),
      text,
      !r.git && el("div", { class: "amber" }, T("這個資料夾不是 git 專案，所以能編譯和測試，但不能開分支和合併。", "This folder is not a git project, so it can be built and tested but not branched or merged.")),
      el("div", { class: "row" }, button(T("加入", "Add"), async () => {
        const v = await ask("project_add", { path: at, text: text.value });
        close();
        return T(`已加入 ${v.project}`, `Added ${v.project}`);
      }, "main"), no));
  };
  // Goes through the folders of this computer, one level at a time.
  const browse = async (at) => {
    const v = await ask("folders", { path: at });
    const close = el("button", { type: "button" }, T("關閉", "Close"));
    close.addEventListener("click", () => box.replaceChildren());
    box.replaceChildren(el("div", { class: "browse" },
      el("div", { class: "row" }, el("b", { class: "grow code" }, v.path || T("選一個地方開始", "Choose where to start")),
        v.path && button(T("上一層", "Up"), () => browse(v.up || "")), close),
      el("div", { class: "folders" },
        v.folders.map((f) => button([f.name, f.project && el("span", { class: "badge green" }, T("專案", "project"))].filter(Boolean), () => browse(f.path), "folder")),
        !v.folders.length && dim(T("裡面沒有其他資料夾。", "There are no folders in it."))),
      v.more && dim(T("只列出前 500 個。找不到的話，把路徑貼在上面。", "Only the first 500 are listed. If yours is missing, paste its path above.")),
      v.path && el("div", { class: "row acts" }, button(T("就用這個資料夾", "Use this folder"), () => { path.value = v.path; return look(); }, "main"), v.project && dim(T("看起來是一個專案", "It looks like a project")))));
  };
  return [
    el("h2", {}, T("這台電腦上的專案", "Projects on this computer")),
    p(T("專案就是放程式碼的資料夾。加入之後，才能從這台把它送到別的電腦編譯和測試，也才能在 Claude 裡用名字叫它。沒有程式碼的電腦不用加。", "A project is a folder with your code. Once it is added, this computer can send it to the others to be built and tested, and Claude knows it by its name. A computer without code needs none.")),
    ...Object.entries(S.projects).map(([name, dir]) => el("div", { class: "card row" }, el("b", {}, name), dim(dir), el("span", { class: "grow" }),
      button(T("編譯和測試", "Build and test"), () => ask("run", { target: name }).then(sent)),
      careful(T("移除", "Remove"), T("只從清單移除，不會刪檔案。", "Only takes it off the list; no files are deleted."), () => ask("project_remove", { name })))),
    el("div", { class: "card" }, el("h3", {}, T("加入專案", "Add a project")),
      el("div", { class: "row" }, button(T("選資料夾…", "Choose a folder…"), () => browse(""), "main"), dim(T("或貼上完整路徑：", "or paste its full path:")), el("div", { class: "grow" }, path), button(T("看看這個資料夾", "Look at this folder"), look)), box),
  ];
}

// ---- Files from one computer to another ----
const sending = { from: "", to: "", at: null, weighed: null, anyway: false };
let moves = null;
const nameOf = (id) => group().find((m) => m.id === id)?.name || T("已移除的電腦", "a computer that was removed");
function size(bytes) {
  for (const [unit, n, digits] of [["GB", 2 ** 30, 1], ["MB", 2 ** 20, 1], ["KB", 2 ** 10, 0]]) if (bytes >= n) return (bytes / n).toFixed(digits) + " " + unit;
  return bytes + " B";
}

/** One folder's content, to go through and choose from. `use` marks what can be chosen. */
function browser(v, open, up, use) {
  return el("div", { class: "browse" },
    el("div", { class: "row" }, el("b", { class: "grow code" }, v.path || T("選一個地方開始", "Choose where to start")),
      v.path && button(T("上一層", "Up"), up),
      v.path && button(T("選這整個資料夾", "Choose this whole folder"), () => use(v.path), "main")),
    el("div", { class: "folders" },
      v.items.map((i) => button([i.dir ? "📁 " : "", i.name, !i.dir && el("span", { class: "dim small" }, "  " + size(i.size))].filter(Boolean), () => (i.dir ? open(i.path) : use(i.path)), "folder")),
      !v.items.length && dim(v.path ? T("裡面是空的。", "It is empty.") : T("這台還沒開放任何資料夾。要到它自己的頁面，在「檔案」開放。", "This computer has not opened any folder. That is done on its own page, under Files."))),
    v.more && dim(T("只列出前 1000 個。", "Only the first 1000 are listed.")));
}

function sendFiles() {
  if (S.role === "new") return null;
  const head = el("h2", {}, T("把檔案傳到另一台電腦", "Send files to another computer"));
  if (!S.overview?.owner) return [head, p(T("只有指揮電腦能傳檔案。這台可以在下面決定要不要開放資料夾和收檔案。", "Only a control computer can send files. Below, this one can open folders to it and take files."))];
  const all = group();
  if (all.length < 2) return [head, p(T("先在「電腦群」加一台電腦。", "Add a computer first, under Computers."))];
  if (!all.some((m) => m.id === sending.from)) sending.from = S.me;
  if (!all.some((m) => m.id === sending.to) || sending.to === sending.from) sending.to = all.find((m) => m.id !== sending.from).id;
  const from = all.find((m) => m.id === sending.from), to = all.find((m) => m.id === sending.to);
  const which = (value, label, change) => {
    const s = el("select", { class: "short", "aria-label": label }, all.map((m) => el("option", { value: m.id, selected: m.id === value }, m.name + (m.id === S.me ? T("（這台）", " (this one)") : "") + (m.online ? "" : T("（離線）", " (offline)")))));
    s.addEventListener("change", () => { s.blur(); change(s.value); sending.weighed = null; draw(); });
    return s;
  };
  const look = async (path) => { sending.weighed = null; sending.at = await ask("files_look", { machine: sending.from, path }); };
  const weigh = async (path) => { sending.weighed = await ask("files_weigh", { from: sending.from, to: sending.to, path, anyway: sending.anyway }); };
  const old = (m) => m.online && !m.resources?.files?.at?.id;
  const why = [from, to].map((m) => (!m.online ? T(`${m.name} 現在離線。`, `${m.name} is offline.`) : old(m) ? T(`${m.name} 或主機要先更新，才能傳檔案。`, `${m.name} or the host has to be updated before files can be sent.`) : "")).find(Boolean)
    || (!to.resources.files.takes && to.id !== S.me && T(`${to.name} 還沒設定收件資料夾。請到 ${to.name} 自己的頁面，在「檔案」選一個。`, `${to.name} takes no files yet. Choose a folder for them on its own page, under Files.`));
  const path = el("input", { type: "text", "aria-label": T("完整路徑", "Full path"), placeholder: from.resources?.os === "windows" ? "D:\\資料\\報價單" : "/Users/me/Documents" });
  const w = sending.weighed;
  return [head,
    el("div", { class: "card" },
      el("div", { class: "row" }, T("從", "From"),
        which(sending.from, T("從哪一台", "From which computer"), (id) => { if (id === sending.to) sending.to = sending.from; sending.from = id; sending.at = null; sending.anyway = false; }), T("到", "to"),
        which(sending.to, T("到哪一台", "To which computer"), (id) => { sending.anyway = false; if (id === sending.from) { sending.from = sending.to; sending.at = null; } sending.to = id; })),
      why ? el("div", { class: "amber" }, why) : w ? weighed(w, from, to, weigh) : [
        el("div", { class: "row" }, button(T("選檔案或資料夾…", "Choose a file or folder…"), () => look(""), "main"), dim(T("或貼上完整路徑：", "or paste its full path:")), el("div", { class: "grow" }, path), button(T("看看要傳什麼", "See what would be sent"), () => weigh(path.value.trim().replace(/^"|"$/g, "")))),
        sending.at && browser(sending.at, look, () => look(sending.at.up || ""), weigh)])];
}

/** What is about to go, for a last look. */
function weighed(w, from, to, again) {
  const names = (l, n) => el("ul", {}, l.slice(0, n).map((x) => el("li", { class: "code" }, x)), l.length > n && el("li", { class: "dim" }, T(`……共 ${l.length} 個`, `... ${l.length} in all`)));
  const back = el("button", { type: "button" }, T("重選", "Choose again"));
  back.addEventListener("click", () => { sending.weighed = null; sending.anyway = false; draw(); });
  const anyway = el("input", { type: "checkbox", checked: sending.anyway });
  anyway.addEventListener("change", async () => {
    sending.anyway = anyway.checked;
    await again(w.path).catch((e) => say(e.message, true));
    draw();
  });
  return [
    el("div", { class: "found" }, el("div", {}, el("b", {}, w.name), " ", T(`${w.count} 個檔案，共 ${size(w.bytes)}`, `${w.count} files, ${size(w.bytes)}`)), dim(`${from.name}: ${w.path}`),
      !w.single && w.count > 0 && names(w.count > w.some.length ? [...w.some, T(`……共 ${w.count} 個`, `... ${w.count} in all`)] : w.some, 9)),
    w.held.length > 0 && el("div", { class: "found" },
      el("div", { class: "amber" }, sending.anyway ? T("這些看起來像密碼、金鑰或資料庫備份，也會一起傳：", "These look like passwords, keys or database copies, and are sent too:") : T("這些不會傳，因為看起來像密碼、金鑰或資料庫備份：", "These stay behind, because they look like passwords, keys or database copies:")), names(w.held, 8),
      from.id === S.me ? el("label", { class: "check" }, anyway, T("我確定，這些也要傳", "I am sure: send these too")) : dim(T(`要傳這些的話，請在 ${from.name} 自己的頁面上傳。`, `To send these, do it on the page of ${from.name} itself.`))),
    w.left.length > 0 && el("div", { class: "found" }, el("div", { class: "dim" }, T("這些不會傳，因為讀不到，或檔名不是每台電腦都能用：", "These stay behind, because they cannot be read or not every computer can have such a name:")), names(w.left, 5)),
    p(T(`會放進 ${to.name} 的收件資料夾。不會蓋掉那邊的檔案，也不會打開或執行。`, `It goes into the folder for this on ${to.name}. Nothing there is replaced, and nothing is opened or run.`)),
    el("div", { class: "row acts" }, w.count > 0 && button(T(`傳到 ${to.name}`, `Send to ${to.name}`), async () => {
      await ask("files_send", { from: from.id, to: to.id, path: w.path, anyway: sending.anyway, seen: w.seen });
      Object.assign(sending, { weighed: null, at: null, anyway: false });
      return T("開始傳了。", "It is on its way.");
    }, "main"), back)];
}

const MOVE = { going: ["傳送中", "Sending", "blue"], waiting: ["等連線", "Waiting for a connection", "amber"], done: ["完成", "Done", "green"], failed: ["沒有傳完", "Not finished", "red"], stopped: ["已停止", "Stopped", "dim"] };
function movesView() {
  if (!moves?.length) return null;
  return [el("h2", {}, T("傳送紀錄", "Sent files")), ...moves.slice(0, 20).map((m) => {
    const on = m.state === "going" || m.state === "waiting", mine = S.overview?.owner;
    return el("div", { class: "card" },
      el("div", { class: "row" }, el("b", {}, m.name), dim(`${nameOf(m.from)} → ${nameOf(m.to)}`), el("span", { class: "badge " + (MOVE[m.state]?.[2] || "") }, pick(MOVE, m.state)), el("span", { class: "grow" }),
        on && mine && button(T("停止", "Stop"), () => ask("files_stop", { id: m.id })),
        !on && m.state !== "done" && mine && button(T("繼續傳", "Go on"), () => ask("files_again", { id: m.id }))),
      m.state !== "done" && meter(m.done, m.bytes || 1),
      dim(m.state === "done" ? size(m.bytes) : `${size(m.done)} / ${size(m.bytes)}`, m.place && T(`，放在 ${nameOf(m.to)} 的 ${m.place}`, `, put in ${m.place} on ${nameOf(m.to)}`)),
      m.error && el("div", { class: "red" }, m.error));
  })];
}

/** What the others may take from this computer, and where it puts what they send. */
function share() {
  if (S.role === "new" || !S.files) return null;
  const f = S.files;
  const box = el("div");
  const choose = async (at, use) => {
    const v = await ask("folders", { path: at });
    const close = el("button", { type: "button" }, T("關閉", "Close"));
    close.addEventListener("click", () => box.replaceChildren());
    box.replaceChildren(el("div", { class: "browse" },
      el("div", { class: "row" }, el("b", { class: "grow code" }, v.path || T("選一個地方開始", "Choose where to start")), v.path && button(T("上一層", "Up"), () => choose(v.up || "", use)), close),
      el("div", { class: "folders" }, v.folders.map((d) => button(d.name, () => choose(d.path, use), "folder")), !v.folders.length && dim(T("裡面沒有其他資料夾。", "There are no folders in it."))),
      v.path && el("div", { class: "row acts" }, button(T("就用這個資料夾", "Use this folder"), () => use(v.path), "main"))));
  };
  const set = (what) => ask("files_set", { share: null, inbox: null, ...what });
  return [
    el("h2", {}, T("這台電腦的檔案設定", "Files on this computer")),
    p(T("這裡只能在這台電腦的這一頁改。別台不能改，Claude 也沒有改這裡的工具。", "This can only be changed on this page, on this computer. Others cannot change it, and Claude has no tool for it.")),
    el("div", { class: "two" },
      el("div", { class: "card" }, el("h3", {}, T("收檔案", "Taking files")),
        f.inbox ? [p(T("別台傳來的檔案放在：", "Files from other computers go into:"), " ", el("span", { class: "code" }, f.inbox))] : p(T("現在不收別台傳來的檔案。", "This computer takes no files from others now.")),
        el("div", { class: "row" },
          !f.inbox && f.usual && button(T("收，放在「下載」裡", "Take them, into Downloads"), () => set({ inbox: f.usual }), "main"),
          button(T("選別的資料夾…", "Choose another folder…"), () => choose("", (path) => set({ inbox: path }))),
          f.inbox && button(T("不再收", "Take no more"), () => set({ inbox: "" })))),
      el("div", { class: "card" }, el("h3", {}, T("讓指揮電腦來拿檔案", "Letting a control computer take files")),
        f.share.length ? [p(T("指揮電腦看得到這些資料夾裡的所有檔案，也能拿走：", "A control computer can see and take everything in these folders:")),
          ...f.share.map((d) => el("div", { class: "row" }, el("span", { class: "code grow" }, d), button(T("收回", "Take back"), () => set({ share: f.share.filter((x) => x !== d) }))))]
          : p(T("現在沒有開放任何資料夾。", "No folder is open now.")),
        button(T("開放一個資料夾…", "Open a folder…"), () => choose("", (path) => set({ share: [...f.share, path] }))))),
    box];
}

/** What the chosen computer is among the others. */
function devices() {
  if (!S.devices) return null;
  const on = picked();
  return S.devices.filter((d) => d.id === on?.id).map((d) => {
    const isHost = d.id === S.host_id;
    const others = S.devices.some((o) => o.owner && o.id !== d.id);
    const works = el("input", { type: "checkbox", checked: true });
    const set = (owner, submit, work = false) => ask("device", { id: d.id, owner, submit, work });
    return el("div", { class: "card" }, el("h3", {}, T("配對和權限", "Pairing and rights")), el("div", { class: "row" },
      dim(d.id.slice(0, 10)), d.owner && T("指揮電腦，能核准任務", "control computer, may approve tasks"),
      !d.owner && dim(!d.work ? T("只傳話，不做工作", "only passes things on") : isHost ? T("也做工作", "does work too") : d.submit ? T("工作電腦，也能送出工作", "work computer, may send work too") : T("工作電腦", "work computer")), el("span", { class: "grow" }),
      d.owner
        ? others && careful(isHost ? T("讓主機不能核准", "Take approving from the host") : T("改為工作電腦", "Make it a work computer"),
            isHost ? [T("之後它不能核准，也不能送出工作。其他指揮電腦全部遺失的話，要重新設定。", "It can then neither approve nor send work. If all other control computers are lost, you have to set up again."), el("label", { class: "check top" }, works, el("span", {}, T("讓主機繼續做工作", "Let the host go on doing work"), dim(HOST_WORK())))] : T("它就不能再核准。", "It can no longer approve."), () => set(false, false, isHost && works.checked))
        : careful(T("設為指揮電腦", "Make it a control computer"), T("它就能核准任何任務。", "It can then approve anything."), () => set(true, true)),
      !d.owner && !isHost && button(d.submit ? T("不讓它送出工作", "Stop it sending work") : T("讓它也能送出工作", "Let it send work too"), () => set(false, !d.submit)),
      isHost && !d.owner && (d.work ? button(T("不讓它做工作", "Stop it doing work"), () => set(false, false)) : button(T("讓它也做工作", "Let it do work too"), () => set(false, false, true))),
      !isHost && (!d.owner || others) && careful(T("移除", "Remove"), T("會馬上斷線，它上面的工作會中斷。", "It is cut off at once and its jobs are interrupted."), () => ask("remove_device", { id: d.id }))),
    isHost && !d.owner && d.work && dim(HOST_WORK()),
    isHost && d.owner && others && dim(T("主機整天開著，不常有人看著。拿掉它的核准權，就算它被入侵，也不能叫其他電腦執行沒核准過的東西。", "The host is on all day with nobody watching. Without the right to approve, it cannot make the others run anything new even if someone breaks into it.")));
  });
}

function behind() {
  if (!S.devices) return null;
  return [S.unaware?.length > 0 && el("div", { class: "card amber" }, T(`還沒確認是 0.5 版：${list(S.unaware)}。舊版會接著用主機做的東西，而主機不能核准。更新它們，或按主機的「不讓它做工作」。`, `Not confirmed to be on version 0.5: ${list(S.unaware)}. Older ones go on with what the host made, although it may not approve. Update them, or press “Stop it doing work” for the host.`)), late()];
}

function late() {
  if (!S.behind?.length) return null;
  return el("div", { class: "card amber" }, T(`還沒收到最新名單：${list(S.behind)}。在它們連上之前，剛移除的電腦和剛收回的核准在那裡還算數。`, `Have not received the latest list yet: ${list(S.behind)}. Until they connect, a computer just removed or an approval just taken back still counts there.`));
}

// ---- New versions ----

/** Whether version a is newer than b. */
function newer(a, b) {
  const [x, y] = [a, b].map((v) => (v || "0.0.0").split(".").map(Number));
  for (let i = 0; i < 3; i++) if (x[i] !== y[i]) return x[i] > y[i];
  return false;
}
const lines = (text) => el("div", { class: "changes" }, text);

/** How far one machine is with going to a version. */
function updateLine(m, to) {
  const r = m.resources, v = r.version, u = r.update || {};
  const row = (color, text) => el("li", {}, el("b", {}, m.name), " ", dim(v || ""), " ", el("span", { class: color }, text));
  if (!newer(to, v) && v) return u.state === "trying" ? row("blue", T("裝好了，正在確認能連線", "In place; making sure that it connects")) : row("green", T("✓ 已是新版", "✓ On the new version"));
  if (v && newer("0.4.0", v)) return row("amber", T("版本太舊，這次要手動裝一次", "Too old for this; install it by hand this once"));
  if (!m.online) return row("dim", T("離線，連上後會自己更新", "Offline; it will update once it connects"));
  if (u.state === "failed" && (!u.to || u.to === to)) return row("red", u.error || T("沒有成功", "Did not work"));
  const said = new Map(Object.entries({
    off: ["amber", T("這台關掉了更新，要在它自己的頁面打開", "Updates are turned off there; turn them on on its own page")],
    no_keys: ["amber", T("這台裝的是不能自動更新的版本，要手動裝一次", "The build on it cannot update itself; install it by hand this once")],
    loading: ["blue", T(`正在下載 ${u.percent}%`, `Downloading, ${u.percent}%`)],
    jobs: ["blue", T("等手上的工作做完", "Waiting for its work to finish")],
    others: ["dim", T("準備好了，等其他電腦先換", "Ready; the others go first")],
    installing: ["blue", T("正在換成新版", "Changing over")],
  })).get(u.state);
  return row(...(said || ["dim", T("還沒開始", "Not started yet")]));
}

const later = () => localStorage.getItem("not-now");

function updates() {
  const u = S.updates;
  if (!u || S.role === "new") return null;
  const out = [];
  const all = S.overview?.machines || [];
  const old = (to) => all.filter((m) => m.last_seen && newer(to, m.resources.version));
  const going = u.wanted && !u.wanted.old && old(u.wanted.version).length ? u.wanted : null;
  if (!S.devices) {
    if (u.mine?.state && u.mine.to) out.push(el("div", { class: "card" }, T(`這台電腦正在更新到 ${u.mine.to}`, `This computer is going to ${u.mine.to}`), u.mine.error && el("div", { class: "red" }, u.mine.error)));
    return out;
  }
  const next = u.offer && old(u.offer.version).length && (!going || newer(u.offer.version, going.version)) ? u.offer : null;
  if (next && later() !== next.version) {
    out.push(el("div", { class: "card ask" },
      el("h3", {}, T(`有新版 ${next.version}，${old(next.version).length} 台電腦要更新`, `Version ${next.version} is out; ${old(next.version).length} computers to update`)),
      lines(zh ? next.zh : next.en),
      dim(T("每台會自己下載、檢查發布者的簽名，等手上的工作做完再換。換了不能用，會自動換回舊版。", "Each computer downloads it, checks the publisher’s signature, and changes over once its work is done. If the new version does not work there, it goes back by itself.")),
      el("div", { class: "row" },
        button(T("全部更新", "Update all"), () => ask("update_all", { version: next.version }), "main"),
        button(T("先不要", "Not now"), () => { localStorage.setItem("not-now", next.version); shown.updates = ""; }))));
  }
  if (going) {
    const failed = old(going.version).some((m) => m.online && m.resources.update?.state === "failed");
    out.push(el("div", { class: "card" },
      el("h3", {}, T(`更新到 ${going.version}`, `Going to ${going.version}`)),
      el("ul", { class: "plain" }, all.filter((m) => m.last_seen).map((m) => updateLine(m, going.version))),
      old(going.version).some((m) => m.id === S.me) && dim(T("這台最後才換。換的時候這個頁面會斷線，再打開 masterbrain 就行。", "This one goes last. The page then loses its connection; just open masterbrain again.")),
      el("div", { class: "row" },
        failed && u.offer?.version === going.version && button(T("再試一次", "Try again"), () => ask("update_all", { version: going.version }), "main"),
        careful(T("停止更新", "Stop updating"), T("已經換好的不會換回來。", "Those that are done stay on the new version."), () => ask("update_stop")))));
  }
  return out;
}

/** For whoever publishes: a version is on the page, and only their key can release it. */
function toSign() {
  const u = S.updates, d = u?.draft;
  if (!u) return null;
  if (!d)
    return el("div", { class: "card" },
      p(T("下載頁上沒有在等你簽名的新版。", "No version on the download page waits for your signature.")),
      dim(T("剛按過 Publish release 的話，等一分鐘再看一次。", "If you have just pressed Publish release, wait a minute and look again.")),
      u.look_error && el("div", { class: "amber small" }, u.look_error),
      el("div", { class: "row" }, button(T("再看一次", "Look again"), () => ask("update_look"), "main")));
  const key = el("input", { type: "password", autocomplete: "off", placeholder: "MBKEY-…" });
  return el("div", { class: "card ask" },
    el("h3", {}, T(`${d.version} 已經在下載頁，等你簽名`, `${d.version} is on the download page and waits for your signature`)),
    lines(zh ? d.zh : d.en),
    p(T("內容核對碼：", "Number of its content: "), el("b", {}, d.number)),
    el("div", { class: "amber" }, T("只有你自己剛發布的版本才簽。不是你放上去的，就不要簽，先檢查你的 GitHub 帳號。", "Sign only a version that you have just published yourself. If you did not put it there, do not sign it, and look at your GitHub account first.")),
    el("label", {}, T("貼上你的發布鑰匙（用完就忘，不會存下來）", "Paste your publishing key (used once and not kept)"), key),
    button(T("簽名", "Sign"), async () => {
      const k = key.value;
      key.value = "";
      const r = await ask("publisher_sign", { key: k, number: d.number });
      return T(`已簽名，現在可以按「全部更新」。要讓別人也能更新，把這個檔案加到下載頁：${r.file}`, `Signed; you can now press “Update all”. To let other people update too, add this file to the download page: ${r.file}`);
    }, "main"));
}

/** New keys on show. Kept here only. */
let made = null;

function publisher() {
  const u = S.updates;
  if (!u) return null;
  const copy = (text) => button(T("複製", "Copy"), () => navigator.clipboard.writeText(text).then(() => T("已複製", "Copied")));
  const plain = (s) => s.toUpperCase().replace(/[^A-Z0-9]/g, "");
  const body = [];
  if (made && !made.kept) {
    const back = ["main", "spare"].map(() => el("input", { type: "password", autocomplete: "off" }));
    body.push(
      p(T("這兩把鑰匙只顯示這一次，masterbrain 不會存。有它的人就能以你的名義發布新版，所以不要給任何人，也不要給 Claude。", "These two keys are shown only this once and masterbrain does not keep them. Whoever has one can publish in your name, so give them to nobody, and not to Claude either.")),
      el("h3", {}, T("1. 平常用的", "1. For every day")), el("div", { class: "code" }, made.main), copy(made.main), dim(T("存進你的密碼管理器。每次發布新版時要貼一次。", "Put it in your password manager. You paste it once for each new version.")),
      el("h3", {}, T("2. 備用的", "2. The spare one")), el("div", { class: "code" }, made.spare), copy(made.spare), dim(T("放在別的地方，例如印出來收好。第一把不見或被偷，就用它換新的，不用每台電腦重裝。", "Keep it somewhere else, for example on paper. If the first is lost or stolen, this one replaces it without a visit to every computer.")),
      el("label", {}, T("從你存的地方貼回來，確認兩把都存好了：平常用的", "Paste them back from where you put them, to be sure: the everyday one"), back[0]), el("label", {}, T("備用的", "The spare one"), back[1]),
      el("div", { class: "row" },
        button(T("都存好了", "Both are safe"), () => {
          if (plain(back[0].value) !== plain(made.main) || plain(back[1].value) !== plain(made.spare)) throw new Error(T("和上面的不一樣，請再貼一次", "They are not the same as above; paste them again"));
          made = { kept: true, public: made.public };
        }, "main"),
        button(T("不要了", "Discard"), () => { made = null; })));
  } else if (made) {
    body.push(p(T("最後一步：把這兩行交給寫程式的人（或 Claude），放進 release-keys.txt。這是公開的那一半，不是密碼。", "Last step: hand these two lines to whoever writes the program (or Claude) for release-keys.txt. They are the public halves and not secret.")),
      el("pre", { class: "code" }, made.public), el("div", { class: "row" }, copy(made.public), button(T("好了", "Done"), () => { made = null; })));
  } else {
    body.push(
      dim(u.can ? T("這個版本已經有發布鑰匙。做新的鑰匙，要用舊的簽一個新版才會生效。", "This build has publishing keys already. New ones only count after a version signed with the old ones brings them.") : T("這個版本還沒有發布鑰匙，所以不能自動更新。", "This build has no publishing keys yet, so it cannot update itself.")),
      button(T("做兩把發布鑰匙", "Make two publishing keys"), async () => { made = await ask("publisher_keys"); }));
  }
  const box = el("details", { class: "card" }, el("summary", {}, T("發布鑰匙", "Publishing keys")), ...body);
  box.open = !!made || $("publisher").querySelector("details")?.open || false;
  return box;
}

/** On the page's own card: whether to take new versions, and what looking for them gives away. */
function updateSetting() {
  const u = S.updates;
  if (!u.can) return dim(T(`版本 ${S.version}。這個試用版不會自動更新。`, `Version ${S.version}. This trial build does not update itself.`));
  const i = el("input", { type: "checkbox", checked: u.on });
  i.addEventListener("change", async () => { try { await ask("settings", { updates: i.checked }); } catch (e) { say(e.message, true); } refresh(true); });
  return [
    el("label", { class: "check" }, i, T("我在指揮電腦上同意新版後，讓這台自動換", "Change to a new version here once I agree to it on a control computer")),
    S.devices && el("div", { class: "row" }, dim(T(`版本 ${S.version}`, `Version ${S.version}`) + (u.looked ? T(`，${ago(Date.now() / 1000 - u.looked)}前查過`, `, looked ${ago(Date.now() / 1000 - u.looked)} ago`) : "")), button(T("現在查有沒有新版", "Look for a new version now"), async () => {
      await ask("update_look");
      localStorage.removeItem("not-now");
      const { updates: n } = await ask("state");
      return n.offer && newer(n.offer.version, S.version) ? T(`有新版 ${n.offer.version}`, `Version ${n.offer.version} is out`) : T("沒有新版", "Nothing new");
    })),
    u.look_error && el("div", { class: "amber small" }, u.look_error),
    S.devices && dim(T("查新版只是向 GitHub 的下載頁要一個每個人都一樣的檔案，不會送出電腦名稱、編號或專案。GitHub 看得到你的網路位址，和開網頁時一樣。", "Looking only asks GitHub’s download page for a file that is the same for everyone. No computer names, numbers or projects are sent. GitHub sees your network address, as when you open a web page.")),
  ];
}

// ---- Loop ----

function draw() {
  zh = S.chinese;
  document.documentElement.lang = zh ? "zh-Hant" : "en";
  const n = publishing ? 0 : unapproved().length;
  document.title = (n ? `(${n}) ` : "") + "masterbrain";
  const paged = S.role !== "new" && !publishing;
  $("nav").hidden = $("state").hidden = !paged;
  $("version").textContent = T(`版本 ${S.version}`, `version ${S.version}`);
  for (const k of Object.keys(PAGES)) $("page-" + k).hidden = !paged || k !== page;
  $("who").textContent = S.role === "new" ? "" : `${S.name} (${S.is_host ? T("主機", "host") : S.overview?.host_name ? T("主機是 ", "host: ") + S.overview.host_name : T("連線中", "connecting")})`;
  part("top", 1, () => button(zh ? "English" : "中文", () => ask("settings", { lang: zh ? "en" : "zh" })));
  const tick = Math.floor(Date.now() / 5000), o = S.overview;
  part("notice", [S.trouble, S.host?.connected, S.host?.error, o?.stopped, S.host?.connected ? 0 : tick], notice);
  if (publishing) {
    $("who").textContent = T("發布新版", "Publishing");
    part("tosign", [S.updates?.draft, S.updates?.look_error], toSign);
    part("publisher", [S.updates?.can, made], publisher);
  }
  part("updates", [S.updates?.offer, S.updates?.wanted, S.updates?.mine, S.role, !!S.devices, later(), o?.machines.map((m) => [m.id, m.online, m.resources.version, m.resources.update])], updates);
  if (publishing) return;
  part("nav", [page, n], nav);
  part("state", [o?.machines.map((m) => [m.id, m.name, m.online]), o?.jobs.filter((j) => j.state === "running" || j.state === "kept").map((j) => j.machine)], state);
  part("setup", [S.role, S.name, !!S.joining], setup);
  if (!$("near")) delete shown.near;
  else {
    if (!$("near").firstChild) delete shown.near;
    part("near", S.near, near);
  }
  part("joining", S.joining, joining);
  part("last", [S.devices?.find((d) => d.id === S.host_id)?.owner, S.is_host], last);
  // On every page while it is in use, while this is the only computer, and for a day
  // after someone came in or tried to.
  const past = S.phone?.past, news = ["used", "locked"].includes(past?.why) && Date.now() / 1000 - past.at < 86400;
  const first = !!(wizard || S.phone?.open || S.devices?.length === 1 || news);
  if (first !== ($("phone").parentElement.tagName === "MAIN")) first ? $("last").after($("phone")) : $("page-computers").prepend($("phone"));
  part("phone", [S.phone, wizard, S.reachable, S.autostart, S.devices?.map((d) => [d.id, d.owner])], phone);
  part("adding", [S.adding, S.left, S.devices?.length, S.pending?.length, S.relay, S.adding && Math.floor(tick / 6)], adding);
  part("pending", S.pending, pending);
  part("approvals", [S.approvals, unapproved().map((a) => sentBy(a.key))], approvals);
  part("approved", (S.approvals || []).filter((a) => a.approved), approved);
  const going = o?.jobs.some((j) => j.state === "running" || j.state === "kept");
  part("tasks", [o?.works, o?.jobs, o?.owner, o?.stopped, S.tasks_here, [...openTasks], filter, Object.keys(logs), going ? tick : Math.floor(tick / 12)], tasks);
  const on = page === "computers" ? picked() : null, r = on?.resources;
  $("here").hidden = on?.id !== S.me;
  part("machines", [on?.id, group().map((m) => [m.id, m.name, doing(m), m.resources && [m.resources.free_mb >> 8, Math.round(m.resources.cpu_busy * 20), m.resources.grants.cpu_percent], m.limit_mb]), S.host_id, S.devices?.length, !!S.adding || !!S.left], machines);
  part("machine", [on?.id, S.devices?.map((d) => [d.id, d.owner]), S.host_id, on && [on.online, on.name, on.available_mb >> 7, on.jobs_mb, on.limit_mb], r && [r.free_mb >> 7, Math.round(r.cpu_busy * 20), r.gpus?.map((c) => [c.id, c.used_mb >> 7, Math.round(c.busy * 20)]), r.grants, r.vms, r.version, r.desktop, r.disks?.map((d) => [d.path, d.work, d.free_mb >> 9])], o?.owner, o?.jobs.filter((j) => j.machine === on?.id && (j.state === "running" || j.state === "kept")).map((j) => [j.id, j.step]), Math.floor(tick / 12)], machine);
  // Without what changes all the time, so that it is not redrawn under a question.
  part("set", [on?.id, r && [r.os, r.grants, r.vms, r.remote?.on, r.version, r.tools, r.kits, r.install, !!r.vmware, !!r.hyperv, r.gpus?.length, r.disks?.map((d) => [d.path, d.work, d.no, d.free_mb >> 10])], S.setting?.[on?.id], S.me, S.host_id, S.devices?.map((d) => d.owner), o?.owner, o?.machines.find((m) => m.id === S.host_id)?.resources.version], setMachine);
  const c = S.check;
  part("here", [S.role, S.host_id, c && [c.tools, c.kits, c.install, c.vmware, c.hyperv, c.vms, c.gpus?.length, c.free_mb >> 9, c.total_mb], S.grants, S.test_vms, S.vm_files, S.disks?.map((d) => [d.path, d.label, d.work, d.no, d.free_mb >> 9]), c?.desktop, S.desktop, S.desktop?.by?.map(nameOf), S.claude, Object.keys(S.projects)[0]], here);
  part("other", [S.role, !!c, S.is_host, S.remote, S.autostart, S.awake_on_power, S.notify, S.relay, S.updates && [S.updates.can, S.updates.on, S.updates.looked, S.updates.look_error]], other);
  part("send", [S.role, S.me, o?.owner, sending, group().map((m) => [m.id, m.name, m.online, m.resources?.files?.takes, !!m.resources?.files?.at?.id])], sendFiles);
  part("moves", [moves, o?.owner, group().map((m) => [m.id, m.name])], movesView);
  part("share", [S.role, S.files], share);
  part("projects", [S.role, S.projects], projects);
  part("ai", [S.role, !!S.check, Object.keys(S.projects || {})[0], S.claude?.connected], ai);
  part("devices", [on?.id, S.devices, S.host_id], devices);
  // On its own, so that it does not redraw a question that is being answered.
  part("behind", [S.behind, S.unaware, !!S.devices], behind);
}

let loading = false;
async function refresh(force) {
  if (loading && !force) return;
  loading = true;
  try {
    S = await ask("state");
    if (page === "files" && S.role !== "new" && !publishing) moves = await ask("files").catch(() => moves);
    draw();
    if ($("message").dataset.gone) {
      delete $("message").dataset.gone;
      say("");
    }
  } catch (e) {
    const leaving = ["others", "jobs", "installing"].includes(S?.updates?.mine?.state);
    say(leaving ? T("這台電腦正在換成新版。換好之後，請再打開 masterbrain。", "This computer is changing to the new version. Open masterbrain again afterwards.") : e.message, !leaving);
    $("message").dataset.gone = "1";
  }
  loading = false;
}
(ticket ? enter() : Promise.resolve()).then(async () => {
  await refresh();
  // From now on this machine also looks for versions that nobody has signed yet.
  if (publishing && S) await ask("publisher", { on: true }).then(() => ask("update_look")).catch(() => {}).then(() => refresh(true));
});
setInterval(refresh, 2000);
