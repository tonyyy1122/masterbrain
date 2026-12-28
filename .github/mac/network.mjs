// The tests let several masterbrains on this Mac talk over its address on the local
// network. macOS keeps programs from that until the person allows it, and then
// nearly every test fails, slowly. So this is looked at first.
import { createSocket } from "node:dgram";
import { networkInterfaces } from "node:os";

const at = Object.entries(networkInterfaces()).flatMap(([name, all]) => all.filter((a) => a.family === "IPv4" && !a.internal).map((a) => [name, a.address]));
if (!at.length) {
  console.error("This Mac is on no network.");
  process.exit(1);
}

/** Sends one packet from this Mac to itself. */
const reaches = (address) =>
  new Promise((done) => {
    const [here, there] = [createSocket("udp4"), createSocket("udp4")];
    const end = (said) => {
      clearTimeout(late);
      for (const s of [here, there]) try { s.close(); } catch {}
      done(said);
    };
    const late = setTimeout(() => end("nothing arrives"), 2000);
    for (const s of [here, there]) s.on("error", (e) => end(e.code));
    here.on("message", () => end(""));
    here.bind(0, "0.0.0.0", () => there.send("x", here.address().port, address, (e) => e && end(e.code)));
  });

// Long enough for someone to press Allow.
let bad = [];
for (const end = Date.now() + 90_000; ; await new Promise((r) => setTimeout(r, 3000))) {
  const now = [];
  for (const [name, address] of at) {
    const said = await reaches(address);
    if (said) now.push(`${name}: ${said}`);
  }
  if (now.join() !== bad.join() || !now.length) console.log(now.length ? `blocked: ${now.join(", ")}` : `the local network works (${at.map(([n]) => n).join(", ")})`);
  bad = now;
  // A tunnel may have reasons of its own; one way that works is enough.
  if (bad.length < at.length) process.exit(0);
  if (Date.now() > end) break;
}
console.error("Programs that masterbrain starts may not use the local network here. On this Mac: System Settings, Privacy & Security, Local Network, turn on masterbrain. Then run this again.");
process.exit(1);
