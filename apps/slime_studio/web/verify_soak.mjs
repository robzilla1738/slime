import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {writeFileSync} from "node:fs";
import {join} from "node:path";

function browserMemory(root) {
  const processes = new Map();
  for (const row of execFileSync("ps", ["-axo", "pid=,ppid=,rss="], {encoding:"utf8"}).trim().split("\n")) {
    const [pid, parent, rssKiB] = row.trim().split(/\s+/).map(Number);
    processes.set(pid, {parent, rssKiB});
  }
  const browser = new Set([root]);
  let size;
  do {
    size = browser.size;
    for (const [pid, {parent}] of processes) if (browser.has(parent)) browser.add(pid);
  } while (size !== browser.size);
  return {processes:browser.size, rssBytes:[...browser].reduce((bytes, pid) =>
    bytes + (processes.get(pid)?.rssKiB ?? 0) * 1024, 0)};
}

function distribution(values) {
  const sorted = values.toSorted((a, b) => a - b);
  const quantile = fraction => sorted[Math.ceil(sorted.length * fraction) - 1];
  return {count:sorted.length, p50:quantile(0.5), p95:quantile(0.95), max:sorted.at(-1)};
}

export async function verifyStudioSoak({
  pairs, outDir, chromePid, workerSession, send, evalJs, snapshot, studioArgument, direct, good, alternative, bad,
  goodPixel, alternativePixel,
}) {
  const stats = () => evalJs("window.slimeStudioDev.dspStats()");
  const memory = async () => {
    const [page, worker] = await Promise.all([
      send("Runtime.getHeapUsage"), send("Runtime.getHeapUsage", {}, workerSession),
    ]);
    return {page, worker, browser:browserMemory(chromePid)};
  };
  const collect = async () => {
    await send("HeapProfiler.collectGarbage");
    await send("HeapProfiler.collectGarbage", {}, workerSession);
  };

  // Cache test fixtures once. The live API still snapshots and builds each candidate.
  await evalJs(`window.__studioSoakArtifacts = [${[good, alternative, bad].map(studioArgument).join(",")}]; true`);
  const apply = index => evalJs(`window.slimeStudioDev.applyStudio(window.__studioSoakArtifacts[${index}])`);
  const lossInterval = Math.max(1, Math.min(25, Math.floor(pairs / 2)));
  const memoryInterval = Math.max(1, Math.floor(pairs / 10));
  const pcmDigest = createHash("sha256");
  const operations = [], losses = [], samples = [];
  let previousBlock, start, startedAt, end;
  function verifyProbe(result, wasm, accepted, generation) {
    assert.equal(result.accepted, accepted);
    const dsp = result.dsp;
    assert.equal(dsp.generation, generation);
    assert.ok(dsp.block > previousBlock, "Edit probes must arrive in playback order");
    assert.equal(Buffer.from(dsp.state).readUInt32LE(548), (dsp.block - 1) * 128);
    assert.equal(Buffer.from(dsp.state).readUInt32LE(552), 1, "The held voice was lost");
    const replay = direct(wasm, dsp);
    assert.equal(replay.rendered, true);
    assert.deepEqual(replay.audioBits, dsp.audioBits);
    for (const word of dsp.audioBits) {
      assert.notEqual((word >>> 23) & 0xff, 0xff, "Nonfinite played sample");
    }
    const pcm = Buffer.alloc(4 * dsp.audioBits.length);
    dsp.audioBits.forEach((word, index) => pcm.writeUInt32LE(word, index * 4));
    pcmDigest.update(pcm);
    previousBlock = dsp.block;
    return {accepted, generation, block:dsp.block, observedMs:dsp.observedMs,
      submittedMs:result.shader?.submittedMs ?? null};
  }

  try {
    // Keep the same two artifacts live at both retained-memory endpoints.
    const finalArtifact = pairs % 2 === 0 ? 1 : 0;
    assert.equal((await apply(1 - finalArtifact)).accepted, true);
    assert.equal((await apply(finalArtifact)).accepted, true);
    await collect();
    const retainedBefore = await memory();
    startedAt = performance.now();
    start = await stats();
    const scene = await snapshot();
    let last = scene;
    previousBlock = start.blocks;
    for (let pair = 1; pair <= pairs; pair++) {
      const useAlternative = pair % 2 === 0;
      const {bytes} = useAlternative ? alternative : good;
      const expectedPixel = useAlternative ? alternativePixel : goodPixel;
      const active = await apply(useAlternative ? 1 : 0);
      const generation = start.generation + pair;
      operations.push(verifyProbe(active, bytes, true, generation));
      assert.equal(active.shader.audioGeneration, generation);
      const edited = await snapshot();
      assert.equal(edited.studioGeneration, scene.studioGeneration + pair);
      assert.deepEqual(edited.pixel, expectedPixel);

      if (pair % lossInterval === 0) {
        const beforeLoss = await stats();
        const lostAt = performance.now();
        const lost = await evalJs("window.__slimeStudio.destroyWebGpuDevice()");
        assert.equal(lost.reason, "destroyed");
        let recovered;
        for (let attempt = 0; attempt < 120; attempt++) {
          recovered = await snapshot();
          if (recovered.gpuFrameEpoch === edited.gpuEpoch + 1) break;
        }
        assert.equal(recovered.gpuFrameEpoch, edited.gpuEpoch + 1);
        assert.equal(recovered.gpuStatus, "ready");
        assert.deepEqual(recovered.pixel, expectedPixel);
        assert.equal(recovered.studioGeneration, edited.studioGeneration);
        const afterLoss = await stats();
        assert.equal(afterLoss.generation, generation);
        assert.ok(afterLoss.blocks > beforeLoss.blocks, "Audio did not advance through device replacement");
        losses.push({pair, observedMs:performance.now() - lostAt, gpuEpoch:recovered.gpuEpoch,
          audioBefore:beforeLoss.blocks, audioAfter:afterLoss.blocks,
          underruns:afterLoss.underruns - beforeLoss.underruns});
      }

      const rejected = await apply(2);
      operations.push(verifyProbe(rejected, bytes, false, generation));
      assert.ok(rejected.dsp.fault > 0);
      assert.equal(rejected.shader, null);
      last = await snapshot();
      assert.deepEqual(last.pixel, expectedPixel);
      assert.equal(last.dspGeneration, generation);
      assert.equal(last.shaderGeneration, edited.shaderGeneration);
      assert.equal(last.studioGeneration, edited.studioGeneration);
      assert.equal(last.historyLen, scene.historyLen);
      assert.equal(last.historyCursor, scene.historyCursor);

      if (pair % memoryInterval === 0 || pair === pairs) {
        samples.push({pair, ms:performance.now() - startedAt, audio:await stats(), memory:await memory(),
          sceneWasmBytes:last.sceneWasmBytes, graphicsBuffers:last.graphicsBuffers, graphicsBufferBytes:last.graphicsBufferBytes,
          activeDspArtifactBytes:last.activeDspArtifactBytes, rollbackDspArtifactBytes:last.rollbackDspArtifactBytes});
      }
    }
    end = await stats();
    const elapsedMs = performance.now() - startedAt;
    await collect();
    const retainedAfter = await memory();
    const report = {
      pairs, lossInterval, elapsedMs, start, end, scene, last, operations, losses, samples,
      retainedBefore, retainedAfter, pcmSHA256:pcmDigest.digest("hex"),
      acceptedMs:distribution(operations.filter(op => op.accepted).map(op => op.observedMs)),
      submittedMs:distribution(operations.filter(op => op.accepted).map(op => op.submittedMs)),
      rejectedMs:distribution(operations.filter(op => !op.accepted).map(op => op.observedMs)),
      recoveryMs:distribution(losses.map(loss => loss.observedMs)),
    };
    writeFileSync(join(outDir, "live-studio-soak.json"), JSON.stringify(report) + "\n");
    for (const key of ["underruns", "silentBlocks", "clockDiscontinuities", "droppedCommands", "fault"]) {
      assert.equal(end[key], start[key], key + " changed during sustained playback");
    }
    assert.equal(end.maxClockStep, 128);
    assert.ok(Math.abs((end.callbacks - start.callbacks) - (end.blocks - start.blocks)) <= 1);
    assert.equal(end.generation, start.generation + pairs);
    assert.equal(end.stagedWasmBytes, 0);
    assert.deepEqual(last.pixel, scene.pixel);
    assert.equal(last.activeDspArtifactBytes, scene.activeDspArtifactBytes);
    assert.equal(last.rollbackDspArtifactBytes, scene.rollbackDspArtifactBytes);
    for (const sample of samples) {
      assert.equal(sample.audio.activeWasmBytes, start.activeWasmBytes);
      assert.equal(sample.audio.stagedWasmBytes, 0);
      assert.equal(sample.graphicsBuffers, scene.graphicsBuffers);
      assert.equal(sample.graphicsBufferBytes, scene.graphicsBufferBytes);
      assert.equal(sample.sceneWasmBytes, scene.sceneWasmBytes);
    }
    return report;
  } finally {
    await evalJs("delete window.__studioSoakArtifacts");
  }
}
