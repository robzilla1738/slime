// Runs the page in jsdom against a small stand-in for the preview's database.
//   npm ci && node tests/page.mjs
import { createRequire } from "node:module";
import { readFileSync, existsSync } from "node:fs";
import assert from "node:assert/strict";
const { JSDOM, VirtualConsole } = createRequire(import.meta.url)("jsdom");
const web = new URL("../web/", import.meta.url);
const wait = (ms = 15) => new Promise(r => setTimeout(r, ms));

function fakeDb(seed) {
  const docs = new Map(Object.entries(structuredClone(seed))), heard = [];
  const snap = p => ({ id: p.split("/").pop(), exists: docs.has(p), data: () => docs.get(p) });
  const list = c => ({ docs: [...docs.keys()].filter(k => k.startsWith(c + "/")).map(snap) });
  const tell = () => heard.forEach(([c, f]) => f(list(c)));
  let n = 0;
  return {
    docs,
    doc: p => ({
      get: async () => snap(p),
      set: async v => { docs.set(p, structuredClone(v)); tell(); },
      delete: async () => { docs.delete(p); tell(); },
    }),
    collection: c => ({
      onSnapshot: f => { heard.push([c, f]); setTimeout(() => f(list(c))); return () => {}; },
      add: async v => { docs.set(`${c}/auto${++n}`, structuredClone(v)); tell(); },
    }),
  };
}

let runs = 0;
async function boot({ db, me = "u1", owner = true, hash = "", keep = {}, claude = true, fetch }) {
  const errors = [], vc = new VirtualConsole();
  vc.on("jsdomError", e => { if (!/Not implemented/.test(e.message)) errors.push(e); });
  const dom = new JSDOM(readFileSync(new URL("index.html", web), "utf8").replace(/<script[\s\S]*?<\/script>/, ""), { url: "https://games.test/" + hash, pretendToBeVisual: true, virtualConsole: vc });
  const w = dom.window;
  for (const [k, v] of Object.entries(keep)) w.localStorage.setItem(k, v);
  w.scrollTo = () => {};
  w.Element.prototype.scrollIntoView = () => {};
  w.HTMLCanvasElement.prototype.getContext = () => null;
  w.matchMedia = () => ({ matches: false, addEventListener() {} });
  const files = new Map();
  if (claude) w.claude = { use: async n => n === "db" ? db : n === "user" ? { id: async () => me, isOwner: async () => owner } : { upload: async () => ({ id: "pic1", url: "" }) } };
  const over = { window: w, document: w.document, location: w.location, history: w.history, localStorage: w.localStorage, addEventListener: w.addEventListener.bind(w), scrollTo: w.scrollTo, scrollY: 0, matchMedia: w.matchMedia, FormData: w.FormData, getSelection: w.getSelection.bind(w), fetch: fetch || (async () => ({ ok: true, text: async () => "stage" })), Image: w.Image, requestAnimationFrame: f => setTimeout(f, 16), cancelAnimationFrame: clearTimeout, removeEventListener: w.removeEventListener.bind(w), IntersectionObserver: class { constructor(f) { this.f = f; } observe(target) { setTimeout(() => this.f([{ isIntersecting: true, target }], this)); } disconnect() {} unobserve() {} }, ResizeObserver: class { observe() {} disconnect() {} },
    indexedDB: { open() { const r = { result: { createObjectStore() {}, close() {}, transaction() { const t = { objectStore: () => ({ put: (v, k) => (files.set(k, v), {}), get: k => ({ result: files.get(k) }), delete: k => (files.delete(k), {}) }) }; setTimeout(() => t.oncomplete()); return t; } } }; setTimeout(() => r.onsuccess()); return r; } } };
  for (const [k, v] of Object.entries(over)) Object.defineProperty(globalThis, k, { value: v, configurable: true, writable: true });
  Object.defineProperty(globalThis, "navigator", { value: { userAgent: "test", clipboard: { writeText: async () => {} } }, configurable: true });
  const trap = e => errors.push(e);
  process.on("unhandledRejection", trap);
  const mod = await import(new URL("app.js", web).href + "?run=" + ++runs);
  await wait(40);
  const $ = s => w.document.querySelector(s), $$ = s => [...w.document.querySelectorAll(s)];
  const to = async h => { w.location.hash = h; await wait(30); };
  const type = (s, v) => { const e = $(s); e.value = v; e.dispatchEvent(new w.Event("input", { bubbles: true })); e.dispatchEvent(new w.Event("change", { bubbles: true })); };
  const tap = async s => { const e = typeof s === "string" ? $(s) : s; assert(e, "nothing to tap: " + s); e.click(); await wait(30); };
  const submit = async s => { $(s).dispatchEvent(new w.Event("submit", { bubbles: true, cancelable: true })); await wait(60); };
  return { w, $, $$, to, type, tap, submit, errors, mod, files, end: () => process.off("unhandledRejection", trap) };
}

const now = Date.now(), ago = d => new Date(now - d * 864e5).toISOString();
const base = { tagline: "A game for the tests to look at.", about: "About it.", genre: "Racing", controls: ["Touch"], needs: "any", maker: "m", by: "u9", cover: "covers/apex-vela.webp" };
const seed = () => ({
  "games/alpha": { ...base, title: "Alpha", at: ago(0), play: { kind: "file", url: "games/apex-vela.html", size: 654000 } },
  "games/beta": { ...base, title: "Beta", genre: "Puzzle", at: ago(0.001), play: { kind: "link", url: "https://beta.example/" } },
  "games/old": { ...base, title: "Older", at: ago(16), play: { kind: "link", url: "https://old.example/" } },
  "games/evil": { ...base, title: "<img src=x onerror=alert(1)>", tagline: "\"><script>bad()</script>", source: "javascript:alert(1)", maker: "<b>x</b>", at: ago(16), cover: "https://evil.example/x.png", play: { kind: "link", url: "javascript:alert(1)" } },
  "votes/u2": { picks: { beta: ago(0) } },
});
const titles = p => p.$$("#list h3").map(e => e.textContent);

const tests = {
  async "the board groups by week and ranks by votes"() {
    const p = await boot({ db: fakeDb(seed()), hash: "#games" });
    assert.deepEqual(p.$$(".week > h2").map(e => e.textContent)[0], "This week");
    assert.equal(p.$$(".week").length, 2);
    assert.equal(titles(p)[0], "Beta");
    p.type("#sort", "new");
    assert.equal(titles(p)[0], "Alpha");
    p.type("#find", "older");
    assert.deepEqual(titles(p), ["Older"]);
    p.type("#find", "zzz");
    assert.match(p.$("#list").textContent, /No game matches/);
    await p.tap('[data-act="clear"]');
    await p.tap('[data-genre="Puzzle"]');
    assert.deepEqual(titles(p), ["Beta"]);
    return p;
  },
  async "a vote counts once, can be taken back, and is kept"() {
    const db = fakeDb(seed());
    const p = await boot({ db, hash: "#games" });
    await p.tap('[data-vote="alpha"]');
    assert.equal(p.$('[data-vote="alpha"] [data-count]').textContent, "1");
    assert.equal(p.$('[data-vote="alpha"]').getAttribute("aria-pressed"), "true");
    assert(db.docs.get("votes/u1").picks.alpha);
    assert.equal(titles(p)[0], "Beta", "rows stay put while voting");
    await p.tap('[data-vote="beta"]');
    assert.equal(p.$('[data-vote="beta"] [data-count]').textContent, "2");
    await p.tap('[data-vote="alpha"]');
    assert.equal(p.$('[data-vote="alpha"] [data-count]').textContent, "0");
    p.end();
    const q = await boot({ db, hash: "#games" });
    assert.equal(q.$('[data-vote="beta"]').getAttribute("aria-pressed"), "true");
    return q;
  },
  async "playing opens a sealed frame and closing empties it"() {
    const p = await boot({ db: fakeDb(seed()), hash: "#game-alpha" });
    await p.tap("[data-play]");
    const f = p.$("#player iframe");
    assert.equal(f.getAttribute("sandbox"), "allow-scripts allow-pointer-lock");
    assert.equal(f.getAttribute("src"), "games/apex-vela.html");
    await p.tap("#player-close");
    assert.equal(p.$("#player").hidden, true);
    assert.equal(p.$("#player iframe"), null);
    await p.to("#game-beta");
    assert.equal(p.$(".start-game").href, "https://beta.example/");
    assert.equal(p.$(".start-game").target, "_blank");
    return p;
  },
  async "hostile text stays text"() {
    const p = await boot({ db: fakeDb(seed()), hash: "#game-evil" });
    assert.equal(p.$("h1").textContent, "<img src=x onerror=alert(1)>");
    assert.equal(p.$("#view script"), null);
    assert.equal(p.$('#view [onerror], #view [href^="javascript"], #view img[src^="https://evil"]'), null);
    assert.equal(p.$(".start-game"), null);
    return p;
  },
  async "comments post, show and can be deleted by their writer"() {
    const p = await boot({ db: fakeDb({ ...seed(), "comments/c0": { game: "alpha", name: "Ann", text: "<i>hi</i>", by: "u2", at: ago(0) } }), hash: "#game-alpha", owner: false });
    assert.equal(p.$("#comments i"), null);
    await p.submit("#comment-form");
    assert.match(p.$("#comment-bad").textContent, /name/);
    p.type("#comment-name", "Rob"); p.type("#comment-text", "Good drifting.");
    await p.submit("#comment-form");
    assert.equal(p.$$("#comments li").length, 2);
    assert.equal(p.$$("#comments button").length, 1, "only your own can be deleted");
    await p.tap("#comments button");
    assert.equal(p.$$("#comments li").length, 1);
    assert.equal(p.$('[data-act="remove"]'), null, "someone else's game can't be taken down");
    return p;
  },
  async "sharing checks the form, keeps a draft, then lists the game"() {
    const db = fakeDb(seed()), p = await boot({ db, hash: "#share", owner: false });
    await p.submit("#share-form");
    assert.deepEqual(p.$$(".bad:not([hidden])").map(e => e.id), ["url-bad", "title-bad", "tagline-bad", "cover-bad", "genre-bad", "needs-bad", "maker-bad", "sure-bad"]);
    p.type("#title", "Goo Golf"); p.type("#tagline", "Nine holes, one blob."); p.type("#url", "http://x.example"); p.type("#genre", "Puzzle"); p.type("#needs", "any"); p.type("#maker", "Rob");
    assert.match(p.$("#look").textContent, /Goo Golf/);
    assert.match(p.w.localStorage.getItem("slime-games.draft"), /Goo Golf/);
    // jsdom can't decode pictures, so the picture's own path is stood in for here.
    p.w.Image.prototype.decode = async () => {};
    Object.defineProperty(p.w.HTMLImageElement.prototype, "naturalWidth", { value: 1600, configurable: true });
    Object.defineProperty(p.w.HTMLImageElement.prototype, "naturalHeight", { value: 900, configurable: true });
    p.w.HTMLCanvasElement.prototype.getContext = () => ({ drawImage() {} });
    p.w.HTMLCanvasElement.prototype.toBlob = f => f(new Blob(["x"]));
    p.w.HTMLCanvasElement.prototype.toDataURL = () => "data:image/jpeg;base64,AAAA";
    const pick = async (s, file) => { Object.defineProperty(p.$(s), "files", { value: [file], configurable: true }); p.$(s).dispatchEvent(new p.w.Event("change", { bubbles: true })); await wait(40); };
    await pick("#cover", new File(["x"], "shot.png", { type: "image/png" }));
    p.$("#sure").checked = true;
    await p.submit("#share-form");
    assert.deepEqual(p.$$(".bad:not([hidden])").map(e => e.id), ["url-bad"]);
    p.type("#url", "https://x.example/golf");
    await p.submit("#share-form");
    assert.equal(p.w.location.hash, "#game-goo-golf");
    const d = db.docs.get("games/goo-golf");
    assert.deepEqual(d.play, { kind: "link", url: "https://x.example/golf" });
    assert.deepEqual(d.cover, { asset: "pic1" });
    assert.equal(p.$(".show img").getAttribute("src"), "/_blob/pic1");
    assert.equal(p.w.localStorage.getItem("slime-games.draft"), null);
    // and once more from a file
    await p.to("#share");
    p.$('[name=how][value=file]').checked = true;
    p.type("#title", "Goo Golf"); p.type("#tagline", "Nine holes, one blob."); p.type("#genre", "Puzzle"); p.type("#needs", "any");
    await pick("#file", new File(["x"], "main.txt"));
    assert.match(p.$("#file-bad").textContent, /HTML/);
    await pick("#file", new File(["<h1>golf</h1>"], "main.html"));
    await pick("#cover", new File(["x"], "shot.png", { type: "image/png" }));
    p.$("#sure").checked = true;
    await p.submit("#share-form");
    assert.match(p.w.location.hash, /^#game-goo-golf-\w{4}$/);
    await p.tap("[data-play]");
    assert.equal(p.$("#player iframe").getAttribute("srcdoc"), "<h1>golf</h1>");
    p.files.clear();
    await p.tap("#player-close"); await p.tap("[data-play]");
    assert.equal(p.$("#player").hidden, true);
    assert.match(p.$("#toast").textContent, /device that shared it/);
    await p.to("#games");
    assert(titles(p).includes("Goo Golf"));
    return p;
  },
  async "the owner sees reports and can take a game down"() {
    const db = fakeDb(seed()), p = await boot({ db, hash: "#game-beta" });
    await p.tap('[data-act="report"]');
    await p.submit("#ask form");
    assert.equal(p.$("#ask .bad").hidden, false);
    p.type("#ask-text", "The link is dead.");
    await p.submit("#ask form");
    assert.match(p.$("#account").textContent, /Review \(1\)/);
    await p.to("#review");
    assert.match(p.$("#view").textContent, /The link is dead/);
    await p.tap("[data-dismiss]");
    assert.match(p.$("#view").textContent, /No reports/);
    await p.to("#game-beta");
    await p.tap('[data-act="remove"]');
    await p.submit("#ask form");
    assert(!db.docs.has("games/beta"));
    await p.to("#games");
    assert(!titles(p).includes("Beta"));
    return p;
  },
  async "an empty board, an old board and no database each say so"() {
    let p = await boot({ db: fakeDb({}), hash: "#games" });
    assert.match(p.$("#list").textContent, /first spot is open/); p.end();
    p = await boot({ db: fakeDb({ "games/old": seed()["games/old"] }), hash: "#games" });
    assert.match(p.$("#list").textContent, /Nothing new yet this week/); p.end();
    p = await boot({ db: null, hash: "#game-old" });
    assert.match(p.$("#view").textContent, /can't be loaded/);
    return p;
  },
  async "every page draws"() {
    const p = await boot({ db: fakeDb(seed()) });
    for (const [h, t] of [["#how-it-works", /How it works/], ["#source", /stage/], ["#share", /Share a game/], ["#numbers", /38% longer/], ["#nonsense", /Every frame/], ["#games", /Ranked by votes/], ["#game-none", /isn't here/]]) { await p.to(h); assert.match(p.$("#view").textContent, t); }
    await p.to("#source"); await p.tap("[data-file=flow]");
    assert.equal(p.$("[data-file=flow]").getAttribute("aria-pressed"), "true");
    await p.to("#games");
    assert.equal(p.$("#menu [aria-current]").dataset.tab, "games");
    return p;
  },
  async "the front page leads with the newest week and works without WebGL"() {
    const p = await boot({ db: fakeDb(seed()) });
    assert.deepEqual(p.$$("#board h3").map(e => e.textContent), ["Beta", "Alpha"]);
    assert.equal(p.$("#board-name").textContent, "This week");
    assert.equal(p.$("#sparks").classList.contains("on"), false, "the picture behind it stays");
    assert(p.$("#film video").getAttribute("src"));
    await p.tap('[data-show="depth"]');
    assert.equal(p.$$(".layer.whole").length, 1);
    assert.match(p.$("#layer-says").textContent, /closer/);
    await p.tap('[data-show=""]');
    assert.equal(p.$$(".layer.whole").length, 0);
    await p.tap('#board [data-vote="alpha"]');
    assert.equal(p.$('#board [data-vote="alpha"] [data-count]').textContent, "1");
    await p.to("#games"); await p.to("#top");
    assert(p.$("#film"), "back on the front page");
    return p;
  },
  async "a finger or a wheel always scrolls the page"() {
    // No page may take over a drag that starts on it, whatever it starts on.
    const css = readFileSync(new URL("style.css", web), "utf8");
    assert.doesNotMatch(css, /scroll-snap|overscroll-behavior/);
    assert.deepEqual(css.match(/[^{}]*\{[^}]*touch-action[^}]*\}/g).map(r => r.trim().split(" {")[0] + r.match(/touch-action: [\w-]+/)[0]), ["input[type=range]touch-action: pan-y"], "a slider still lets a finger scroll past it");
    assert.match(css, /\.scene canvas, \.stand-in \{[^}]*pointer-events: none/);
    for (const hash of ["", "#games", "#game-alpha", "#numbers", "#share", "#source", "#how-it-works"]) {
      const p = await boot({ db: fakeDb(seed()), hash });
      assert.equal(p.w.document.documentElement.style.overflow, "", "the page can move");
      for (const e of p.$$("body *")) for (const kind of ["touchstart", "touchmove", "touchend", "pointerdown", "pointermove", "wheel"]) {
        const x = new p.w.Event(kind, { bubbles: true, cancelable: true });
        Object.assign(x, { pointerType: "touch", clientX: 100, clientY: 100, touches: [{ clientX: 100, clientY: 100 }] });
        e.dispatchEvent(x);
        assert.equal(x.defaultPrevented, false, `${kind} on ${e.tagName} ${e.className} at ${hash || "the front page"}`);
      }
      p.end();
    }
    const p = await boot({ db: fakeDb(seed()), hash: "#game-alpha" });
    await p.tap("[data-play]");
    assert.equal(p.w.document.documentElement.style.overflow, "hidden");
    await p.tap("#player-close");
    assert.equal(p.w.document.documentElement.style.overflow, "", "closing a game gives the page back");
    return p;
  },
  async "going back lands where the reader was, and a new page starts at its top"() {
    const p = await boot({ db: fakeDb(seed()), hash: "#games" });
    const move = y => { globalThis.scrollY = y; dispatch(); }, dispatch = () => p.w.dispatchEvent(new p.w.Event("scroll")), seen = [];
    globalThis.scrollTo = (x, y) => { seen.push(y); globalThis.scrollY = y; };
    move(900);
    await p.to("#game-alpha"); assert.equal(seen.at(-1), 0); move(300);
    p.w.history.back(); await wait(60);
    assert.equal(p.w.location.hash, "#games"); assert.equal(seen.at(-1), 900);
    p.w.history.forward(); await wait(60); assert.equal(seen.at(-1), 300);
    await p.to("#numbers"); assert.equal(seen.at(-1), 0);
    return p;
  },
  async "every file the pages name is there, and nothing comes from another site"() {
    const all = ["index.html", "style.css", "app.js", "home.js", "numbers.js", "scenes.js"].map(f => [f, readFileSync(new URL(f, web), "utf8")]);
    for (const [f, words] of all) {
      for (const [, path] of words.matchAll(/["'(`]((?:film|frame|art|covers|font|show|games)\/[\w.-]+\.\w+)["')`]/g)) assert(existsSync(new URL(path, web)), `${f} names ${path}`);
      assert.doesNotMatch(words, /(?:src|srcset)="https?:|<link[^>]+href="https?:|url\("?https?:|fonts\.googleapis/, f);
    }
    for (const id of ["depth", "shape", "motion", "light", "final"]) for (const end of ["", "-tall"]) assert(existsSync(new URL(`frame/${id}${end}.webp`, web)));
    for (const shape of ["tall", "wide"]) for (const end of [".mp4", "-hevc.mp4", ".webp"]) assert(existsSync(new URL(`film/${shape}${end}`, web)));
  },
};
let bad = 0;
for (const [name, run] of Object.entries(tests)) {
  try { const p = await run(); p?.end(); assert.deepEqual((p?.errors || []).map(String), []); console.log("ok   " + name); }
  catch (e) { bad++; console.log("FAIL " + name + "\n" + e.stack.split("\n").slice(0, 12).join("\n")); }
}
process.exit(bad ? 1 : 0);
