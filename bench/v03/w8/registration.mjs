// Reviewer-side verification only. Never execute a private file or print a
// private path, input, answer, or command in the public commitment.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { digest, hash, inspect, root, readSdk, verifyPin } from "./archive.mjs";

const clients = ["C11", "C++17", "TypeScript/WASM"];
const digestPattern = /^[a-f0-9]{64}$/;
const roles = ["inputs", "oracle", "expected", ...clients];

function outside(parent, child) {
  const relative = path.relative(parent, child);
  return relative === ".." || relative.startsWith(`..${path.sep}`);
}

function files(directory, relative = "") {
  const entries = [];
  for (const item of fs.readdirSync(path.join(directory, relative), { withFileTypes: true })) {
    assert(!item.isSymbolicLink(), "private artifact symlink");
    const name = path.posix.join(relative, item.name);
    if (item.isDirectory()) entries.push(...files(directory, name));
    else {
      assert(item.isFile() && fs.lstatSync(path.join(directory, name)).nlink === 1, "private artifact must be a regular file without links");
      entries.push(name);
    }
  }
  return entries;
}

export function inspectHidden(directory, pin, archiveHash) {
  const checkout = fs.realpathSync(root);
  const privateRoot = fs.realpathSync(directory);
  assert(outside(checkout, privateRoot) && outside(privateRoot, checkout), "private files must be outside checkout");
  const inventory = files(privateRoot);
  assert(inventory.includes("w8-hidden.json"), "private manifest missing");
  const bytes = fs.readFileSync(path.join(privateRoot, "w8-hidden.json"));
  const spec = JSON.parse(bytes);
  assert.equal(spec.schema, "w8-hidden-1");
  assert.equal(spec.public_pin_sha256, pin);
  assert.equal(spec.archive_sha256, archiveHash);
  assert.match(spec.nonce, digestPattern);
  assert.deepEqual(spec.clients.map(c => c.client), clients, "register all three clients in order");
  const paths = new Set(["w8-hidden.json"]);
  const required = new Map();
  for (const file of spec.files) {
    assert(inventory.includes(file.path) && !paths.has(file.path), "missing, duplicate or unsafe private path");
    paths.add(file.path);
    assert.match(file.sha256, digestPattern);
    assert.equal(digest(path.join(privateRoot, file.path)), file.sha256, "private file changed");
    if (file.role === "support") continue;
    assert(roles.includes(file.role) && !required.has(file.role), "unknown or duplicate private role");
    required.set(file.role, file);
  }
  assert.equal(paths.size, inventory.length, "unregistered private file");
  assert.equal(required.size, roles.length, "independent inputs, expected results, oracle and clients required");
  assert.equal(new Set([...required.values()].map(f => f.sha256)).size, roles.length, "distinct private artifacts required");
  // The explicit ./ prefix prevents PATH resolution. No command wrappers,
  // flags or additional paths are allowed at this boundary.
  const rolePath = role => "./" + required.get(role).path;
  const executable = role => {
    const file = rolePath(role);
    fs.accessSync(path.resolve(privateRoot, file), fs.constants.X_OK);
    return file;
  };
  for (const entry of spec.clients) {
    assert.equal(entry.pass_exit_code, 0);
    assert.deepEqual(entry.argv, [executable(entry.client), rolePath("inputs"), rolePath("expected")],
      "must use exact registered checker, inputs and answers");
  }
  assert.deepEqual(spec.oracle_argv, [executable("oracle"), rolePath("inputs")],
    "must use exact registered oracle and inputs");
  return hash(bytes);
}

export function register(privateRoot, lensFile, lensHash, sdkFile, sdkHash) {
  const { manifest } = inspect(path.resolve(lensFile), lensHash);
  assert.equal(manifest.origin.mode, "sdk-member", "development archive cannot qualify");
  assert.equal(manifest.platform, "linux-x64");
  const sdk = readSdk(path.resolve(sdkFile), sdkHash);
  assert.deepEqual(manifest.origin, sdk.origin, "SDK provenance mismatch");
  assert.equal(hash(sdk.bytes), lensHash, "Lens archive differs from the exact SDK member");
  const pin = verifyPin();
  return {
    schema: "w8-commitment-1", sdk_sha256: sdkHash, public_pin_sha256: pin, archive_sha256: lensHash,
    origin: manifest.origin, hidden_manifest_sha256: inspectHidden(privateRoot, pin, lensHash),
  };
}

// A single submission must pass all clients. Never pool partial passes across attempts.
export function scoreAttemptLog(attempts) {
  let previous = 0, firstPass = null;
  for (const attempt of attempts) {
    const seconds = attempt.elapsed_seconds;
    assert(Number.isFinite(seconds) && seconds >= previous, "invalid attempt time");
    previous = seconds;
    assert.deepEqual(Object.keys(attempt.passed).sort(), [...clients].sort());
    assert(clients.every(client => typeof attempt.passed[client] === "boolean"));
    if (firstPass === null && seconds <= 2700 && clients.every(client => attempt.passed[client])) {
      firstPass = seconds;
    }
  }
  return { completed: firstPass !== null, capped_seconds: firstPass ?? 2700 };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [command, ...args] = process.argv.slice(2);
  if (command === "register" && args.length === 5) {
    console.log(JSON.stringify(register(...args), null, 2));
  } else if (command === "verify" && args.length === 6) {
    const previous = JSON.parse(fs.readFileSync(args.pop()));
    assert.deepEqual(register(...args), previous, "W8 registration changed");
    console.log("W8 commitment verified.");
  } else throw Error("use register|verify PRIVATE_DIR LENS_TGZ LENS_SHA256 SDK_TGZ SDK_SHA256 [COMMITMENT]");
}
