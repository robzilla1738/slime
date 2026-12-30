// The technology page. Each number says what was measured, on what and when,
// and links to the code or the record behind it. ../measurements holds the race.
import { sparks } from "./scenes.js";

const REPO = "https://github.com/robzilla1738/slime/blob/main/";
const see = (path, words) => `<a href="${REPO}${path}" target="_blank" rel="noopener">${words}</a>`;
const bars = (unit, rows) => {
  const top = Math.max(...rows.map(r => r[1]));
  return `<ul class="bars">${rows.map(([name, n, ours]) => `<li${ours ? ' class="ours"' : ""}><span>${name}</span><b>${n} ${unit}</b><i style="--n:${(n / top * 100).toFixed(1)}" aria-hidden="true"></i></li>`).join("")}</ul>`;
};
const part = (big, name, body) => `<section class="part"><div class="part-head">${big ? `<b class="vast">${big}</b>` : ""}<h2>${name}</h2></div><div class="part-body">${body}</div></section>`;
const how = body => `<details class="how"><summary>How it was measured</summary><p>${body}</p></details>`;
const COUNTS = [25000, 50000, 100000, 200000];

export const NUMBERS = `<section class="page">
  <div class="wrap top"><h1>Technology</h1><p>What Slime does for games today, including where it loses. Measured on version 0.0.8 unless it says otherwise.</p></div>

  <section class="bench" aria-labelledby="bench-name">
    <picture class="stand-in"><source srcset="art/sparks-tall.webp" media="(max-width: 700px)"><img src="art/sparks.webp" alt="" loading="lazy"></picture><canvas id="bench" aria-hidden="true"></canvas>
    <div class="wrap bench-in"><h2 id="bench-name">Test it on this device</h2>
      <p>How many particles should Slime move every frame?</p>
      <div class="pills" role="group" aria-label="Particles">${COUNTS.map(n => `<button class="pill" data-count-of="${n}" aria-pressed="false">${n.toLocaleString("en-US")}</button>`).join("")}</div>
      <output id="bench-says"></output></div>
  </section>

  <div class="wrap parts">
  ${part("0.14<small> ms</small>", "to move 100,000 particles one step", `
    <p>Gravity, movement and four walls, on one core. The bars show 40 steps, with making the particles included.</p>
    ${bars("ms", [["Slime", 5.72, true], ["Rust, arrays split by hand", 5.99], ["Rust, ordinary structs", 11.01]])}
    <p>Slime stores each field in its own column for you. That puts it about level with hand-tuned Rust, and nearly twice as fast as the ordinary kind.</p>
    ${how(`Middle value of 480 runs each on 30 December 2026. Slime 0.0.8 and Rust 1.100.1, both optimized for plain x86-64, on one core of a shared Intel Xeon server at 2.1 GHz. Rust ran without overflow checks, as its release builds do, and Slime kept its own. Every version got the same answer. ${see("bench/slime/particles.slime", "Slime code")}, ${see("bench/rust/benches.rs", "Rust code")}.`)}`)}
  ${part("", "Where Rust wins", `
    <p>Clearing out dead particles. To make 50,000 and remove half, Slime takes 38% longer than ordinary Rust.</p>
    ${bars("ms", [["Slime", 0.72, true], ["Rust, arrays split by hand", 0.64], ["Rust, ordinary structs", 0.52]])}
    <p>Making sound is close to a tie: 0.30 ms for Slime and 0.31 ms for Rust.</p>
    ${how(`Same machine, day and settings as above, with 1,520 runs each. The sound is 200 blocks of a four-voice synth. ${see("bench/slime/retain_filter.slime", "Slime clearing code")}, ${see("bench/slime/dsp.slime", "Slime synth code")}, ${see("bench/rust/benches.rs", "Rust code for both")}.`)}`)}
  ${part("928<small> KB</small>", "for five cities and twenty cars", `
    <p>A finished game is one file, with its pictures and sound inside.</p>
    ${bars("KB", [["Atlas, an island with 3,527 trees", 57, true], ["Asteroids", 93, true], ["Slimefall, six worlds and their bosses", 447, true], ["Apex Vela, a coast circuit", 670, true], ["Formula Slime, five cities", 928, true]])}
    ${how(`Sizes before zipping. Atlas and Asteroids were built with Slime 0.0.8 on 30 December 2026, and Formula Slime the same day with the compiler on its own branch. Slimefall and Apex Vela are the files you play here, built on 24 December. The tree count comes from a ${see("bench/v06/showcase/README.md", "0.0.6 test run")}.`)}`)}
  ${part("0", "picture, model or sound files", `
    <p>Both racing games make every shape, texture and sound from Slime code while they load and play.</p>
    <dl class="tiles">
      <div><dt>lines of Slime in Formula Slime</dt><dd>14,145</dd></div>
      <div><dt>physics steps a second in it</dt><dd>480</dd></div>
      <div><dt>triangles in Apex Vela's busiest frame</dt><dd>1.5<small> million</small></dd></div>
      <div><dt>of game code in its typical frame, at most</dt><dd>1.7<small> ms</small></dd></div>
    </dl>
    ${how(`Formula Slime was counted on 30 December 2026, and its physics rate comes from its own notes. Apex Vela was counted and timed on 24 December. Its frame time covers five runs of 1,200 frames on an Intel Xeon server, where the middle frame took 0.9 to 1.7 ms and the slowest took 7.8 ms. Drawing isn't included.`)}`)}
  ${part("11,620", "frames of a race, played twice and identical", `
    <p>The cars, the sound and four pictures all matched. That's what replays and ghost cars need.</p>
    ${how(`Two runs of Apex Vela on one Apple M5 Max with Slime 0.0.6, with 18.6 million samples of sound. It wasn't compared between different machines. ${see("bench/v06/showcase/README.md", "How it was run")}, ${see("bench/v06/showcase/apple-m5-max-race.jsonl", "the record")}.`)}`)}
  ${part("", "Change a line, play it again", `
    <p>A full, optimized web build, from code to a file you can play. There's no garbage collector in it to pause a game.</p>
    ${bars("s", [["Asteroids", 0.8, true], ["Formula Slime", 7.3, true], ["Apex Vela", 8.2, true]])}
    ${how(`The slowest build seen for each, on a 4-core share of an Intel Xeon server. Asteroids and Formula Slime were timed on 30 December 2026, and Apex Vela on 24 December. ${see("README.md", "How Slime handles memory")}.`)}`)}
  ${part("", "What isn't proven yet", `
    <ul class="plain">
      <li>Slime is a very early preview. ${see("README.md", "Its own notes")} warn that it can generate incorrect code and that the language will change.</li>
      <li>The races against Rust ran on one server processor. Other chips will differ.</li>
      <li>Nobody has timed these games on real phones.</li>
      <li>Nothing here was tested against Unity, Godot or Unreal.</li>
    </ul>`)}
  </div></section>`;

/** Runs the test when a count is chosen, and lets bars grow as they come into view. Returns how to stop. */
export function wake($) {
  let s = null;
  const says = $("bench-says"), picks = [...document.querySelectorAll("[data-count-of]")];
  const tell = (n, ms) => {
    const share = ms / (1000 / 60) * 100;
    says.innerHTML = `<b>${ms < .1 ? "under 0.1" : ms.toFixed(1)}<small> ms</small></b> for ${n.toLocaleString("en-US")} particles, ${share > 100 ? "too slow for 60 frames a second" : `${share < 1 ? "under 1" : Math.round(share)}% of a frame at 60 a second`}. Drawing isn't counted.`;
  };
  for (const b of picks) b.onclick = () => {
    const n = +b.dataset.countOf;
    for (const x of picks) x.setAttribute("aria-pressed", x === b);
    says.textContent = "Measuring";
    if (s) s.count = n;
    else s = sparks($("bench"), { count: n, most: COUNTS.at(-1), fixed: true, tell, failed: () => { says.textContent = "This browser can't run the test. It needs WebGL 2."; for (const x of picks) x.disabled = true; } });
  };
  const watch = new IntersectionObserver(all => all.forEach(x => { if (x.isIntersecting) { x.target.classList.add("seen"); watch.unobserve(x.target); } }), { threshold: .3 });
  document.querySelectorAll(".bars").forEach(b => watch.observe(b));
  return () => { watch.disconnect(); s?.end(); };
}
