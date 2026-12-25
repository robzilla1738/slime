import { DatabaseSync } from "node:sqlite";
import { workerData } from "node:worker_threads";
import { loadImporter } from "./importer.mjs";
import { serve } from "./worker-loop.mjs";

serve(new DatabaseSync(workerData.database), await loadImporter(workerData.wasm));
