// A private, inherited socket pair connects exactly one editor and watcher.
// No discovery file, network listener or path supplied by a client.
import {spawn} from "node:child_process";
import {closeSync} from "node:fs";
import {createRequire} from "node:module";
import {join, resolve} from "node:path";

export const bridge = join(import.meta.dirname, "../../target/slime_editor/descriptor.node");

export function channel() {
  if (process.platform !== "darwin") throw Error("Descriptor handoff requires macOS");
  const [sender, receiver] = createRequire(import.meta.url)(bridge).pair();
  let closed = false;
  return {
    editor: ["ignore", "pipe", "inherit", sender],
    watcher: [receiver, "pipe", "inherit"],
    close() {
      if (closed) return;
      closed = true;
      closeSync(sender);
      closeSync(receiver);
    },
  };
}

if (import.meta.main) {
  const [project, compiler, ...extra] = process.argv.slice(2);
  if (!project || extra.length) throw Error("Usage: node apps/slime_editor/watch.mjs PROJECT [COMPILER]");
  const link = channel();
  const children = [];
  function stop(code) {
    process.exitCode ??= code;
    for (const child of children) if (child.exitCode === null && !child.killed) child.kill();
  }
  function run(command, args, options, output) {
    const child = spawn(command, args, options);
    children.push(child);
    child.on("error", error => { console.error(error.message); stop(1); });
    child.on("exit", code => stop(code ?? 1));
    child.stdout.pipe(output, {end:false});
  }
  process.on("SIGTERM", () => stop(143));
  process.on("SIGINT", () => stop(130));
  try {
    const cli = compiler ? resolve(compiler) : join(import.meta.dirname, "../../target/release/slime");
    run(cli, ["check", ".", "--offline", "--watch", "--json"], {
      cwd: resolve(project), stdio: link.watcher, env: {...process.env, SLIME_WATCH_DESCRIPTORS:"1"},
    }, process.stdout);
    run(process.execPath, [join(import.meta.dirname, "server.mjs"), project, "--offer-fd3", cli],
      {stdio: link.editor}, process.stderr);
  } catch (error) {
    stop(1);
    throw error;
  } finally {
    link.close();
  }
}
