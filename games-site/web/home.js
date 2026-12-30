// The front page: the film, the board, a frame in layers, the numbers and two
// scenes that run while you read. app.js fills in the board.
import { film, sparks, chrome } from "./scenes.js";

/** When each shot starts, in seconds. ../footage/README.md says how it was filmed. */
export const SHOTS = [["Singapore", 0], ["Istanbul", 2.5], ["London", 5], ["Monaco", 7.25], ["Edinburgh", 8.834]];
export const FORMULA = "https://formula-slime.vercel.app/";

const LAYERS = [
  ["depth", "Depth", "How far away everything is. Brighter is closer."],
  ["shape", "Shape", "Which way every surface faces, so light knows where to land."],
  ["motion", "Motion", "Where every point is heading. This is what blurs the wheel."],
  ["light", "Light", "Lamps, shadows and reflections, before any blur."],
  ["final", "Finished", "All of it together, as you see it when you play."],
];
const picture = ([id, name], i) => `<picture><source srcset="frame/${id}-tall.webp" media="(max-width: 700px)" width="864" height="1080"><img class="layer" data-layer="${id}" style="--i:${i}" src="frame/${id}.webp" width="1920" height="1080" alt="${name} of one frame of Formula Slime" loading="lazy" decoding="async"></picture>`;
const slider = (id, name, value) => `<label class="slide"><span>${name}</span><input type="range" id="${id}" min="0" max="100" value="${value}"></label>`;

export const HOME = `
<section class="hero" id="film" aria-label="Slime Games">
  <video muted loop playsinline preload="metadata" tabindex="-1" aria-hidden="true"></video>
  <div class="hero-in wrap">
    <h1>Every frame<br>is code.</h1>
    <p>Play games written in Slime, vote for the best and share your own.</p>
    <div class="actions"><a class="button bright" id="hero-play" href="${FORMULA}" target="_blank" rel="noopener noreferrer">Play Formula Slime</a><a class="button glass" href="#games">See all games</a></div>
  </div>
  <div class="reel wrap"><button class="halt" aria-label="Pause the film"><i></i></button>
    <div class="shots" role="group" aria-label="Shots from Formula Slime">${SHOTS.map(([name], i) => `<button data-shot="${i}"><span>${name}</span><i></i></button>`).join("")}</div></div>
</section>

<section class="band wrap" id="board-band">
  <div class="head"><h2 id="board-name">This week</h2><a class="more-link" href="#games">All games</a></div>
  <div id="board"></div>
</section>

<section class="frame-band" aria-labelledby="frame-name">
  <div class="wrap head"><h2 id="frame-name">One frame, taken apart.</h2><p>The real layers behind one moment of Formula Slime.</p></div>
  <div class="layers" id="layers">${LAYERS.map(picture).join("")}</div>
  <div class="wrap under"><div class="pills" role="group" aria-label="Layer">
    <button class="pill" data-show="" aria-pressed="true">All</button>${LAYERS.map(([id, name]) => `<button class="pill" data-show="${id}" aria-pressed="false">${name}</button>`).join("")}</div>
    <p id="layer-says" aria-live="polite">Left to right: depth, shape, motion, light, finished.</p></div>
  <dl class="wrap figures">
    <div><dt>lines of Slime</dt><dd>14,145</dd></div>
    <div><dt>picture, model or sound files</dt><dd>0</dd></div>
    <div><dt>physics steps a second</dt><dd>480</dd></div>
    <div><dt>for the whole game</dt><dd>928<small> KB</small></dd></div>
  </dl>
</section>

<section class="scene" aria-labelledby="sparks-name">
  <picture class="stand-in"><source srcset="art/sparks-tall.webp" media="(max-width: 700px)"><img src="art/sparks.webp" alt="" loading="lazy"></picture><canvas id="sparks" aria-hidden="true"></canvas>
  <div class="wrap scene-in"><h2 id="sparks-name"><span id="sparks-count">100,000</span> particles. One&nbsp;core.</h2>
    <p id="sparks-says">Slime moves every one of them, every frame.</p>
    <a class="button glass" href="#numbers">See the numbers</a></div>
</section>

<section class="scene metal-band" aria-labelledby="metal-name">
  <picture class="stand-in"><source srcset="art/metal-tall.webp" media="(max-width: 700px)"><img src="art/metal.webp" alt="" loading="lazy"></picture><canvas id="metal" aria-hidden="true"></canvas>
  <div class="wrap metal-in"><div><h2 id="metal-name">Shaders are Slime&nbsp;too.</h2>
    <p>One short file makes this metal, shape and light. There's no second language to learn.</p></div>
    <div class="dials">${slider("melt", "Melt", 40)}${slider("bands", "Bands", 20)}${slider("split", "Color split", 50)}<a class="more-link" href="#source">Read its code</a></div></div>
</section>`;

/** Starts what moves on the front page. Returns how to stop it all. */
export function wakeHome($) {
  const ends = [film($("film"), SHOTS.map(s => s[1]))];
  const box = $("layers"), says = $("layer-says"), all = says.textContent;
  for (const b of document.querySelectorAll("[data-show]")) b.onclick = () => {
    const id = b.dataset.show;
    for (const x of document.querySelectorAll("[data-show]")) x.setAttribute("aria-pressed", x === b);
    for (const im of box.querySelectorAll(".layer")) im.classList.toggle("whole", im.dataset.layer === id);
    says.textContent = LAYERS.find(l => l[0] === id)?.[2] || all;
  };
  const s = sparks($("sparks"), { tell(n, ms) {
    $("sparks-count").textContent = n.toLocaleString("en-US");
    $("sparks-says").innerHTML = `Slime is moving them on this device in <b>${ms < .1 ? "under 0.1" : ms.toFixed(1)}\u00a0ms</b> a frame.`;
  } });
  const tall = matchMedia("(max-width: 700px)").matches;
  const m = chrome($("metal"), tall ? "S" : "SLIME", tall ? { room: .66, lift: .31 } : { lift: matchMedia("(max-width: 1000px)").matches ? .3 : .4 });
  $("melt").oninput = e => m.set("melt", e.target.value / 100);
  $("bands").oninput = e => m.set("bands", e.target.value / 100);
  $("split").oninput = e => m.set("split", e.target.value / 100);
  ends.push(() => s.end(), () => m.end());
  return () => ends.forEach(f => f());
}
