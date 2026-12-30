// Where games, votes and comments live. There are two homes with one shape:
//   page()  the private preview, which keeps its data in the page's own database
//   http()  the real site, which talks to the Worker in ../worker
// app.js uses only what `open()` returns and never asks which one it got,
// apart from `store.preview`, which picks the right words.

export const GENRES = ["Action", "Adventure", "Arcade", "Puzzle", "Racing", "Simulation", "Strategy", "Other"];
export const CONTROLS = ["Touch", "Keyboard", "Mouse", "Gamepad"];
export const NEEDS = { any: "Any modern browser", webgl2: "WebGL 2", webgpu: "WebGPU" };
export const FILE_LIMIT = 20 * 1024 * 1024;

export const httpsUrl = text => {
  try {
    const u = new URL(String(text).trim());
    return u.protocol === "https:" && u.hostname.includes(".") && !u.username ? u.href : "";
  } catch { return ""; }
};
const clip = (v, n) => (typeof v === "string" ? v.trim().slice(0, n) : "");
export const slug = text => text.normalize("NFKD").toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40).replace(/-$/, "") || "game";

/** Data other people wrote, cut down to the shape the page draws. */
export function tidy(id, d) {
  const play = d.play || {};
  let how = null;
  if (play.kind === "link" && httpsUrl(play.url)) how = { kind: "link", url: httpsUrl(play.url) };
  if (play.kind === "file" && (/^games\/[a-z0-9-]+\.html$/.test(play.url) || httpsUrl(play.url))) how = { kind: "file", url: play.url, size: +play.size || 0 };
  if (play.kind === "device") how = { kind: "device", size: +play.size || 0 };
  return {
    id, play: how,
    title: clip(d.title, 60) || "Untitled", tagline: clip(d.tagline, 140), about: clip(d.about, 4000),
    genre: GENRES.includes(d.genre) ? d.genre : "Other",
    controls: Array.isArray(d.controls) ? CONTROLS.filter(c => d.controls.includes(c)) : [],
    needs: NEEDS[d.needs] ? d.needs : "any",
    source: httpsUrl(d.source), maker: clip(d.maker, 40) || "Someone",
    at: Date.parse(d.at) || 0, cover: "", votes: 0, voted: false, comments: 0, mine: false, status: d.status || "shown",
  };
}

export async function open() {
  return window.claude?.use ? page() : http();
}

const emitter = store => {
  const heard = new Set();
  store.onChange = fn => (heard.add(fn), () => heard.delete(fn));
  return () => heard.forEach(fn => fn());
};
const within = (promise, ms) => Promise.race([promise, new Promise(r => setTimeout(r, ms, null))]);

// ------------------------------------------------------------------ preview

/** Files stay on this device in the preview, so they sit in IndexedDB. */
const shelf = (mode, act) => new Promise((ok, no) => {
  const ask = indexedDB.open("slime-games", 1);
  ask.onupgradeneeded = () => ask.result.createObjectStore("files");
  ask.onerror = () => no(ask.error);
  ask.onsuccess = () => {
    const t = ask.result.transaction("files", mode), r = act(t.objectStore("files"));
    t.oncomplete = () => { ok(r.result); ask.result.close(); };
    t.onerror = t.onabort = () => no(t.error);
  };
});

async function page() {
  const store = { preview: true, state: "loading", me: null, games: [], signIn: null };
  const changed = emitter(store);
  let games = [], votes = [], notes = [], reports = [], db, assets, id = null;
  const seen = {};

  const build = () => {
    const count = {}, mine = new Set(), talk = {};
    for (const v of votes) {
      const picks = v.data()?.picks || {};
      for (const g of Object.keys(picks)) {
        if (!picks[g]) continue;
        count[g] = (count[g] || 0) + 1;
        if (v.id === id) mine.add(g);
      }
    }
    for (const n of notes) { const g = n.data()?.game; talk[g] = (talk[g] || 0) + 1; }
    store.games = games.map(s => {
      const d = s.data() || {}, g = tidy(s.id, d), c = d.cover;
      if (typeof c === "string" && /^covers\/[a-z0-9-]+\.webp$/.test(c)) g.cover = c;
      else if (c && /^[\w.-]+$/.test(c.asset || "")) g.cover = "/_blob/" + c.asset;
      g.votes = count[s.id] || 0; g.voted = mine.has(s.id); g.comments = talk[s.id] || 0;
      g.mine = !!id && d.by === id;
      return g;
    });
    if (seen.games && seen.votes) store.state = "ready";
    changed();
  };

  store.vote = (() => {
    let line = Promise.resolve();
    return (game, on) => (line = line.catch(() => {}).then(async () => {
      if (!id) throw new Error("Voting needs you to be signed in to Claude.");
      const ref = db.doc("votes/" + id), old = await ref.get();
      const picks = { ...(old.data()?.picks || {}) };
      if (on) picks[game] = new Date().toISOString(); else delete picks[game];
      await ref.set({ picks });
    }));
  })();
  store.comments = game => notes.filter(n => n.data()?.game === game).map(n => {
    const d = n.data();
    return { id: n.id, name: clip(d.name, 40) || "Someone", text: clip(d.text, 1000), at: Date.parse(d.at) || 0, mine: !!id && d.by === id };
  }).sort((a, b) => a.at - b.at);
  store.loadComments = async () => {};
  store.comment = (game, name, text) => db.collection("comments").add({ game, name: clip(name, 40), text: clip(text, 1000), by: id, at: new Date().toISOString() });
  store.removeComment = c => db.doc("comments/" + c).delete();
  store.report = (game, why) => db.collection("reports").add({ game, why: clip(why, 500), by: id, at: new Date().toISOString() });
  store.reports = () => reports.map(r => ({ id: r.id, game: r.data()?.game, why: clip(r.data()?.why, 500), at: Date.parse(r.data()?.at) || 0 }));
  store.dismiss = r => db.doc("reports/" + r).delete();
  store.approve = async () => {};
  store.remove = async game => {
    await db.doc("games/" + game).delete();
    await shelf("readwrite", s => s.delete(game)).catch(() => {});
  };
  store.share = async (draft, cover, file) => {
    let name = slug(draft.title);
    if (store.games.some(g => g.id === name)) name += "-" + Math.random().toString(36).slice(2, 6);
    const play = file ? { kind: "device", size: file.size } : { kind: "link", url: draft.url };
    const picture = { asset: (await assets.upload(cover.blob)).id };
    if (file) await shelf("readwrite", s => s.put(file, name));
    const { url, ...rest } = draft;
    await db.doc("games/" + name).set({ ...rest, play, cover: picture, by: id, at: new Date().toISOString() });
    return { id: name, status: "shown" };
  };
  /** What to put in the player: a file of this page, or one kept on this device. */
  store.source = async game => {
    if (game.play.kind === "file") return { src: game.play.url };
    const file = await shelf("readonly", s => s.get(game.id)).catch(() => null);
    return file ? { srcdoc: await file.text() } : null;
  };

  (async () => {
    db = await within(window.claude.use("db"), 20000);
    if (!db) { store.state = "off"; return changed(); }
    const user = await within(window.claude.use("user"), 8000);
    id = (await user?.id?.().catch(() => null)) || null;
    const owner = (await user?.isOwner?.().catch(() => false)) || false;
    assets = await within(window.claude.use("assets"), 8000);
    store.me = id ? { id, name: "", admin: owner } : null;
    const late = setTimeout(() => { if (store.state === "loading") { store.state = "slow"; changed(); } }, 10000);
    const listen = (path, put) => db.collection(path).onSnapshot(s => {
      put(s.docs);
      seen[path] = true;
      if (seen.games && seen.votes) clearTimeout(late);
      build();
    }, () => { if (path === "games") { clearTimeout(late); store.state = "off"; changed(); } else { seen[path] = true; build(); } });
    listen("games", d => games = d);
    listen("votes", d => votes = d);
    listen("comments", d => notes = d);
    if (owner) listen("reports", d => reports = d);
  })().catch(() => { store.state = "off"; changed(); });
  return store;
}

// ---------------------------------------------------------------- real site

async function loadClerk() {
  const host = "clerk.slimelang.org";
  const script = document.createElement("script");
  script.crossOrigin = "anonymous";
  script.dataset.clerkPublishableKey = "pk_live_" + btoa(host + "$").replace(/=+$/, "");
  script.src = "https://" + host + "/npm/@clerk/clerk-js@6/dist/clerk.browser.js";
  await new Promise((resolve, reject) => {
    script.onload = resolve;
    script.onerror = () => reject(new Error("Could not load Clerk."));
    document.head.append(script);
  });
  await window.Clerk.load({ ui: false });
  return window.Clerk;
}

async function http() {
  let clerk;
  const store = { preview: false, state: "loading", me: null, games: [], signIn: "/auth/sign-in" };
  const changed = emitter(store);
  const talk = {};
  let reports = [];
  const call = async (path, method = "GET", body) => {
    const form = body instanceof FormData;
    const headers = new Headers();
    if (body && !form) headers.set("content-type", "application/json");
    const token = await clerk?.session?.getToken();
    if (token) headers.set("authorization", "Bearer " + token);
    const r = await fetch("/api" + path, { method, credentials: "omit", headers, body: body && !form ? JSON.stringify(body) : body });
    const d = await r.json().catch(() => ({}));
    if (!r.ok) throw Object.assign(new Error(d.error || "That didn't work. Try again in a moment."), { status: r.status, field: d.field });
    return d;
  };
  const load = async () => {
    const d = await call("/games");
    store.me = d.me;
    reports = d.reports || [];
    store.games = d.games.map(g => Object.assign(tidy(g.id, g), { cover: /^(\/cover\/[\w-]+|covers\/[a-z0-9-]+\.webp)$/.test(g.cover) ? g.cover : "", votes: g.votes, voted: g.voted, comments: g.comments, mine: g.mine }));
    store.state = "ready";
    changed();
  };
  const game = id => store.games.find(g => g.id === id);

  store.vote = async (id, on) => {
    const g = game(id), was = [g.votes, g.voted];
    if (g.voted === on) return;
    g.voted = on; g.votes += on ? 1 : -1; changed();
    try { g.votes = (await call(`/games/${id}/vote`, "POST", { on })).votes; }
    catch (e) { [g.votes, g.voted] = was; throw e; }
    finally { changed(); }
  };
  store.comments = id => talk[id] || [];
  store.loadComments = async id => {
    talk[id] = (await call(`/games/${id}/comments`)).comments.map(c => ({ ...c, at: Date.parse(c.at) }));
    changed();
  };
  store.comment = async (id, name, text) => { await call(`/games/${id}/comments`, "POST", { text }); await Promise.all([store.loadComments(id), load()]); };
  store.removeComment = async (c, id) => { await call(`/comments/${c}`, "DELETE"); await Promise.all([store.loadComments(id), load()]); };
  store.report = (id, why) => call(`/games/${id}/report`, "POST", { why });
  store.reports = () => reports.map(r => ({ ...r, at: Date.parse(r.at) }));
  store.dismiss = async r => { await call(`/reports/${r}`, "DELETE"); await load(); };
  store.approve = async id => { await call(`/games/${id}/approve`, "POST"); await load(); };
  store.remove = async id => { await call(`/games/${id}`, "DELETE"); await load(); };
  store.share = async (draft, cover, file) => {
    const f = new FormData();
    f.set("game", JSON.stringify(draft));
    f.set("cover", cover.blob, "cover.jpg");
    if (file) f.set("file", file, "index.html");
    const made = await call("/games", "POST", f);
    await load();
    return made;
  };
  store.source = async g => ({ src: g.play.url });

  store.signOut = () => clerk.signOut({ redirectUrl: location.origin });
  const refresh = () => load().catch(() => { store.state = "off"; changed(); });
  const initial = refresh();
  if (location.hostname === "games.slimelang.org") {
    loadClerk().then(async instance => {
      clerk = instance;
      await initial;
      let session;
      clerk.addListener(state => {
        if (session !== state.session?.id) {
          session = state.session?.id;
          refresh();
        }
      });
    }).catch(error => console.error("Email sign-in unavailable", error));
  }
  document.addEventListener("visibilitychange", () => { if (!document.hidden) load().catch(() => {}); });
  return store;
}
