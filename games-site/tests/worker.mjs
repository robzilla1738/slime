import { build } from "esbuild";
import { generateKeyPair, exportJWK, SignJWT } from "jose";
// Runs the Worker in miniflare with a local Clerk signing key.
//   npm ci && node tests/worker.mjs
import { createRequire } from "node:module";
import { readFileSync, readdirSync } from "node:fs";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";
const { Miniflare, convertV4MiniflareOptions = o => o, Response, FormData, File = globalThis.File } = createRequire(import.meta.url)("miniflare");
const root = fileURLToPath(new URL("..", import.meta.url));
const issuer = "https://clerk.slimelang.org";
const { publicKey, privateKey } = await generateKeyPair("RS256");
const key = { ...await exportJWK(publicKey), kid: "test" };
const bundle = await build({ entryPoints: [root + "worker/index.js"], bundle: true, format: "esm", write: false });

const mf = new Miniflare(convertV4MiniflareOptions({
  modulesRoot: root, modules: [{ type: "ESModule", path: root + "worker/index.js", contents: bundle.outputFiles[0].text }],
  compatibilityDate: "2026-08-01",
  bindings: { SITE_HOST: "games.test", PLAY_HOST: "play.test", OWNER_CLERK_ID: "user_boss" },
  d1Databases: ["DB"], r2Buckets: ["STORE"],
  serviceBindings: { ASSETS: r => new Response("page " + new URL(r.url).pathname, { headers: { "content-type": r.url.endsWith(".mp4") ? "video/mp4" : "text/html" } }) },
  outboundService: async r => {
    if (r.url === issuer + "/.well-known/jwks.json") return Response.json({ keys: [key] });
    return new Response("no", { status: 500 });
  },
}));
const db = await mf.getD1Database("DB");
for (const q of readFileSync(root + "worker/schema.sql", "utf8").replace(/--.*/g, "").split(";").map(s => s.trim()).filter(Boolean)) await db.prepare(q).run();
for (const q of execFileSync("python3", [root + "seed.py", "sql"], { encoding: "utf8" }).split(/;\n/).filter(s => s.trim())) await db.prepare(q).run();

const S = "https://games.test";
const go = (path, o = {}) => mf.dispatchFetch(path.startsWith("http") ? path : S + path, { redirect: "manual", ...o, headers: { origin: S, ...(o.as ? { authorization: "Bearer " + o.as } : {}), ...o.headers } });
const post = (path, as, body, h) => go(path, { method: "POST", as, body: JSON.stringify(body || {}), headers: { "content-type": "application/json", ...h } });
const board = async as => (await go("/api/games", { as })).json();
async function signIn(name, overrides = {}) {
  return new SignJWT({ azp: S, sid: "sess_test", sub: "user_" + name, iss: issuer, exp: Math.floor(Date.now()/1000) + 300, ...overrides })
    .setProtectedHeader({ alg: "RS256", kid: "test" }).setIssuedAt().sign(privateKey);
}
const jpeg = new Uint8Array([255, 216, 255, 224, 0, 16, 74, 70, 73, 70, 0, 1]);
const good = { title: "Goo Golf", tagline: "Nine holes and one blob.", about: "", genre: "Puzzle", controls: ["Touch", "Mind"], needs: "any", source: "", url: "https://golf.example/" };
const share = (as, over = {}, file, cover = jpeg) => {
  const f = new FormData();
  f.set("game", JSON.stringify({ ...good, ...over }));
  f.set("cover", new File([cover], "c.jpg"));
  if (file) f.set("file", new File([file], "g.html"));
  return go("/api/games", { method: "POST", as, body: f });
};
let boss, ann, bo;

const tests = {
  async "the board opens signed out, with five games and no votes"() {
    const d = await board();
    assert.equal(d.me, null); assert.equal(d.reports, undefined);
    assert.deepEqual(d.games.map(g => [g.id, g.votes]), ["slimeworld", "leyfall", "formula-slime", "apex-vela", "slimefall"].map(i => [i, 0]));
    assert.equal(d.games[0].maker, "robzilla1738");
  },
  async "Clerk sessions are scoped to this site and keep email private"() {
    const to = new URL((await go("/auth/sign-in?back=%23share")).headers.get("location"));
    assert.equal(to.searchParams.get("redirect_url"), S + "/#share");
    [boss, ann, bo] = await Promise.all(["boss", "ann", "bo"].map(name => signIn(name)));
    const player = (await board(ann)).me;
    assert.match(player.name, /^Player-/);
    assert.equal(player.admin, false);
    assert.deepEqual((await board(ann)).me, player);
    assert.deepEqual((await board(boss)).me, { id: 135086771, name: "robzilla1738", admin: true });
    for (const claims of [{ azp: "https://play.test" }, { exp: 1 }, { iss: "https://other.test" }, { sts: "pending" }])
      assert.equal((await board(await signIn("boss", claims))).me, null);
    assert.equal((await board("invalid")).me, null);
  },
  async "votes count once for each person and come back"() {
    assert.equal((await post("/api/games/leyfall/vote", "", { on: true })).status, 401);
    assert.equal((await post("/api/games/leyfall/vote", ann, { on: true }, { origin: "https://evil.test" })).status, 403);
    assert.equal((await post("/api/games/none/vote", ann, { on: true })).status, 404);
    await post("/api/games/leyfall/vote", ann, { on: true });
    assert.deepEqual(await (await post("/api/games/leyfall/vote", ann, { on: true })).json(), { votes: 1 });
    assert.deepEqual(await (await post("/api/games/leyfall/vote", bo, { on: true })).json(), { votes: 2 });
    assert.equal((await board(ann)).games.find(g => g.id === "leyfall").voted, true);
    assert.deepEqual(await (await post("/api/games/leyfall/vote", bo, { on: false })).json(), { votes: 1 });
  },
  async "bad games are turned away with the field that's wrong"() {
    for (const [over, file, field, cover] of [[{ title: "a" }, , "title"], [{ tagline: "short" }, , "tagline"], [{ genre: "x" }, , "genre"], [{ needs: "toString" }, , "needs"], [{ url: "http://a.b" }, , "url"], [{ url: "javascript:alert(1)" }, , "url"], [{ source: "data:x" }, , "source"], [{}, "just words", "file"], [{}, , "cover", new Uint8Array([60, 115, 118, 103])]]) {
      const r = await share(ann, over, file, cover);
      assert.equal(r.status, 400); assert.equal((await r.json()).field, field);
    }
  },
  async "a maker's first game waits for a check, the next one doesn't"() {
    const r = await share(ann, {}, "<!doctype html><script>1</script>");
    assert.deepEqual(await r.json(), { id: "goo-golf", status: "waiting" });
    assert(!(await board(bo)).games.some(g => g.id === "goo-golf"));
    assert.equal((await go("/api/games/goo-golf/comments", { as: bo })).status, 404);
    const mine = (await board(ann)).games.find(g => g.id === "goo-golf");
    assert.equal(mine.mine, true); assert.deepEqual(mine.controls, ["Touch"]); assert.equal(mine.play.key, undefined);
    assert.equal((await post("/api/games/goo-golf/approve", ann)).status, 403);
    assert.equal((await post("/api/games/goo-golf/approve", boss)).status, 200);
    assert((await board()).games.some(g => g.id === "goo-golf"));
    const again = await (await share(ann)).json();
    assert.equal(again.status, "shown"); assert.match(again.id, /^goo-golf-/);
  },
  async "shared files run on their own host, sealed, and nowhere else"() {
    const g = (await board()).games.find(g => g.id === "goo-golf");
    assert.match(g.play.url, /^https:\/\/play\.test\/g\//);
    const r = await go(g.play.url), csp = r.headers.get("content-security-policy");
    assert.equal(r.status, 200); assert.match(await r.text(), /<script>/);
    assert.match(csp, /^sandbox allow-scripts/); assert(!csp.includes("allow-same-origin")); assert.match(csp, /frame-ancestors https:\/\/games\.test/);
    assert.equal(await (await go(new URL(g.play.url).pathname)).text().then(t => t.includes("<script>")), false);
    assert(csp.includes("default-src 'none'"));
    assert(csp.includes("connect-src data: blob:"));
    assert.equal((await go("https://play.test/api/games")).status, 404);
    assert.equal((await go("https://other.test/api/games")).status, 404);
    assert.match((await go("/games/apex-vela.html")).headers.get("content-security-policy"), /^sandbox/);
    assert.match((await go("/")).headers.get("content-security-policy"), /frame-ancestors 'none'/);
    assert.equal((await go(g.cover)).headers.get("content-type"), "image/jpeg");
  },
  async "the page may use everything it needs, and nothing from elsewhere"() {
    const csp = (await go("/")).headers.get("content-security-policy");
    for (const rule of ["script-src 'self' 'wasm-unsafe-eval' https://clerk.slimelang.org https://cdn.protect.clerk.com", "media-src 'self'", "font-src 'self'", "connect-src 'self' https://clerk.slimelang.org https://*.protect.clerk.com https://*.client.protect.clerk.com:*"]) assert(csp.includes(rule + ";"), rule);
    assert(!/fonts\.g/.test(csp));
  },
  async "the film comes in parts, the way Safari asks for it"() {
    const all = "page /film/tall.mp4", ask = range => go("/film/tall.mp4", { headers: range ? { range } : {} });
    let r = await ask();
    assert.equal(r.status, 200); assert.equal(r.headers.get("accept-ranges"), "bytes"); assert.equal(r.headers.get("cache-control"), "public, max-age=86400"); await r.text();
    for (const [range, from, to] of [["bytes=0-1", 0, 1], ["bytes=5-", 5, all.length - 1], ["bytes=-4", all.length - 4, all.length - 1], ["bytes=3-999", 3, all.length - 1]]) {
      r = await ask(range);
      assert.equal(r.status, 206); assert.equal(r.headers.get("content-range"), `bytes ${from}-${to}/${all.length}`);
      assert.equal(await r.text(), all.slice(from, to + 1));
    }
    r = await ask("bytes=999-"); assert.equal(r.status, 416); assert.equal(r.headers.get("content-range"), `bytes */${all.length}`);
    r = await ask("bytes=0-1,4-5"); assert.equal(r.status, 200); await r.text();
  },
  async "comments and reports belong to their writers"() {
    await post("/api/games/leyfall/comments", ann, { text: "Good magic." });
    assert.equal((await post("/api/games/leyfall/comments", ann, { text: " " })).status, 400);
    const [c] = (await (await go("/api/games/leyfall/comments", { as: ann })).json()).comments;
    assert.equal(c.name, (await board(ann)).me.name); assert.equal(c.mine, true);
    await go("/api/comments/" + c.id, { method: "DELETE", as: bo });
    assert.equal((await board()).games.find(g => g.id === "leyfall").comments, 1);
    await go("/api/comments/" + c.id, { method: "DELETE", as: ann });
    assert.equal((await board()).games.find(g => g.id === "leyfall").comments, 0);
    await post("/api/games/leyfall/report", bo, { why: "Broken" });
    assert.equal((await board(ann)).reports, undefined);
    const [r] = (await board(boss)).reports;
    assert.equal(r.why, "Broken");
    assert.equal((await go("/api/reports/" + r.id, { method: "DELETE", as: bo })).status, 403);
    assert.equal((await go("/api/reports/" + r.id, { method: "DELETE", as: boss })).status, 200);
  },
  async "only the maker or the owner can take a game down, and its file goes too"() {
    const g = (await board()).games.find(g => g.id === "goo-golf");
    assert.equal((await go("/api/games/goo-golf", { method: "DELETE", as: bo })).status, 403);
    assert.equal((await go("/api/games/goo-golf", { method: "DELETE", as: ann })).status, 200);
    assert.equal((await go(g.play.url)).status, 404);
    assert.equal((await go(g.cover)).status, 404);
  },
  async "five games a day, thirty comments an hour, and blocking"() {
    let last; for (let i = 0; i < 6; i++) last = await share(ann);
    assert.equal(last.status, 429);
    for (let i = 0; i < 31; i++) last = await post("/api/games/leyfall/comments", bo, { text: "hi" });
    assert.equal(last.status, 429);
    await db.prepare("update users set blocked = 1 where clerk_id = 'user_bo'").run();
    assert.equal((await post("/api/games/leyfall/vote", bo, { on: true })).status, 401);
  },
};
let bad = 0;
for (const [name, run] of Object.entries(tests)) {
  try { await run(); console.log("ok   " + name); }
  catch (e) { bad++; console.log("FAIL " + name + "\n" + e.stack.split("\n").slice(0, 10).join("\n")); }
}
await mf.dispose();
process.exit(bad ? 1 : 0);
