// Never load a compiler, module or package to explain its own failure.
import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

export function reportFailure(step, err) {
  const message = err.message || String(err);
  console.error("bootstrap [" + step + "] " + message);
  if (err.stderr) console.error(String(err.stderr).trim());
  process.exitCode = 1;
}

// Render a saved failure event or raw stderr with only the bootstrap host.
if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const log = readFileSync(0, "utf8");
  let event;
  try {
    event = JSON.parse(log);
  } catch {
    event = { message: log.trim() };
  }
  reportFailure(event?.step ?? "failure", event ?? "no failure details");
}
