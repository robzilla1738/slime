// Runs inside the clean git-archive tree used by package-linux.sh.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { buildMember, digest, here, inspect, root } from "../../bench/v03/w8/archive.mjs";
import { scratch, taskFiles } from "../../bench/v03/w8/consumer.mjs";

export function installLens(prefix, epoch) {
  const compiler = path.join(prefix, "bin/slime");
  const revision = fs.readFileSync(path.join(prefix, "revision"), "utf8").trim();
  const archive = buildMember(scratch(), compiler, revision, epoch);
  const sha256 = digest(archive);
  inspect(archive, sha256);

  const directory = path.join(prefix, "share/slime/lens");
  fs.mkdirSync(directory, { recursive: true });
  fs.copyFileSync(archive, path.join(directory, "lens-embed.tar.gz"));
  fs.writeFileSync(path.join(directory, "archive.sha256"), sha256 + "\n");
  for (const file of ["public-pin.json", "consumer.mjs", "native.mjs"]) {
    fs.copyFileSync(path.join(here, file), path.join(directory, file));
  }
  fs.mkdirSync(path.join(directory, "task"));
  for (const file of taskFiles) {
    fs.copyFileSync(path.join(here, "task", file), path.join(directory, "task", file));
  }
  fs.copyFileSync(path.join(root, "apps/lens/native/embed.c"), path.join(directory, "embed.c"));
  fs.copyFileSync(path.join(root, "tools/dist/lens.mjs"), path.join(directory, "lens.mjs"));
  fs.writeFileSync(path.join(prefix, "bin/slime-lens"), `#!/usr/bin/env bash
set -euo pipefail
prefix=$(cd "$(dirname "$0")/.." && pwd)
exec node "$prefix/share/slime/lens/lens.mjs" "$@"
`, { mode: 0o755 });
  return directory;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  assert.equal(process.argv.length, 4, "usage: package-lens.mjs PREFIX SOURCE_DATE_EPOCH");
  installLens(path.resolve(process.argv[2]), process.argv[3]);
}
