// Exercise the native transfer and real vnode delivery in separate processes.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { once } from "node:events";
import {
  closeSync, linkSync, mkdirSync, mkdtempSync, openSync, readFileSync, readSync,
  renameSync, writeFileSync, writeSync,
} from "node:fs";
import { createRequire } from "node:module";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { createInterface } from "node:readline";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";

test("macOS watcher validates editor descriptors against saved files", {
  skip: process.platform !== "darwin",
}, async () => {
  const slime = resolve(process.argv[2]);
  const { pair, offer } = createRequire(import.meta.url)("../../../target/slime_editor/descriptor.node");
  const root = mkdtempSync(join(tmpdir(), "slime-descriptor-"));
  const cwd = join(root, "shop");
  mkdirSync(join(cwd, "src"), { recursive: true });
  writeFileSync(join(cwd, "slime.toml"),
    '[package]\nname = "shop"\nversion = "0.1.0"\nedition = "2026"\n[lib]\npath = "src/lib.slime"\n');
  const path = join(cwd, "src/lib.slime");
  const stage = join(cwd, "src/.pending");
  const source = value => `pub fn price() -> u32 { ${value} }\n`;
  writeFileSync(path, source("10u32"));

  const [sender, receiver] = pair();
  const flags = ["check", ".", "--watch", "--json", "--offline"];
  const env = { ...process.env };
  delete env.SLIME_WATCH_DESCRIPTORS;
  const watcher = spawn(slime, flags, {
    cwd, stdio: [receiver, "pipe", "inherit"],
    env: { ...env, SLIME_WATCH_DESCRIPTORS: "1", SLIME_CACHE_DIR: join(root, "live") },
  });
  closeSync(receiver);
  const closed = once(watcher, "close");
  const lines = createInterface({ input: watcher.stdout })[Symbol.asyncIterator]();
  let generation = 0;

  async function verify(value, adopted) {
    const timer = setTimeout(() => watcher.kill("SIGKILL"), 15000);
    const line = await lines.next().finally(() => clearTimeout(timer));
    assert(!line.done, `watcher exited waiting for ${value}`);
    const event = JSON.parse(line.value);
    assert.equal(event.generation, ++generation);
    assert.equal(readFileSync(path, "utf8"), source(value));
    // Revisions bind absolute paths. EOF on --stdin stops the fresh watcher
    // after its first build without publishing another generation.
    const cold = JSON.parse(execFileSync(slime, [...flags, "--stdin"], {
      cwd, input: "", encoding: "utf8", timeout: 15000,
      env: { ...env, SLIME_CACHE_DIR: join(root, "cold-" + generation) },
    }));
    assert.equal(cold.generation, 1);
    assert.equal(event.event, cold.event);
    if (value === "false") {
      assert.equal(event.event, "error");
      assert.deepEqual(cold.diagnostics.map(d => d.code), ["E0301"]);
      assert.deepEqual(event.diagnostics, cold.diagnostics);
    } else {
      assert.equal(event.event, "check");
      assert.match(cold.revision, /^[a-f0-9]{64}$/);
      assert.equal(event.revision, cold.revision);
    }
    if (adopted !== undefined) {
      assert.equal(event.wakeup, "notification", value);
      assert.equal(event.vnode_refresh.adopted, adopted, value);
    }
  }

  async function publish(value, mode, adopted) {
    const fd = openSync(stage, mode === "write-only" ? "wx" : "wx+", 0o600);
    try {
      writeFileSync(fd, source(value));
      if (mode === "hard-link") linkSync(stage, join(root, "alias"));
      if (mode === "stale") {
        const stale = openSync(path, "r");
        try {
          assert.equal(offer(sender, stale), true);
        } finally {
          closeSync(stale);
        }
      } else if (mode === "hard-link") {
        // Either side may reject a link. The watcher must fall back to disk.
        offer(sender, fd);
      } else if (mode !== "external") {
        assert.equal(offer(sender, fd), true);
        if (mode === "duplicate") assert.equal(offer(sender, fd), true);
      }
      renameSync(stage, path);
      await verify(value, adopted);
      if (mode === "write-only") return;
      const byte = Buffer.alloc(1);
      assert.equal(readSync(fd, byte, 0, 1, null), 0, "editor offset moved from EOF");
    } finally {
      closeSync(fd);
    }
  }

  try {
    await verify("10u32");
    await publish("11u32", "valid", 1);
    await publish("12u32", "duplicate", 1);
    await publish("13u32", "external", 0);
    await publish("14u32", "write-only", 0);
    await publish("15u32", "stale", 0);
    await publish("16u32", "hard-link", 0);

    // A positional write leaves the shared offset at zero. Reading the
    // descriptor sequentially in the watcher would consume the first byte.
    const fd = openSync(stage, "wx+", 0o600);
    try {
      const text = source("17u32");
      assert.equal(writeSync(fd, text, 0), text.length);
      assert.equal(offer(sender, fd), true);
      renameSync(stage, path);
      await verify("17u32", 1);
      const byte = Buffer.alloc(1);
      assert.equal(readSync(fd, byte, 0, 1, null), 1);
      assert.equal(byte.toString(), "p");
    } finally {
      closeSync(fd);
    }

    // Replacement without a byte change must rearm the new inode without
    // creating a generation. Then edit that inode without any descriptor.
    writeFileSync(stage, source("17u32"));
    renameSync(stage, path);
    await delay(500);
    writeFileSync(path, source("18u32"));
    await verify("18u32", 0);

    await publish("false", "valid");
    await publish("19u32", "external");
    await publish("20u32", "valid", 1);

    // Saturate the queue before replacing the source. The old inode cannot
    // substitute for the new one, and no sender retry may delay publication.
    const old = openSync(path, "r");
    let queued = 0;
    try {
      while (queued < 1024 && offer(sender, old)) queued++;
      assert(queued > 0 && queued < 1024);
    } finally {
      closeSync(old);
    }
    await publish("21u32", "external", 0);
    // At most eight pending offers are consumed in one refresh.
    for (let i = 1; 8 * i < queued; i++) await publish(21 + i + "u32", "external", 0);
    await publish("200u32", "valid", 1);
  } finally {
    closeSync(sender);
    watcher.kill();
    await closed;
  }
});

test("paired editor saves, checks the buffer and emits independent disk revisions", {
  skip: process.platform !== "darwin",
}, async () => {
  const root = mkdtempSync(join(tmpdir(), "slime-editor-watch-"));
  mkdirSync(join(root, "src"));
  writeFileSync(join(root, "slime.toml"), '[package]\nname = "shop"\nedition = "2026"\n');
  const path = join(root, "src/lib.slime");
  const original = "pub fn price() -> i32 { 1 }\n";
  writeFileSync(path, original);
  const launcher = resolve(import.meta.dirname, "../../../apps/slime_editor/watch.mjs");
  const service = spawn(process.execPath, [launcher, root, resolve(process.argv[2])]);
  const closed = once(service, "close");
  const output = createInterface({input:service.stdout})[Symbol.asyncIterator]();
  const banner = createInterface({input:service.stderr})[Symbol.asyncIterator]();
  const timeout = setTimeout(() => service.kill(), 20000);
  try {
    assert.match((await banner.next()).value, /^Slime editor • /);
    const {origin} = new URL((await banner.next()).value);
    const event = async () => JSON.parse((await output.next()).value);
    const first = await event();
    assert.equal(first.event, "check");
    async function post(route, data, status = 200) {
      const reply = await fetch(origin + route, {method:"POST", signal:AbortSignal.timeout(8000),
        headers:{origin, "content-type":"application/json"}, body:JSON.stringify(data)});
      assert.equal(reply.status, status);
      return reply.json();
    }
    const id = (await post("/project", {})).paths.indexOf("src/lib.slime");
    assert(id >= 0);
    const {version} = await post("/open", {id});
    const text = original.replace("1 }", "2 }");
    const saved = await post("/save", {id, version, text, check:true});
    assert.deepEqual(saved.report.diagnostics, []);
    assert.equal(saved.version, saved.report.version);
    const changed = await event();
    assert.equal(changed.generation, 2);
    assert.equal(changed.vnode_refresh.adopted, 1);
    assert.notEqual(changed.revision, first.revision);
    await post("/save", {id, version, text:original}, 409);
    assert.equal(readFileSync(path, "utf8"), text);
    writeFileSync(path, original);
    const restored = await event();
    assert.equal(restored.generation, 3);
    assert.equal(restored.revision, first.revision);
    assert.equal(restored.vnode_refresh.adopted, 0);
  } finally {
    clearTimeout(timeout);
    service.kill();
    await closed;
  }
});
