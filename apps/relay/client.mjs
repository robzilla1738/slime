import { engine } from "./engine.mjs";
const sim = await engine(await (await fetch("/out/relay.wasm")).arrayBuffer());
const $ = (selector) => document.querySelector(selector);
const canvas = $("canvas"),
  c = canvas.getContext("2d");
c.scale(1.5, 1.5);
const cream = "#fff5cf",
  coral = "#ff7056",
  lime = "#cff454",
  navy = "#063342";
function oval(x, y, w, h, color, angle = 0) {
  c.fillStyle = color;
  c.beginPath();
  c.ellipse(x, y, w, h, angle, 0, Math.PI * 2);
  c.fill();
}
function line(x, y, x2, y2, width, color) {
  c.lineWidth = width;
  c.strokeStyle = color;
  c.lineCap = "round";
  c.beginPath();
  c.moveTo(x, y);
  c.lineTo(x2, y2);
  c.stroke();
}
function palm(x, y, r) {
  oval(x + 5, y + 7, r * 1.2, r, "#07392f4f");
  for (let i = 0; i < 8; i++) {
    const a = i * 0.785 + 0.3;
    oval(
      x + Math.cos(a) * r * 0.6,
      y + Math.sin(a) * r * 0.6,
      r * 0.79,
      r * 0.24,
      ["#187c54", "#349852", "#8abd44", "#539e39"][i % 4],
      a,
    );
  }
  oval(x, y, 4, 4, "#ffd15f");
}
function island(x, y, r) {
  for (const [extra, color] of [
    [37, "#27c5be"],
    [22, "#71e3ce"],
    [13, "#dcfff1"],
    [9, "#edb45e"],
    [4, "#ffe19a"],
  ]) {
    for (const [dx, dy, f] of [
      [0, 0, 1],
      [0.95, 0.16, 0.5],
      [-0.87, -0.15, 0.52],
    ]) {
      oval(x + r * dx, y + r * dy, r * f + extra, r * 0.48 * f + extra, color);
    }
  }
  for (const t of [-0.65, 0.3, 0.8])
    palm(
      x + r * t,
      y + (y < 270 ? 1 : -1) * r * 0.25,
      r * (t === 0.3 ? 0.4 : 0.27),
    );
}
const sea = c.createRadialGradient(480, 270, 30, 480, 270, 535);
sea.addColorStop(0, "#075b78");
sea.addColorStop(0.73, "#008f9b");
sea.addColorStop(1, "#1db9af");
c.fillStyle = sea;
c.fillRect(0, 0, 960, 540);
let seed = 33;
function random() {
  seed = (seed * 16807) % 2147483647;
  return seed / 2147483647;
}
for (let i = 0; i < 430; i++)
  oval(
    random() * 960,
    random() * 540,
    3 + random() * 16,
    1 + random() * 2,
    i % 2 ? "#093d5f17" : "#87e8ed1c",
    -0.13,
  );
for (const args of [
  [35, 0, 83],
  [95, 544, 68],
  [824, -21, 66],
  [976, 22, 88],
  [945, 530, 96],
  [295, -26, 44],
  [742, 566, 62],
])
  island(...args);
for (const y of [56, 484]) {
  line(150, y, 810, y, 2, "#dcfff192");
  for (let x = 150; x <= 810; x += 30) {
    oval(x, y + 3, 5, 5, "#00374b55");
    oval(x, y, 4, 4, x % 60 ? cream : "#ffab4f");
  }
}
c.setLineDash([7, 13]);
line(480, 66, 480, 474, 2, "#d3ffff7d");
c.setLineDash([]);
c.lineWidth = 2;
c.strokeStyle = "#aeffff65";
c.beginPath();
c.arc(480, 270, 85, 0, 7);
c.stroke();
const background = document.createElement("canvas");
background.width = canvas.width;
background.height = canvas.height;
background.getContext("2d").drawImage(canvas, 0, 0);
function boat(x, y, tint, d) {
  c.save();
  c.translate(x, y);
  c.scale(d, 1);
  oval(-5, 7, 23, 67, "#002d3e70");
  line(-8, -52, -8, 52, 24, navy);
  line(-8, -52, -8, 52, 18, cream);
  line(-8, -52, -8, 52, 13, tint);
  line(7, -50, 7, 50, 14, navy);
  line(7, -50, 7, 50, 9, tint);
  for (const j of [-32, 32]) line(-11, j, 6, j, 6, navy);
  oval(-7, 0, 14, 26, navy);
  oval(-7, -2, 11, 20, tint);
  oval(-7, -4, 8, 11, cream);
  oval(-4, -6, 5, 8, "#116579");
  c.restore();
}
const token = (sessionStorage.relay ??= crypto.randomUUID());
const stream = new EventSource("/stream?key=" + token);
let seat,
  generation,
  snapshot,
  received = 0,
  target = 270,
  seq = 0;

function panel(title, desc = "", link = false, again = false) {
  $("aside").hidden = !title;
  $("h2").textContent = title;
  $("p").textContent = desc;
  $("a").hidden = !link;
  $("button").hidden = !again;
}
stream.addEventListener("seat", (e) => {
  [seat, generation, seq, target] = JSON.parse(e.data);
  $("#role").textContent = seat ? "You · Lime / Right" : "You · Coral / Left";
  $("#role").style.color = seat ? lime : "#ff9980";
});
stream.addEventListener("busy", () => {
  stream.close();
  panel("Court occupied", "Reload when a seat opens.");
});
stream.onerror = () => {
  generation = null;
  panel("Reconnecting…", "Your seat is held for 15 seconds.");
};
stream.onmessage = (e) => {
  snapshot = JSON.parse(e.data);
  received = performance.now();
  canvas.dataset.snapshot = e.data;
  const { state, active, paused, ready, ack } = snapshot;
  seq = Math.max(seq, ack[seat]);
  $("#west").textContent = state[6];
  $("#east").textContent = state[7];
  $("#turn").textContent = state[9] ? "Rally · " + state[9] : "First to 5";
  if (!active)
    panel(
      paused ? "Crew overboard" : "Twin Tides",
      paused ? "Waiting for reconnect…" : "Two players · First to five",
      !paused,
    );
  else if (state[6] === 5 || state[7] === 5)
    panel(
      state[6] === 5 ? "Coral wins!" : "Lime wins!",
      ready[seat] ? "Waiting for opponent…" : state[6] + " – " + state[7],
      false,
      !ready[seat],
    );
  else panel("");
};
function send(path) {
  if (generation)
    fetch(path + "key=" + token + "&generation=" + generation, {
      method: "POST",
    }).catch(() => {});
}
$("button").onclick = () => send("/again?");
let dirty = false;
function aim(y) {
  target = Math.max(0, Math.min(540, Math.round(y)));
  dirty = true;
}
function drag(e) {
  const rect = canvas.getBoundingClientRect();
  aim(((e.clientY - rect.top) * 540) / rect.height);
}
canvas.onpointerdown = (e) => {
  canvas.setPointerCapture(e.pointerId);
  drag(e);
};
canvas.onpointermove = (e) => {
  if (e.buttons) drag(e);
};
const held = new Set();
window.onkeydown = (e) => {
  if (["ArrowUp", "ArrowDown", "w", "s"].includes(e.key)) {
    e.preventDefault();
    held.add(e.key);
  }
};
window.onkeyup = (e) => held.delete(e.key);
window.onblur = () => held.clear();
setInterval(() => {
  if (held.size)
    aim(
      Math.max(
        116,
        Math.min(
          424,
          target + (held.has("ArrowUp") || held.has("w") ? -19 : 19),
        ),
      ),
    );
  if (dirty && generation && snapshot?.active) {
    send("/aim?seq=" + ++seq + "&y=" + target + "&");
    dirty = false;
  }
}, 30);

function draw(time) {
  c.drawImage(background, 0, 0, 960, 540);
  for (let i = 0; i < 37; i++) {
    const x = (i * 137 + time * 0.009) % 960,
      y = 90 + ((i * 73) % 360);
    oval(x, y, 6 + 4 * Math.sin(time * 0.002 + i), 1, "#c0fff95f");
  }
  const s = sim.state;
  if (snapshot) {
    s.set(snapshot.state);
    if (snapshot.active) {
      const n = Math.min(3, Math.floor((time - received) * 0.06));
      for (let i = 0; i < n; i++) sim.step(...snapshot.targets);
    }
  }
  boat(87, s[0], coral, 1);
  boat(873, s[1], lime, -1);
  const [, , x, y, dx, dy, a, b, wait] = s;
  if (snapshot?.active && a < 5 && b < 5) {
    if (wait) {
      c.beginPath();
      c.arc(x, y, 38, -Math.PI / 2, -Math.PI / 2 + (wait / 90) * 2 * Math.PI);
      c.strokeStyle = cream;
      c.lineWidth = 5;
      c.stroke();
    } else
      for (let j = 8; j > 0; j--)
        oval(x - dx * j * 0.85, y - dy * j * 0.85, 11 - j, 11 - j, "#f2ffe752");
  }
  oval(x, y + 5, 13, 13, "#08324288");
  oval(x, y, 12, 12, cream);
  oval(x, y, 8, 8, "#ffb52e");
  oval(x - 2, y - 3, 3, 3, cream);
  requestAnimationFrame(draw);
}
requestAnimationFrame(draw);
