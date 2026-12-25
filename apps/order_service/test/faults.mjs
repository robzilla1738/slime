// Loaded only by the test runner. Intercept the actual SQLite operations
// instead of installing network-accessible failure controls in the server.
import assert from "node:assert/strict";
import { DatabaseSync } from "node:sqlite";
import { existsSync, writeFileSync } from "node:fs";
import { workerData } from "node:worker_threads";

if (workerData?.database) {
  const { database } = workerData;
  const execute = DatabaseSync.prototype.exec;
  DatabaseSync.prototype.exec = function (sql) {
    if (database.endsWith(".sealed") && sql === "BEGIN IMMEDIATE") {
      assert.throws(() => this.enableLoadExtension(true), { code: "ERR_INVALID_STATE" });
      assert.throws(() => this.prepare("SELECT memory_sample()"), /no such function/);
      writeFileSync(database + ".checked", sql);
    }
    if (database.endsWith(".full") && sql === "BEGIN IMMEDIATE") {
      const pages = this.prepare("PRAGMA page_count").get().page_count;
      execute.call(this, `PRAGMA max_page_count=${pages}`);
    }
    const beforeCommit = sql === "COMMIT" && database.endsWith(".uncommitted");
    const result = beforeCommit ? undefined : execute.call(this, sql);
    if (beforeCommit || (sql === "COMMIT" && database.endsWith(".lost")) ||
        (sql === "BEGIN IMMEDIATE" && database.endsWith(".pause"))) {
      writeFileSync(database + ".paused", sql);
      const until = performance.now() + 15000;
      const gate = new Int32Array(new SharedArrayBuffer(4));
      while (!existsSync(database + ".resume")) {
        if (performance.now() > until) throw new Error("test failed to release SQLite gate");
        Atomics.wait(gate, 0, 0, 5);
      }
    }
    return beforeCommit ? execute.call(this, sql) : result;
  };
}
