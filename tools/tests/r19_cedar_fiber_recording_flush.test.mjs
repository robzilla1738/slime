import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const source = fs.readFileSync(path.join(root, "runtime/slime-rt-tasks/slime_tasks.c"), "utf8");

function enclosingFunction(index) {
  const headers = [...source.slice(0, index).matchAll(
    /^(?:static\s+)?[A-Za-z_][\w\s\*]*?\b([A-Za-z_]\w*)\([^;]*\)\s*\{/gm)];
  assert.ok(headers.length > 0, "no enclosing function");
  const header = headers[headers.length - 1];
  const open = source.indexOf("{", header.index);
  let depth = 0;
  for (let i = open; i < source.length; i++) {
    if (source[i] === "{") depth++;
    else if (source[i] === "}" && --depth === 0) {
      return { name: header[1], start: header.index, end: i + 1 };
    }
  }
  throw new Error("unterminated function");
}

function flushedBefore(match, skip = () => false) {
  const fn = enclosingFunction(match.index);
  if (skip(fn)) return true;
  return source.slice(fn.start, match.index).includes("SLIME_REC_TLS_FLUSH();");
}

test("every fiber yield and completion flushes recording TLS before switching workers", () => {
  const swapPattern = /st_fiber_swap\(&([A-Za-z_]\w*)->ctx,\s*&\1->worker_ctx\);/g;
  const winPattern = /SwitchToFiber\(([A-Za-z_]\w*)->worker_fiber\);/g;
  const missing = [];
  for (const match of source.matchAll(swapPattern)) {
    if (!flushedBefore(match)) missing.push(`${enclosingFunction(match.index).name}:${source.slice(0, match.index).split("\n").length}`);
  }
  for (const match of source.matchAll(winPattern)) {
    if (!flushedBefore(match)) missing.push(`${enclosingFunction(match.index).name}:${source.slice(0, match.index).split("\n").length}`);
  }
  assert.deepEqual(missing, [], "fiber-to-worker swaps must flush recording TLS before yielding or completing");
});

test("recording flush macro is enabled on Windows recording builds and a no-op otherwise", () => {
  const guard = source.match(/#if defined\(SLIME_RECORD_HEAP\)[^\n]*\n/);
  assert.ok(guard, "recording flush macro guard missing");
  assert.equal(guard[0].trim(), "#if defined(SLIME_RECORD_HEAP)",
    "recording flush must not be disabled on Windows builds");
  assert.match(source, /#define SLIME_REC_TLS_FLUSH\(\) do \{[\s\S]*?slime_runtime_record_tls_flush\(\);[\s\S]*?\} while \(0\)/);
  assert.match(source, /#else\s*\n#define SLIME_REC_TLS_FLUSH\(\) \(\(void\)0\)/,
    "non-recording builds must keep the no-op macro");
});
