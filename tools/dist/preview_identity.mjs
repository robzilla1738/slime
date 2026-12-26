// Tie the checks to the exact stripped compiler and its extracted runtime.
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync, statSync} from "node:fs";
import {join} from "node:path";

const [compiler, root, archive] = process.argv.slice(2);
const sha = path => createHash("sha256").update(readFileSync(path)).digest("hex");
const version = command => execFileSync(command, ["--version"], {encoding:"utf8"}).split("\n")[0];

console.log(JSON.stringify({
  platform:process.platform, arch:process.arch, version:version(join(root,"bin/slime")),
  node:process.version, rustc:version("rustc"), clang:version("clang"), llvm:version("llc"),
  build_sha256:sha(compiler), installed_sha256:sha(join(root, "bin/slime")),
  files_sha256:sha(join(root,"SHA256SUMS")), archive_sha256:sha(archive),
  archive_bytes:statSync(archive).size,
}));
