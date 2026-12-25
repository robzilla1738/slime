import { parentPort, workerData } from "node:worker_threads";
import { attachSlotArena } from "./slot-arena.mjs";
import { openStore } from "./store.mjs";

export function serve(db, importer) {
  const execute = openStore(db, importer);
  const arena = attachSlotArena(workerData.arena, workerData.capacity);
  parentPort.on("message", count => {
    if (count === null) {
      db.close();
      parentPort.close();
      return;
    }
    execute.batch(arena, count);
    parentPort.postMessage(count);
  });
  parentPort.postMessage("ready");
}
