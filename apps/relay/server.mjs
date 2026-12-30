import { createServer } from "node:http";
import { readFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
import { engine } from "./engine.mjs";

const read = (file) => readFileSync(new URL(file, import.meta.url));
const wasm = read("./out/relay.wasm");
const assets = new Map(
  ["index.html", "client.mjs", "engine.mjs", "out/relay.wasm"].map((name) => {
    const data = read(name);
    return ["/" + name, { data, gzip: gzipSync(data, { level: 9 }) }];
  }),
);
const client = Array.from(assets.values()).map((a) => a.data);
const server = [read("./server.mjs"), read("./engine.mjs"), wasm];
const sizes = (files) =>
  files.reduce(
    (a, b) => [a[0] + b.length, a[1] + gzipSync(b, { level: 9 }).length],
    [0, 0],
  );
export const bytes = { client: sizes(client), server: sizes(server) };
if (bytes.client[1] > 200000) throw Error("Client exceeds 200 kB");

export async function start(port = 0, delay = 0) {
  const sim = await engine(wasm);
  const seats = [null, null];
  let tick = 0;
  let draining = false;
  let requestsTotal = 0;
  let errorsTotal = 0;
  const won = () => sim.state[6] === 5 || sim.state[7] === 5;
  const full = () => seats.every((s) => s?.stream);
  const http = createServer((req, res) => {
    requestsTotal++;
    const tp = req.headers.traceparent;
    const tpMatch = typeof tp === "string" && /^00-([0-9a-f]{32})-([0-9a-f]{16})-([0-9a-f]{2})$/.exec(tp);
    if (tpMatch && !/^0+$/.test(tpMatch[1]) && !/^0+$/.test(tpMatch[2])) {
      res.setHeader("traceparent", tp);
    }
    const url = new URL(req.url, "http://localhost");
    if (url.pathname === "/health" && req.method === "GET") {
      res.writeHead(200, { "Content-Type": "application/json" });
      return res.end(JSON.stringify({ ok: true, draining }));
    }
    if (url.pathname === "/ready" && req.method === "GET") {
      res.writeHead(draining ? 503 : 200, { "Content-Type": "application/json" });
      return res.end(JSON.stringify({ ready: !draining, draining }));
    }
    if (url.pathname === "/metrics" && req.method === "GET") {
      const seated = seats.filter((s) => s?.stream).length;
      const body = [
        "# HELP slime_relay_requests_total Total HTTP requests handled.",
        "# TYPE slime_relay_requests_total counter",
        `slime_relay_requests_total ${requestsTotal}`,
        "# HELP slime_relay_errors_total Total HTTP 4xx/5xx replies.",
        "# TYPE slime_relay_errors_total counter",
        `slime_relay_errors_total ${errorsTotal}`,
        "# HELP slime_relay_active_seats Connected player seats.",
        "# TYPE slime_relay_active_seats gauge",
        `slime_relay_active_seats ${seated}`,
        "# HELP slime_relay_ticks_total Simulation ticks executed.",
        "# TYPE slime_relay_ticks_total counter",
        `slime_relay_ticks_total ${tick}`,
        "# HELP slime_service_ready Service readiness gauge.",
        "# TYPE slime_service_ready gauge",
        `slime_service_ready ${draining ? 0 : 1}`,
        "# EOF",
      ].join("\n") + "\n";
      res.writeHead(200, { "Content-Type": "text/plain; version=0.0.4" });
      return res.end(body);
    }
    const asset = assets.get(
      url.pathname === "/" ? "/index.html" : url.pathname,
    );
    if (asset) {
      const gzip = /\bgzip\b/.test(req.headers["accept-encoding"] || "");
      if (gzip) res.setHeader("Content-Encoding", "gzip");
      res.setHeader(
        "Content-Type",
        url.pathname.endsWith("wasm")
          ? "application/wasm"
          : url.pathname.endsWith("mjs")
            ? "text/javascript"
            : "text/html; charset=utf-8",
      );
      return res.end(gzip ? asset.gzip : asset.data);
    }
    const reply = (code) => {
      if (code >= 400) errorsTotal++;
      return res.writeHead(code).end();
    };
    if (draining) return reply(503);
    const key = url.searchParams.get("key");
    if (!/^[a-f0-9-]{36}$/.test(key || "")) return reply(400);
    let i = seats.findIndex((s) => s?.key === key);
    if (url.pathname === "/stream" && req.method === "GET") {
      if (i < 0) i = seats.findIndex((s) => !s);
      res.writeHead(200, {
        "Content-Type": "text/event-stream",
        "Cache-Control": "no-store",
      });
      if (i < 0 || seats[i]?.stream)
        return res.end("event: busy\ndata: unavailable\n\n");
      const seat = (seats[i] ??= { key, target: 270, seq: 0, ready: false });
      seat.stream = res;
      seat.generation = crypto.randomUUID();
      res.write(
        "event: seat\ndata: " +
          JSON.stringify([i, seat.generation, seat.seq, seat.target]) +
          "\n\n",
      );
      res.on("close", () => {
        seat.stream = null;
        seat.expires = Date.now() + 15000;
      });
      return;
    }
    const s = seats[i];
    if (
      req.headers.origin &&
      req.headers.origin !== "http://127.0.0.1:" + http.address().port
    )
      return reply(403);
    if (
      req.method !== "POST" ||
      !s?.stream ||
      url.searchParams.get("generation") !== s.generation
    )
      return reply(409);
    if (url.pathname === "/again" && won()) {
      s.ready = true;
      if (full() && seats.every((v) => v.ready)) {
        sim.reset();
        for (const v of seats) v.ready = false;
      }
      return reply(204);
    }
    const seq = Number(url.searchParams.get("seq")),
      y = Number(url.searchParams.get("y"));
    if (
      url.pathname !== "/aim" ||
      !Number.isSafeInteger(seq) ||
      !Number.isInteger(y) ||
      y < 0 ||
      y > 540
    )
      return reply(400);
    const generation = s.generation;
    const apply = () => {
      if (s.stream && s.generation === generation && seq > s.seq) {
        s.seq = seq;
        s.target = y;
      }
    };
    if (delay) setTimeout(apply, delay);
    else apply();
    reply(204);
  });
  const advance = () => {
    tick++;
    for (let i = 0; i < 2; i++) {
      const s = seats[i];
      if (s && !s.stream && Date.now() > s.expires) {
        seats[i] = null;
        sim.reset();
        for (const v of seats) if (v) v.ready = false;
      }
    }
    if (full()) sim.step(seats[0].target, seats[1].target);
    if (tick % 3) return;
    const data =
      "data: " +
      JSON.stringify({
        tick,
        state: [...sim.state],
        active: full(),
        targets: seats.map((s) => s?.target ?? 270),
        ack: seats.map((s) => s?.seq ?? 0),
        ready: seats.map((s) => !!s?.ready),
        paused: seats.some((s) => s && !s.stream),
      }) +
      "\n\n";
    for (const s of seats)
      if (s?.stream && !s.stream.writableNeedDrain) s.stream.write(data);
  };
  // Preserve fixed 60 Hz simulation time despite integer timer rounding.
  const interval = 1000 / 60;
  let last = performance.now();
  const timer = setInterval(() => {
    const now = performance.now();
    last = Math.max(last, now - 5 * interval);
    while (now - last >= interval) {
      last += interval;
      advance();
    }
  }, 8);
  await new Promise((resolve) => http.listen(port, "127.0.0.1", resolve));
  return {
    url: "http://127.0.0.1:" + http.address().port + "/",
    sim,
    seats,
    drain() {
      draining = true;
    },
    close() {
      draining = true;
      clearInterval(timer);
      http.closeAllConnections();
      http.close();
    },
  };
}
if (import.meta.main) console.log(bytes, (await start(8787)).url);
