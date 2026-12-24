// Runs the built page in the stand-in (see stage.mjs) and checks what a visitor relies on.
import { open } from "./stage.mjs";
let bad = 0;
const ok = (what, good, more = "") => { if (!good) bad++; console.log(good ? "ok  " : "FAIL", what, more); };
const all = (n, f, x = 0) => { f(n, x); for (const k of n.kids) all(k, f, x + (parseFloat(k.style.left) || 0)); };
const seek = (n, f) => { let r; all(n, k => { r ??= f(k) ? k : undefined; }); return r; };
const where = el => { const m = el.style.transform.match(/translate3d\(([-\d.]+)px,\s*([-\d.]+)px/); return [+m[1], +m[2]]; };
const HERO = "A drop of glass over greetings in many languages. Drag it, or move it with the arrow keys: every one of them reads hello.";
const drag = async (p, el, to, top = 0) => {
  let [x, y] = where(el); y += top - p.scroll; el.setPointerCapture = () => {};
  p.fire("pointerdown", { target: el, clientX: x, clientY: y });
  for (let i = 1; i <= 12; i++) { p.fire("pointermove", { target: el, clientX: x + (to[0] - x) * i / 12, clientY: y + (to[1] - y) * i / 12 }); await p.pass(2); }
  await p.pass(50); const at = where(el); p.fire("pointerup", { target: el }); return at;
};

{ // the words, the links and the width of a small phone
  const p = await open({ w: 360, h: 640, dpr: 1 }), words = p.page.textContent.replace(/\s+/g, " ");
  await p.pass(30);
  for (const s of ["See through any language.", "Meaning, not words.", "Lay it on anything.", "Between two people.", "Now you’re talking.", "Pane isn’t a real company."]) ok("says", words.includes(s), s);
  const wide = [];
  all(p.page, (n, x) => { if (n !== p.page && n.tag === "canvas" && x + (parseFloat(n.style.width) || 0) > 361) wide.push(n.tag); });
  ok("no picture is wider than a 360 point screen", !wide.length, wide.join(" | "));
  const ids = new Set(); all(p.page, n => n.attrs.id && ids.add("#" + n.attrs.id));
  const lost = []; all(p.page, n => { if (n.tag === "a" && !ids.has(n.attrs.href)) lost.push(n.attrs.href); });
  ok("every link leads somewhere", !lost.length, lost.join(" "));
  const s = p.sections(), hero = p.find(HERO);
  const [x, y] = await drag(p, hero, [90, 200]);
  ok("the drop follows a hand", Math.abs(x - 90) < 14 && Math.abs(y - 200) < 14, x + " " + y);
  // the keys move it too, and the page does not scroll for that
  let kept = 0; p.fire("focusin", { target: hero }); await p.pass(150); const was = where(hero)[0];
  for (let i = 0; i < 4; i++) { p.fire("keydown", { target: hero, key: "ArrowRight", preventDefault: () => kept++ }); await p.pass(3); } await p.pass(40);
  ok("arrow keys move it", where(hero)[0] > was + 60 && kept === 4, where(hero)[0] - was);
  p.fire("focusout", { target: hero });
  // the tabs change what lies under the pane
  p.scroll = s[2]; await p.pass(20); p.fire("click", { target: p.find("Train") }); await p.pass(20);
  ok("Train shows a platform", p.page.textContent.includes("Zug fällt aus") && p.page.textContent.includes("This train is cancelled") && p.find("Train").attrs["aria-pressed"] === "true");
  // two drops become one
  p.scroll = s[3]; await p.pass(10);
  const you = p.find("You, a drop of metal. Drag it to the other one, or move it with the arrow keys."), other = p.find("Someone else, a drop of metal. Drag it to the first one, or move it with the arrow keys.");
  const [ox, oy] = where(other); await drag(p, you, [ox, oy + s[3] - p.scroll], s[3]); await p.pass(120);
  ok("pushed together, they talk", +p.find("Now you’re\ntalking.")?.style.opacity > 0.9 || /1/.test(seek(p.page, n => n.textContent.startsWith("Now you’re") && !n.kids.length)?.style.opacity ?? ""));
  // the graphics chip goes away: flat colour takes over
  p.scroll = 0; p.lose(); await p.frame(20);
  ok("after losing its graphics the drop is a flat one", hero.style["background-color"] === "#ccff29" && hero.textContent === "hello");
  ok("no errors", !p.errors.length, p.errors[0]);
}
{ // reduced motion: once settled, nothing moves
  const p = await open({ calm: true, dpr: 1 }); await p.pass(230);
  const q = p.dev.queue, go = q.submit; let n = 0; q.submit = a => { n++; return go.call(q, a); }; await p.frame(60);
  ok("reduced motion draws nothing while idle", n === 0, n);
}
{ // no WebGPU at all
  const p = await open({ gpu: false, dpr: 1 }); await p.frame(60);
  ok("without WebGPU every saying is there with its meaning", p.page.textContent.includes("In bocca al lupo") && p.page.textContent.includes("Good luck.") && !p.errors.length, p.errors[0]);
}
console.log(bad ? bad + " failed" : "all passed");
process.exit(bad ? 1 : 0);
