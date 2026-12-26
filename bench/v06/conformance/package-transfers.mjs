// Compare one resident test runner with fresh package checks across transitive body edits.
import assert from "node:assert/strict";
import {spawn, spawnSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdirSync, mkdtempSync, readFileSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {createInterface} from "node:readline";

const bin = resolve(process.argv[2] ?? "target/release/slime");
const sha = data => createHash("sha256").update(data).digest("hex");
const compiler = sha(readFileSync(bin));
const root = mkdtempSync(join(tmpdir(), "slime-package-transfers-"));
const live = join(root, "live");
const options = cwd => ({cwd, env: {...process.env, SLIME_CACHE_DIR: cwd + "-cache"}});
const args = ["test", "app", "--json", "--offline", "--no-record"];
const path = name => name + "/src/lib.slime";
const crlf = text => Buffer.from(text.replaceAll("\n", "\r\n"));
const lock = "Lock.new(value)";
const channel = "Chan.bounded(slots())";
const store = body => crlf(`// opération 🍵
pub fn keep<T>(take value: T) { ${body} }
`);
const relay = body => crlf(`use store_core.{keep}
@copy
pub struct Envelope { pub amount: i32 }
pub fn deliver<U>(take item: U) { ${body} }
`);
const app = (name, value) => crlf(`use relay_bridge.{${name === "deliver" ? "deliver" : "deliver as " + name}, Envelope}
// réception 🍵
test "delivery" { ${name}(${value}) }
test "control" { let row = Envelope { amount: 7 }
assert row.amount == 7 }
`);

const idle = store("");
const locked = store("let held = Lock.new(value)");
const queue = size => crlf(`// opération 🍵
fn slots() -> usize { ${size}usize }
pub fn keep<T>(take value: T) {
    let out: Chan<T> = Chan.bounded(slots())
    let _ = out.send(value)
}
`);
const queued = queue(1);
const forward = relay("keep(take item)");
const direct = app("deliver", '"tea"');
const alias = app("submit", '"tea"');
const aliases = crlf(`use relay_bridge.{deliver as submit, deliver as archive}
test "deux appels 🍵" {
    submit("tea")
    archive("tea")
}
`);
const qualified = crlf(`mod mail_room {
    use relay_bridge.{deliver}
    pub fn forward<T>(take data: T) { deliver(take data) }
}
test "envoi 🍵" { mail_room.forward("tea") }
`);
const files = {app: direct, relay_bridge: forward, store_core: idle};
const edits = [
  ["app", direct],
  ["store_core", locked, lock, "deliver"],
  ["app", app("deliver", 'String.from("tea")')],
  ["app", direct, lock, "deliver"],
  ["app", aliases, lock, "submit", "archive"],
  ["app", qualified, lock, "mail_room.forward"],
  ["app", alias, lock, "submit"],
  ["relay_bridge", relay("")],
  ["relay_bridge", forward, lock, "submit"],
  ["store_core", Buffer.concat([crlf("// déplacé 🍵\n"), locked]), lock, "submit"],
  ["store_core", queued, channel, "submit"],
  ["app", app("submit", "Envelope { amount: 7 }")],
  ["store_core", queue(2)],
  ["store_core", queued],
  ["app", app("submit", 'String.from("tea")')],
  ["app", alias, channel, "submit"],
  ["store_core", idle],
  ["app", direct],
  ["store_core", locked, lock, "deliver"],
  ["store_core", idle],
];

function stage(cwd) {
  for (const [name, dependency] of [["app", "relay_bridge"], ["relay_bridge", "store_core"], ["store_core"]]) {
    mkdirSync(join(cwd, name, "src"), {recursive: true});
    writeFileSync(join(cwd, name, "slime.toml"), `[package]
name = "${name}"
version = "0.1.0"
edition = "0.5"
[lib]
path = "src/lib.slime"
[dependencies]
${dependency ? `${dependency} = { path = "../${dependency}" }` : ""}
`);
    writeFileSync(join(cwd, path(name)), files[name]);
  }
}

function run(cwd, command, status) {
  const result = spawnSync(bin, command, {...options(cwd), encoding: "utf8", timeout: 30000});
  if (result.error) throw result.error;
  assert.equal(result.status, status, result.stdout + result.stderr);
  return JSON.parse((result.stdout || result.stderr).trim().replace(/^error: /, ""));
}

function anchor(span, name, text) {
  assert.equal(span.file, path(name));
  assert.equal(span.start_byte, files[name].indexOf(text), text);
  assert.equal(span.end_byte, span.start_byte + Buffer.byteLength(text));
}

const restored = new Map();
let watcher, lines, rejected = 0, diagnostics = 0, reused = 0, incremental = 0;
try {
  for (const [i, [name, source, operation, ...calls]] of edits.entries()) {
    files[name] = source;
    const fresh = join(root, "clean-" + i);
    stage(fresh);
    const status = operation ? 1 : 0;
    const check = run(fresh, ["check", "app", "--offline", "--json"], status);
    const cold = run(fresh, [...args, "--all", "--fresh"], status);
    if (operation) {
      assert.deepEqual(check, cold);
      assert.deepEqual(cold.map(d => d.code), calls.map(() => "E0425"));
      for (const [j, call] of calls.entries()) {
        const error = cold[j];
        assert.equal(error.severity, "error");
        anchor(error.primary_span, "app", `${call}("tea")`);
        anchor(error.labels.find(l => l.style === "secondary").span, "store_core", operation);
        assert(error.message.includes(`of \`${call}\` must be Send`), error.message);
        assert(!error.message.includes("__pkg_"), error.message);
      }
      rejected++;
      diagnostics += cold.length;
    } else {
      assert.deepEqual(check, {ok: true, package: "app", packages: 3});
      assert.equal(cold.executed, 2);
      assert.deepEqual(cold.tests.map(t => [t.name, t.passed]), [["delivery", true], ["control", true]]);
    }
    if (!watcher) {
      stage(live);
      watcher = spawn(bin, [...args, "--watch", "--reuse"], {...options(live), stdio: ["ignore", "pipe", "inherit"]});
      lines = createInterface({input: watcher.stdout})[Symbol.asyncIterator]();
    } else {
      writeFileSync(join(live, path(name)), source);
    }
    const timeout = setTimeout(() => watcher.kill(), 30000);
    const line = await lines.next();
    clearTimeout(timeout);
    assert(!line.done, "watcher exited at edit " + i);
    const event = JSON.parse(line.value);
    assert.equal(event.generation, i + 1);
    assert.equal(event.event, operation ? "error" : "tests", line.value);
    if (operation) {
      assert.deepEqual(event.diagnostics, cold);
      const revision = sha(Buffer.concat(Object.values(files)));
      if (restored.has(revision)) assert.deepEqual(event.diagnostics, restored.get(revision));
      restored.set(revision, cold);
    } else {
      const verdicts = report => report.tests.map(t => [t.name, t.passed, t.error]);
      assert.deepEqual(verdicts(event), verdicts(cold));
      assert.equal(event.executed + event.reused, 2);
      reused += event.reused;
      incremental += Number(event.incremental);
    }
  }
  assert(reused > 0 && incremental > 0);
  assert.equal(sha(readFileSync(bin)), compiler);
  console.log(JSON.stringify({compiler, driver: sha(readFileSync(import.meta.filename)), edits: edits.length,
    rejected, diagnostics, restored: rejected - restored.size, reused, incremental}));
} catch (error) {
  console.error("Retained package fixtures:", root);
  throw error;
} finally {
  watcher?.kill();
}
