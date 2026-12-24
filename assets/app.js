"use strict";
// Text from machines and build tools is only ever put in as text, never as HTML.

let key = sessionStorage.getItem("key") || "";
// The address holds a ticket that works once. The key itself is never in it.
let ticket = location.hash.slice(1);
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
  e.append(...kids.flat().filter((k) => k !== null && k !== undefined && k !== false && k !== ""));
  return e;
}
const p = (...k) => el("p", {}, ...k);
const dim = (...k) => el("div", { class: "dim small" }, ...k);

async function ask(op, args = {}) {
  let r;
  try {
    r = await fetch("/api", { method: "POST", headers: { "Content-Type": "application/json", "X-Masterbrain": key }, body: JSON.stringify({ op, ...args }) });
  } catch {
    throw new Error(T("masterbrain 没有在执行", "masterbrain is not running"));
  }
  const v = await r.json();
  if (!r.ok) throw new Error(v.error || r.statusText);
  return v;
}
const host = (op, args = {}) => ask("host", { request: { op, ...args } });

function say(text, bad) {
  const m = $("message");
  m.textContent = text;
  m.className = bad ? "red" : "";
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

/** The pairing code on show, if any. */
let code = null;
const shown = {};
/** Redraws a part only when what it shows has changed, and never while someone is typing in it. */
function part(id, data, draw) {
  const now = JSON.stringify([zh, data]);
  if (shown[id] === now) return;
  const box = $(id);
  if (box.dataset.busy || (box.contains(document.activeElement) && /INPUT|TEXTAREA|SELECT/.test(document.activeElement.tagName) && document.activeElement.type !== "checkbox")) return;
  shown[id] = now;
  let kids;
  try {
    kids = draw();
  } catch (e) {
    // One part that cannot be drawn must not take the others with it.
    console.error(id, e);
    kids = el("div", { class: "card red" }, T("这一块显示不出来：", "This part cannot be shown: ") + e.message);
  }
  box.replaceChildren(...(Array.isArray(kids) ? kids.flat().filter(Boolean) : kids ? [kids] : []));
}

const list = (a) => a.join(zh ? "、" : ", ");
const gb = (mb) => (mb / 1024).toFixed(1) + " GB";
const osName = (o) => ({ windows: "Windows", macos: "Mac", linux: "Linux" })[o] || o;
function ago(s) {
  s = Math.max(0, Math.round(s));
  if (s < 60) return T(`${s} 秒`, `${s} s`);
  if (s < 3600) return T(`${Math.floor(s / 60)} 分钟`, `${Math.floor(s / 60)} min`);
  if (s < 86400) return T(`${Math.floor(s / 3600)} 小时`, `${Math.floor(s / 3600)} h`);
  return T(`${Math.floor(s / 86400)} 天`, `${Math.floor(s / 86400)} days`);
}
const STAGE = {
  waiting: ["等待", "Waiting", "amber"], developing: ["开发中", "Developing", "blue"], building: ["编译中", "Building", "blue"], testing: ["测试中", "Testing", "blue"],
  ready_to_merge: ["可以合并", "Ready to merge", "green"], merged: ["已合并", "Merged", "green"], done: ["完成", "Done", "green"],
  failed: ["失败", "Failed", "red"], interrupted: ["中断", "Interrupted", "amber"], cancelled: ["已取消", "Cancelled", "dim"],
};
const JOB = {
  needs_approval: ["等你核准", "Needs your approval"], waiting: ["等前一步", "Waiting for the step before"], queued: ["排队", "Queued"], running: ["进行中", "Running"], kept: ["虚拟机留着", "VM left on"],
  succeeded: ["通过", "Passed"], failed: ["失败", "Failed"], interrupted: ["中断", "Interrupted"], cancelled: ["已取消", "Cancelled"],
};
const KIND = { build: ["编译", "Build"], test: ["测试", "Test"], vmtest: ["虚拟机测试", "VM test"], develop: ["用 Claude Code 开发", "Develop with Claude Code"] };
const pick = (m, k) => (m[k] ? m[k][zh ? 0 : 1] : k);

function meter(used, total, limit) {
  const pc = (x) => Math.min(100, (100 * x) / Math.max(1, total)) + "%";
  const i = el("i"), b = el("b");
  i.style.width = pc(used);
  b.style.left = `calc(${pc(limit)} - 1px)`;
  return el("div", { class: "bar", role: "img", "aria-label": `${Math.round((100 * used) / Math.max(1, total))}%` }, i, b);
}

// ---- Parts ----

function setup() {
  if (S.role !== "new" || S.joining?.phone) return null;
  const name = el("input", { type: "text", value: S.name });
  const name2 = el("input", { type: "text", value: S.name });
  const code = el("textarea", { rows: 8, spellcheck: false, placeholder: T("MB2-...，或照片里的 8 行数字", "MB2-..., or the 8 lines of digits from the picture") });
  const relay = el("input", { type: "text", placeholder: "https://..." });
  const wait = el("div");
  return [
    el("h2", {}, T("这台电脑要当什么？", "What is this computer for?")),
    el("div", { class: "two" },
      el("div", { class: "card" },
        el("h3", {}, T("当主机", "Be the host")),
        p(T("负责记录和分配工作。选一台能一直开着的电脑，Windows 或 Mac 都可以，放家里或办公室都行。", "Keeps the list and hands out work. Choose a computer that can stay on; Windows or Mac, at home or at the office.")),
        el("label", {}, T("电脑名称", "Computer name"), name),
        button(T("设为主机", "Make it the host"), () => ask("setup_host", { name: name.value, relay: "" }), "main")),
      el("div", { class: "card" },
        el("h3", {}, T("加入主机", "Join a host")),
        p(T("在管理装置（一开始就是主机）的页面按“加一台电脑”，把配对码贴到这里。不同网络也可以。", "Press “Add a computer” on the page of an owner device (at first, the host) and paste the code here. It also works from another network.")),
        p(T("用手机设定过主机的话，就贴上照片里的 8 行数字。", "If you set up the host with your phone, paste the 8 lines of digits from the picture.")),
        el("label", {}, T("电脑名称", "Computer name"), name2),
        el("label", {}, T("配对码或主机的身份码", "Pairing code, or the host’s code"), code),
        el("details", {}, el("summary", { class: "dim small" }, T("主机用自己架的中转点？", "Does the host use a relay of its own?")),
          el("label", {}, T("中转点地址（只有贴照片里的数字时要填）", "Relay address (only needed with the digits from a picture)"), relay)),
        button(T("加入", "Join"), async () => {
          $("setup").dataset.busy = "1";
          wait.replaceChildren(p(T("正在连主机…", "Reaching the host…")));
          const byPhone = !/MB2-/i.test(code.value);
          const joined = ask("join", { code: code.value, name: name2.value, relay: relay.value });
          let over = false;
          joined.catch(() => {}).then(() => (over = true));
          (async () => {
            let j;
            while (!over && !(j = (await ask("state").catch(() => null))?.joining)) await new Promise((r) => setTimeout(r, 500));
            if (over || !j) return;
            if (j.phone) {
              // From here on it is drawn from the state, so it is still there after a reload.
              delete $("setup").dataset.busy;
              return void refresh(true);
            }
            const same = button(T("数字一样", "Same number"), async () => {
              await ask("join_confirm", { yes: true });
              wait.replaceChildren(el("div", { class: "number" }, j.check), p(T("好，等产生配对码的那台电脑也按同意。", "Good. Now agree on the computer that made the code, too.")));
            }, "main");
            const differs = button(T("不一样，停止", "Different, stop"), () => ask("join_confirm", { yes: false }), "danger");
            wait.replaceChildren(p(T("核对码", "Check number")), el("div", { class: "number" }, j.check),
              p(T("看产生配对码的那台电脑，显示的要是同一个数字。两边都要按。", "Look at the computer that made the code. It has to show the same number. Confirm on both.")),
              el("div", { class: "row" }, same, differs));
          })();
          try {
            const r = await joined;
            return T(`已加入 ${r.host}。`, `Joined ${r.host}.`) + (byPhone ? "" : T("接着在下面选这台电脑可以做什么。", " Next, choose below what this computer may do."));
          } finally {
            delete $("setup").dataset.busy;
            wait.replaceChildren();
          }
        }, "main"),
        wait)),
  ];
}

/** A field for the six digits of an authenticator. */
function digitsField(label, act) {
  const i = el("input", { type: "text", class: "digits", inputmode: "numeric", autocomplete: "one-time-code", maxlength: 7, placeholder: "000000" });
  const go = button(label, () => { const d = i.value; i.value = ""; return act(d); }, "main");
  i.addEventListener("keydown", (e) => { if (e.key === "Enter") { i.blur(); go.click(); } });
  return [el("label", {}, T("手机上的 6 位数", "The 6 digits on your phone"), el("div", { class: "row" }, i, go))];
}

/** On the laptop, once the host has answered: it wants the digits on the phone. */
function joining() {
  const j = S.joining?.phone;
  if (!j) return null;
  const off = Math.round(Math.abs(j.ahead) / 60);
  return el("div", { class: "card ask" },
    el("h3", {}, T(`连上主机 ${j.host} 了`, `Connected to the host ${j.host}`)),
    j.busy ? p(T("正在核对…", "Checking…")) : [
      p(T("打开手机上的 Authenticator，输入 masterbrain 现在的 6 位数。", "Open the authenticator on your phone and type the 6 digits it shows for masterbrain now.")),
      j.said && el("div", { class: "red" }, j.said),
      ...digitsField(T("加入", "Join"), async (d) => {
        if (!d.trim()) throw new Error(T("请输入手机上的 6 位数", "Type the 6 digits on your phone"));
        await ask("phone_digits", { digits: d });
      }),
      dim(T(`还能试 ${j.left} 次。用完就要到主机上重新开。`, `${j.left} tries left. After that it has to be opened again at the host.`)),
      off >= 1 && el("div", { class: "amber small" }, T(`主机和这台电脑的时间差了约 ${off} 分钟。数字一直不对的话，可能是主机的时间不准。`, `The clocks of the host and this computer differ by about ${off} minutes. If the digits are never right, the host’s clock may be wrong.`)),
      button(T("不加入了", "Stop"), () => ask("phone_digits", { digits: "" }))]);
}

/** On a new owner device: the one thing left to do. */
function last() {
  const host = S.devices?.find((d) => d.id === S.host_id);
  if (!host?.owner || S.is_host || localStorage.getItem("host-may-decide") === host.id) return null;
  return el("div", { class: "card ask" },
    el("h3", {}, T("还有一步：让主机不能核准", "One more step: take approving from the host")),
    p(T("主机整天开着，不常有人看着。现在它还能核准任何任务，也能加管理装置。拿掉之后，就算它被入侵，也不能叫其他电脑执行你没核准过的东西。", "The host is on all day with nobody watching. For now it may still approve any task and add owner devices. Without that, someone who breaks into it cannot make your computers run anything you have not approved.")),
    p(T("代价是：之后这台电脑若遗失，又没有别的管理装置，主机也帮不上忙，要全部重新设定。", "The price: if this computer is then lost and there is no other owner device, the host cannot help, and everything has to be set up again.")),
    el("div", { class: "row" },
      button(T("让主机不能核准", "Take approving from the host"), () => ask("device", { id: host.id, owner: false, submit: false }), "main"),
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
  return make("svg", { viewBox: `0 0 ${n} ${n}`, class: "qr", role: "img", "aria-label": T("给 Authenticator 扫的 QR 码", "QR code for the authenticator"), "shape-rendering": "crispEdges" },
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
  const title = el("h3", {}, T("用手机设定，回家再加笔电", "Set up with your phone, add the laptop from home"));
  const stop = button(T("取消", "Cancel"), () => { wizard = null; });
  const start = (label, kind) => button(label, async () => { wizard = await ask("phone_start"); }, kind);
  if (wizard?.qr) {
    return el("div", { class: "card ask" }, title,
      p(T("1. 打开手机上的 Authenticator（Google 或 Microsoft 的都行），按 + 新增，扫这个 QR 码。只用 Authenticator 扫，不要拍照。", "1. Open the authenticator on your phone (Google’s or Microsoft’s will do), press + to add an account and scan this QR code. Only scan it with the app; do not take a picture of it.")),
      qrPicture(wizard.qr),
      el("details", {}, el("summary", { class: "dim small" }, T("扫不到？改用输入的", "Cannot scan it? Type it instead")), el("div", { class: "code" }, wizard.key), dim(T("类型选“基于时间”。", "Choose “time-based”."))),
      p(T("2. 输入手机上显示的 6 位数，确认手机和这台电脑对得上。", "2. Type the 6 digits that the phone shows, to be sure that the two agree.")),
      ...digitsField(T("下一步", "Next"), async (digits) => { wizard = await ask("phone_check", { digits }); }), stop);
  }
  if (wizard?.lines) {
    const line = (ok, text) => el("li", {}, el("span", { class: ok ? "green" : "amber" }, ok ? "✓ " : "– "), text);
    const auto = el("input", { type: "checkbox", checked: S.autostart });
    auto.addEventListener("change", async () => { try { await ask("autostart", { on: auto.checked }); } catch (e) { say(e.message, true); } refresh(true); });
    return el("div", { class: "card ask" }, title,
      p(T("3. 用手机拍下这 8 行数字，这是主机的身份码。", "3. Take a picture of these 8 lines. They are the host’s code.")),
      el("div", { class: "lines" }, wizard.lines.join("\n")),
      wizard.relay && p(T("也拍下中转点地址：", "And of the relay address: "), el("b", {}, wizard.relay)),
      dim(T("照片不要传给别人。只有照片加入不了，但可以故意输错 10 次，把入口锁掉。笔电加好后可以删掉。", "Do not pass the picture on. It is not enough to get in, but someone who has it could type wrong digits until this is locked. Delete it once the laptop is in.")),
      p(T("离开之前看一下：", "Before you leave:")),
      el("ul", { class: "plain" },
        line(S.reachable, S.reachable ? T("从别的网络连得到这台主机", "This host can be reached from other networks") : T("现在从别的网络还连不到这台主机。请先看网络，等这里变成打勾再走。", "This host cannot be reached from other networks yet. Look at its network, and wait for a tick here before you leave.")),
        line(true, T("接着电源，盖子打开，屏幕锁定。不要登出。", "It is on power with the lid open, and the screen is locked. Do not sign out.")),
        el("li", {}, el("label", { class: "check" }, auto, T("开机登录后自动执行", "Start when you sign in to this computer"))),
        line(false, T("如果它重新开机，要有人登录一次才会再连上。", "If it restarts, someone has to sign in once before it can be reached again."))),
      p(T("回家后：在笔电打开 masterbrain，在“加入主机”贴上这 8 行数字，再输入手机上的 6 位数。", "At home: open masterbrain on the laptop, paste these 8 lines under “Join a host”, and type the 6 digits on your phone.")),
      button(T("拍好了", "I have the picture"), () => { wizard = null; }, "main"));
  }
  const said = !open && past && {
    used: T(`${past.name} 已经加入（${date(past.at)}），入口关掉了。不是你的电脑，就在下面移除它。`, `${past.name} has joined (${date(past.at)}), so this is closed. If that is not your computer, remove it below.`),
    locked: T(`输错太多次，入口关掉了（${date(past.at)}）。`, `Closed after too many wrong digits (${date(past.at)}).`),
    expired: T("入口过期了。", "This has expired."),
    closed: T("入口关掉了。", "This is closed."),
  }[past.why];
  return el("div", { class: "card" + (open ? " ask" : "") }, title,
    open
      ? [p(T(`入口开着，等你的笔电加入。${date(open.until)} 前有效，还能输错 ${open.left} 次。`, `Open, and waiting for your laptop. Until ${date(open.until)}; ${open.left} tries left.`)),
        !S.reachable && el("div", { class: "amber" }, T("现在从别的网络连不到这台主机。", "This host cannot be reached from other networks just now.")),
        el("div", { class: "row" },
          button(T("再看一次身份码", "Show the code again"), async () => { wizard = await ask("phone_code"); }),
          careful(T("重新来过", "Start over"), T("新的确认之后，旧的照片和 Authenticator 里的那一笔就失效。", "Once the new one is confirmed, the old picture and the entry in the authenticator stop working."), async () => { wizard = await ask("phone_start"); }),
          careful(T("关掉入口", "Close it"), T("照片会失效。", "The picture stops working."), () => ask("phone_close")))]
      : [p(T("笔电不在身边时用这个：现在用手机扫码、拍照，回家再用手机上的 6 位数把笔电加成管理装置。不用另外装 App，有 Authenticator 就行。", "For when the laptop is not here: scan and take a picture with your phone now, and at home use the 6 digits on the phone to make the laptop an owner device. All it needs is an authenticator app.")),
        said && dim(said), start(past ? T("重新开一次", "Open it again") : T("开始", "Start"), S.devices.length === 1 ? "main" : "")]);
}

function notice() {
  const out = [];
  if (S.trouble) out.push(el("div", { class: "card red" }, T("网络没有启动成功：", "The network did not start: ") + S.trouble));
  if (S.host && !S.host.connected && !S.is_host) {
    const when = S.host.last_ok ? T(`，最后一次连上是 ${ago(Date.now() / 1000 - S.host.last_ok)}前`, `, last reached ${ago(Date.now() / 1000 - S.host.last_ok)} ago`) : "";
    out.push(el("div", { class: "card amber" }, el("b", {}, T("连不到主机", "The host cannot be reached")), when, dim(S.host.error)));
  }
  if (S.overview?.stopped) {
    out.push(el("div", { class: "card amber row" }, el("b", {}, T("已全部停止，不会派新工作。", "Everything is stopped; no new work is handed out.")), el("span", { class: "grow" }), S.overview.owner && button(T("恢复", "Resume"), () => host("resume"))));
  }
  return out;
}

function pending() {
  if (S.pending?.length) code = null; // it has been used
  return (S.pending || []).map((d) =>
    el("div", { class: "card ask" },
      el("h3", {}, T(`${d.name}（${osName(d.os)}）想加入`, `${d.name} (${osName(d.os)}) wants to join`)),
      el("div", { class: "number" }, d.check),
      p(T("新电脑上显示的是同一个数字才按同意。不是你自己在加电脑，就按拒绝。", "Agree only if the new computer shows the same number. If you are not adding a computer yourself, refuse.")),
      el("div", { class: "row" },
        button(T("数字一样，让它干活", "Same number, let it work"), () => ask("pair_answer", { id: d.id, yes: true, owner: false }), "main"),
        button(T("同意，并当管理装置", "Agree, as an owner device"), () => ask("pair_answer", { id: d.id, yes: true, owner: true })),
        button(T("拒绝", "Refuse"), () => ask("pair_answer", { id: d.id, yes: false, owner: false }), "danger")),
      dim(T("管理装置可以加电脑、移除电脑、派工作和核准任务，适合你随身的笔电。其他电脑一开始只干活。", "An owner device may add and remove computers, send work and approve tasks; it suits the laptop you carry. Other computers only do work at first."))));
}

function taskText(t) {
  const out = [];
  const need = [];
  if (t.needs.os) need.push(osName(t.needs.os));
  if (t.needs.memory_mb) need.push(gb(t.needs.memory_mb));
  if (t.needs.cpus) need.push(T(`${t.needs.cpus} 核`, `${t.needs.cpus} cores`));
  if (t.needs.machine) need.push(t.needs.machine);
  if (t.needs.disk_mb) need.push(T(`硬盘 ${gb(t.needs.disk_mb)}`, `${gb(t.needs.disk_mb)} of disk`));
  if (t.needs.tools?.length) need.push(...t.needs.tools);
  if (need.length) out.push(dim(T("需要：", "Needs: ") + list(need)));
  if (t.kind === "develop") {
    out.push(p(T(`开一个 Claude Code session 改代码。它只能读和改这个任务的文件，不能跑命令，最多 ${t.develop?.max_turns || 50} 轮。会用到那台电脑上登录的 Claude 账号的用量。`, `Opens a Claude Code session to edit the code. It can only read and change this task’s files, cannot run commands, and stops after ${t.develop?.max_turns || 50} turns. It uses the plan of the Claude account signed in on that computer.`)));
  }
  const word = (a) => (/^[^\s"']+$/.test(a) ? a : JSON.stringify(a));
  for (const s of t.steps || []) {
    const env = Object.entries(s.env || {}).map(([k, v]) => `${k}=${word(v)}\n`).join("");
    out.push(dim(s.name), el("pre", {}, env + (s.dir ? s.dir + "> " : "") + s.run.map(word).join(" ")));
  }
  // Everything that is approved is shown, not only the commands.
  const copies = (l) => l.map((c) => `${c.from} → ${c.to}`);
  if (t.outputs?.length) out.push(dim(T("带回：", "Brings back: ") + list(t.outputs)));
  if (t.vm?.copy_in?.length) out.push(dim(T("放进虚拟机：", "Into the VM: ") + list(copies(t.vm.copy_in))));
  if (t.vm?.copy_out?.length) out.push(dim(T("从虚拟机取出：", "Out of the VM: ") + list(copies(t.vm.copy_out))));
  if (t.vm?.screenshot) out.push(dim(T("结束时截图", "Takes a picture at the end")));
  if (t.vm?.interactive) out.push(dim(T("在虚拟机的桌面上执行", "Runs on the VM’s desktop")));
  out.push(dim(T(`最多 ${t.timeout_minutes || 60} 分钟`, `At most ${t.timeout_minutes || 60} minutes`) + (t.develop?.max_budget_usd ? `, $${t.develop.max_budget_usd}` : "")));
  if (t.develop?.model) out.push(dim(T("模型：", "Model: ") + t.develop.model));
  if (t.vm) out.push(dim(T(`先还原测试虚拟机${t.vm.name ? "“" + t.vm.name + "”" : ""}的快照，再在里面跑。`, `Reverts the test VM${t.vm.name ? " “" + t.vm.name + "”" : ""} to its snapshot, then runs inside it.`)));
  return out;
}

function approvals() {
  const waiting = (S.approvals || []).filter((a) => !a.approved);
  if (!waiting.length) return null;
  return [
    el("h2", {}, T("等你核准", "Waiting for your approval")),
    ...waiting.map((a) => el("div", { class: "card ask" },
      el("h3", {}, `${a.project} / ${a.name} (${pick(KIND, a.task.kind)})`),
      ...taskText(a.task),
      dim(T("核准后，以后跑同样的任务不会再问；内容一改就要重新核准。命令会执行项目里的程式，所以只核准你自己的项目。", "Once approved, the same task is not asked about again; any change asks again. These commands run code from the project, so approve only projects of your own.")),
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
    el("h2", {}, T("已核准的任务", "Approved tasks")),
    el("details", { class: "card" },
      el("summary", {}, T(`${list.length} 个。有不认得的就取消核准。`, `${list.length}. Take back any that you do not recognise.`)),
      list.map((a) => el("div", { class: "vm" },
        el("div", { class: "row" }, el("b", {}, `${a.project} / ${a.name}`), dim(`${new Date(a.approved * 1000).toLocaleDateString()} · ${a.by}`), el("span", { class: "grow" }),
          careful(T("取消核准", "Take back"), T("之后要重新核准才能跑。", "It has to be approved again to run."), () => ask("unapprove", { key: a.key }))),
        a.task && taskText(a.task)))),
  ];
}

const openTasks = new Set();
const logs = {};

function jobView(j, now) {
  const bits = [el("b", {}, j.name), " ", pick(JOB, j.state)];
  if (j.machine_name) bits.push(" · ", j.machine_name + (j.vm ? " / " + j.vm : ""));
  if (j.started) bits.push(" · ", ago((j.finished || now) - j.started));
  const out = [el("div", {}, ...bits)];
  if (j.state === "running" || j.state === "kept") {
    out.push(el("div", {}, T(`第 ${j.step_index}/${j.step_total} 步：${j.step}`, `Step ${j.step_index}/${j.step_total}: ${j.step}`)));
    out.push(dim(T(`内存用 ${gb(j.mem_mb)}，预留 ${gb(j.reserved_mb)}`, `Memory: ${gb(j.mem_mb)} used, ${gb(j.reserved_mb)} reserved`)));
    if (j.lost) out.push(el("div", { class: "amber small" }, T("暂时联系不到那台电脑，工作可能还在跑", "That computer cannot be reached right now; the job may still be going")));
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
  const look = button(T("看改动并合并", "Review and merge"), async () => {
    const v = await ask("merge_look", { work: w.id });
    $("tasks").dataset.busy = "1";
    const done = () => { delete $("tasks").dataset.busy; shown.tasks = ""; };
    const no = el("button", { type: "button" }, T("先不要", "Not now"));
    no.addEventListener("click", () => { done(); refresh(true); });
    box.replaceChildren(el("div", { class: "card ask" },
      el("pre", {}, v.files.join("\n") || T("没有改动", "No changes")),
      v.behind > 0 && el("div", { class: "amber" }, T(`${v.into} 在这期间多了 ${v.behind} 个提交，合并后的结果还没整体测过。`, `${v.into} has ${v.behind} newer commits, so the merged result has not been tested as a whole.`)),
      el("div", { class: "row" }, button(T(`合并到 ${v.into}`, `Merge into ${v.into}`), async () => {
        try {
          const r = await ask("merge", { work: w.id });
          return r.merged ? T(`已合并到 ${r.into}`, `Merged into ${r.into}`) : r.note;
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
  const cards = o.works.slice(0, 50).map((w) => {
    const list = w.jobs.map((i) => jobs[i]).filter(Boolean);
    const [a, b, color] = STAGE[w.stage] || [w.stage, w.stage, "dim"];
    const going = list.some((j) => !["succeeded", "failed", "interrupted", "cancelled"].includes(j.state));
    const open = openTasks.has(w.id) || going || w.stage === "failed" || w.stage === "interrupted";
    const mine = w.submitter === S.me;
    const acts = [];
    if (w.stage === "ready_to_merge") acts.push(mine ? mergeBox(w) : dim(T(`在 ${w.submitter_name} 上合并`, `Merge it on ${w.submitter_name}`)));
    if (going) acts.push(button(list.some((j) => j.state === "kept") ? T("用完了，关掉虚拟机", "Done, turn the VM off") : T("取消", "Cancel"), () => host("cancel", { id: w.id })));
    if (["failed", "interrupted", "cancelled"].includes(w.stage) && list.length) acts.push(button(T("原样再跑一次", "Run again as it was"), () => host("retry", { id: w.id })));
    if (mine && w.branch && ["developing", "failed", "interrupted", "ready_to_merge", "cancelled"].includes(w.stage) && !going && S.tasks_here[w.id]) acts.push(button(T("用现在的代码跑编译和测试", "Build and test the code as it is now"), () => ask("run", { target: w.id }).then(sent)));
    if (list.some((j) => j.outputs > 0 && j.state === "succeeded" && j.task.kind !== "develop")) acts.push(button(T("取回文件", "Fetch files"), () => ask("fetch", { id: w.id }).then((r) => T(`${r.files} 个文件在 ${r.folder}`, `${r.files} files in ${r.folder}`))));
    if (list.some((j) => j.started)) {
      acts.push(button(logs[w.id] === undefined ? T("看完整输出", "Show all output") : T("收起输出", "Hide output"), async () => {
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
      mine && w.branch && S.tasks_here[w.id] && !w.merged && dim(T("文件夹：", "Folder: ") + S.tasks_here[w.id].folder),
      logs[w.id] !== undefined && el("pre", {}, logs[w.id] || T("没有输出", "No output")),
    ] : [];
    const more = !going && !["failed", "interrupted"].includes(w.stage) && button(open ? T("收起", "Less") : T("详情", "Details"), () => { open ? openTasks.delete(w.id) : openTasks.add(w.id); });
    return el("div", { class: "card" }, head, ...body.filter(Boolean), (acts.length || more) && el("div", { class: "row acts" }, ...acts, more));
  });
  return [
    el("div", { class: "row" }, el("h2", {}, T("任务", "Tasks")), el("span", { class: "grow" }), o.owner && !o.stopped && careful(T("全部停止", "Stop everything"), T("取消所有工作？", "Cancel all work?"), () => host("stop_all"))),
    ...(cards.length ? cards : [dim(T("还没有任务。加入项目后，在 Claude 里说“用 masterbrain 编译”，或在下面的项目按“编译和测试”。", "No tasks yet. Add a project, then tell Claude “build this with masterbrain”, or press “Build and test” under Projects below."))]),
  ];
}

function sent(r) {
  const held = r.held_back?.length ? T(` 没有传送这些像密码或数据库的文件：${r.held_back.slice(0, 5).join("、")}`, ` Not sent, because they look like secrets or databases: ${r.held_back.slice(0, 5).join(", ")}`) : "";
  return T(`已送出 ${r.files} 个文件，新传 ${r.files_sent} 个。`, `Sent: ${r.files} files, ${r.files_sent} of them new.`) + held;
}

function vmLine(v) {
  return el("div", { class: "vm small" }, `${v.name}: ${gb(v.memory_mb)}, ${v.running ? T("开着", "on") : T("关着", "off")}${v.test ? T("（测试用）", ", for testing") : ""}`);
}

function machines() {
  const o = S.overview;
  if (!o) return null;
  return [
    el("h2", {}, T("电脑", "Computers")),
    el("div", { class: "two" }, o.machines.map((m) => {
      const r = m.resources, g = r.grants;
      if (!m.online) return el("div", { class: "card" }, el("h3", {}, m.name), el("div", { class: "amber" }, T("离线，可能在休眠或关机", "Offline, perhaps asleep or switched off")), m.last_seen > 0 && dim(T(`最后出现：${ago(Date.now() / 1000 - m.last_seen)}前`, `Last seen ${ago(Date.now() / 1000 - m.last_seen)} ago`)));
      const can = Object.keys(KIND).filter((k) => g[k]).map((k) => pick(KIND, k));
      return el("div", { class: "card" },
        el("div", { class: "row" }, el("h3", {}, m.name), el("span", { class: "grow" }), dim(osName(r.os))),
        el("div", { class: "small" }, T(`内存：已用 ${gb(r.total_mb - r.free_mb)} / ${gb(r.total_mb)}，上限 ${g.memory_percent}%`, `Memory: ${gb(r.total_mb - r.free_mb)} of ${gb(r.total_mb)} used, limit ${g.memory_percent}%`)),
        meter(r.total_mb - r.free_mb, r.total_mb, m.limit_mb),
        el("div", { class: "small" }, T(`还能派 ${gb(m.available_mb)}`, `${gb(m.available_mb)} left to hand out`), m.jobs_mb ? T(`，工作预留 ${gb(m.jobs_mb)}`, `, ${gb(m.jobs_mb)} reserved by jobs`) : ""),
        el("div", { class: "small" }, T(`处理器：${Math.round(r.cpu_busy * 100)}%（${r.cpus} 核），上限 ${g.cpu_percent}%`, `Processor: ${Math.round(r.cpu_busy * 100)}% of ${r.cpus} cores, limit ${g.cpu_percent}%`)),
        meter(r.cpu_busy, 1, g.cpu_percent / 100),
        dim(can.length ? T("可以做：", "May do: ") + list(can) : T("还没允许它做任何工作", "Not allowed to do any work yet")),
        (r.vms || []).filter((v) => v.running || v.test).map(vmLine));
    })),
  ];
}

function vmForm(file) {
  const [name, vmx] = file;
  const box = el("div", { class: "vm" });
  const f = { name: el("input", { type: "text", value: name }), snap: el("select"), user: el("input", { type: "text", autocomplete: "off" }), pass: el("input", { type: "password", autocomplete: "new-password" }), vp: el("input", { type: "password", autocomplete: "new-password" }) };
  const start = button(T("标记为测试用", "Mark for testing"), async () => {
    const { snapshots } = await ask("snapshots", { vmx });
    if (!snapshots.length) throw new Error(T("这个虚拟机还没有快照。先在 VMware 里建一个干净的快照。", "This VM has no snapshot yet. Make a clean one in VMware first."));
    f.snap.replaceChildren(...snapshots.map((s) => el("option", { value: s }, s)));
    $("here").dataset.busy = "1";
    const close = () => { delete $("here").dataset.busy; shown.here = ""; };
    const no = el("button", { type: "button" }, T("取消", "Cancel"));
    no.addEventListener("click", () => { close(); refresh(true); });
    box.replaceChildren(
      el("div", { class: "amber" }, T("测试时会还原快照，快照之后的改动都会不见。请用专门复制出来测试的虚拟机，不要选平常在用的。", "Testing reverts it to the snapshot, and everything since is lost. Use a copy made for testing, not a VM you work in.")),
      el("label", {}, T("名称", "Name"), f.name), el("label", {}, T("要还原到的快照", "Snapshot to revert to"), f.snap),
      el("label", {}, T("虚拟机里的 Windows 账号", "Windows user in the VM"), f.user), el("label", {}, T("它的密码（用测试专用的密码）", "Its password (use one made for testing)"), f.pass),
      el("label", {}, T("虚拟机的加密密码（没有就留空）", "The VM’s encryption password (if any)"), f.vp),
      el("div", { class: "row" }, button(T("确定，可以还原它", "Yes, it may be reverted"), async () => {
        await ask("vm_add", { name: f.name.value, vmx, snapshot: f.snap.value, user: f.user.value, password: f.pass.value, vm_password: f.vp.value });
        close();
      }, "main"), no));
  });
  box.append(el("div", { class: "row" }, name, start), dim(vmx));
  return box;
}

function here() {
  if (S.role === "new" || !S.check) return null;
  const c = S.check, g = structuredClone(S.grants), v = c.vmware;
  const tools = Object.keys(c.tools || {});
  const line = (ok, text) => el("li", {}, el("span", { class: ok ? "green" : "amber" }, ok ? "✓ " : "– "), text);
  const save = () => ask("grants", { grants: g });
  const box = (k, text, why) => {
    const i = el("input", { type: "checkbox", checked: g[k], disabled: !!why && !g[k] });
    i.addEventListener("change", async () => { g[k] = i.checked; try { await save(); } catch (e) { say(e.message, true); } refresh(true); });
    return el("label", { class: "check" }, i, text, why && dim(why));
  };
  const num = (k) => {
    const i = el("input", { type: "number", min: 10, max: 95, value: g[k] });
    i.addEventListener("change", async () => { g[k] = Number(i.value); try { await save(); say(""); } catch (e) { say(e.message, true); } i.blur(); refresh(true); });
    return i;
  };
  const tests = S.test_vms || [];
  const marked = new Set(tests.map((t) => t.vmx));
  return [
    el("h2", {}, T("这台电脑", "This computer")),
    el("div", { class: "two" },
      el("div", { class: "card" },
        el("div", { class: "row" }, el("h3", {}, T("检查结果", "What was found")), el("span", { class: "grow" }), button(T("重新检查", "Check again"), () => ask("recheck"))),
        el("ul", { class: "plain" },
          line(true, `${c.os_version || osName(c.os)}, ${c.arch}`),
          line(c.total_mb >= 8000, T(`内存 ${gb(c.total_mb)}，现在剩 ${gb(c.free_mb)}`, `${gb(c.total_mb)} memory, ${gb(c.free_mb)} free now`)),
          line(true, T(`处理器 ${c.cpus} 核`, `${c.cpus} processor cores`)),
          line(c.disk_free_mb > 10240, T(`硬盘剩 ${gb(c.disk_free_mb)}`, `${gb(c.disk_free_mb)} of disk space left`)),
          line(tools.length > 0, T("编译工具：", "Build tools: ") + (list(tools) || T("没找到", "none found"))),
          c.os === "windows" && !tools.includes("msbuild") && line(false, T("没找到 MSBuild。旧版 .NET Framework 项目需要 Visual Studio 或 Build Tools。", "MSBuild was not found. Old .NET Framework projects need Visual Studio or its Build Tools.")),
          !v && line(false, T("没找到 VMware", "VMware was not found")),
          v && line(v.ready, `${v.product} ${v.version}` + (v.ready ? T(`，找到 ${c.vms.length} 个虚拟机`, `, ${c.vms.length} VMs found`) : "")),
          v && !v.ready && el("li", { class: "red" }, T("VMware 说：", "VMware says: ") + v.problem))),
      el("div", { class: "card" },
        el("h3", {}, T("它可以做什么", "What it may do")),
        dim(T("没勾的都不会派给它。", "Whatever is not ticked is never sent to it.")),
        S.host_id && dim(T("这台是管理装置。在这里跑的编译和测试，程式里若有坏东西，就能拿到你的核准权。能让别台跑，就别勾。", "This is an owner device. A bad program in a build or test that runs here could approve things as you. Leave these off if another computer can do it.")),
        box("build", T("编译", "Builds")), box("test", T("测试", "Tests")),
        box("vmtest", T("在 VMware 里测试", "Tests in VMware"), !v ? T("没有 VMware", "no VMware") : !tests.length ? T("先在下面标记测试虚拟机", "mark a test VM below first") : ""),
        box("develop", T("开 Claude Code 改代码", "Claude Code sessions that edit code"), tools.includes("claude") ? "" : T("没有装 Claude Code", "Claude Code is not installed")),
        el("div", { class: "row" }, T("总内存最多用到", "Total memory in use, at most"), num("memory_percent"), "%"),
        el("div", { class: "row" }, T("处理器最多用到", "Processor in use, at most"), num("cpu_percent"), "%"),
        dim(T("包含系统、其他程式和开着的虚拟机。会超过的工作就排队或换一台。", "Counts the system, other programs and VMs that are on. A job that would pass it waits or goes elsewhere.")))),
    v && el("div", { class: "card" },
      el("h3", {}, T("虚拟机", "Virtual machines")),
      tests.map((t) => el("div", { class: "vm" }, el("div", { class: "row" }, el("b", {}, t.name), dim(T(`测试用，快照：${t.snapshot}`, `for testing, snapshot: ${t.snapshot}`)), careful(T("取消标记", "Unmark"), "", () => ask("vm_remove", { name: t.name }))))),
      (S.vm_files || []).filter(([, f]) => !marked.has(f)).map(vmForm),
      !(S.vm_files || []).length && dim(T("没有找到虚拟机。", "No virtual machines were found."))),
    el("div", { class: "card" },
      el("h3", {}, T("接上 AI", "Connect your AI")),
      el("div", { class: "row" },
        button(T("接上 Claude 桌面版", "Connect Claude Desktop"), () => ask("connect_claude_desktop").then((r) => T(`Claude 桌面版会问你要不要安装，按“安装”。没有跳出来的话，把这个文件拖进 Claude 的窗口：${r.path}`, `Claude Desktop will ask whether to install it; press Install. If nothing opens, drag this file into Claude’s window: ${r.path}`)), "main"),
        button(T("接上 Claude Code", "Connect Claude Code"), () => ask("connect_claude_code").then(() => T("已接上。重新打开 Claude Code 就能用。", "Connected. Open Claude Code again to use it."))))),
    el("div", { class: "card" },
      el("h3", {}, T("其他", "Other")),
      (() => {
        const i = el("input", { type: "checkbox", checked: S.autostart });
        i.addEventListener("change", async () => { try { await ask("autostart", { on: i.checked }); } catch (e) { say(e.message, true); } refresh(true); });
        return el("label", { class: "check" }, i, T("开机登录后自动执行", "Start when you sign in to this computer"));
      })(),
      updateSetting(),
      (() => {
        const i = el("input", { type: "text", value: S.relay, placeholder: T("留空：用公用中转点（适合试用）", "Empty: free public relays (for trying out)") });
        return el("label", {}, T("中转点地址（两边网络连不通时用；自己架的填这里）", "Relay address (used when the two networks cannot connect directly; enter your own here)"), el("div", { class: "row" }, i, button(T("保存", "Save"), () => ask("settings", { relay: i.value }))));
      })(),
      el("div", { class: "row" }, careful(T("退出 masterbrain", "Quit masterbrain"), T("这台电脑上的工作会停止。", "Work on this computer will stop."), () => ask("quit")), !S.is_host && careful(T("离开这个主机", "Leave this host"), "", () => ask("leave")))),
  ];
}

function projects() {
  if (S.role === "new") return null;
  const path = el("input", { type: "text", placeholder: T("例如 D:\\code\\erp", "for example D:\\code\\erp") });
  const box = el("div");
  const add = button(T("看看这个文件夹", "Look at this folder"), async () => {
    const r = await ask("project_look", { path: path.value });
    const text = el("textarea", { value: r.text, rows: 18, spellcheck: false });
    $("projects").dataset.busy = "1";
    const close = () => { delete $("projects").dataset.busy; shown.projects = ""; };
    const no = el("button", { type: "button" }, T("取消", "Cancel"));
    no.addEventListener("click", () => { close(); refresh(true); });
    const at = path.value;
    box.replaceChildren(
      p(r.exists ? T("已经有设置：", "It already has settings:") : T("会在文件夹里建立 masterbrain.toml，先看看对不对：", "This will be saved in the folder as masterbrain.toml. Check it first:")),
      text,
      !r.git && el("div", { class: "amber" }, T("这个文件夹不是 git 项目，所以能编译和测试，但不能开分支和合并。", "This folder is not a git project, so it can be built and tested but not branched or merged.")),
      el("div", { class: "row" }, button(T("加入", "Add"), async () => {
        const v = await ask("project_add", { path: at, text: text.value });
        close();
        return T(`已加入 ${v.project}`, `Added ${v.project}`);
      }, "main"), no));
  });
  return [
    el("h2", {}, T("这台电脑上的项目", "Projects on this computer")),
    ...Object.entries(S.projects).map(([name, dir]) => el("div", { class: "card row" }, el("b", {}, name), dim(dir), el("span", { class: "grow" }),
      button(T("编译和测试", "Build and test"), () => ask("run", { target: name }).then(sent)),
      careful(T("移除", "Remove"), T("只从清单移除，不会删文件。", "Only takes it off the list; no files are deleted."), () => ask("project_remove", { name })))),
    el("div", { class: "card" }, el("label", {}, T("加入项目：贴上文件夹的完整路径", "Add a project: paste the folder’s full path"), path), add, box),
  ];
}

function devices() {
  if (!S.devices) return null;
  const left = code ? code.expires - Date.now() / 1000 : 0;
  if (left <= 0) code = null;
  return [
    el("h2", {}, T("配对过的装置", "Paired devices")),
    ...S.devices.map((d) => {
      const isHost = d.id === S.host_id;
      const others = S.devices.some((o) => o.owner && o.id !== d.id);
      const set = (owner, submit) => ask("device", { id: d.id, owner, submit });
      return el("div", { class: "card" }, el("div", { class: "row" },
        el("b", {}, d.name), dim(`${osName(d.os)} · ${d.id.slice(0, 10)}`), d.owner && el("span", { class: "badge blue" }, T("管理装置", "Owner")), isHost && el("span", { class: "badge" }, T("主机", "Host")),
        !d.owner && dim(d.submit ? T("能派工作", "may send work") : d.work ? T("只干活", "only works") : T("只传话", "only passes things on")), el("span", { class: "grow" }),
        d.owner
          ? others && careful(isHost ? T("让主机不能核准", "Take approving from the host") : T("改为一般电脑", "Make it a plain computer"),
              isHost ? T("之后主机只传话和分配，自己不干活、也不派工作。其他管理装置全部遗失的话，要重新设定。", "The host then only passes things on: it does no work and sends none. If all other owner devices are lost, you have to set up again.") : T("它就不能再核准。", "It can no longer approve."), () => set(false, false))
          : careful(T("设为管理装置", "Make it an owner device"), T("它就能核准任何任务。", "It can then approve anything."), () => set(true, true)),
        !d.owner && !isHost && button(d.submit ? T("改为只干活", "Let it only do work") : T("让它也能派工作", "Let it send work too"), () => set(false, !d.submit)),
        !isHost && (!d.owner || others) && careful(T("移除", "Remove"), T("会马上断线，它上面的工作会中断。", "It is cut off at once and its jobs are interrupted."), () => ask("remove_device", { id: d.id }))),
        isHost && d.owner && others && dim(T("主机整天开着，不常有人看着。拿掉它的核准权，就算它被入侵，也不能叫其他电脑执行没核准过的东西。", "The host is on all day with nobody watching. Without the right to approve, it cannot make the others run anything new even if someone breaks into it.")));
    }),
    el("div", { class: "card" },
      button(T("加一台电脑", "Add a computer"), async () => { code = await ask("pair_open"); }, "main"),
      code && el("div", {},
        p(T("在新电脑打开 masterbrain，选“加入主机”，贴上这串配对码。10 分钟内有效，只能用一次。请在这一页等它出现。", "Open masterbrain on the new computer, choose “Join a host” and paste this code. It works once, for 10 minutes. Wait for it on this page.")),
        el("pre", { class: "code" }, code.code),
        button(T("复制", "Copy"), () => navigator.clipboard.writeText(code.code).then(() => T("已复制", "Copied"))))),
  ];
}

function behind() {
  if (!S.devices || !S.behind?.length) return null;
  return el("div", { class: "card amber" }, T(`还没收到最新名单：${list(S.behind)}。在它们连上之前，刚移除的电脑和刚收回的核准在那里还算数。`, `Have not received the latest list yet: ${list(S.behind)}. Until they connect, a computer just removed or an approval just taken back still counts there.`));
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
  if (!newer(to, v) && v) return u.state === "trying" ? row("blue", T("装好了，正在确认能连线", "In place; making sure that it connects")) : row("green", T("✓ 已是新版", "✓ On the new version"));
  if (v && newer("0.4.0", v)) return row("amber", T("版本太旧，这次要手动装一次", "Too old for this; install it by hand this once"));
  if (!m.online) return row("dim", T("离线，连上后会自己更新", "Offline; it will update once it connects"));
  if (u.state === "failed" && (!u.to || u.to === to)) return row("red", u.error || T("没有成功", "Did not work"));
  const said = new Map(Object.entries({
    off: ["amber", T("这台关掉了更新，要在它自己的页面打开", "Updates are turned off there; turn them on on its own page")],
    no_keys: ["amber", T("这台装的是不能自动更新的版本，要手动装一次", "The build on it cannot update itself; install it by hand this once")],
    loading: ["blue", T(`正在下载 ${u.percent}%`, `Downloading, ${u.percent}%`)],
    jobs: ["blue", T("等手上的工作做完", "Waiting for its work to finish")],
    others: ["dim", T("准备好了，等其他电脑先换", "Ready; the others go first")],
    installing: ["blue", T("正在换成新版", "Changing over")],
  })).get(u.state);
  return row(...(said || ["dim", T("还没开始", "Not started yet")]));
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
    if (u.mine?.state && u.mine.to) out.push(el("div", { class: "card" }, T(`这台电脑正在更新到 ${u.mine.to}`, `This computer is going to ${u.mine.to}`), u.mine.error && el("div", { class: "red" }, u.mine.error)));
    return out;
  }
  const next = u.offer && old(u.offer.version).length && (!going || newer(u.offer.version, going.version)) ? u.offer : null;
  if (next && later() !== next.version) {
    out.push(el("div", { class: "card ask" },
      el("h3", {}, T(`有新版 ${next.version}，${old(next.version).length} 台电脑要更新`, `Version ${next.version} is out; ${old(next.version).length} computers to update`)),
      lines(zh ? next.zh : next.en),
      dim(T("每台会自己下载、检查发布者的签名，等手上的工作做完再换。换了不能用，会自动换回旧版。", "Each computer downloads it, checks the publisher’s signature, and changes over once its work is done. If the new version does not work there, it goes back by itself.")),
      el("div", { class: "row" },
        button(T("全部更新", "Update all"), () => ask("update_all", { version: next.version }), "main"),
        button(T("先不要", "Not now"), () => { localStorage.setItem("not-now", next.version); shown.updates = ""; }))));
  }
  if (going) {
    const failed = old(going.version).some((m) => m.online && m.resources.update?.state === "failed");
    out.push(el("div", { class: "card" },
      el("h3", {}, T(`更新到 ${going.version}`, `Going to ${going.version}`)),
      el("ul", { class: "plain" }, all.filter((m) => m.last_seen).map((m) => updateLine(m, going.version))),
      old(going.version).some((m) => m.id === S.me) && dim(T("这台最后才换。换的时候这个页面会断线，再打开 masterbrain 就行。", "This one goes last. The page then loses its connection; just open masterbrain again.")),
      el("div", { class: "row" },
        failed && u.offer?.version === going.version && button(T("再试一次", "Try again"), () => ask("update_all", { version: going.version }), "main"),
        careful(T("停止更新", "Stop updating"), T("已经换好的不会换回来。", "Those that are done stay on the new version."), () => ask("update_stop")))));
  }
  return out;
}

/** For whoever publishes: a version is on the page, and only their key can release it. */
function toSign() {
  const d = S.devices && S.updates?.draft;
  if (!d) return null;
  const key = el("input", { type: "password", autocomplete: "off", placeholder: "MBKEY-…" });
  return el("div", { class: "card ask" },
    el("h3", {}, T(`${d.version} 已经在下载页，等你签名`, `${d.version} is on the download page and waits for your signature`)),
    lines(zh ? d.zh : d.en),
    p(T("内容核对码：", "Number of its content: "), el("b", {}, d.number)),
    el("div", { class: "amber" }, T("只有你自己刚发布的版本才签。不是你放上去的，就不要签，先检查你的 GitHub 帐号。", "Sign only a version that you have just published yourself. If you did not put it there, do not sign it, and look at your GitHub account first.")),
    el("label", {}, T("贴上你的发布钥匙（用完就忘，不会存下来）", "Paste your publishing key (used once and not kept)"), key),
    button(T("签名", "Sign"), async () => {
      const k = key.value;
      key.value = "";
      const r = await ask("publisher_sign", { key: k, number: d.number });
      return T(`已签名，现在可以按“全部更新”。要让别人也能更新，把这个文件加到下载页：${r.file}`, `Signed; you can now press “Update all”. To let other people update too, add this file to the download page: ${r.file}`);
    }, "main"));
}

/** New keys on show. Kept here only. */
let made = null;

function publisher() {
  const u = S.updates;
  if (!u) return null;
  const copy = (text) => button(T("复制", "Copy"), () => navigator.clipboard.writeText(text).then(() => T("已复制", "Copied")));
  const plain = (s) => s.toUpperCase().replace(/[^A-Z0-9]/g, "");
  const body = [];
  if (made && !made.kept) {
    const back = ["main", "spare"].map(() => el("input", { type: "password", autocomplete: "off" }));
    body.push(
      p(T("这两把钥匙只显示这一次，masterbrain 不会存。有它的人就能以你的名义发布新版，所以不要给任何人，也不要给 Claude。", "These two keys are shown only this once and masterbrain does not keep them. Whoever has one can publish in your name, so give them to nobody, and not to Claude either.")),
      el("h3", {}, T("1. 平常用的", "1. For every day")), el("div", { class: "code" }, made.main), copy(made.main), dim(T("存进你的密码管理器。每次发布新版时要贴一次。", "Put it in your password manager. You paste it once for each new version.")),
      el("h3", {}, T("2. 备用的", "2. The spare one")), el("div", { class: "code" }, made.spare), copy(made.spare), dim(T("放在别的地方，例如印出来收好。第一把不见或被偷，就用它换新的，不用每台电脑重装。", "Keep it somewhere else, for example on paper. If the first is lost or stolen, this one replaces it without a visit to every computer.")),
      el("label", {}, T("从你存的地方贴回来，确认两把都存好了：平常用的", "Paste them back from where you put them, to be sure: the everyday one"), back[0]), el("label", {}, T("备用的", "The spare one"), back[1]),
      el("div", { class: "row" },
        button(T("都存好了", "Both are safe"), () => {
          if (plain(back[0].value) !== plain(made.main) || plain(back[1].value) !== plain(made.spare)) throw new Error(T("和上面的不一样，请再贴一次", "They are not the same as above; paste them again"));
          made = { kept: true, public: made.public };
        }, "main"),
        button(T("不要了", "Discard"), () => { made = null; })));
  } else if (made) {
    body.push(p(T("最后一步：把这两行交给写程式的人（或 Claude），放进 release-keys.txt。这是公开的那一半，不是密码。", "Last step: hand these two lines to whoever writes the program (or Claude) for release-keys.txt. They are the public halves and not secret.")),
      el("pre", { class: "code" }, made.public), el("div", { class: "row" }, copy(made.public), button(T("好了", "Done"), () => { made = null; })));
  } else {
    const on = el("input", { type: "checkbox", checked: u.publisher });
    on.addEventListener("change", async () => { try { await ask("publisher", { on: on.checked }); if (on.checked) await ask("update_look"); } catch (e) { say(e.message, true); } refresh(true); });
    body.push(p(T("只有发布 masterbrain 新版的人才需要。平常使用不用管。", "Only for the person who publishes new versions of masterbrain. Everyone else can ignore it.")),
      el("label", { class: "check" }, on, T("下载页有还没签名的新版时，在这台告诉我", "Tell me here when a version on the download page still has to be signed")),
      dim(u.can ? T("这个版本已经有发布钥匙。做新的钥匙，要用旧的签一个新版才会生效。", "This build has publishing keys already. New ones only count after a version signed with the old ones brings them.") : T("这个版本还没有发布钥匙，所以不能自动更新。", "This build has no publishing keys yet, so it cannot update itself.")),
      button(T("做两把发布钥匙", "Make two publishing keys"), async () => { made = await ask("publisher_keys"); }));
  }
  const box = el("details", { class: "card" }, el("summary", {}, T("我是发布 masterbrain 的人", "I publish masterbrain")), ...body);
  box.open = !!made || $("publisher").querySelector("details")?.open || false;
  return box;
}

/** On the page's own card: whether to take new versions, and what looking for them gives away. */
function updateSetting() {
  const u = S.updates;
  if (!u.can) return dim(T(`版本 ${S.version}。这个试用版不会自动更新。`, `Version ${S.version}. This trial build does not update itself.`));
  const i = el("input", { type: "checkbox", checked: u.on });
  i.addEventListener("change", async () => { try { await ask("settings", { updates: i.checked }); } catch (e) { say(e.message, true); } refresh(true); });
  return [
    el("label", { class: "check" }, i, T("我在管理装置上同意新版后，让这台自动换", "Change to a new version here once I agree to it on an owner device")),
    S.devices && el("div", { class: "row" }, dim(T(`版本 ${S.version}`, `Version ${S.version}`) + (u.looked ? T(`，${ago(Date.now() / 1000 - u.looked)}前查过`, `, looked ${ago(Date.now() / 1000 - u.looked)} ago`) : "")), button(T("现在查有没有新版", "Look for a new version now"), async () => {
      await ask("update_look");
      localStorage.removeItem("not-now");
      const { updates: n } = await ask("state");
      return n.offer && newer(n.offer.version, S.version) ? T(`有新版 ${n.offer.version}`, `Version ${n.offer.version} is out`) : T("没有新版", "Nothing new");
    })),
    u.look_error && el("div", { class: "amber small" }, u.look_error),
    S.devices && dim(T("查新版只是向 GitHub 的下载页要一个每个人都一样的文件，不会送出电脑名称、编号或项目。GitHub 看得到你的网络地址，和开网页时一样。", "Looking only asks GitHub’s download page for a file that is the same for everyone. No computer names, numbers or projects are sent. GitHub sees your network address, as when you open a web page.")),
  ];
}

// ---- Loop ----

function draw() {
  zh = S.chinese;
  document.documentElement.lang = zh ? "zh-Hans" : "en";
  $("who").textContent = S.role === "new" ? "" : `${S.name} (${S.is_host ? T("主机", "host") : S.overview?.host_name ? T("主机是 ", "host: ") + S.overview.host_name : T("连线中", "connecting")})`;
  part("top", 1, () => button(zh ? "English" : "中文", () => ask("settings", { lang: zh ? "en" : "zh" })));
  const tick = Math.floor(Date.now() / 5000), o = S.overview;
  part("notice", [S.trouble, S.host?.connected, S.host?.error, o?.stopped, S.host?.connected ? 0 : tick], notice);
  part("tosign", [!!S.devices, S.updates?.draft], toSign);
  part("updates", [S.updates?.offer, S.updates?.wanted, S.updates?.mine, S.role, !!S.devices, later(), o?.machines.map((m) => [m.id, m.online, m.resources.version, m.resources.update])], updates);
  part("publisher", [S.updates?.can, S.updates?.publisher, made], publisher);
  part("setup", [S.role, S.name, !!S.joining?.phone], setup);
  part("joining", S.joining?.phone, joining);
  part("last", [S.devices?.find((d) => d.id === S.host_id)?.owner, S.is_host], last);
  part("phone", [S.phone, wizard, S.reachable, S.autostart, S.devices?.map((d) => [d.id, d.owner])], phone);
  part("pending", S.pending, pending);
  part("approvals", S.approvals, approvals);
  part("approved", (S.approvals || []).filter((a) => a.approved), approved);
  const going = o?.jobs.some((j) => j.state === "running" || j.state === "kept");
  part("tasks", [o?.works, o?.jobs, o?.owner, o?.stopped, S.tasks_here, [...openTasks], Object.keys(logs), going ? tick : Math.floor(tick / 12)], tasks);
  part("machines", [o?.machines.map((m) => [m.name, m.online, m.available_mb >> 7, m.resources.free_mb >> 7, Math.round(m.resources.cpu_busy * 20), m.resources.grants, m.resources.vms, m.jobs_mb]), Math.floor(tick / 12)], machines);
  const c = S.check;
  part("here", [S.role, S.host_id, c && [c.tools, c.vmware, c.vms, c.free_mb >> 9, c.disk_free_mb >> 10, c.total_mb], S.grants, S.test_vms, S.vm_files, S.autostart, S.relay, S.updates && [S.updates.can, S.updates.on, S.updates.looked, S.updates.look_error]], here);
  part("projects", [S.role, S.projects], projects);
  part("devices", [S.devices, S.host_id, code?.code], devices);
  // On its own, so that it does not redraw a question that is being answered.
  part("behind", S.behind, behind);
}

let loading = false;
async function refresh(force) {
  if (loading && !force) return;
  loading = true;
  try {
    S = await ask("state");
    draw();
    if ($("message").dataset.gone) {
      delete $("message").dataset.gone;
      say("");
    }
  } catch (e) {
    const leaving = ["others", "jobs", "installing"].includes(S?.updates?.mine?.state);
    say(leaving ? T("这台电脑正在换成新版。换好之后，请再打开 masterbrain。", "This computer is changing to the new version. Open masterbrain again afterwards.") : e.message, !leaving);
    $("message").dataset.gone = "1";
  }
  loading = false;
}
(ticket ? enter() : Promise.resolve()).then(() => refresh());
setInterval(refresh, 2000);
