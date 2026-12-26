// Sets a host up with "a phone" and adds a laptop, by pressing the buttons on the
// real pages in Chrome. Both run on this Mac, but find each other as they would
// from two places: by the host's key, over the public lookup and relays.
// node page.mjs <masterbrain> <read, compiled from read.swift, or -> <folder for pictures>
// With "-" the pictures are not read, and what they show is taken from the page.
import { execFileSync } from "node:child_process";
import { createHmac } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { machine, picturesTo, play, until } from "./chrome.mjs";

const [, read, pictures] = process.argv.slice(2);
picturesTo(pictures);
await play(async () => {
  const host = await machine("host");
  await host.page.press("設為主機");
  await host.page.sees("用手機設定，回家再加筆電");
  await host.page.press("開始");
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
  await host.page.sees("數字不對");
  const used = app();
  await host.page.type("#phone input.digits", used);
  await host.page.press("下一步");
  await until("the 8 lines", () => host.page.js("return !!document.querySelector('.lines')"));
  await host.page.sees("從別的網路連得到這台主機", 60);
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
  await host.page.sees("入口開著，等你的筆電加入");
  await host.page.picture("3-waiting", "#phone");

  const laptop = await machine("laptop");
  await until("the page", () => laptop.page.js("const d = document.querySelector('#setup details'); if (d) d.open = true; return !!d;"));
  await laptop.page.type("#setup textarea", lines.join("\n"));
  await laptop.page.press("加入");
  await laptop.page.sees("連上主機", 60);
  await laptop.page.picture("4-digits", "#joining");
  await laptop.page.type("#joining input.digits", "000000");
  await laptop.page.js("document.querySelector('#joining button').click()");
  await laptop.page.sees("還能試 9 次");
  // The digits that were typed at the host do not count again.
  const next = await until("the next digits", () => app() !== used && app(), 40);
  await laptop.page.type("#joining input.digits", next);
  await laptop.page.js("document.querySelector('#joining button').click()");
  await laptop.page.sees("還有一步：讓主機不能核准", 60);
  await laptop.page.picture("5-last", "#last");
  await host.page.sees("已經加入");
  const { phone } = await host.ask("state");
  if (phone.open || phone.past.why !== "used") throw new Error("the way in is still open");

  await laptop.page.press("讓主機不能核准");
  await until("the host to stop deciding", async () => (await laptop.ask("state")).devices.find((d) => d.owner === false));
  await until("the card to go", () => laptop.page.js("return !document.querySelector('#last').childNodes.length"));
  if (!(await host.ask("phone_start")).error) throw new Error("the host could open it again");
  // Kept by both, and by nothing that can be read afterwards.
  const kept = ["phone.json", "audit.log", "masterbrain.log"].map((f) => { try { return readFileSync(join(host.home, f), "utf8"); } catch { return ""; } }).join();
  if (kept.includes(link.searchParams.get("secret")) || digits(kept).includes(digits(shown).slice(-16))) throw new Error("a secret was written down");
  console.log("The whole way worked: QR code, digits, picture, laptop, control computer, closed again.");
});
