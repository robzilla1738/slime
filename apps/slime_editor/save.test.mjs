// Run after building the editor's web bindings.
import assert from "node:assert/strict";
import {spawn} from "node:child_process";
import {createHash} from "node:crypto";
import {once} from "node:events";
import {chmodSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, statSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import test from "node:test";

// Inject failures and concurrent changes at the staging operations.
const injectStagingChanges = `
import assert from "node:assert/strict";
import fs from "node:fs";
import {syncBuiltinESMExports} from "node:module";
import {basename, dirname, join} from "node:path";

process.umask(0o077);
const stages = new Map();
let stableOpens = 0;
const open = fs.openSync;
fs.openSync = (path, flags, mode) => {
  if (typeof path === "string" && basename(path) === "lib.slime" &&
      basename(dirname(path)) === "stable" && typeof flags === "number") {
    // One initial descriptor and one more after an external atomic save.
    assert(++stableOpens <= 2, "unnecessary source reopen");
  }
  if (typeof path !== "string" || flags !== "wx+" || !basename(path).startsWith(".slime-save-")) {
    return open(path, flags, mode);
  }
  if (basename(dirname(path)) === "collision") fs.writeFileSync(path, "preexisting entry");
  const fd = open(path, flags, mode);
  stages.set(fd, path);
  return fd;
};

const read = fs.readSync;
let finalRead;
fs.readSync = (fd, ...args) => {
  const count = read(fd, ...args);
  if (count && finalRead?.fd === fd) {
    fs.chmodSync(finalRead.path, 0o640);
    finalRead = undefined;
  }
  return count;
};
const sync = fs.fsyncSync;
fs.fsyncSync = fd => {
  const path = stages.get(fd);
  if (path === undefined) return sync(fd);
  stages.delete(fd);
  const dir = dirname(path);
  const name = basename(dir);
  const source = join(dir, "lib.slime");
  assert.equal(fs.fstatSync(fd).mode & 0o777, fs.statSync(source).mode & 0o777);
  if (name === "sync-failure") throw Error("Injected fsync failure");
  sync(fd);
  switch (name) {
    case "contents":
      fs.writeFileSync(source, "// rival\\n");
      break;
    case "identity":
      fs.writeFileSync(join(dir, "replacement"), fs.readFileSync(source), {mode:0o600});
      fs.renameSync(join(dir, "replacement"), source);
      break;
    case "late-source":
    case "late-stage":
      finalRead = {fd, path: name === "late-source" ? source : path};
      break;
    case "permissions":
      fs.chmodSync(source, 0o640);
      break;
    case "encoding":
      fs.writeFileSync(source, Buffer.from([0xff]));
      break;
    case "foreign-stage":
    case "stage-only":
      if (name === "foreign-stage") fs.writeFileSync(source, "// rival\\n");
      fs.unlinkSync(path);
      fs.writeFileSync(path, "replacement entry");
      break;
    case "edited-stage":
      fs.writeFileSync(path, "// rival!\\n");
      break;
    case "mode-stage":
      fs.chmodSync(path, 0o644);
      break;
    case "linked-stage":
      fs.linkSync(path, join(dir, "hard-link"));
      break;
  }
};
syncBuiltinESMExports();
`;

const version = bytes => createHash("sha256").update(bytes).digest("hex");
const lateConflict = {error:"File changed during save. Copy your edits before reopening."};
const stageConflict = {error:"Staging file changed during save. Copy your edits before reopening."};

test("save validates both snapshots and atomically replaces source", {timeout:15000}, async t => {
  const root = mkdtempSync(join(tmpdir(), "slime-editor-save-"));
  writeFileSync(join(root, "slime.toml"), "[package]\nname = \"save_test\"\n");
  const original = "// first\n";
  const crlf = "// first\r\n";
  const source = name => join(root, name, "lib.slime");
  const cases = [
    "late-source", "late-stage", "large", "escaped", "endings",
    "stable", "contents", "identity", "permissions", "encoding", "sync-failure", "collision",
    "foreign-stage", "stage-only", "linked-stage", "edited-stage", "mode-stage",
  ];
  for (const name of cases) {
    mkdirSync(join(root, name));
    writeFileSync(source(name), name === "stable" ? crlf : original, {mode:0o600});
  }
  chmodSync(source("stable"), 0o664);
  const preload = "data:text/javascript," + encodeURIComponent(injectStagingChanges);
  const child = spawn(process.execPath, ["--import", preload, join(import.meta.dirname, "server.mjs"), root],
    {stdio:["ignore", "pipe", "inherit"]});
  const closed = once(child, "close");
  t.after(async () => {
    child.kill();
    await closed;
  });
  const url = await new Promise((resolve, reject) => {
    let output = "";
    child.stdout.setEncoding("utf8").on("data", chunk => {
      output += chunk;
      const match = output.match(/http:\/\/127\.0\.0\.1:\d+\//);
      if (match) resolve(new URL(match[0]));
    });
    closed.then(([code]) => reject(Error("Editor exited with code " + code)), reject);
  });
  async function post(route, data) {
    const response = await fetch(new URL(route, url), {
      method:"POST",
      headers:{origin:url.origin, "content-type":"application/json"},
      body:JSON.stringify(data),
      signal:AbortSignal.timeout(5000),
    });
    return {status:response.status, body:await response.json()};
  }
  const project = await post("/project", {});
  assert.equal(project.status, 200);
  const id = name => project.body.paths.indexOf(name + "/lib.slime");
  const save = (name, previous, text) => post("/save", {id:id(name), version:previous, text});

  await t.test("stale, changed and identical CRLF saves", async () => {
    const file = source("stable");
    const initial = statSync(file, {bigint:true});
    assert.deepEqual(await post("/open", {id:id("stable")}), {
      status:200, body:{text:original, crlf:true, version:version(crlf)},
    });
    assert.deepEqual(await save("stable", version(original), "// edited\n"), {
      status:409, body:{error:"Changed on disk. Copy your edits before reopening this file."},
    });
    assert.equal(readFileSync(file, "utf8"), crlf);
    assert.equal(statSync(file, {bigint:true}).ino, initial.ino);
    assert.deepEqual(readdirSync(join(root, "stable")), ["lib.slime"]);
    const encoded = "// edited\r\n";
    const expected = {status:200, body:{version:version(encoded)}};
    assert.deepEqual(await save("stable", version(crlf), "// edited\n"), expected);
    const edited = statSync(file, {bigint:true});
    assert.notEqual(edited.ino, initial.ino);
    assert.equal(edited.mode, initial.mode);
    assert.equal(readFileSync(file, "utf8"), encoded);
    assert.equal((await save("stable", version(crlf), "// edited\n")).status, 409);
    assert.deepEqual(await save("stable", version(encoded), "// edited\n"), expected);
    const identical = statSync(file, {bigint:true});
    assert.equal(identical.ino, edited.ino);
    assert.equal(identical.mtimeNs, edited.mtimeNs);
    assert.equal(identical.mode, initial.mode);
    assert.equal(readFileSync(file, "utf8"), encoded);
  });

  await t.test("rereads same-length changes and follows replacements after a save", async () => {
    const file = source("stable");
    const previous = version("// edited\r\n");
    writeFileSync(file, "// rival!\r\n");
    assert.equal((await save("stable", previous, "// next\n")).status, 409);
    assert.equal(readFileSync(file, "utf8"), "// rival!\r\n");
    writeFileSync(file + ".tmp", "// replacement\n");
    renameSync(file + ".tmp", file);
    assert.deepEqual((await post("/open", {id:id("stable")})).body, {
      text:"// replacement\n", crlf:false, version:version("// replacement\n"),
    });
    assert.equal((await save("stable", previous, "// next\n")).status, 409);
    assert.equal(readFileSync(file, "utf8"), "// replacement\n");
  });

  for (const name of ["late-source", "late-stage"]) {
    await t.test("rejects a mode change during final stage validation " + name, async () => {
      const file = source(name);
      const before = statSync(file, {bigint:true});
      assert.deepEqual(await save(name, version(original), "// edited\n"), {
        status:409, body:name === "late-source" ? lateConflict : stageConflict,
      });
      const after = statSync(file, {bigint:true});
      assert.equal(after.ino, before.ino);
      assert.equal(after.mode & 0o777n, name === "late-source" ? 0o640n : 0o600n);
      assert.equal(readFileSync(file, "utf8"), original);
      assert.deepEqual(readdirSync(join(root, name)), ["lib.slime"]);
    });
  }

  for (const name of ["contents", "identity", "permissions", "encoding"]) {
    await t.test("preserves concurrent change to " + name, async () => {
      const file = source(name);
      const initial = statSync(file, {bigint:true});
      const reply = await save(name, version(original), "// edited\n");
      const latest = statSync(file, {bigint:true});
      const bytes = readFileSync(file);
      assert.deepEqual(readdirSync(join(root, name)), ["lib.slime"]);
      if (name === "encoding") {
        assert.deepEqual(reply, {status:422, body:{error:"Choose a UTF-8 file."}});
        assert.deepEqual(bytes, Buffer.from([0xff]));
        return;
      }
      assert.deepEqual(reply, {status:409, body:lateConflict});
      assert.equal(bytes.toString(), name === "contents" ? "// rival\n" : original);
      if (name === "identity") assert.notEqual(latest.ino, initial.ino);
      else assert.equal(latest.ino, initial.ino);
      assert.equal(latest.mode & 0o777n, name === "permissions" ? 0o640n : 0o600n);
    });
  }

  await t.test("identical LF saves skip staging and still reject stale versions", async () => {
    const file = source("sync-failure");
    const before = statSync(file, {bigint:true});
    assert.equal((await save("sync-failure", version(crlf), original)).status, 409);
    assert.deepEqual(await save("sync-failure", version(original), original), {
      status:200, body:{version:version(original)},
    });
    const after = statSync(file, {bigint:true});
    assert.equal(after.ino, before.ino);
    assert.equal(after.mtimeNs, before.mtimeNs);
    assert.equal(readFileSync(file, "utf8"), original);
  });

  await t.test("removes its stage when fsync fails", async () => {
    assert.equal((await save("sync-failure", version(original), "// edited\n")).status, 500);
    assert.equal(readFileSync(source("sync-failure"), "utf8"), original);
    assert.deepEqual(readdirSync(join(root, "sync-failure")), ["lib.slime"]);
  });

  for (const [name, status, entry, contents] of [
    ["collision", 500, "preexisting entry", original],
    ["foreign-stage", 409, "replacement entry", "// rival\n"],
    ["stage-only", 409, "replacement entry", original],
  ]) {
    await t.test("preserves another writer's stage after " + name, async () => {
      const before = statSync(source(name), {bigint:true});
      const result = await save(name, version(original), "// edited\n");
      assert.equal(result.status, status);
      if (name === "stage-only") assert.deepEqual(result.body, stageConflict);
      const dir = join(root, name);
      const stages = readdirSync(dir).filter(file => file !== "lib.slime");
      assert.equal(stages.length, 1);
      assert.match(stages[0], /^\.slime-save-/);
      assert.equal(readFileSync(join(dir, stages[0]), "utf8"), entry);
      assert.equal(readFileSync(source(name), "utf8"), contents);
      assert.equal(statSync(source(name), {bigint:true}).ino, before.ino);
    });
  }

  for (const name of ["edited-stage", "mode-stage"]) {
    await t.test("rejects a change on the same staging inode: " + name, async () => {
      assert.deepEqual(await save(name, version(original), "// edited\n"), {status:409, body:stageConflict});
      assert.equal(readFileSync(source(name), "utf8"), original);
      assert.deepEqual(readdirSync(join(root, name)), ["lib.slime"]);
    });
  }

  await t.test("refuses to publish a stage with an additional hard link", async () => {
    const name = "linked-stage";
    assert.deepEqual(await save(name, version(original), "// edited\n"), {status:409, body:stageConflict});
    assert.equal(readFileSync(source(name), "utf8"), original);
    const dir = join(root, name);
    assert.deepEqual(readdirSync(dir), ["hard-link", "lib.slime"]);
    assert.equal(readFileSync(join(dir, "hard-link"), "utf8"), "// edited\n");
  });

  await t.test("save rejects invalid on-disk encodings even with the current digest", async () => {
    for (const data of [Buffer.from([0xc0,0x80]), Buffer.from([0xf0,0x9f]),
                        Buffer.from("one\ntwo\r\n"), Buffer.from("one\rtwo")]) {
      writeFileSync(source("endings"), data);
      assert.equal((await save("endings", version(data), "new text")).status, 422);
      assert.deepEqual(readFileSync(source("endings")), data);
    }
  });

  await t.test("interleaved bodies, exact UTF-8 capacity and shrinking saves", async () => {
    const full = "🟩".repeat(65536);
    const escaped = "\t".repeat(200000);
    for (const [name, text] of [["large",full], ["escaped",escaped]]) {
      const bytes = Buffer.byteLength(text);
      assert.equal(bytes, name === "large" ? project.body.limit : 200000);
    }
    await Promise.all([["large",full], ["escaped",escaped]].map(async ([name,text]) => {
      assert.deepEqual(await save(name, version(original), text), {status:200,body:{version:version(text)}});
      assert.equal(readFileSync(source(name), "utf8"), text);
      assert.equal((await post("/open",{id:id(name)})).body.text, text);
      assert.equal((await save(name, version(text), full+"!")).status, 413);
      assert.equal(readFileSync(source(name), "utf8"), text);
      const short = "// " + name;
      assert.equal((await save(name, version(text), short)).status, 200);
      assert.equal(readFileSync(source(name), "utf8"), short);
    }));
  });
});
