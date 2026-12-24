// Runs the built page in the stand-in (see stage.mjs) and checks what a visitor relies on.
import { open } from "./stage.mjs";
let bad = 0;
const ok = (what, good, more = "") => { if (!good) bad++; console.log(good ? "ok  " : "FAIL", what, more); };
const all = (n, f, x = 0) => { f(n, x); for (const k of n.kids) all(k, f, x + (parseFloat(k.style.left) || 0)); };
const seek = (n, f) => { let r; all(n, k => { r ??= f(k) ? k : undefined; }); return r; };
const range = k => k.attrs.type === "range";

{ // the words, the links and the width of a small phone
  const p = await open({ w: 360, h: 640, dpr: 1 }), words = p.page.textContent.replace(/\s+/g, " ");
  await p.frame(3);
  for (const s of ["Keep the quiet.", "Every sound has an opposite.", "Let the birds in.", "All there is to it.", "3:12 am.", "Which window is yours?", "you can’t buy the Sill"]) ok("says", words.includes(s), s);
  const wide = [];
  all(p.page, (n, x) => { if (n !== p.page && !range(n) && n.style.display !== "none" && x + (parseFloat(n.style.width) || 0) > 361) wide.push(n.textContent || n.tag); });
  ok("nothing is wider than a 360 point screen", !wide.length, wide.join(" | "));
  const ids = new Set(); all(p.page, n => n.attrs.id && ids.add("#" + n.attrs.id));
  const lost = []; all(p.page, n => { if (n.tag === "a" && !ids.has(n.attrs.href)) lost.push(n.attrs.href); });
  ok("every link leads somewhere", !lost.length, lost.join(" "));
  // the slider cancels the street out
  const s = p.sections(), slide = seek(p.page, range); p.scroll = s[1]; await p.pass(60);
  slide.value = "100"; p.fire("input", { target: slide }); await p.pass(90);
  ok("sliding the wave over ends in quiet", p.find("niente")?.attrs["aria-hidden"] === "false");
  // sound: on, clean, off
  p.scroll = s[3]; await p.pass(20);
  p.fire("click", { target: p.find("Listen") }); await p.pass(120);
  let peak = 0, whole = true; for (const d of p.sounds) for (const c of d) for (const v of c) { if (!(Math.abs(v) <= 1)) whole = false; peak = Math.max(peak, Math.abs(v)); }
  ok("Listen makes a clean sound", whole && peak > 0.05, peak.toFixed(2));
  p.fire("click", { target: p.find("Stop") }); await p.pass(150); const n = p.sounds.length; await p.pass(60);
  ok("Stop ends it", p.sounds.length === n);
  // the graphics chip goes away: still pictures take over
  p.scroll = 0; p.lose(); await p.frame(20);
  ok("after losing its graphics the page draws a still", !!seek(p.page, n => n.tag === "canvas" && n.flat));
  ok("no errors", !p.errors.length, p.errors[0]);
}
{ // reduced motion: once settled, nothing moves
  const p = await open({ calm: true, dpr: 1 }); await p.frame(90);
  const q = p.dev.queue, go = q.submit; let n = 0; q.submit = a => { n++; return go.call(q, a); }; await p.frame(60);
  ok("reduced motion draws nothing while idle", n === 0, n);
}
{ // no WebGPU at all
  const p = await open({ gpu: false, dpr: 1 }); await p.frame(170);
  ok("without WebGPU the hero is a finished still", !!seek(p.page, n => n.tag === "canvas" && n.flat));
  ok("and its words are there", p.page.textContent.includes("Open the window.") && !p.errors.length, p.errors[0]);
}
console.log(bad ? bad + " failed" : "all passed");
process.exit(bad ? 1 : 0);
