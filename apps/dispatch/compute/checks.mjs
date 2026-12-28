import { createDispatch } from "./index.mjs";

export async function check(mode) {
  const d = await createDispatch();
  const results = [];
  async function expect(points, query) {
    const got = await d.search(points, query, mode);
    const expected = points
      .map((p) => ({ ...p, dist: (query.x - p.x) ** 2 + (query.y - p.y) ** 2 }))
      .filter((p) => !p.closed && p.capacity && p.dist <= query.radius ** 2)
      .sort((a, b) => a.dist - b.dist || a.id - b.id)[0];
    if (
      got.id !== (expected?.id ?? null) ||
      got.distanceSquared !== (expected?.dist ?? null) ||
      (points.length && got.backend !== mode) ||
      (mode === "gpu" && points.length && got.readbackBytes !== 8)
    ) {
      throw Error(JSON.stringify({ got, expected, n: points.length }));
    }
    results.push(got);
    return got;
  }
  try {
    const near = { x: 10, y: 10, radius: 1 };
    const points = [
      { id: 11, x: 11, y: 10, capacity: 1 },
      { id: 7, x: 9, y: 10, capacity: 1 },
      { id: 3, x: 10, y: 10, capacity: 0 },
    ];
    await expect(points, near);
    await expect(points.reverse(), near);
    points[1].closed = true;
    await expect(points, near);
    points[2].capacity = 0;
    await expect(points, near);
    await expect([{ x: 32767, y: 32767, id: 4294967295, capacity: 1 }], {
      x: 0,
      y: 0,
      radius: 65535,
    });
    for (const n of [
      0, 1, 2, 37, 63, 64, 65, 127, 128, 129, 4096, 100003, 1000000,
    ]) {
      const many = Array.from({ length: n }, (_, id) => ({
        id,
        x: (id * 129) % 32768,
        y: (id * 31) % 32768,
        capacity: id % 5,
        closed: id % 11 === 0,
      }));
      await expect(many, { x: 16789, y: 23095, radius: 3000 });
      const repeated = await expect(many, { x: 0, y: 0, radius: 1600 });
      if (mode === "gpu" && n && repeated.uploadBytes !== 16)
        throw Error("Redundant upload");
    }
    return { mode, cases: results.length, last: results.at(-1) };
  } finally {
    await d.destroy();
  }
}

export async function checkLoss() {
  const d = await createDispatch();
  try {
    const points = Array.from({ length: 8193 }, (_, id) => ({
      x: 0,
      y: 0,
      capacity: 1,
      id,
    }));
    const query = { x: 0, y: 0, radius: 0 };
    const prepared = d.prepare(points);
    points[0].capacity = 0;
    const calibration = [];
    for (let i = 0; i < 5; i++) {
      const result = await d.search(prepared, query);
      calibration.push(result);
      if (result.id !== 0) throw Error("Calibration altered the result");
    }
    if (
      calibration.at(-1).reason !== "measured batch cost" ||
      !["cpu", "gpu"].every((b) => calibration.some((r) => r.backend === b))
    ) {
      throw Error("Incomplete calibration: " + JSON.stringify(calibration));
    }
    const first = await d.search(prepared, query, "gpu");
    if (first.id !== 0) throw Error("Prepared snapshot changed");
    // Lose the device after submission and before readback.
    const forced = d.search(prepared, query, "gpu");
    await Promise.resolve();
    if (!d.loseDevice()) throw Error("No active GPU");
    let refused = false;
    try {
      await forced;
    } catch {
      refused = true;
    }
    if (!refused) throw Error("Lost device returned a stale completion");
    const fallback = await d.search(prepared, query);
    if (fallback.id !== 0 || fallback.backend !== "cpu")
      throw Error("Wrong CPU fallback");
    const recovered = await d.search(points, query, "gpu");
    if (recovered.id !== 1 || recovered.backend !== "gpu")
      throw Error("Wrong recovery");
    return {
      automatic: calibration.map((c) => c.backend),
      fallback: fallback.reason,
      recovered: recovered.id,
    };
  } finally {
    await d.destroy();
  }
}

export async function checkWorkers(factory = createDispatch) {
  const d = await factory({ workers: 3 });
  try {
    const points = Array.from({ length: 100003 }, (_, id) => ({
      id: id + 1,
      x: 10,
      y: 10,
      capacity: 1,
    }));
    points.reverse();
    const prepared = d.prepare(points);
    points.at(-1).capacity = 0;
    const changed = d.prepare(points);
    const query = { x: 10, y: 10, radius: 0 };
    const rows = await Promise.all(
      [prepared, prepared, changed, prepared].map((p) =>
        d.search(p, query, "workers"),
      ),
    );
    const ids = [1, 1, 2, 1];
    rows.forEach((row, i) => {
      const bytes = 3 * 16 + (i === 1 ? 0 : points.length * 20);
      if (
        row.id !== ids[i] ||
        row.backend !== "workers" ||
        row.workerCount !== 3 ||
        row.workerInputBytes !== bytes ||
        row.workerOutputBytes !== 24 ||
        row.uploadBytes ||
        row.readbackBytes ||
        row.distanceSquared !== 0
      )
        throw Error(
          "worker partition or transfer error: " + JSON.stringify(row),
        );
    });
    const sample = await d.search(prepared, query);
    if (sample.backend !== "cpu" || sample.id !== 1)
      throw Error("Workers changed automatic selection");
    return {
      ids,
      firstBytes: rows[0].workerInputBytes,
      residentBytes: rows[1].workerInputBytes,
    };
  } finally {
    await d.destroy();
  }
}

// Use an independently computed winner across equally ranked shards.
export async function checkAutoWorkers(factory = createDispatch) {
  const d = await factory({ workers: 3, autoWorkers: true });
  try {
    const points = Array.from({ length: 8193 }, (_, i) => ({
      x: 12,
      y: 11,
      capacity: 1,
      id: 8193 - i,
    }));
    const snapshot = d.prepare(points);
    const trace = [];
    for (let i = 0; i < 10; ++i) {
      const row = await d.search(snapshot, { x: 12, y: 11, radius: 0 });
      if (
        row.id !== 1 ||
        row.distanceSquared !== 0 ||
        row.backend !== row.prediction.selected
      )
        throw Error("Automatic ranking mismatch " + JSON.stringify(row));
      trace.push(row);
    }
    const last = trace.at(-1);
    if (
      last.reason !== "measured batch cost" ||
      !trace.some(
        (row) => row.backend === "workers" && row.workerInputBytes === 48,
      ) ||
      !last.prediction.autoEligible.every((key) =>
        Number.isFinite(last.prediction[key + "Ms"]),
      )
    )
      throw Error("Incomplete multicore calibration " + JSON.stringify(trace));
    return trace.map((row) => row.backend);
  } finally {
    await d.destroy();
  }
}

// Cross-tile ties, a partial tail and all-rejected input must reduce exactly
// even with only two Rank slots and one output slot per scalar lane.
export async function checkBudgets(factory = createDispatch) {
  const d = await factory({
    maxCpuRankBytes: 24,
    maxGpuBufferBytes: 0,
    maxWorkerPointBytes: 0,
    autoWorkers: true,
  });
  const query = { x: 0, y: 0, radius: 10 };
  const points = Array.from({ length: 37 }, (_, i) => ({
    id: 37 - i,
    x: 5,
    y: 0,
    capacity: 1,
  }));
  try {
    const row = await d.search(points, query);
    if (
      row.id !== 1 ||
      row.distanceSquared !== 25 ||
      row.prediction.gpuBufferBytes !== 1072 ||
      row.prediction.workerPointBytes !== 740 ||
      row.prediction.autoEligible.join() !== "cpu" ||
      row.prediction.autoRejected.gpu !== "GPU buffer budget" ||
      row.prediction.autoRejected.workers !== "worker point budget"
    )
      throw Error("Bad constrained rank " + JSON.stringify(row));
    for (const mode of ["gpu", "workers"]) {
      let blocked = false;
      try {
        await d.search(points, query, mode);
      } catch (error) {
        blocked =
          error instanceof RangeError &&
          error.message.includes("budget exceeded");
      }
      if (!blocked) throw Error("Missing forced budget refusal: " + mode);
    }
    const none = await d.search(points, { ...query, radius: 4 });
    if (none.id !== null) throw Error("Invalid winner leaked between tiles");
    const one = await d.search(points.slice(0, 1), query);
    if (one.id !== 37) throw Error("Scratch buffer retained a stale rank");
    return row.prediction;
  } finally {
    await d.destroy();
  }
}
