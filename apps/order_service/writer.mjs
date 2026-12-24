import { DatabaseSync } from "node:sqlite";
import { parentPort, workerData } from "node:worker_threads";
import { loadImporter, Problem } from "./importer.mjs";
import { openStore } from "./store.mjs";

const db = new DatabaseSync(workerData.database);
const execute = openStore(db, await loadImporter(workerData.wasm));
parentPort.on("message", (job) => {
  if (job === null) {
    db.close();
    parentPort.close();
    return;
  }
  job.cancelled = workerData.cancelled;
  try {
    parentPort.postMessage({ status: 200, body: execute(job) });
  } catch (error) {
    if (error instanceof Problem) {
      parentPort.postMessage({ status: error.status, body: JSON.stringify({ error: error.message }) });
    } else if (error.code === "ERR_SQLITE_ERROR" && [5, 6, 10, 13].includes(error.errcode & 255)) {
      parentPort.postMessage({ status: 503, body: '{"error":"storage_unavailable"}' });
    } else {
      throw error;
    }
  }
});
parentPort.postMessage("ready");
