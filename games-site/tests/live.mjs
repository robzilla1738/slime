// Asks a running copy of the site for the things that break when it is set up wrong.
// It only reads: no account, no vote, no game is made.
//   node tests/live.mjs                                      games.slimelang.org
//   node tests/live.mjs http://localhost:8787                a local copy
//   node tests/live.mjs https://one.example https://two.example
import assert from "node:assert/strict";
const site = (process.argv[2] || "https://games.slimelang.org").replace(/\/$/, ""), play = process.argv[3] || (process.argv[2] ? "" : "https://play.slimelang.org");
const get = (path, o) => fetch(site + path, { redirect: "manual", ...o });

const checks = {
  async "the page comes, with its rules"() {
    const r = await get("/"), csp = r.headers.get("content-security-policy") || "";
    assert.equal(r.status, 200); assert.match(await r.text(), /<title>Slime Games/);
    for (const rule of ["'wasm-unsafe-eval'", "media-src 'self'", "font-src 'self'", "frame-ancestors 'none'"]) assert(csp.includes(rule), `missing ${rule}`);
  },
  async "its files come as what they are"() {
    for (const [path, type] of [["/app.js", "javascript"], ["/style.css", "text/css"], ["/show/show.wasm", "application/wasm"], ["/show/shaders.json", "json"], ["/font/geist.woff2", "font/woff2"], ["/film/tall.webp", "image/webp"], ["/film/tall-hevc.mp4", "video/mp4"]]) {
      const r = await get(path); await r.arrayBuffer();
      assert.equal(r.status, 200, path); assert((r.headers.get("content-type") || "").includes(type), `${path} came as ${r.headers.get("content-type")}`);
    }
  },
  async "the film comes in parts, which Safari needs"() {
    const r = await get("/film/tall.mp4", { headers: { range: "bytes=0-1" } });
    assert.equal(r.status, 206); assert.match(r.headers.get("content-range"), /^bytes 0-1\/\d+$/); assert.equal((await r.arrayBuffer()).byteLength, 2);
  },
  async "the database answers, with the first five games"() {
    const r = await get("/api/games"), d = await r.json();
    assert.equal(r.status, 200, JSON.stringify(d)); assert.equal(d.me, null);
    for (const id of ["slimeworld", "leyfall", "formula-slime", "apex-vela", "slimefall"]) assert(d.games.some(g => g.id === id), `${id} isn't on the board`);
  },
  async "a game that plays here is sealed"() {
    const r = await get("/games/slimefall.html", { redirect: "follow" });
    assert.equal(r.status, 200); assert.match(r.headers.get("content-security-policy"), /^sandbox /); await r.text();
  },
  async "Clerk sign-in returns to the games board"() {
    const r = await get("/auth/sign-in"), to = new URL(r.headers.get("location"));
    assert.equal(to.origin + to.pathname, "https://accounts.slimelang.org/sign-in");
    assert.equal(to.searchParams.get("redirect_url"), "https://games.slimelang.org/#games");
    if (play) {
      const environment = await (await fetch("https://clerk.slimelang.org/v1/environment")).json();
      assert.equal(environment.display_config.sign_in_url, to.origin + to.pathname);
      assert.deepEqual(environment.user_settings.attributes.email_address.first_factors, ["email_code"]);
      const portal = await fetch(to);
      assert.equal(portal.status, 200, `Clerk portal HTTP ${portal.status} (cf-mitigated: ${portal.headers.get("cf-mitigated")})`);
      const keys = await fetch("https://clerk.slimelang.org/.well-known/jwks.json");
      assert((await keys.json()).keys.length > 0);
    }
  },
  async "nobody votes without signing in"() {
    const r = await get("/api/games/slimefall/vote", { method: "POST", headers: { origin: site, "content-type": "application/json" }, body: '{"on":true}' });
    assert.equal(r.status, 401);
  },
  ...(play && { async "the second address holds shared games and nothing else"() {
    for (const path of ["/", "/api/games", "/g/none"]) { const r = await fetch(play + path); assert.equal(r.status, 404, play + path); await r.text(); }
  } }),
};
let bad = 0;
for (const [name, run] of Object.entries(checks)) {
  try { await run(); console.log("ok   " + name); } catch (e) { bad++; console.log(`FAIL ${name}\n     ${e.cause?.message || e.message.split("\n")[0]}`); }
}
console.log(bad ? `${bad} of ${Object.keys(checks).length} failed` : "All of it answers. A person still has to sign in, vote and play once.");
process.exit(bad ? 1 : 0);
