import { readFileSync, writeFileSync } from "node:fs";
import { browser } from "./browser.mjs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

async function measure(createDispatch, points, options) {
  const d = await createDispatch();
  try {
    const start = performance.now();
    const input = d.prepare(points);
    const prepare_ms = performance.now() - start;
    const samples = [];
    const mode = options.backend;
    let first;
    for (let i = -16; i < options.observations; i++) {
      const slot = (i + 16) % 16;
      const query = {
        x: 113 + slot * 1877,
        y: 101 + slot * 167,
        radius: slot === 0 ? 0 : 1536,
      };
      const run = await d.search(input, query, mode);
      const row = {
        sequence: i,
        query,
        backend: run.backend,
        id: run.id,
        distance_squared: run.distanceSquared,
        elapsed_ms: run.elapsedMs,
        upload_bytes: run.uploadBytes,
        result_readback_bytes: run.readbackBytes,
      };
      if (i === -16) first = row;
      if (i >= 0) samples.push(row);
    }
    return { first, prepare_ms, samples };
  } finally {
    await d.destroy();
  }
}

const [out, settings] = process.argv.slice(2);
const config = JSON.parse(settings);
const source = readFileSync(join(out, "points.json"));
const artifact = join(out, "dispatch.mjs");
let data;
if (config.backend === "cpu") {
  const { createDispatch } = await import(pathToFileURL(artifact));
  data = {
    runtime: process.version,
    ...(await measure(createDispatch, JSON.parse(source), config)),
  };
} else if (config.backend === "gpu") {
  const page = `<script type=module>
    let result;
    try {
      const {createDispatch}=await import("./dispatch.mjs");
      const points=await (await fetch("./points.mjs")).json();
      const info=(await navigator.gpu.requestAdapter()).info;
      result={vendor:info.vendor,architecture:info.architecture,runtime:navigator.userAgent,
        ...await (${measure.toString()})(createDispatch,points,${JSON.stringify(config)})};
    } catch(e) {result={error:e.message,stack:e.stack};}
    await fetch("/result",{method:"POST",body:JSON.stringify(result)});
  </script>`;
  data = await browser(
    page,
    new Map([
      ["/dispatch.mjs", readFileSync(artifact)],
      ["/points.mjs", source],
    ]),
  );
} else throw Error("Unknown backend");
writeFileSync(join(out, "samples.json"), JSON.stringify(data));
