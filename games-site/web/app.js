import { open, httpsUrl, GENRES, CONTROLS, NEEDS, FILE_LIMIT } from "./store.js";
import { HOME, FORMULA, wakeHome } from "./home.js";
import { NUMBERS, wake } from "./numbers.js";
import { source, formula } from "./scenes.js";

const $ = id => document.getElementById(id);
const esc = v => String(v ?? "").replace(/[&<>"']/g, c => `&#${c.charCodeAt(0)};`);
const icon = d => `<svg class="icon" viewBox="0 0 20 20" aria-hidden="true"><path d="${d}"/></svg>`;
const PLAY = "M5 4.4v11.2c0 1 1 1.6 1.9 1.1l9.3-5.6c.8-.5.8-1.7 0-2.2L6.9 3.3C6 2.8 5 3.4 5 4.4Z", BACK = "M16 10H4m5-5-5 5 5 5";
const count = (n, one, many = one + "s") => `${n} ${n === 1 ? one : many}`;
const size = b => b > 1e6 ? `${(b / 1e6).toFixed(1)} MB` : `${Math.max(1, Math.round(b / 1e3))} KB`;
const day = t => new Date(t).toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" });
const remember = {
  get(k) { try { return JSON.parse(localStorage.getItem("slime-games." + k)); } catch { return null; } },
  set(k, v) { try { v == null ? localStorage.removeItem("slime-games." + k) : localStorage.setItem("slime-games." + k, JSON.stringify(v)); } catch {} },
};

let store, look = { sort: "top", genre: "All", find: "" }, drawn = "", route = "", leave = null;
const view = $("view");

let hush;
function say(text, link) {
  $("toast").textContent = text;
  if (link) $("toast").insertAdjacentHTML("beforeend", ` <a href="${esc(link[1])}">${esc(link[0])}</a>`);
  $("toast").classList.add("on");
  clearTimeout(hush);
  hush = setTimeout(() => $("toast").classList.remove("on"), 4200);
}

// ------------------------------------------------------------------ pieces

const voteLabel = g => `${g.voted ? "Take back your vote for" : "Vote for"} ${g.title}. ${count(g.votes, "vote")}`;
const vote = (g, wide) => `<button class="vote${wide ? " wide" : ""}" data-vote="${esc(g.id)}" aria-pressed="${g.voted}" aria-label="${esc(voteLabel(g))}">${icon("m4.5 12.5 5.5-5.5 5.5 5.5")}${wide ? `<span data-word>${g.voted ? "Voted" : "Vote"}</span>` : ""}<span data-count>${g.votes}</span></button>`;
const cover = (g, eager) => g.cover ? `<img src="${esc(g.cover)}" alt="" width="1280" height="800"${eager ? "" : ' loading="lazy"'}>` : "";
const facts = g => [g.genre, `by ${g.maker}`, g.comments && count(g.comments, "comment")].filter(Boolean).map(esc).join(" · ");
const solid = d => `<svg class="icon full" viewBox="0 0 20 20" aria-hidden="true"><path d="${d}"/></svg>`;

/** The button that starts a game. A link leaves for its maker's site, a file plays here. */
function starter(g, look = "") {
  if (!g.play) return "";
  const inside = `${solid(PLAY)}<span>Play</span>`, name = ` aria-label="Play ${esc(g.title)}"`;
  if (g.play.kind === "link") return `<a class="button bright${look}"${name} href="${esc(g.play.url)}" target="_blank" rel="noopener noreferrer">${inside}</a>`;
  return `<button class="button bright${look}"${name} data-play="${esc(g.id)}">${inside}</button>`;
}
const card = (g, i) => `<li class="card">
  <a class="art" href="#game-${esc(g.id)}" tabindex="-1" aria-hidden="true">${cover(g, i < 1)}</a>
  <div class="card-in"><div class="card-words"><h3><a href="#game-${esc(g.id)}">${esc(g.title)}</a></h3><p>${esc(g.tagline)}</p><p class="meta" data-facts="${esc(g.id)}">${facts(g)}</p></div>
  <div class="card-do">${vote(g)}${starter(g)}</div></div></li>`;
const cards = (all, look = "") => `<ul class="cards ${look}">${all.map(card).join("")}</ul>`;

const shown = () => store.games.filter(g => g.status === "shown");
const byVotes = (a, b) => b.votes - a.votes || b.at - a.at;
const byDate = (a, b) => b.at - a.at;

/** Monday, at midnight where the reader is. */
function monday(t) {
  const d = new Date(t);
  d.setHours(0, 0, 0, 0);
  d.setDate(d.getDate() - (d.getDay() + 6) % 7);
  return d.getTime();
}
function weekName(t) {
  const now = new Date(monday(Date.now())), then = new Date(t);
  if (t >= now.getTime()) return "This week";
  now.setDate(now.getDate() - 7);
  if (t === now.getTime()) return "Last week";
  return "Week of " + then.toLocaleDateString("en-US", { month: "long", day: "numeric", ...(then.getFullYear() === new Date().getFullYear() ? {} : { year: "numeric" }) });
}

// -------------------------------------------------------------------- lists

/** The room five games will take, so nothing jumps when they arrive. */
const ghosts = `<ul class="cards lead ghosts" role="status" aria-label="Loading the games">${`<li class="card"><span class="art"></span><div class="card-in"></div></li>`.repeat(5)}</ul>`;

/** The newest week on the front page, led by its top game. */
function board() {
  if (store.state !== "ready" || !shown().length) return list();
  const all = shown(), week = monday(Math.max(...all.map(g => g.at)));
  $("board-name").textContent = weekName(week);
  return cards(all.filter(g => monday(g.at) === week).sort(byVotes).slice(0, 7), "lead");
}
function homePage() {
  view.innerHTML = HOME;
  $("board").innerHTML = board();
  try { leave = wakeHome($); } catch (e) { console.error(e); }
}

function list() {
  if (store.state === "off") return `<div class="empty"><p>The games can't be loaded right now.</p><button class="button bright" data-act="reload">Try again</button></div>`;
  if (store.state !== "ready") return `${store.state === "slow" ? `<p class="note">This is taking longer than usual. Still trying.</p>` : ""}<div class="week">${ghosts}</div>`;
  const words = look.find.trim().toLowerCase();
  const hits = shown().filter(g => (look.genre === "All" || g.genre === look.genre) && (!words || `${g.title} ${g.tagline} ${g.maker} ${g.genre} ${g.about}`.toLowerCase().includes(words)));
  if (!shown().length) return `<div class="week"><div class="empty"><p>No games yet. The first spot is open.</p><a class="button bright" href="#share">Share a game</a></div></div>`;
  if (!hits.length) return `<div class="week"><div class="empty"><p>No game matches that.</p><button class="button bright" data-act="clear">Show every game</button></div></div>`;
  const order = look.sort === "top" ? byVotes : byDate;
  if (words || look.genre !== "All") return `<div class="week"><h2>${count(hits.length, "game")}</h2>${cards(hits.sort(order))}</div>`;
  const weeks = Object.groupBy ? Object.groupBy(hits, g => monday(g.at)) : hits.reduce((o, g) => ((o[monday(g.at)] ||= []).push(g), o), {});
  const names = Object.keys(weeks).map(Number).sort((a, b) => b - a);
  const open = names[0] < monday(Date.now()) ? `<div class="week"><h2>This week</h2><div class="empty"><p>Nothing new yet this week. The top spot is open.</p><a class="button bright" href="#share">Share a game</a></div></div>` : "";
  return open + names.map(w => `<div class="week"><h2>${weekName(w)}</h2>${cards(weeks[w].sort(order))}</div>`).join("");
}

function gamesPage() {
  const used = ["All", ...GENRES.filter(n => shown().some(g => g.genre === n))];
  view.innerHTML = `<section class="page wrap" id="games">
    <div class="top"><h1>Games</h1><p>Ranked by votes. A new board starts every Monday.</p></div>
    <div class="tools">
      <div class="pills" role="group" aria-label="Kind of game" id="chips"></div>
      <div class="find">
        <input type="search" id="find" placeholder="Search games" aria-label="Search games" value="${esc(look.find)}">
        <select id="sort" aria-label="Order"><option value="top">Top</option><option value="new">Newest</option></select>
      </div>
    </div>
    <div id="list"></div></section>`;
  $("sort").value = look.sort;
  chips(used);
  $("list").innerHTML = list();
  $("find").oninput = e => { look.find = e.target.value; redraw(true); };
  $("sort").onchange = e => { look.sort = e.target.value; remember.set("sort", look.sort); redraw(true); };
}
function chips(used) {
  const html = used.length > 2 ? used.map(n => `<button class="pill" data-genre="${n}" aria-pressed="${n === look.genre}">${n}</button>`).join("") : "";
  if ($("chips").innerHTML !== html) $("chips").innerHTML = html;
}

// -------------------------------------------------------------------- game

const FILMS = ["formula-slime", "slimefall"];
/** Plays a game's film while it's on the screen, for people who don't mind motion. */
function roll(video) {
  if (!video || matchMedia("(prefers-reduced-motion: reduce)").matches || navigator.connection?.saveData) return null;
  if (route === "game-formula-slime") source(video, formula()); else video.src = "film/slimefall.mp4";
  const eye = new IntersectionObserver(all => { if (all.at(-1).isIntersecting) video.play()?.catch?.(() => {}); else video.pause(); });
  eye.observe(video);
  return () => eye.disconnect();
}

const missing = `<section class="page wrap"><a class="back" href="#games">${icon(BACK)}All games</a><div class="empty"><p>That game isn't here. It may have been taken down.</p><a class="button bright" href="#games">See the games</a></div></section>`;

function warning(g) {
  if (g.status === "waiting") return `<p class="note good">Thanks for sharing. A person checks each maker's first game, so for now only you can see this page.</p>`;
  if (g.needs === "webgpu" && !navigator.gpu) return `<p class="note">This game needs WebGPU, which this browser doesn't have. Try an up-to-date Chrome, or Safari 26 or later.</p>`;
  return "";
}

function gamePage(id) {
  const g = store.games.find(x => x.id === id);
  if (!g) {
    view.innerHTML = store.state === "ready" ? missing : `<section class="page wrap">${store.state === "off" ? list() : `<div class="pulse" role="status" aria-label="Loading the game"></div>`}</section>`;
    return;
  }
  document.title = `${g.title} · Slime Games`;
  const others = shown().filter(x => x.id !== id).sort((a, b) => (b.maker === g.maker) - (a.maker === g.maker) || byVotes(a, b)).slice(0, 3);
  const host = g.play?.kind === "link" ? new URL(g.play.url).hostname.replace(/^www\./, "") : "";
  const table = [
    ["Kind", esc(g.genre)], ["Maker", esc(g.maker)],
    ["Runs on", esc(NEEDS[g.needs])],
    g.controls.length && ["Controls", esc(g.controls.join(", "))],
    host ? ["Plays at", esc(host)] : g.play && ["Plays", "On this page"],
    g.play?.size && ["Size", size(g.play.size)],
    g.source && ["Source", `<a href="${esc(g.source)}" target="_blank" rel="noopener noreferrer">${esc(new URL(g.source).hostname)}</a>`],
    ["Shared", day(g.at)],
  ].filter(Boolean);
  view.innerHTML = `<section class="page game">
    <div class="wrap"><a class="back" href="#games">${icon(BACK)}All games</a>
    ${warning(g)}
    </div>
    <div class="show">${FILMS.includes(g.id) && g.cover === `covers/${g.id}.webp` ? `<video id="show-film" poster="${esc(g.cover)}" muted loop playsinline preload="metadata" aria-hidden="true" tabindex="-1"></video>` : cover(g, true)}
      <div class="wrap title"><div><h1>${esc(g.title)}</h1><p>${esc(g.tagline)}</p></div><div class="actions">${starter(g, " start-game")}${vote(g, true)}</div></div></div>
    <div class="wrap">
    <div class="columns">
      <div>
        <div class="prose">${esc(g.about || g.tagline)}</div>
        <section class="talk" id="talk"><h2>Comments</h2><ul id="comments"></ul>${talkForm()}</section>
      </div>
      <aside><div class="glass-box"><dl class="facts">${table.map(([k, v]) => `<div><dt>${k}</dt><dd>${v}</dd></div>`).join("")}</dl></div>
        <div class="quiet"><button data-act="report">Report a problem</button>${g.mine || store.me?.admin ? `<button data-act="remove">Take this game down</button>` : ""}</div>
        <div id="ask"></div></aside>
    </div>
    ${others.length ? `<section class="more"><h2>More games</h2>${cards(others, "three")}</section>` : ""}
  </div></section>`;
  leave?.(); leave = roll($("show-film"));
  comments(id);
  store.loadComments(id).catch(() => {});
  const form = $("comment-form");
  if (form) form.onsubmit = async e => {
    e.preventDefault();
    const name = $("comment-name")?.value.trim(), text = $("comment-text").value.trim(), bad = $("comment-bad");
    bad.hidden = true;
    if ($("comment-name") && !name) { bad.textContent = "Add a name, so people know who's talking."; bad.hidden = false; return $("comment-name").focus(); }
    if (!text) { bad.textContent = "Write something first."; bad.hidden = false; return $("comment-text").focus(); }
    const go = form.querySelector("button");
    go.disabled = true;
    try {
      await store.comment(id, name, text);
      if (name) remember.set("name", name);
      $("comment-text").value = "";
    } catch (err) { bad.textContent = why(err, "Your comment wasn't posted. Try again."); bad.hidden = false; }
    go.disabled = false;
  };
}
function talkForm() {
  if (store.signIn && !store.me) return `<a class="button glass" href="${store.signIn}?back=${encodeURIComponent(location.hash)}">Sign in with email to comment</a>`;
  return `<form id="comment-form" novalidate>
    ${store.preview ? `<div class="field"><label for="comment-name">Your name</label><input type="text" id="comment-name" maxlength="40" autocomplete="nickname" value="${esc(remember.get("name") || "")}"></div>` : ""}
    <div class="field"><label for="comment-text">Your comment</label><textarea id="comment-text" maxlength="1000" style="min-height:104px"></textarea></div>
    <p class="bad" id="comment-bad" role="alert" hidden></p><button class="button glass">Post comment</button></form>`;
}
function comments(id) {
  const box = $("comments");
  if (!box) return;
  const all = store.comments(id);
  const html = all.length ? all.map(c => `<li>${c.mine || store.me?.admin ? `<button data-unsay="${esc(c.id)}">Delete</button>` : ""}<b>${esc(c.name)}</b><span>${day(c.at)}</span><p>${esc(c.text)}</p></li>`).join("") : `<li>No comments yet.</li>`;
  if (box.dataset.was !== html) { box.innerHTML = html; box.dataset.was = html; }
}
const why = (err, words) => err?.code === "quota_exceeded" ? "The preview's storage is full, so nothing new can be saved." : err?.status ? err.message : words;

// ------------------------------------------------------------------ player

let back, held;
async function play(g) {
  const from = await store.source(g).catch(() => null);
  if (!from) return say("This game's file is still on the device that shared it. Files don't travel in the preview.");
  // A shared game is someone else's code. The sandbox gives it a page of its
  // own with no way to reach this one, the reader's account or another game.
  const frame = document.createElement("iframe");
  frame.setAttribute("sandbox", "allow-scripts allow-pointer-lock");
  frame.setAttribute("allow", "fullscreen; gamepad; autoplay");
  frame.referrerPolicy = "no-referrer";
  frame.title = g.title;
  if (from.srcdoc) frame.srcdoc = from.srcdoc; else frame.src = from.src;
  $("player-name").textContent = g.title;
  $("player-box").replaceChildren(frame);
  $("player-full").hidden = !document.fullscreenEnabled;
  $("player").hidden = false;
  back = document.activeElement;
  held = scrollY;
  document.documentElement.style.overflow = "hidden";
  frame.onload = () => frame.focus();
  $("player-close").focus();
}
function stop() {
  if ($("player").hidden) return;
  if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
  $("player-box").replaceChildren();
  $("player").hidden = true;
  document.documentElement.style.overflow = "";
  scrollTo(0, held);
  back?.focus?.({ preventScroll: true });
}
$("player-close").onclick = stop;
$("player-full").onclick = () => $("player").requestFullscreen?.().catch(() => say("This browser kept the game in its window."));
$("player").addEventListener("keydown", e => {
  if (e.key === "Escape") stop();
  if (e.key === "Tab" && !e.shiftKey && document.activeElement === [...$("player").querySelectorAll("button:not([hidden]), iframe")].at(-1)) { e.preventDefault(); $("player-close").focus(); }
});

// ------------------------------------------------------------------- share

const blank = () => ({ how: "link", url: "", title: "", tagline: "", about: "", genre: "", controls: [], needs: "", source: "", maker: "" });
let draft = { ...blank(), ...(remember.get("draft") || {}) }, picture = null, file = null;

function sharePage() {
  if (store.signIn && store.state !== "ready") {
    view.innerHTML = store.state === "loading"
      ? '<section class="page wrap"><h1>Share a game</h1><p role="status">Checking sign-in…</p></section>'
      : '<section class="page wrap"><h1>Share a game</h1><p>Couldn’t load your account.</p><button data-act="reload">Try again</button></section>';
    return;
  }
  if (store.signIn && !store.me) {
    view.innerHTML = `<section class="page wrap"><h1>Share a game</h1><p class="intro">We'll email you a sign-in code. Your games and comments show a player name. Your email stays private.</p><a class="button bright" style="margin-top:26px" href="${store.signIn}?back=%23share">Sign in with email</a></section>`;
    return;
  }
  const pick = (name, type, all, on) => all.map(([v, t]) => `<label class="pick"><input type="${type}" name="${name}" value="${v}"${on(v) ? " checked" : ""}><span>${t}</span></label>`).join("");
  view.innerHTML = `<section class="page wrap"><h1>Share a game</h1>
    <p class="intro">Anything playable that's written in Slime, finished or not.</p>
    <div class="split"><div class="glass-box"><form id="share-form" novalidate>
      <fieldset class="field"><legend>How do people play it?</legend><div class="picks">${pick("how", "radio", [["link", "At a link"], ["file", "From one HTML file"]], v => v === draft.how)}</div></fieldset>
      <div class="field" id="by-link"><label for="url">Link to the game</label><input type="url" id="url" inputmode="url" autocapitalize="off" autocomplete="off" placeholder="https://" value="${esc(draft.url)}"><p class="help">It opens in a new tab.</p><p class="bad" id="url-bad" hidden></p></div>
      <div class="field" id="by-file"><span class="label" id="file-label">The game's HTML file</span><div class="file"><input type="file" id="file" accept=".html,.htm,text/html" aria-labelledby="file-label file-name">${icon("M10 13V3m-4 4 4-4 4 4M3 13v2.5A1.5 1.5 0 0 0 4.5 17h11a1.5 1.5 0 0 0 1.5-1.5V13")}<b id="file-name">${file ? esc(file.name) : "Choose a file"}</b></div>
        <p class="help">Up to 20 MB. Build with <code>--bundle-html</code> to make one. It can't save progress between visits.${store.preview ? " In this preview the file stays on this device." : ""}</p><p class="bad" id="file-bad" hidden></p></div>
      <div class="field"><label for="title">Name</label><input type="text" id="title" maxlength="40" autocomplete="off" value="${esc(draft.title)}"><p class="bad" id="title-bad" hidden></p></div>
      <div class="field"><label for="tagline">What is it, in one sentence?</label><input type="text" id="tagline" maxlength="100" autocomplete="off" value="${esc(draft.tagline)}"><p class="help" id="tagline-left"></p><p class="bad" id="tagline-bad" hidden></p></div>
      <div class="field"><span class="label" id="cover-label">Cover picture</span><div class="file"><input type="file" id="cover" accept="image/png,image/jpeg,image/webp" aria-labelledby="cover-label cover-name">${icon("M4.5 3h11A1.5 1.5 0 0 1 17 4.5v11a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 3 15.5v-11A1.5 1.5 0 0 1 4.5 3Zm-1.3 11 4.3-4.5 6 7M12 11l1.8-1.7L17 12.5M12.7 6.7h.01")}<b id="cover-name">${picture ? esc(picture.name) : "Choose a screenshot"}</b></div><p class="help">A moment of play works best.</p><p class="bad" id="cover-bad" hidden></p></div>
      <div class="field"><label for="about">More about it <span class="help">(optional)</span></label><textarea id="about" maxlength="2000">${esc(draft.about)}</textarea><p class="help">How to play, and what to try.</p></div>
      <div class="two">
        <div class="field"><label for="genre">Kind of game</label><select id="genre"><option value="">Choose one</option>${GENRES.map(n => `<option${n === draft.genre ? " selected" : ""}>${n}</option>`).join("")}</select><p class="bad" id="genre-bad" hidden></p></div>
        <div class="field"><label for="needs">What it needs</label><select id="needs"><option value="">Choose one</option>${Object.entries(NEEDS).map(([k, t]) => `<option value="${k}"${k === draft.needs ? " selected" : ""}>${t}</option>`).join("")}</select><p class="bad" id="needs-bad" hidden></p></div>
      </div>
      <fieldset class="field"><legend>Controls</legend><div class="picks">${pick("controls", "checkbox", CONTROLS.map(c => [c, c]), v => draft.controls.includes(v))}</div></fieldset>
      ${store.preview ? `<div class="field"><label for="maker">Maker</label><input type="text" id="maker" maxlength="40" autocomplete="nickname" value="${esc(draft.maker || remember.get("name") || "")}"><p class="help">Shown under the game.</p><p class="bad" id="maker-bad" hidden></p></div>` : ""}
      <div class="field"><label for="source">Link to the source <span class="help">(optional)</span></label><input type="url" id="source" inputmode="url" autocapitalize="off" autocomplete="off" placeholder="https://" value="${esc(draft.source)}"><p class="bad" id="source-bad" hidden></p></div>
      <div class="field"><label class="sure" for="sure"><input type="checkbox" id="sure"><span>It's written in Slime, and I made it or have the maker's permission.</span></label><p class="bad" id="sure-bad" hidden></p></div>
      <div><p class="bad" id="share-bad" role="alert" hidden></p><button class="button bright" id="send">Share it</button></div>
    </form></div>
    <aside class="preview" aria-hidden="true"><p class="label">How it will look</p><div id="look"></div></aside></div></section>`;
  const form = $("share-form");
  const read = () => {
    const box = new FormData(form);
    draft = { how: box.get("how"), controls: box.getAll("controls") };
    for (const k of ["url", "title", "tagline", "about", "genre", "needs", "source", "maker"]) draft[k] = $(k)?.value ?? "";
    remember.set("draft", draft);
    paint();
  };
  const paint = () => {
    $("by-link").hidden = draft.how !== "link";
    $("by-file").hidden = draft.how !== "file";
    $("tagline-left").textContent = `${100 - draft.tagline.length} characters left`;
    const g = { id: "preview", title: draft.title || "Your game", tagline: draft.tagline || "What it is, in one sentence.", genre: draft.genre || "Kind", maker: draft.maker || store.me?.name || "you", cover: picture?.url || "", votes: 0, voted: false, comments: 0 };
    $("look").innerHTML = cards([g]).replace(/<(\/?)a\b/g, "<$1span").replace(/<button[\s\S]*?<\/button>/, '<span class="vote">0</span>');
  };
  form.oninput = e => { if (e.target.type !== "file" && e.target.id !== "sure") read(); clearBad(e.target.id); };
  $("file").onchange = e => {
    const f = e.target.files[0];
    if (!f) return;
    if (!/\.html?$/i.test(f.name)) return flag("file", "That isn't an HTML file. Build the game with --bundle-html to get one.");
    if (f.size > FILE_LIMIT) return flag("file", `That file is ${size(f.size)}. The limit is 20 MB.`);
    file = f; clearBad("file");
    $("file-name").textContent = `${f.name}, ${size(f.size)}`;
  };
  $("cover").onchange = async e => {
    const f = e.target.files[0];
    if (!f) return;
    try {
      const old = picture?.url;
      picture = await crop(f);
      if (old) URL.revokeObjectURL(old);
      clearBad("cover");
      $("cover-name").textContent = f.name;
      paint();
    } catch { flag("cover", "That picture couldn't be opened. Try a PNG or JPEG at least 320 pixels wide."); }
  };
  form.onsubmit = e => { e.preventDefault(); read(); send(); };
  paint();
}

/** Cuts a picture to 16:10. Drawing it again also drops where it was taken. */
async function crop(f) {
  const url = URL.createObjectURL(f), im = new Image();
  im.src = url;
  try { await im.decode(); } finally { URL.revokeObjectURL(url); }
  const w = im.naturalWidth, h = im.naturalHeight;
  if (w < 320 || h < 200) throw new Error("small");
  const c = document.createElement("canvas"), k = Math.max(1280 / w, 800 / h);
  c.width = 1280; c.height = 800;
  c.getContext("2d").drawImage(im, (1280 - w * k) / 2, (800 - h * k) / 2, w * k, h * k);
  const blob = await new Promise((ok, no) => c.toBlob(b => b ? ok(b) : no(new Error("blob")), "image/jpeg", .86));
  return { blob, url: URL.createObjectURL(blob), name: f.name };
}

const flag = (id, words) => {
  const p = $(id + "-bad");
  p.textContent = words; p.hidden = false; p.id && $(id).setAttribute("aria-describedby", p.id);
  $(id).setAttribute("aria-invalid", "true");
};
const clearBad = id => { const p = id && $(id + "-bad"); if (p) { p.hidden = true; $(id).removeAttribute("aria-invalid"); } };

/** Everything wrong with a draft, as [field, words]. */
export function problems(d, has) {
  const out = [];
  if (d.how === "link" && !httpsUrl(d.url)) out.push(["url", d.url.trim() ? "Use a full address that starts with https://" : "Add the link where people can play."]);
  if (d.how === "file" && !has.file) out.push(["file", "Choose the game's HTML file."]);
  if (d.title.trim().length < 2) out.push(["title", "Give the game a name."]);
  if (d.tagline.trim().length < 10) out.push(["tagline", "Say what it is in a few more words."]);
  if (!has.cover) out.push(["cover", "Add a picture of the game."]);
  if (!d.genre) out.push(["genre", "Choose the closest one."]);
  if (!d.needs) out.push(["needs", "Choose what it needs to run."]);
  if (has.maker && !d.maker.trim()) out.push(["maker", "Add the name to show."]);
  if (d.source.trim() && !httpsUrl(d.source)) out.push(["source", "Use a full address that starts with https://, or leave it empty."]);
  if (!has.sure) out.push(["sure", "Tick this to share the game."]);
  return out;
}

async function send() {
  const wrong = problems(draft, { file: !!file, cover: !!picture, maker: store.preview, sure: $("sure").checked });
  for (const id of ["url", "file", "title", "tagline", "cover", "genre", "needs", "maker", "source", "sure"]) if ($(id)) clearBad(id);
  wrong.forEach(w => flag(...w));
  if (wrong.length) { const f = $(wrong[0][0]); f.focus({ preventScroll: true }); f.closest(".field").scrollIntoView({ block: "center" }); return; }
  const go = $("send"), bad = $("share-bad");
  bad.hidden = true; go.disabled = true; go.textContent = "Sharing";
  const { how, ...rest } = draft;
  const game = { ...rest, title: rest.title.trim(), tagline: rest.tagline.trim(), about: rest.about.trim(), maker: rest.maker.trim(), source: httpsUrl(rest.source), url: how === "link" ? httpsUrl(rest.url) : "" };
  try {
    const made = await store.share(game, picture, how === "file" ? file : null);
    if (game.maker) remember.set("name", game.maker);
    remember.set("draft", null);
    draft = blank(); picture = file = null;
    location.hash = "game-" + made.id;
    say(made.status === "waiting" ? "Shared. It goes on the board once it's been checked." : `${game.title} is on this week's board.`);
  } catch (err) {
    if (err?.field && $(err.field + "-bad")) flag(err.field, err.message);
    bad.textContent = why(err, "It wasn't shared. What you typed is still here, so try again."); bad.hidden = false;
    go.disabled = false; go.textContent = "Share it";
  }
}

// ----------------------------------------------------------- smaller pages

function howPage() {
  view.innerHTML = `<section class="page wrap"><h1>How it works</h1>
    <p class="intro">Find games made with Slime, and get yours played.</p>
    <ol class="steps">
      <li><h3>Build</h3>One command packs your game into a single HTML file.</li>
      <li><h3>Share</h3>Add the file or a link, one sentence and a screenshot.</li>
      <li><h3>Climb</h3>Every vote moves it up. A new board starts on Monday.</li>
    </ol>
    <div class="qa">
      <div><h3>Is it safe to play a stranger's game?</h3><p>A game that plays here runs in a sealed frame. It can't reach this site, your account or other games. A game at a link runs on its maker's own site.</p></div>
      <div><h3>Who checks the games?</h3><p>${store.preview ? "On the real site, a person checks each maker's first game before it shows. In this preview, games show right away." : "A person checks each maker's first game before it shows. Later ones go up right away."} Anyone can report a game.</p></div>
      <div><h3>How many votes do I get?</h3><p>One for each game, and you can take it back. Voting for your own is fine.</p></div>
      <div><h3>What counts as a game?</h3><p>Anything you can play that's written in Slime. Small, strange and unfinished are all welcome.</p></div>
      <div><h3>What is Slime?</h3><p>A programming language for games and other things that have to be fast. See <a href="#numbers">the numbers</a>, or read more at <a href="https://slimelang.org" target="_blank" rel="noopener">slimelang.org</a>.</p></div>
    </div></section>`;
}
const FILES = { metal: "Liquid metal: its shape, then the light it throws back.", flow: "Particles in a wind that follows the outline of a letter." };
async function sourcePage(name = "metal") {
  view.innerHTML = `<section class="page wrap"><div class="top"><h1>The code</h1><p>The two live scenes on this site. The compiler turns each file into WebAssembly and a shader.</p></div>
    <div class="pills" role="group" aria-label="File">${Object.keys(FILES).map(f => `<button class="pill" data-file="${f}" aria-pressed="${f === name}">${f}.slime</button>`).join("")}</div>
    <div class="glass-box code"><p>${FILES[name]}</p><pre tabindex="0"><code id="code">Loading</code></pre></div></section>`;
  const text = await fetch(`show/${name}.slime.txt`).then(r => r.ok ? r.text() : Promise.reject()).catch(() => "The file couldn't be loaded.");
  if ($("code") && view.querySelector(`[data-file="${name}"][aria-pressed=true]`)) $("code").textContent = text;
}
function numbersPage() {
  view.innerHTML = NUMBERS;
  leave = wake($);
}

// ------------------------------------------------------------- the review page

function reviewPage() {
  if (!store.me?.admin) { view.innerHTML = missing; return; }
  const waiting = store.games.filter(g => g.status === "waiting"), told = store.reports();
  const name = id => store.games.find(g => g.id === id)?.title || "A game that's gone";
  view.innerHTML = `<section class="page wrap"><h1>Review</h1><p class="intro">Only you can see this page.</p>
    <div class="talk"><h2>Waiting for a check</h2><ul>${waiting.map(g => `<li><button data-approve="${esc(g.id)}">Show it</button><b><a href="#game-${esc(g.id)}">${esc(g.title)}</a></b><span>by ${esc(g.maker)}</span><p>${esc(g.tagline)}</p></li>`).join("") || "<li>Nothing is waiting.</li>"}</ul></div>
    <div class="talk"><h2>Reports</h2><ul>${told.map(r => `<li><button data-dismiss="${esc(r.id)}">Dismiss</button><b><a href="#game-${esc(r.game)}">${esc(name(r.game))}</a></b><span>${day(r.at)}</span><p>${esc(r.why)}</p></li>`).join("") || "<li>No reports.</li>"}</ul></div></section>`;
}

// ----------------------------------------------------------------- routing

/** Where the reader was on this step of their history, so going back lands there. */
let y = 0, step = 0;
const places = new Map(), stamp = Math.random().toString(36).slice(2);
addEventListener("scroll", () => { y = scrollY; }, { passive: true });
try { history.scrollRestoration = "manual"; } catch {}
function place() {
  places.set(step, y);
  try {
    if (history.state?.stamp !== stamp) history.replaceState({ stamp, step: places.size }, "");
    step = history.state.step;
  } catch { return 0; }
  return places.get(step) || 0;
}

const FIXED = { home: homePage, games: gamesPage, numbers: numbersPage, share: sharePage, "how-it-works": howPage, source: sourcePage, review: reviewPage };
function go() {
  const at = decodeURIComponent(location.hash.slice(1));
  const next = at !== "home" && (at.startsWith("game-") || Object.hasOwn(FIXED, at)) ? at : "home";
  stop();
  const from = place(), moved = next !== route;
  if (moved || !view.firstChild) {
    route = next; drawn = "";
    leave?.(); leave = null;
    document.title = { games: "Games · Slime Games", numbers: "Technology · Slime Games", share: "Share a game · Slime Games", "how-it-works": "How it works · Slime Games", source: "The code · Slime Games" }[next] || "Slime Games";
    const tab = next.startsWith("game-") ? "games" : next;
    for (const a of $("menu").querySelectorAll("[data-tab]")) a.dataset.tab === tab ? a.setAttribute("aria-current", "page") : a.removeAttribute("aria-current");
    paint();
  }
  if (moved || at === "top") { scrollTo(0, at === "top" ? 0 : from); y = scrollY; const h = view.querySelector("h1"); h?.setAttribute("tabindex", "-1"); if (started) h?.focus({ preventScroll: true }); }
}
let started = false;
function paint() {
  if (route.startsWith("game-")) gamePage(route.slice(5));
  else FIXED[route]();
  drawn = print();
}
/** What the current view was drawn from, votes and comments aside. */
function print() {
  // On a game's own page only that game counts, so news about another one
  // never wipes a comment someone is halfway through writing.
  const g = store.games.filter(g => !route.startsWith("game-") || g.id === route.slice(5)).map(g => [g.id, g.title, g.tagline, g.about, g.status, g.cover, g.at, g.mine]);
  return JSON.stringify([route, store.state, store.me?.id, store.me?.admin, g, route === "review" && store.reports()]);
}
function redraw(force) {
  account();
  if (route === "home") {
    if (force || drawn !== print()) { $("board").innerHTML = board(); drawn = print(); }
    $("hero-play").hidden = store.state === "ready" && !shown().some(g => g.play?.url === FORMULA);
  } else if (route === "games") {
    chips(["All", ...GENRES.filter(n => shown().some(g => g.genre === n))]);
    // Votes change numbers where they stand. Rows only move on the next visit,
    // so nothing slides out from under a thumb.
    if (force || drawn !== print()) { $("list").innerHTML = list(); drawn = print(); }
  } else if (route.startsWith("game-") || route === "review") {
    if (drawn !== print()) paint();
    comments(route.slice(5));
  } else if (route === "share" && drawn !== print() && (!store.me || !view.querySelector("form#share-form"))) paint();
  for (const b of document.querySelectorAll("[data-vote]")) {
    const g = store.games.find(x => x.id === b.dataset.vote);
    if (!g) continue;
    b.setAttribute("aria-pressed", g.voted);
    b.setAttribute("aria-label", voteLabel(g));
    b.querySelector("[data-count]").textContent = g.votes;
    const w = b.querySelector("[data-word]");
    if (w) w.textContent = g.voted ? "Voted" : "Vote";
  }
  for (const p of document.querySelectorAll("[data-facts]")) {
    const g = store.games.find(x => x.id === p.dataset.facts);
    if (g) p.innerHTML = facts(g);
  }
}
function account() {
  const waiting = store.me?.admin ? store.games.filter(g => g.status === "waiting").length + store.reports().length : 0;
  const html = (store.me?.admin ? `<a href="#review">Review${waiting ? ` (${waiting})` : ""}</a>` : "")
    + (store.signIn && store.state === "ready" ? store.me ? `<button data-act="signout">Sign out</button>` : `<a href="${store.signIn}">Sign in</a>` : "");
  if ($("account").innerHTML !== html) $("account").innerHTML = html;
}


/** A question in the page, since the preview can't open the browser's own. */
function ask(words, action, field, run) {
  $("ask").innerHTML = `<form class="note" style="display:grid;gap:12px;margin-top:8px"><b>${words}</b>${field ? `<textarea id="ask-text" maxlength="500" aria-label="${words}" style="min-height:90px"></textarea>` : ""}<p class="bad" role="alert" hidden></p><div class="actions"><button class="button bright">${action}</button><button type="button" class="button glass">Cancel</button></div></form>`;
  const form = $("ask").firstChild, bad = form.querySelector(".bad");
  form.querySelector("[type=button]").onclick = () => $("ask").replaceChildren();
  form.querySelector("textarea, button").focus();
  form.onsubmit = async e => {
    e.preventDefault();
    const text = $("ask-text")?.value.trim();
    if (field && !text) { bad.textContent = "Say what's wrong first."; bad.hidden = false; return; }
    try { await run(text); $("ask")?.replaceChildren(); } catch (err) { bad.textContent = why(err, "That didn't work. Try again."); bad.hidden = false; }
  };
}

document.addEventListener("click", async e => {
  const b = e.target.closest("button, a");
  if (!b) return;
  if (b.matches("a[href^='#']")) {
    // Pressing a link to where you already are should still take you there.
    if (b.getAttribute("href") === location.hash) { e.preventDefault(); go(); scrollTo(0, 0); }
    return;
  }
  const d = b.dataset, g = store?.games.find(x => x.id === route.slice(5));
  if (d.vote) {
    const game = store.games.find(x => x.id === d.vote);
    if (store.signIn && !store.me) { say("Sign in to vote.", ["Sign in", store.signIn]); return; }
    if (!game || b.disabled) return;
    b.disabled = true;
    const up = !game.voted;
    try { await store.vote(d.vote, up); } catch (err) { say(why(err, err?.message?.startsWith("Voting") ? err.message : "Your vote wasn't saved. Try again.")); }
    b.disabled = false;
  } else if (d.genre) { look.genre = d.genre; redraw(true); $("chips").querySelector(`[data-genre="${d.genre}"]`)?.focus(); }
  else if (d.unsay) store.removeComment(d.unsay, g?.id).catch(() => say("The comment wasn't deleted. Try again."));
  else if (d.approve) store.approve(d.approve).then(() => say("It's on the board."), () => say("That didn't work. Try again."));
  else if (d.dismiss) store.dismiss(d.dismiss).catch(() => say("That didn't work. Try again."));
  else if (d.play) play(store.games.find(x => x.id === d.play));
  else if (d.file) { await sourcePage(d.file); view.querySelector(`[data-file="${d.file}"]`)?.focus({ preventScroll: true }); }
  else if (d.act === "clear") { look.genre = "All"; look.find = ""; gamesPage(); }
  else if (d.act === "reload") location.reload();
  else if (d.act === "signout") store.signOut().catch(() => say("Couldn’t sign out. Try again."));
  else if (d.act === "report") ask("What's wrong with this game?", "Send report", true, async t => { await store.report(g.id, t); say("Thanks. The report is in."); });
  else if (d.act === "remove") ask(`Take ${esc(g.title)} down for good?`, "Take it down", false, async () => { await store.remove(g.id); location.hash = "games"; say(`${g.title} is gone.`); });
});
$("copy").onclick = async () => {
  try { await navigator.clipboard.writeText($("command").textContent); $("copy").textContent = "Copied"; }
  catch { getSelection().selectAllChildren($("command")); $("copy").textContent = "Selected"; }
  setTimeout(() => $("copy").textContent = "Copy", 2000);
};

look.sort = remember.get("sort") === "new" ? "new" : "top";
addEventListener("hashchange", () => { started = true; go(); });
store = await open();
store.onChange(() => redraw());
go();
redraw();
const edge = new IntersectionObserver(all => $("header").classList.toggle("solid", !all.at(-1).isIntersecting));
edge.observe($("edge"));
