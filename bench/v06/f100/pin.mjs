import { readFileSync } from "node:fs";
import { digest, inventory } from "./fixture.mjs";
import { trace } from "./trace.mjs";

export function pin(size) {
  const edits = [...trace(size)];
  return {
    ...inventory(edits[0].files),
    revisions: Object.fromEntries(edits.map(({ name, id }) => [name, id])),
  };
}

export function sources() {
  return Object.fromEntries(["fixture.mjs", "trace.mjs"].map(name =>
    [name, digest(readFileSync(new URL(name, import.meta.url)))]));
}

if (import.meta.main) {
  console.log(JSON.stringify({ sources: sources(), dev: pin(40), full: pin(1000) }, null, 2));
}
