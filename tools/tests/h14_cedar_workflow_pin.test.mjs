import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));

test("reviewed CI workflow digest matches the workflow bytes", () => {
  const workflow = fs.readFileSync(path.join(root, ".github/workflows/ci.yml"));
  const audit = fs.readFileSync(path.join(root, "bench/v008/ci/audit.py"), "utf8");
  const pinned = audit.match(/^REVIEWED_WORKFLOW = "([0-9a-f]{64})"$/m);
  assert.ok(pinned, "REVIEWED_WORKFLOW pin missing from bench/v008/ci/audit.py");
  const actual = createHash("sha256").update(workflow).digest("hex");
  assert.equal(actual, pinned[1],
    "reviewed CI workflow changed; update the reviewed digest in bench/v008/ci/audit.py");
});
