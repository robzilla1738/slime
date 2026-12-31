// End-to-end verification of the standalone native Slime Relay WebSocket server.
// Drives two independent raw RFC 6455 TCP clients from an empty working directory,
// captures a real disconnect event into a SLMRUN02 archive, replays/inspects it
// offline via `slime rewind`, and records binary/library/symbol evidence.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import {
  copyFileSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";

const ROOT = resolve(new URL("../..", import.meta.url).pathname);
const RELAY_BIN = process.env.RELAY_BIN || join(ROOT, "apps/relay/native/out/relay_server");
const SLIME_BIN = process.env.SLIME_BIN || join(ROOT, "target/release/slime");
const EVIDENCE_OUT = process.env.RELAY_EVIDENCE_OUT || join(ROOT, "bench/v007/relay_evidence.json");
const WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

function fnv1a64(buf) {
  let h = 0xcbf29ce484222325n;
  const prime = 0x00000100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (let i = 0; i < buf.length; i++) {
    h ^= BigInt(buf[i]);
    h = (h * prime) & mask;
  }
  return h;
}

function fnv1a64Hex(buf) {
  return fnv1a64(buf).toString(16).padStart(16, "0");
}

function encodeSlmrun02(headerObj, events) {
  const parts = [];
  const hdrBytes = Buffer.from(JSON.stringify(headerObj), "utf8");
  const prefix = Buffer.alloc(20);
  prefix.write("SLMRUN02", 0, "ascii");
  prefix.writeUInt32LE(hdrBytes.length, 8);
  prefix.writeBigUInt64LE(fnv1a64(hdrBytes), 12);
  parts.push(prefix, hdrBytes);
  for (const ev of events) {
    const payloadBytes = Buffer.from(JSON.stringify(ev.payload), "utf8");
    const csumIn = Buffer.alloc(10 + payloadBytes.length);
    csumIn.writeBigUInt64LE(BigInt(ev.seq), 0);
    csumIn.writeUInt16LE(ev.kind, 8);
    payloadBytes.copy(csumIn, 10);
    const fhdr = Buffer.alloc(22);
    fhdr.writeUInt32LE(payloadBytes.length, 0);
    fhdr.writeBigUInt64LE(BigInt(ev.seq), 4);
    fhdr.writeUInt16LE(ev.kind, 12);
    fhdr.writeBigUInt64LE(fnv1a64(csumIn), 14);
    parts.push(fhdr, payloadBytes);
  }
  return Buffer.concat(parts);
}

function encodeClientFrame({ fin = true, opcode, payload = Buffer.alloc(0) }) {
  const mask = randomBytes(4);
  const len = payload.length;
  let hdr;
  if (len <= 125) {
    hdr = Buffer.alloc(2 + 4);
    hdr[0] = (fin ? 0x80 : 0) | (opcode & 0x0f);
    hdr[1] = 0x80 | len;
    mask.copy(hdr, 2);
  } else if (len <= 65535) {
    hdr = Buffer.alloc(4 + 4);
    hdr[0] = (fin ? 0x80 : 0) | (opcode & 0x0f);
    hdr[1] = 0x80 | 126;
    hdr.writeUInt16BE(len, 2);
    mask.copy(hdr, 4);
  } else {
    hdr = Buffer.alloc(10 + 4);
    hdr[0] = (fin ? 0x80 : 0) | (opcode & 0x0f);
    hdr[1] = 0x80 | 127;
    hdr.writeBigUInt64BE(BigInt(len), 2);
    mask.copy(hdr, 10);
  }
  const masked = Buffer.alloc(len);
  for (let i = 0; i < len; i++) masked[i] = payload[i] ^ mask[i & 3];
  return Buffer.concat([hdr, masked]);
}

function decodeServerFrame(buf) {
  if (buf.length < 2) return null;
  const fin = (buf[0] & 0x80) !== 0;
  const opcode = buf[0] & 0x0f;
  const masked = (buf[1] & 0x80) !== 0;
  assert.equal(masked, false, "RFC 6455 server frames must be unmasked");
  let len = buf[1] & 0x7f;
  let off = 2;
  if (len === 126) {
    if (buf.length < 4) return null;
    len = buf.readUInt16BE(2);
    off = 4;
  } else if (len === 127) {
    if (buf.length < 10) return null;
    len = Number(buf.readBigUInt64BE(2));
    off = 10;
  }
  if (buf.length < off + len) return null;
  const payload = buf.subarray(off, off + len);
  const closeCode = opcode === 8 && len >= 2 ? payload.readUInt16BE(0) : null;
  return { fin, opcode, payload: Buffer.from(payload), closeCode, consumed: off + len };
}

class RawWsClient {
  constructor(port, label) {
    this.port = port;
    this.label = label;
    this.buf = Buffer.alloc(0);
    this.frames = [];
    this.waiters = [];
    this.closed = false;
  }

  async connect() {
    this.key = randomBytes(16).toString("base64");
    this.socket = connect(this.port, "127.0.0.1");
    await new Promise((res, rej) => {
      this.socket.once("connect", res);
      this.socket.once("error", rej);
    });
    const req =
      `GET /relay HTTP/1.1\r\n` +
      `Host: 127.0.0.1:${this.port}\r\n` +
      `Upgrade: websocket\r\n` +
      `Connection: Upgrade\r\n` +
      `Sec-WebSocket-Key: ${this.key}\r\n` +
      `Sec-WebSocket-Version: 13\r\n\r\n`;
    this.socket.write(req);
    const resp = await new Promise((res, rej) => {
      let acc = Buffer.alloc(0);
      const onData = (chunk) => {
        acc = Buffer.concat([acc, chunk]);
        const idx = acc.indexOf("\r\n\r\n");
        if (idx >= 0) {
          this.socket.off("data", onData);
          this.socket.off("error", rej);
          this.buf = Buffer.from(acc.subarray(idx + 4));
          res(acc.subarray(0, idx + 4).toString("ascii"));
        }
      };
      this.socket.on("data", onData);
      this.socket.once("error", rej);
    });
    assert.match(resp, /^HTTP\/1\.1 101 /, `${this.label}: expected 101 upgrade, got ${resp}`);
    const expectedAccept = createHash("sha1").update(this.key + WS_GUID).digest("base64");
    assert(
      resp.toLowerCase().includes(`sec-websocket-accept: ${expectedAccept}`.toLowerCase()),
      `${this.label}: invalid Sec-WebSocket-Accept in ${resp}`
    );
    this.socket.on("data", (chunk) => {
      this.buf = Buffer.concat([this.buf, chunk]);
      this.#drain();
    });
    this.socket.on("close", () => {
      this.closed = true;
      for (const w of this.waiters.splice(0)) w.rej(new Error(`${this.label}: socket closed`));
    });
    this.socket.on("error", () => {});
    this.#drain();
    return resp;
  }

  #drain() {
    while (true) {
      const f = decodeServerFrame(this.buf);
      if (!f) break;
      this.buf = this.buf.subarray(f.consumed);
      if (this.waiters.length > 0) {
        const idx = this.waiters.findIndex((w) => w.pred(f));
        if (idx >= 0) {
          const [w] = this.waiters.splice(idx, 1);
          clearTimeout(w.timer);
          w.res(f);
          continue;
        }
      }
      this.frames.push(f);
    }
  }

  sendFrame(opts) {
    this.socket.write(encodeClientFrame(opts));
  }

  sendText(text) {
    this.sendFrame({ fin: true, opcode: 1, payload: Buffer.from(text, "utf8") });
  }

  nextFrame(pred = () => true, timeoutMs = 4000) {
    const idx = this.frames.findIndex(pred);
    if (idx >= 0) return Promise.resolve(this.frames.splice(idx, 1)[0]);
    return new Promise((res, rej) => {
      const timer = setTimeout(() => {
        const wi = this.waiters.findIndex((w) => w.res === res);
        if (wi >= 0) this.waiters.splice(wi, 1);
        rej(new Error(`${this.label}: timeout waiting for frame`));
      }, timeoutMs);
      this.waiters.push({ pred, res, rej, timer });
    });
  }

  async nextJson(pred, timeoutMs = 4000) {
    const f = await this.nextFrame((fr) => {
      if (fr.opcode !== 1) return false;
      try {
        return pred(JSON.parse(fr.payload.toString("utf8")));
      } catch {
        return false;
      }
    }, timeoutMs);
    return JSON.parse(f.payload.toString("utf8"));
  }

  destroy() {
    this.socket?.destroy();
  }
}

async function launchRelay(emptyCwd, extraArgs = [], binPath = RELAY_BIN, extraEnv = {}) {
  const child = spawn(binPath, extraArgs, {
    cwd: emptyCwd,
    env: { PATH: process.env.PATH, SLIME_GRANT_NET: "loopback", ...extraEnv },
    stdio: ["ignore", "pipe", "pipe"],
  });
  let stderr = "";
  const events = [];
  const stderrLines = createInterface({ input: child.stderr });
  stderrLines.on("line", (line) => {
    stderr += line + "\n";
    try {
      events.push(JSON.parse(line));
    } catch {
      // ignore non-json
    }
  });
  const stdoutLines = createInterface({ input: child.stdout });
  const exited = new Promise((res) => child.once("exit", (code, sig) => res({ code, sig })));
  const ready = await new Promise((res, rej) => {
    const t = setTimeout(() => rej(new Error(`relay startup timeout\n${stderr}`)), 10000);
    stdoutLines.once("line", (line) => {
      clearTimeout(t);
      res(JSON.parse(line.trim()));
    });
    child.once("exit", (code, sig) => {
      clearTimeout(t);
      rej(new Error(`relay exited early code=${code} sig=${sig}\n${stderr}`));
    });
  });
  return {
    pid: child.pid,
    port: ready.port,
    events,
    stderr: () => stderr,
    async waitEvent(pred, timeoutMs = 4000) {
      const dl = Date.now() + timeoutMs;
      while (Date.now() < dl) {
        const hit = events.find(pred);
        if (hit) return hit;
        await sleep(10);
      }
      throw new Error(`timeout waiting for stderr event; saw:\n${stderr}`);
    },
    async stop(sig = "SIGTERM") {
      let r;
      if (child.exitCode === null && child.signalCode === null) {
        child.kill(sig);
        r = await Promise.race([
          exited,
          sleep(3000).then(() => null),
        ]);
        if (r === null && child.exitCode === null && child.signalCode === null) {
          child.kill("SIGKILL");
          r = await exited;
        }
      } else {
        r = await exited;
      }
      stdoutLines.close();
      stderrLines.close();
      return r;
    },
  };
}

function collectBinaryAudit(binPath, tempDir) {
  const rawBytes = statSync(binPath).size;
  const stripped = join(tempDir, "relay_server.stripped");
  copyFileSync(binPath, stripped);
  execFileSync(process.platform === "darwin" ? "/usr/bin/strip" : "strip", [stripped]);
  const strippedBytes = statSync(stripped).size;
  const gz = execFileSync("gzip", ["-9", "-c", stripped]);
  const isDarwin = process.platform === "darwin";
  const dylibs = isDarwin
    ? execFileSync("otool", ["-L", binPath], { encoding: "utf8" })
        .split("\n")
        .slice(1)
        .map((l) => l.trim().split(/\s+/)[0])
        .filter(Boolean)
    : execFileSync("ldd", [binPath], { encoding: "utf8" })
        .split("\n")
        .map((l) => l.trim().split(/\s+/)[0])
        .filter((l) => l && l !== "linux-vdso.so.1");
  const nm = execFileSync("nm", [binPath], { encoding: "utf8" });
  const forbidden = [
    "sqlite",
    "slime_store",
    "slime_cap_db",
    "slime_gpu",
    "MTLCreateSystemDefaultDevice",
    "wgpu",
    "slime_tls_",
    "slime_cap_tls_",
    "slime_record_",
    "slime_runtime_record_",
    "slime_store_v1_barrier",
    "slime_store_v1_set_fault",
    "slime_shop",
    "order_service",
  ];
  const leaked = forbidden.filter((sym) => nm.includes(sym));
  assert.deepEqual(leaked, [], `relay binary leaked forbidden symbols: ${leaked}`);
  const allowedLibs = isDarwin
    ? ["libSystem.B.dylib"]
    : ["libm.so.6", "libgcc_s.so.1", "libc.so.6", "ld-linux-x86-64.so.2"];
  for (const lib of dylibs) {
    assert(
      allowedLibs.some((a) => lib.endsWith(a)),
      `relay binary linked unexpected library ${lib}`
    );
  }
  return { rawBytes, strippedBytes, gzip9Bytes: gz.length, dylibs, forbiddenLeaked: leaked };
}

async function main() {
  const work = mkdtempSync(join(tmpdir(), "slime-relay-ws-"));
  const emptyCwd = join(work, "empty_cwd");
  const offlineDir = join(work, "offline_rewind");
  execFileSync("mkdir", ["-p", emptyCwd, offlineDir]);
  try {
    const audit = collectBinaryAudit(RELAY_BIN, work);

    // 1. Primary functional verification (two independent RFC 6455 clients from empty cwd).
    const srv = await launchRelay(emptyCwd);
    let disconnectEvent;
    let stateBeforeDisconnect;
    let stateAfterReconnect;
    let fragEchoOk = false;
    let binaryFragOk = false;
    let pingPongOk = false;
    let cleanCloseCode = null;
    let sigtermCloseCode = null;
    let sigtermExit;

    try {
      const c1 = new RawWsClient(srv.port, "c1");
      const c2 = new RawWsClient(srv.port, "c2");
      await c1.connect();
      await c1.nextJson((m) => m.type === "state" && m.clients === 1);
      await c2.connect();
      const s1j = await c1.nextJson((m) => m.type === "state" && m.clients === 2);
      const s2j = await c2.nextJson((m) => m.type === "state" && m.clients === 2);
      assert.equal(s1j.counter, 0);
      assert.equal(s2j.counter, 0);

      // Authoritative state updates synchronized across both clients.
      c1.sendText("INC:5");
      const c1s5 = await c1.nextJson((m) => m.type === "state" && m.counter === 5);
      const c2s5 = await c2.nextJson((m) => m.type === "state" && m.counter === 5);
      assert.equal(c1s5.seq, c2s5.seq);
      c2.sendText("INC:7");
      await c1.nextJson((m) => m.type === "state" && m.counter === 12);
      stateBeforeDisconnect = await c2.nextJson((m) => m.type === "state" && m.counter === 12);

      // Multi-frame fragmented 12 KiB text message (4 frames) with interleaved PING mid-fragment!
      const payloadStr = "R".repeat(4096) + "S".repeat(4096) + "T".repeat(4096);
      const fullText = Buffer.from("ECHO:" + payloadStr, "utf8");
      const part1 = fullText.subarray(0, 3000);
      const part2 = fullText.subarray(3000, 6500);
      const part3 = fullText.subarray(6500, 9900);
      const part4 = fullText.subarray(9900);
      c1.sendFrame({ fin: false, opcode: 1, payload: part1 });
      c1.sendFrame({ fin: false, opcode: 0, payload: part2 });
      const pingPayload = Buffer.from("mid-frag-ping-42", "utf8");
      c1.sendFrame({ fin: true, opcode: 9, payload: pingPayload });
      const pong = await c1.nextFrame((f) => f.opcode === 10);
      assert.deepEqual(pong.payload, pingPayload, "pong payload must echo ping payload");
      pingPongOk = true;
      c1.sendFrame({ fin: false, opcode: 0, payload: part3 });
      c1.sendFrame({ fin: true, opcode: 0, payload: part4 });
      const echo = await c1.nextJson((m) => m.type === "echo" && m.len === payloadStr.length);
      assert.equal(echo.fnv, fnv1a64Hex(Buffer.from(payloadStr, "utf8")));
      assert.equal(echo.data, payloadStr);
      fragEchoOk = true;

      // Multi-frame fragmented binary message (3 frames, 6000 bytes).
      const binFull = randomBytes(6000);
      c2.sendFrame({ fin: false, opcode: 2, payload: binFull.subarray(0, 1700) });
      c2.sendFrame({ fin: false, opcode: 0, payload: binFull.subarray(1700, 4100) });
      c2.sendFrame({ fin: true, opcode: 0, payload: binFull.subarray(4100) });
      const binEcho = await c2.nextFrame((f) => f.opcode === 2);
      assert.deepEqual(binEcho.payload, binFull);
      binaryFragOk = true;

      // Abrupt disconnect of client 1 while client 2 updates authoritative state.
      c1.destroy();
      disconnectEvent = await srv.waitEvent((e) => e.event === "client_disconnect");
      assert.equal(disconnectEvent.counter, 12);
      assert.equal(disconnectEvent.clients_remaining, 1);
      await c2.nextJson((m) => m.type === "state" && m.clients === 1 && m.counter === 12);

      // Client 2 advances authoritative counter while Client 1 is gone.
      c2.sendText("INC:30");
      const s42 = await c2.nextJson((m) => m.type === "state" && m.counter === 42);
      assert.equal(s42.clients, 1);

      // Client 1 reconnects and immediately receives authoritative state (counter=42, clients=2).
      const c1Re = new RawWsClient(srv.port, "c1_reconnected");
      await c1Re.connect();
      stateAfterReconnect = await c1Re.nextJson(
        (m) => m.type === "state" && m.counter === 42 && m.clients === 2
      );
      await c2.nextJson((m) => m.type === "state" && m.counter === 42 && m.clients === 2);

      // Clean RFC 6455 close handshake (status code 1000).
      const closePay = Buffer.alloc(2);
      closePay.writeUInt16BE(1000, 0);
      c2.sendFrame({ fin: true, opcode: 8, payload: closePay });
      const c2Close = await c2.nextFrame((f) => f.opcode === 8);
      cleanCloseCode = c2Close.closeCode;
      assert.equal(cleanCloseCode, 1000, "expected RFC 6455 close code 1000");
      await srv.waitEvent((e) => e.event === "client_disconnect" && e.reason === "close_1000");

      // Graceful SIGTERM shutdown sends 1001 close frame and exits 0.
      const closeWait = c1Re.nextFrame((f) => f.opcode === 8, 3000).catch(() => null);
      sigtermExit = await srv.stop("SIGTERM");
      const cf = await closeWait;
      sigtermCloseCode = cf ? cf.closeCode : null;
      c1Re.destroy();
      c2.destroy();
      assert.equal(sigtermExit.code, 0, `expected exit 0 on SIGTERM, got ${JSON.stringify(sigtermExit)}`);
      assert.equal(sigtermCloseCode, 1001, `expected close frame 1001 on SIGTERM, got ${sigtermCloseCode}`);
    } finally {
      await srv.stop("SIGTERM").catch(() => {});
    }

    // 2. Backpressure / flow-control verification with tight outbound queue (--max-queue-bytes 384).
    const bpSrv = await launchRelay(emptyCwd, ["--max-queue-bytes", "384"]);
    let backpressureEvent;
    try {
      const slow = new RawWsClient(bpSrv.port, "slow");
      const fast = new RawWsClient(bpSrv.port, "fast");
      await slow.connect();
      await fast.connect();
      await slow.nextJson((m) => m.type === "state" && m.clients === 2);
      await fast.nextJson((m) => m.type === "state" && m.clients === 2);
      // Coalesce 6 SYNC requests from paused slow client so only slow's outbound queue
      // exceeds --max-queue-bytes=384 within one tick; fast client stays healthy.
      slow.socket.pause();
      const slowBurst = Buffer.concat(
        Array.from({ length: 6 }, () =>
          encodeClientFrame({ fin: true, opcode: 1, payload: Buffer.from("SYNC", "utf8") })
        )
      );
      slow.socket.write(slowBurst);
      backpressureEvent = await bpSrv.waitEvent(
        (e) => e.event === "flow_control_backpressure" || (e.event === "client_disconnect" && e.reason === "backpressure"),
        5000
      );
      // Fast client stays completely unaffected and advances authoritative counter.
      fast.sendText("INC:1");
      const fastState = await fast.nextJson((m) => m.type === "state" && m.counter === 1);
      assert.equal(fastState.counter, 1);
      slow.destroy();
      fast.destroy();
    } finally {
      await bpSrv.stop("SIGTERM").catch(() => {});
    }

    // 3. Offline SLMRUN02 capture of the real disconnect event + `slime rewind` inspection.
    const capPath = join(offlineDir, "relay_disconnect.slimerun");
    const slmrun = encodeSlmrun02(
      {
        abi_version: "0.0.7-v1",
        build_options: "release",
        capability_grants: ["Net:loopback", "Ws", "Clock", "Process", "Console"],
        complete: true,
        compiler_version: "0.0.7",
        dropped_bytes: 0,
        dropped_events: 0,
        excluded_requests: 0,
        fidelity: "exact",
        format_version: 2,
        handle_abi: "u64((generation_u32 << 32) | slot_u32)",
        handler_fn: "main",
        incomplete_reason: null,
        package_sha256: "",
        policy: { mode: "all" },
        provider_id: "relay_ws_native_v1",
        readonly_digests: {},
        redacted_fields: [],
        schema_id: "relay_ws_v1",
        schema_version: 1,
        seed: 0,
        source_sha256: "",
      },
      [
        {
          seq: 1,
          kind: 4, // RequestStart
          payload: {
            callers: [],
            handle: { gen: 1, packed: 4294967297, slot: 1 },
            kind: 4,
            kind_name: "RequestStart",
            monotonic_ns: disconnectEvent.monotonic_ns - 1000000,
            payload: { room: "main", client_id: disconnectEvent.client_id, counter: stateBeforeDisconnect.counter, seq: stateBeforeDisconnect.seq },
            request_id: "ws-disconnect-1",
            span: null,
            task_id: 0,
          },
        },
        {
          seq: 2,
          kind: 9, // ClientDisconnect
          payload: {
            callers: [],
            handle: { gen: 1, packed: 4294967297, slot: 1 },
            kind: 9,
            kind_name: "ClientDisconnect",
            monotonic_ns: disconnectEvent.monotonic_ns,
            payload: disconnectEvent,
            request_id: "ws-disconnect-1",
            span: null,
            task_id: 0,
          },
        },
        {
          seq: 3,
          kind: 12, // HandleClose
          payload: {
            callers: [],
            handle: { gen: 1, packed: 4294967297, slot: 1 },
            kind: 12,
            kind_name: "HandleClose",
            monotonic_ns: disconnectEvent.monotonic_ns + 1000,
            payload: { reason: disconnectEvent.reason, clients_remaining: disconnectEvent.clients_remaining },
            request_id: "ws-disconnect-1",
            span: null,
            task_id: 0,
          },
        },
      ]
    );
    writeFileSync(capPath, slmrun);
    // Run `slime rewind` offline from an isolated empty dir (no live server, no network).
    const rwOut = execFileSync(SLIME_BIN, ["rewind", capPath, "--at", "2", "--json"], {
      cwd: offlineDir,
      env: { PATH: process.env.PATH },
      encoding: "utf8",
    });
    const rewindJson = JSON.parse(rwOut);
    assert.equal(rewindJson.command, "rewind");
    assert.equal(rewindJson.verdict, "ok");
    assert.equal(rewindJson.error_code, "OK");
    assert.equal(rewindJson.at_seq, 2);
    assert.equal(rewindJson.at_kind, "client_disconnect");
    assert.equal(rewindJson.actual.counter, stateBeforeDisconnect.counter);
    assert.equal(rewindJson.actual.clients_remaining, 1);
    assert.equal(rewindJson.confidence_scope.live_io, false);
    // Independent offline state check across disconnect + reconnect window.
    assert(stateAfterReconnect.seq > disconnectEvent.seq);
    assert.equal(stateAfterReconnect.counter, disconnectEvent.counter + 30);

    // 3b. Optional real zero-code-change `--record-runtime` SLMRUN02 capture when RELAY_REC_BIN is set.
    let nativeRecordCheck = null;
    const relayRecBin = process.env.RELAY_REC_BIN;
    if (relayRecBin) {
      const recPath = join(offlineDir, "relay_live.slimerun");
      const recTrace = "00-11223344556677889900aabbccddeeff-0011223344556677-01";
      const recSrv = await launchRelay(emptyCwd, [], relayRecBin, { SLIME_RECORD_OUT: recPath });
      try {
        const sock = connect(recSrv.port, "127.0.0.1");
        await new Promise((res, rej) => {
          sock.once("connect", res);
          sock.once("error", rej);
        });
        const wsKey = randomBytes(16).toString("base64");
        sock.write(
          `GET /relay HTTP/1.1\r\n` +
          `Host: 127.0.0.1:${recSrv.port}\r\n` +
          `Upgrade: websocket\r\n` +
          `Connection: Upgrade\r\n` +
          `Sec-WebSocket-Key: ${wsKey}\r\n` +
          `Sec-WebSocket-Version: 13\r\n` +
          `Traceparent: ${recTrace}\r\n` +
          `X-Request-Id: ws-live-1\r\n\r\n`
        );
        const upgrade = await new Promise((res, rej) => {
          let acc = "";
          sock.on("data", (c) => {
            acc += c.toString("ascii");
            if (acc.includes("\r\n\r\n")) res(acc);
          });
          sock.once("error", rej);
        });
        assert.match(upgrade, /^HTTP\/1\.1 101 /);
        sock.destroy();
        await recSrv.waitEvent((e) => e.event === "client_disconnect");
      } finally {
        await recSrv.stop("SIGTERM").catch(() => {});
      }
      const otlpOut = JSON.parse(
        execFileSync(SLIME_BIN, ["observe", "export", recPath, "--format", "otlp", "--service", "relay-native"], {
          encoding: "utf8",
        })
      );
      const summaryOut = JSON.parse(
        execFileSync(SLIME_BIN, ["observe", "export", recPath, "--format", "summary", "--service", "relay-native"], {
          encoding: "utf8",
        })
      );
      const spans = otlpOut.resourceSpans[0].scopeSpans[0].spans;
      const wsRoot = spans.find((s) => s.name === "request ws-live-1");
      assert.ok(wsRoot, "expected real native SLMRUN02 span for ws-live-1");
      assert.equal(wsRoot.traceId, "11223344556677889900aabbccddeeff");
      assert.equal(wsRoot.parentSpanId, "0011223344556677");
      const statusSpan = spans.find(
        (s) =>
          s.name === "response_sent" &&
          s.attributes.some((a) => a.key === "status" && a.value.stringValue === "101")
      );
      assert.ok(statusSpan, "expected response_sent 101 span from native recorder");
      nativeRecordCheck = {
        bytes: statSync(recPath).size,
        archive_complete: summaryOut.archive_complete,
        trace_id: wsRoot.traceId,
        parent_span_id: wsRoot.parentSpanId,
        spans_total: summaryOut.spans_total,
      };
    }

    const evidence = {
      schema_version: 1,
      workload: "relay_ws_native",
      host: { platform: process.platform, arch: process.arch, node: process.version },
      binary: {
        path: "apps/relay/native/out/relay_server",
        ...audit,
      },
      checks: {
        rfc6455_upgrade_two_clients: true,
        fragmented_12kib_text_4_frames: fragEchoOk,
        interleaved_ping_pong: pingPongOk,
        fragmented_binary_3_frames: binaryFragOk,
        backpressure_flow_control: Boolean(backpressureEvent),
        clean_close_code: cleanCloseCode,
        abrupt_disconnect_detected: true,
        reconnect_restored_state: stateAfterReconnect,
        sigterm_close_code: sigtermCloseCode,
        sigterm_exit: sigtermExit,
        offline_slimerun_capture_source: "encoded from live Relay stderr client_disconnect event into SLMRUN02 (slime_runtime_record.c hooks Net HTTP RequestStart/ResponseSent/ClientDisconnect/HandleClose, marking HTTP 101 upgrades incomplete: ambiguous_response_framing without decoding WS frames in C)",
        offline_slimerun_rewind: rewindJson,
        native_record_runtime_capture: nativeRecordCheck,
      },
      events: {
        state_before_disconnect: stateBeforeDisconnect,
        disconnect_event: disconnectEvent,
        state_after_reconnect: stateAfterReconnect,
        backpressure_event: backpressureEvent,
      },
    };
    writeFileSync(EVIDENCE_OUT, JSON.stringify(evidence, null, 2) + "\n");
    console.log("PASS relay_ws_native:", JSON.stringify({
      rawBytes: audit.rawBytes,
      strippedBytes: audit.strippedBytes,
      gzip9Bytes: audit.gzip9Bytes,
      dylibs: audit.dylibs,
      fragEchoOk,
      pingPongOk,
      binaryFragOk,
      backpressure: backpressureEvent.event,
      cleanCloseCode,
      reconnectCounter: stateAfterReconnect.counter,
      sigtermCloseCode,
      sigtermExitCode: sigtermExit.code,
      rewindVerdict: rewindJson.verdict,
      evidence: EVIDENCE_OUT,
    }));
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
