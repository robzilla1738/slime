// The real site: accounts, games, votes, comments and the host shared games
// run on. The page itself is the static files in ../web.

import { GENRES, CONTROLS, NEEDS, FILE_LIMIT, httpsUrl, slug } from "../web/store.js";

const DAY = 864e5, COVER_LIMIT = 3e6;
const LIMITS = { games: [5, DAY, "That's five games today. Share the next one tomorrow."], comments: [30, DAY / 24, "That's a lot of comments in an hour. Take a short break."], reports: [20, DAY, "You've sent a lot of reports today. Try again tomorrow."] };

class Bad extends Error { constructor(status, words, field) { super(words); Object.assign(this, { status, field }); } }
const json = (data, status = 200) => Response.json(data, { status, headers: { "cache-control": "no-store" } });
const text = (v, low, high, field, words) => {
  const s = typeof v === "string" ? v.trim() : "";
  if (s.length < low || s.length > high) throw new Bad(400, words, field);
  return s;
};

// --------------------------------------------------------------- signing in

const b64 = bytes => btoa(String.fromCharCode(...bytes)).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
const random = n => b64(crypto.getRandomValues(new Uint8Array(n)));
async function sign(env, words) {
  const key = await crypto.subtle.importKey("raw", new TextEncoder().encode(env.SESSION_KEY), { name: "HMAC", hash: "SHA-256" }, false, ["sign"]);
  return b64(new Uint8Array(await crypto.subtle.sign("HMAC", key, new TextEncoder().encode(words))));
}
function same(a, b) {
  let d = a.length ^ b.length;
  for (let i = 0; i < a.length; i++) d |= a.charCodeAt(i) ^ b.charCodeAt(i % (b.length || 1));
  return d === 0;
}
const cookie = (req, name) => (req.headers.get("cookie") || "").split(/;\s*/).find(c => c.startsWith(name + "="))?.slice(name.length + 1) || "";
const setCookie = (name, value, age) => `${name}=${value}; Path=/; Max-Age=${age}; HttpOnly; Secure; SameSite=Lax`;

async function who(req, env) {
  const [id, until, mark] = cookie(req, "__Host-me").split(".");
  if (!mark || +until < Date.now() || !same(await sign(env, `me.${id}.${until}`), mark)) return null;
  const u = await env.DB.prepare("select id, login, blocked from users where id = ?").bind(+id).first();
  return u && !u.blocked ? { id: u.id, name: u.login, admin: String(env.ADMINS || "").split(/[\s,]+/).includes(String(u.id)) } : null;
}

async function auth(url, req, env) {
  if (url.pathname === "/auth/github") {
    const state = random(18), back = /^#[\w-]{0,80}$/.test(url.searchParams.get("back") || "") ? url.searchParams.get("back") : "#games";
    const to = new URL("https://github.com/login/oauth/authorize");
    // No scope: GitHub then hands over the public profile and nothing else.
    to.search = new URLSearchParams({ client_id: env.GITHUB_ID, redirect_uri: url.origin + "/auth/callback", state });
    return new Response(null, { status: 302, headers: { location: to.href, "set-cookie": setCookie("__Host-in", `${state}.${back.slice(1)}`, 600) } });
  }
  if (url.pathname === "/auth/callback") {
    const [state, back] = cookie(req, "__Host-in").split(".");
    const home = (h, ...cookies) => {
      const r = new Response(null, { status: 302, headers: { location: "/#" + h } });
      cookies.forEach(c => r.headers.append("set-cookie", c));
      return r;
    };
    if (!state || !same(url.searchParams.get("state") || "", state) || !url.searchParams.get("code")) return home("games", setCookie("__Host-in", "", 0));
    const got = await fetch("https://github.com/login/oauth/access_token", { method: "POST", headers: { accept: "application/json", "content-type": "application/json" }, body: JSON.stringify({ client_id: env.GITHUB_ID, client_secret: env.GITHUB_SECRET, code: url.searchParams.get("code") }) }).then(r => r.json());
    if (!got.access_token) return home("games", setCookie("__Host-in", "", 0));
    const p = await fetch("https://api.github.com/user", { headers: { authorization: "Bearer " + got.access_token, "user-agent": "slime-games" } }).then(r => r.json());
    if (!Number.isInteger(p.id)) return home("games", setCookie("__Host-in", "", 0));
    await env.DB.prepare("insert into users (id, login, at) values (?, ?, ?) on conflict(id) do update set login = excluded.login").bind(p.id, String(p.login), new Date().toISOString()).run();
    const until = Date.now() + 60 * DAY;
    return home(back || "games", setCookie("__Host-in", "", 0), setCookie("__Host-me", `${p.id}.${until}.${await sign(env, `me.${p.id}.${until}`)}`, 60 * 86400));
  }
  if (url.pathname === "/auth/logout" && req.method === "POST") return new Response(null, { status: 204, headers: { "set-cookie": setCookie("__Host-me", "", 0) } });
  throw new Bad(404, "Not found");
}

// --------------------------------------------------------------------- api

async function limit(env, table, me) {
  const [most, span, words] = LIMITS[table];
  const n = await env.DB.prepare(`select count(*) n from ${table} where user = ? and at > ?`).bind(me.id, new Date(Date.now() - span).toISOString()).first("n");
  if (n >= most) throw new Bad(429, words);
}

const picture = b => (b[0] === 0xff && b[1] === 0xd8 ? "image/jpeg" : b[0] === 0x89 && b[1] === 0x50 ? "image/png" : b[0] === 0x52 && b[8] === 0x57 && b[9] === 0x45 ? "image/webp" : "");

async function list(env, me) {
  const { results } = await env.DB.prepare(`select g.*, u.login maker,
      (select count(*) from votes v where v.game = g.id) votes,
      (select count(*) from comments c where c.game = g.id) comments,
      exists (select 1 from votes v where v.game = g.id and v.user = ?1) voted
    from games g join users u on u.id = g.user
    where g.status = 'shown' or g.user = ?1 or ?2 order by g.at desc limit 1000`).bind(me?.id ?? 0, me?.admin ? 1 : 0).all();
  const games = results.map(({ user, ...g }) => {
    const play = JSON.parse(g.play);
    if (play.key) play.url = `https://${env.PLAY_HOST}/g/${play.key}`;
    delete play.key;
    return { ...g, play, controls: JSON.parse(g.controls), voted: !!g.voted, mine: user === me?.id };
  });
  const reports = me?.admin ? (await env.DB.prepare("select id, game, why, at from reports order by at desc limit 200").all()).results : undefined;
  return { me, games, reports };
}

async function add(req, env, me) {
  if (+req.headers.get("content-length") > FILE_LIMIT + COVER_LIMIT + 1e5) throw new Bad(413, "That file is over 20 MB.", "file");
  await limit(env, "games", me);
  const form = await req.formData().catch(() => { throw new Bad(400, "That didn't arrive whole. Try again."); });
  let d;
  try { d = JSON.parse(form.get("game")); } catch { throw new Bad(400, "That didn't arrive whole. Try again."); }
  const title = text(d.title, 2, 40, "title", "Give the game a name of 2 to 40 letters.");
  const tagline = text(d.tagline, 10, 100, "tagline", "Say what it is in 10 to 100 letters.");
  const about = text(d.about ?? "", 0, 2000, "about", "That's over 2,000 letters.");
  if (!GENRES.includes(d.genre)) throw new Bad(400, "Choose the closest one.", "genre");
  if (!Object.hasOwn(NEEDS, d.needs)) throw new Bad(400, "Choose what it needs to run.", "needs");
  const controls = CONTROLS.filter(c => Array.isArray(d.controls) && d.controls.includes(c));
  const source = d.source ? httpsUrl(d.source) : "";
  if (d.source && !source) throw new Bad(400, "Use a full address that starts with https://", "source");
  const cover = form.get("cover"), file = form.get("file");
  if (!(cover instanceof File) || cover.size > COVER_LIMIT) throw new Bad(400, "Add a picture of the game.", "cover");
  const pixels = await cover.arrayBuffer(), kind = picture(new Uint8Array(pixels, 0, Math.min(12, pixels.byteLength)));
  if (!kind) throw new Bad(400, "That picture couldn't be opened. Try a PNG or JPEG.", "cover");

  let play;
  if (file instanceof File) {
    if (file.size > FILE_LIMIT) throw new Bad(413, "That file is over 20 MB.", "file");
    if (!/^\s*(<!--[\s\S]*?-->\s*)*<(!doctype html|html)/i.test(await file.slice(0, 4096).text())) throw new Bad(400, "That isn't an HTML page.", "file");
    play = { kind: "file", key: random(18), size: file.size };
  } else {
    const url = httpsUrl(d.url);
    if (!url) throw new Bad(400, "Use a full address that starts with https://", "url");
    play = { kind: "link", url };
  }

  const known = me.admin || await env.DB.prepare("select 1 from games where user = ? and status = 'shown' limit 1").bind(me.id).first();
  const status = known ? "shown" : "waiting", art = random(12);
  let id = slug(title);
  if (await env.DB.prepare("select 1 from games where id = ?").bind(id).first()) id += "-" + random(6).toLowerCase().replace(/[^a-z0-9]/g, "x").slice(0, 5);
  await env.STORE.put("cover/" + art, pixels, { httpMetadata: { contentType: kind } });
  if (play.key) await env.STORE.put("game/" + play.key, await file.arrayBuffer());
  await env.DB.prepare("insert into games (id, title, tagline, about, genre, controls, needs, source, play, cover, user, status, at) values (?,?,?,?,?,?,?,?,?,?,?,?,?)")
    .bind(id, title, tagline, about, d.genre, JSON.stringify(controls), d.needs, source, JSON.stringify(play), "/cover/" + art, me.id, status, new Date().toISOString()).run();
  return json({ id, status }, 201);
}

async function api(url, req, env) {
  const [what, id, act] = url.pathname.slice(5).split("/"), verb = req.method;
  const me = await who(req, env);
  if (verb === "GET" && what === "games" && !id) return json(await list(env, me));

  const game = what === "games" && id ? await env.DB.prepare("select id, user, status, play, cover from games where id = ?").bind(id).first() : null;
  const seen = game && (game.status === "shown" || me && (me.admin || me.id === game.user));
  if (what === "games" && id && !seen) throw new Bad(404, "That game isn't here.");
  if (verb === "GET" && act === "comments") {
    const { results } = await env.DB.prepare("select c.id, u.login name, c.text, c.at, c.user from comments c join users u on u.id = c.user where c.game = ? order by c.at limit 500").bind(id).all();
    return json({ comments: results.map(({ user, ...c }) => ({ ...c, id: String(c.id), mine: user === me?.id })) });
  }

  // Everything below changes something, so it has to come from this site.
  if (verb === "GET") throw new Bad(404, "Not found");
  if (req.headers.get("origin") !== url.origin) throw new Bad(403, "That has to be done from the site itself.");
  if (!me) throw new Bad(401, "Sign in first.");
  const at = new Date().toISOString(), body = act && verb === "POST" ? await req.json().catch(() => ({})) : {};
  const run = (sql, ...v) => env.DB.prepare(sql).bind(...v).run();
  const boss = () => { if (!me.admin) throw new Bad(403, "Only the site's owner can do that."); };

  if (what === "games" && !id && verb === "POST") return add(req, env, me);
  if (what === "games" && id) {
    if (verb === "DELETE" && !act) {
      if (game.user !== me.id) boss();
      const play = JSON.parse(game.play);
      await env.DB.batch(["votes", "comments", "reports"].map(t => env.DB.prepare(`delete from ${t} where game = ?`).bind(id)).concat(env.DB.prepare("delete from games where id = ?").bind(id)));
      await env.STORE.delete([play.key && "game/" + play.key, game.cover.startsWith("/cover/") && game.cover.slice(1)].filter(Boolean));
      return json({});
    }
    if (verb === "POST" && act === "vote") {
      if (body.on) await run("insert or ignore into votes (game, user, at) values (?, ?, ?)", id, me.id, at);
      else await run("delete from votes where game = ? and user = ?", id, me.id);
      return json({ votes: await env.DB.prepare("select count(*) n from votes where game = ?").bind(id).first("n") });
    }
    if (verb === "POST" && act === "comments") {
      const words = text(body.text, 1, 1000, "text", "Write up to 1,000 letters.");
      await limit(env, "comments", me);
      await run("insert into comments (game, user, text, at) values (?, ?, ?, ?)", id, me.id, words, at);
      return json({}, 201);
    }
    if (verb === "POST" && act === "report") {
      const words = text(body.why, 1, 500, "why", "Say what's wrong first.");
      await limit(env, "reports", me);
      await run("insert into reports (game, user, why, at) values (?, ?, ?, ?)", id, me.id, words, at);
      return json({}, 201);
    }
    // The board goes by when a game appeared, so a checked game starts now.
    if (verb === "POST" && act === "approve") { boss(); await run("update games set status = 'shown', at = ? where id = ? and status = 'waiting'", at, id); return json({}); }
  }
  if (what === "comments" && id && verb === "DELETE") { await run("delete from comments where id = ? and (user = ? or ?)", id, me.id, me.admin ? 1 : 0); return json({}); }
  if (what === "reports" && id && verb === "DELETE") { boss(); await run("delete from reports where id = ?", id); return json({}); }
  throw new Bad(404, "Not found");
}

// ---------------------------------------------------- files, and who sees them

// A shared game is a stranger's page. `sandbox` puts it in an origin of its
// own even when it is opened directly, so it never holds this site's cookies.
const SEALED = "sandbox allow-scripts allow-pointer-lock; form-action 'none'; base-uri 'none'";

async function play(url, env) {
  const key = url.pathname.match(/^\/g\/([\w-]{20,40})$/)?.[1];
  const o = key && await env.STORE.get("game/" + key);
  if (!o) return new Response("Not found", { status: 404 });
  return new Response(o.body, { headers: { "content-type": "text/html; charset=utf-8", "content-security-policy": `${SEALED}; frame-ancestors https://${env.SITE_HOST}`, "x-content-type-options": "nosniff", "referrer-policy": "no-referrer", "x-robots-tag": "noindex", "cache-control": "public, max-age=300" } });
}

/** One stretch of a file, as a `Range` header asks for it. Anything unusual gets the whole file. */
async function part(page, asked) {
  const all = await page.arrayBuffer(), size = all.byteLength, headers = new Headers(page.headers);
  const [, a, b] = asked.match(/^bytes=(\d*)-(\d*)$/) || [];
  if (!a && !b) return new Response(all, { headers });
  const from = a ? +a : Math.max(0, size - +b), to = a && b ? Math.min(+b, size - 1) : size - 1;
  if (from >= size || to < from) { headers.set("content-range", `bytes */${size}`); headers.delete("content-length"); return new Response(null, { status: 416, headers }); }
  headers.set("content-range", `bytes ${from}-${to}/${size}`);
  headers.set("content-length", String(to - from + 1));
  return new Response(all.slice(from, to + 1), { status: 206, headers });
}

async function site(url, req, env) {
  if (url.pathname.startsWith("/cover/")) {
    const o = await env.STORE.get(url.pathname.slice(1));
    return o ? new Response(o.body, { headers: { "content-type": o.httpMetadata.contentType, "x-content-type-options": "nosniff", "cache-control": "public, max-age=31536000, immutable" } }) : new Response("Not found", { status: 404 });
  }
  // Safari only plays a film from a server that hands out parts of a file when asked.
  const film = url.pathname.startsWith("/film/") && url.pathname.endsWith(".mp4"), asked = film && req.headers.get("range");
  const headers = new Headers(req.headers);
  if (asked) for (const h of ["range", "if-none-match", "if-modified-since"]) headers.delete(h);
  const page = await env.ASSETS.fetch(new Request(req, { headers })), r = asked && page.ok && req.method === "GET" ? await part(page, asked) : new Response(page.body, page);
  if (film) r.headers.set("accept-ranges", "bytes");
  if (page.ok && /^\/(film|frame|art|covers|font)\//.test(url.pathname)) r.headers.set("cache-control", "public, max-age=86400");
  const csp = url.pathname.startsWith("/games/") ? `${SEALED}; frame-ancestors 'self'`
    : `default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; font-src 'self'; media-src 'self'; img-src 'self' data: blob:; connect-src 'self'; frame-src 'self' https://${env.PLAY_HOST}; form-action 'self' https://github.com; base-uri 'none'; frame-ancestors 'none'`;
  r.headers.set("content-security-policy", csp);
  r.headers.set("x-content-type-options", "nosniff");
  r.headers.set("referrer-policy", "strict-origin-when-cross-origin");
  r.headers.set("strict-transport-security", "max-age=31536000");
  return r;
}

export default {
  async fetch(req, env) {
    const url = new URL(req.url);
    try {
      if (url.host === env.PLAY_HOST) return await play(url, env);
      if (url.pathname.startsWith("/auth/")) return await auth(url, req, env);
      if (url.pathname.startsWith("/api/")) return await api(url, req, env);
      return await site(url, req, env);
    } catch (e) {
      if (e instanceof Bad) return json({ error: e.message, field: e.field }, e.status);
      console.error(e);
      return json({ error: "Something broke on our side. Try again in a moment." }, 500);
    }
  },
};
