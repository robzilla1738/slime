// Tie the checks to the exact stripped compiler and its extracted runtime.
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {readFileSync, statSync} from "node:fs";
import {join} from "node:path";
import {pathToFileURL} from "node:url";

// Upstream llc can print a project banner before its version. Keep the
// distribution and build details on the numeric line for the preview record.
export function llvmVersion(output) {
  const line = output.split(/\r?\n/).find(line => /\bLLVM version \d/.test(line));
  if (!line) throw new Error("llc --version did not report a numeric LLVM version");
  return line.trim();
}

function version(command) {
  const output = execFileSync(command, ["--version"], {encoding:"utf8"});
  return command === "llc" ? llvmVersion(output) : output.split(/\r?\n/, 1)[0];
}

if (import.meta.main ?? (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href)) {
  const [compiler, root, archive] = process.argv.slice(2);
  const sha = path => createHash("sha256").update(readFileSync(path)).digest("hex");
  console.log(JSON.stringify({
    platform:process.platform, arch:process.arch, version:version(join(root,"bin/slime")),
    node:process.version, rustc:version("rustc"), clang:version("clang"), llvm:version("llc"),
    build_sha256:sha(compiler), installed_sha256:sha(join(root, "bin/slime")),
    files_sha256:sha(join(root,"SHA256SUMS")), archive_sha256:sha(archive),
    archive_bytes:statSync(archive).size,
  }));
}
