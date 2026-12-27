// Pairs three computers by pressing the buttons on the real pages in Chrome: one
// that finds the host on the same network, and one that is told nine digits, as
// from another network. Then looks at the disks and picks a project's folder.
// node pair.mjs <masterbrain> <folder for pictures> [near]
// With "near", the part over the public relays is left out.
import { mkdirSync, mkdtempSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { machine, picturesTo, play, sleep, until } from "./chrome.mjs";

const [, pictures, only] = process.argv.slice(2);
picturesTo(pictures);

/** Compares the number on both pages and lets the new one in. */
async function agree(owner, fresh, name, control) {
  await owner.page.sees(`${name}（`, 60);
  await fresh.page.sees("上有這個數字嗎？", 60);
  const number = await fresh.page.js("return document.querySelector('#joining .number').textContent");
  const offered = await owner.page.js("return [...document.querySelectorAll('#pending .pick')].map((b) => b.textContent)");
  if (offered.length !== 3 || offered.filter((n) => n === number).length !== 1) throw new Error(`${number} is not one of ${offered}`);
  await fresh.page.picture(`${name}-number`, "#joining");
  await owner.page.picture(`${name}-pick`, "#pending");
  await fresh.page.press("有，一樣");
  await fresh.page.sees("選這個數字");
  if (control) await owner.page.js("document.querySelector('#pending input[value=control]').click()");
  await owner.page.press(number);
  await fresh.page.sees("在指揮電腦上選就好", 60);
}

await play(async () => {
  const host = await machine("host");
  const laptop = await machine("laptop");
  await laptop.page.sees("正在同一個網路裡找");
  await laptop.page.picture("1-new", "#setup");
  await host.page.type("#setup .card:last-child input[type=text]", "HOME-PC");
  await host.page.press("設為主機");
  await host.page.sees("接著，加上你的其他電腦");
  await sleep(1500);
  if ((await laptop.page.text()).includes("HOME-PC")) throw new Error("seen before anyone pressed the button");
  await host.page.press("加一台電腦");
  await host.page.sees("等新電腦加入");
  if (!only) await until("the nine digits", () => host.page.js("return !!document.querySelector('#adding .number')"), 60);
  await host.page.picture("2-waiting", "#adding");
  await laptop.page.type("#join-name", "LAPTOP");
  await laptop.page.js("document.activeElement.blur()");
  await until("HOME-PC on the laptop", () => laptop.page.js("return document.querySelector('#near .found.row b')?.textContent === 'HOME-PC'"), 20);
  await laptop.page.picture("3-found", "#setup");
  await laptop.page.press("加入");
  await agree(host, laptop, "LAPTOP", true);
  const { devices } = await laptop.ask("state");
  if (devices?.length !== 2 || !devices.every((d) => d.owner)) throw new Error("the laptop is no control computer");
  console.log("Found on the same network, and in with one number to compare.");

  // The laptop says what the host may do, on its own page.
  const set = (what) => laptop.page.js(`const d = document.querySelector("#set"); ${what}`);
  await laptop.page.press("電腦群");
  // This computer comes first, and the host is chosen from the list.
  await until("the host in the list", () => laptop.page.js("const b = [...document.querySelectorAll('.machine')]; const h = b.find((x) => x.textContent.startsWith('HOME-PC')); h?.click(); return b[0]?.textContent.startsWith('LAPTOP') && !!h;"));
  await laptop.page.sees("設定 HOME-PC");
  await set("[...d.querySelectorAll('label')].find((l) => l.textContent.startsWith('編譯')).querySelector('input').click()");
  await until("the host to go by it", async () => (await host.ask("state")).grants.build);
  await until("the laptop to hear of it", async () => { const s = await laptop.ask("state"); return !Object.keys(s.setting).length && s.overview.machines.some((m) => m.resources.grants.build); });
  await sleep(2500);
  await laptop.page.picture("3b-set-up", "#page-computers");
  await host.page.press("設定");
  await host.page.sees("上次是 LAPTOP");
  await host.page.picture("3c-who-set-it", "#other");
  // Approving is taken from it, and it still does work.
  await laptop.page.picture("3d-last", "#last");
  await laptop.page.press("讓主機不能核准");
  await until("the host to lose its say", async () => { const { devices } = await laptop.ask("state"); const h = devices.find((d) => d.name === "HOME-PC"); return !h.owner && !h.submit && h.work; });
  await laptop.page.sees("不讓它做工作");
  console.log("Set up from the laptop, and working without a say.");

  // Nothing is said any more once it has been used.
  if ((await host.ask("state")).adding) throw new Error("the code is still open");

  if (!only) {
    await laptop.page.press("加一台電腦");
    const digits = await until("the nine digits", () => laptop.page.js("return document.querySelector('#adding .number')?.textContent"), 60);
    const pc = await machine("pc");
    await until("the page", () => pc.page.js("const d = document.querySelector('#setup details'); if (d) d.open = true; return !!d;"));
    await pc.page.type("#join-name", "OFFICE-PC");
    await pc.page.type("#setup textarea", digits.replaceAll(" ", ""));
    await pc.page.picture("4-digits", "#setup");
    await pc.page.js("[...document.querySelectorAll('#setup details button')].at(-1).click()");
    await agree(laptop, pc, "OFFICE-PC", false);
    if ((await laptop.ask("state")).devices.length !== 3) throw new Error("the third one is not in");
    console.log("In with nine digits, over the public lookup and relays.");
  }

  const disks = await until("the disks", async () => { const { disks } = await laptop.ask("state"); return disks?.length && disks; });
  await laptop.page.press("設定");
  await laptop.page.press("到電腦群設定");
  await until("the disks on the page", () => laptop.page.js("return !!document.querySelector('#here .disk')"));
  if (!disks.some((d) => d.work) || disks.some((d) => !(d.total_mb > 0))) throw new Error("disks: " + JSON.stringify(disks));
  console.log("Disks:", disks.map((d) => `${d.path} (${d.label}) ${d.free_mb} of ${d.total_mb} MB${d.work ? ", work" : ""}${d.no ? ", " + d.no : ""}`).join("; "));
  await laptop.page.picture("5-this-computer", "#here");
  const other = disks.findIndex((d) => !d.no && !d.home);
  if (other >= 0) {
    // On a computer with two disks: work goes on the other one from now on.
    await laptop.page.js(`document.querySelectorAll("#here .disk input")[${other}].click()`);
    await until("work to go on " + disks[other].path, async () => (await laptop.ask("state")).disks.find((d) => d.work)?.path === disks[other].path);
    const { work_dir } = await laptop.ask("state");
    if (!work_dir.startsWith(disks[other].path)) throw new Error("work goes to " + work_dir);
    console.log("Work goes to", work_dir);
    await sleep(2500);
    await laptop.page.picture("5b-other-disk", "#here .card:has(.disk)");
  }

  // A folder is picked by pressing on it, one level at a time.
  const code = join(laptop.home, "code");
  mkdirSync(join(code, "my-erp"), { recursive: true });
  mkdirSync(join(code, "photos"));
  writeFileSync(join(code, "my-erp", "MyErp.sln"), "");
  await laptop.page.press("專案");
  await laptop.page.press("選資料夾…");
  await laptop.page.sees("選一個地方開始");
  await laptop.page.picture("6-folders", "#projects");
  const { folders } = await laptop.ask("folders", { path: code });
  if (folders.map((f) => `${f.name} ${f.project}`).join() !== "my-erp true,photos false") throw new Error("folders: " + JSON.stringify(folders));
  // A folder goes straight to the host, which has to have a place for it first.
  // Neither may be in masterbrain's own folder, which is never given out.
  const place = mkdtempSync(join(tmpdir(), "files-"));
  const [inbox, erp] = [join(place, "in"), join(place, "my-erp")];
  mkdirSync(erp);
  writeFileSync(join(erp, "MyErp.sln"), "");
  writeFileSync(join(erp, ".env"), "PASSWORD=1");
  await host.ask("files_set", { share: null, inbox });
  await until("the laptop to hear of the place", async () => (await laptop.ask("state")).overview.machines.some((m) => m.name === "HOME-PC" && m.resources.files.takes));
  await laptop.page.press("檔案");
  await until("the host to be chosen", () => laptop.page.js("const s = document.querySelectorAll('#send select')[1]; const o = [...(s?.options || [])].find((o) => o.textContent.startsWith('HOME-PC')); if (!o) return false; s.value = o.value; s.dispatchEvent(new Event('change')); return true;"));
  await laptop.page.type("#send input[type=text]", join(code, "my-erp"));
  await laptop.page.press("看看要傳什麼");
  await laptop.page.sees("這是 masterbrain 自己的資料夾");
  await laptop.page.type("#send input[type=text]", erp);
  await laptop.page.press("看看要傳什麼");
  await laptop.page.sees("這些不會傳");
  await laptop.page.picture("6b-what-goes", "#send");
  await laptop.page.press("傳到 HOME-PC");
  await until("the files to be there", async () => (await laptop.ask("files"))[0]?.state === "done");
  if (readdirSync(join(inbox, "my-erp")).join() !== "MyErp.sln") throw new Error("came over: " + readdirSync(join(inbox, "my-erp")));
  await laptop.page.sees("放在 HOME-PC 的");
  await laptop.page.picture("6c-sent", "#page-files");
  await host.page.press("檔案");
  await host.page.sees("別台傳來的檔案放在");
  await host.page.picture("6d-inbox", "#page-files");
  console.log("A folder went to the host, without its secrets.");

  await host.page.press("電腦群");
  await host.page.picture("7-machines", "#page-computers");
  await laptop.page.press("電腦群");
  await laptop.page.picture("8-devices", "#devices");
  console.log("The whole way worked.");
});
