// Exercise the relocatable Lens payload alone with the local compiler.
// No SDK rebuild or study registration. Production verify must reject this build.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { root, build, readSdk } from "../../bench/v03/w8/archive.mjs";
import { run, scratch, hash, digest } from "../../bench/v03/w8/consumer.mjs";
import { installLens } from "./package-lens.mjs";

const parent = path.join(scratch(), "test sdk");
const revision = run("git", ["rev-parse", "HEAD"], root).toString().trim();
const name = "slime-test-" + revision.slice(0, 12) + "-linux-x86_64";
const prefix = path.join(parent, name);
fs.mkdirSync(path.join(prefix, "bin"), { recursive: true });
fs.copyFileSync(process.env.SLIME ?? path.join(root, "target/debug/slime"), path.join(prefix, "bin/slime"));
fs.writeFileSync(path.join(prefix, "revision"), revision + "\n");
const directory = installLens(prefix);
const { verify, smoke } = await import(pathToFileURL(path.join(directory, "lens.mjs")));
assert.throws(() => verify(), /development/);
const development = verify("development");
const sdk = path.join(parent, "local.tar.gz");
run("tar", ["-czf", sdk, name], parent);
const sdkHash = digest(sdk);
assert.throws(() => readSdk(sdk, development.expected), /SDK digest mismatch/);
const { bytes, origin } = readSdk(sdk, sdkHash);
assert.equal(hash(bytes), development.expected);
assert.equal(origin.compiler_sha256, development.bundle.manifest.origin.compiler_sha256);
assert.equal(origin.revision, revision);
// Even a matching outer layout cannot turn local development into release evidence.
assert.throws(() => build(scratch(), sdk, sdkHash), /SDK compiler or revision changed/);
const result = await smoke(development);
assert.deepEqual(result.clients, ["C11", "C++17", "JavaScript/Wasm"]);
assert(!fs.existsSync(path.join(directory, "reference")));
fs.appendFileSync(path.join(directory, "task/TASK.md"), "modified");
assert.throws(() => verify("development"), /TASK.md/);
console.log("Isolated Lens development payload passed", result);
