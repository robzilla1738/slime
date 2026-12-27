// Optional diagnostic for the disk driver. Never use this process for the
// acceptance measurement. Import before the server's named fs imports.
import fs from "node:fs";
import {syncBuiltinESMExports} from "node:module";
import {resolve, basename} from "node:path";
import {fileURLToPath} from "node:url";

const server = fileURLToPath(new URL("../../../apps/slime_editor/server.mjs", import.meta.url));
if (process.argv[1] && fs.realpathSync(resolve(process.argv[1])) === fs.realpathSync(server)) {
  const output = fs.openSync(process.env.SLIME_SAVE_PHASES, "wx", 0o600);
  const {openSync, fsyncSync, renameSync} = fs;
  let active, generation = 1;
  fs.openSync = function(path, ...args) {
    const stage = typeof path === "string" && basename(path).startsWith(".slime-save-");
    const start = stage ? performance.now() : 0;
    const fd = openSync(path, ...args);
    if (stage) active = {path, fd, start, opened:performance.now()};
    return fd;
  };
  fs.fsyncSync = function(fd) {
    if (fd !== active?.fd) return fsyncSync(fd);
    active.written = performance.now();
    const result = fsyncSync(fd);
    active.synced = performance.now();
    return result;
  };
  fs.renameSync = function(path, dest) {
    if (path !== active?.path) return renameSync(path, dest);
    const checked = performance.now();
    const result = renameSync(path, dest);
    const end = performance.now();
    const {start, opened, written, synced} = active;
    active = undefined;
    fs.writeSync(output, JSON.stringify({generation:++generation, open:opened-start,
      write:written-opened, sync:synced-written, verify:checked-synced, rename:end-checked}) + "\n");
    return result;
  };
  syncBuiltinESMExports();
}
