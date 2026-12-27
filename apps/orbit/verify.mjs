import {observeOrbit} from "./loss.mjs";
import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";
import { join } from "node:path";

// Uses the same headless browser and exception reporting as the website suite.
export async function verifyOrbit({cdp, siteDir, evalJs, waitFor, saveShot}) {
  const run = code => evalJs(cdp, code);
  const click = id => run(`document.querySelector('#${id}').click()`);
  const visible = code => waitFor(cdp, code, 15000);
  const url = pathToFileURL(join(siteDir,"index.html")).href;
  await cdp.send("Network.emulateNetworkConditions", {
    offline:true, latency:0, downloadThroughput:0, uploadThroughput:0
  });
  await cdp.send("Page.addScriptToEvaluateOnNewDocument",{source:"("+observeOrbit.toString()+")()"});
  for (const width of [1100,390,320]) {
    const mobile = width < 500;
    await cdp.send("Emulation.setDeviceMetricsOverride", {
      width, height:mobile ? 844 : 720, mobile, deviceScaleFactor:1
    });
    if (process.env.SLIME_ORBIT_SOAK && width === 1100) {
      await cdp.send("Emulation.setEmulatedMedia",{features:[{name:"prefers-reduced-motion",value:"no-preference"}]});
    }
    if (width === 320) {
      await cdp.send("Page.addScriptToEvaluateOnNewDocument", {
        source:"Object.defineProperty(navigator, 'gpu', { value: undefined })"
      });
    }
    await cdp.send("Page.navigate",{url:"about:blank"});
    await cdp.send("Page.navigate",{url});
    await visible("document.getElementById('cpu')?.hasAttribute('aria-pressed')");
    if (await run("document.querySelector('#pause').textContent === 'Play'")) await click("pause");
    await visible("document.querySelector('#fps').textContent.endsWith('fps')");
    assert(await run("document.documentElement.scrollWidth <= innerWidth"));
    await saveShot(cdp, "orbit-" + width + ".png");
    const gpu = await run("!document.querySelector('#gpu').disabled");
    if (width === 320) assert(!gpu);
    if ((process.env.SLIME_REQUIRE_GPU && width !== 320) || (process.env.SLIME_ORBIT_SOAK && width === 1100)) assert(gpu);
    if (width === 1100 && gpu) await verifyRecovery({run,click,visible,cdp,saveShot,waitFor});
    await click("cpu");
    assert(await run("document.querySelector('#cpu').ariaPressed === 'true'"));
    if (gpu) {
      await click("compare");
      await visible("document.querySelector('#status').textContent.startsWith('Match')");
      console.log(await run("document.querySelector('#status').textContent"));
      await click("gpu");
      assert(await run("document.querySelector('#gpu').ariaPressed === 'true'"));
    } else {
      assert(await run("document.querySelector('#compare').disabled"));
    }
    await click("pause");
    await click("reset");
    await visible("document.querySelector('#fps').textContent === 'Paused'");
    await click("pause");
    await visible("document.querySelector('#fps').textContent.endsWith('fps')");
  }
}

async function verifyRecovery({run,click,visible,cdp,saveShot,waitFor}) {
  const probe = code => run("(async p=>{"+code+"})(orbitProbe)");
  const wait = code => visible("((p)=>"+code+")(orbitProbe)");
  const paused = "document.getElementById('pause').textContent==='Play'";
  const recovered = "p.draws>p.before && !document.getElementById('compare').disabled";
  if (process.env.SLIME_ORBIT_SOAK) {
    const adapter = await probe("return p.adapter");
    assert(adapter && adapter.vendor && adapter.architecture && adapter.isFallbackAdapter === false &&
      !/swiftshader|llvmpipe|software/i.test(adapter.vendor+adapter.architecture), "Physical WebGPU adapter required");
    await probe("p.pauseAt=4096");
    await waitFor(cdp,paused,240000);
    assert.equal(await probe("return p.draws"),4096);
    assert.equal(await probe("return p.reads"),0);
    // Once the log fills, the next frame will checkpoint. Keep a second
    // complete log for exercising the maximum-length replay.
    await probe("p.checkpoint=await p.snapshot(); p.pauseAt=8192");
    await click("pause");
    await waitFor(cdp,paused,240000);
    assert.equal(await probe("return p.draws"),8192);
    assert.equal(await probe("return p.reads"),1);
    await probe("p.saved=await p.snapshot(); p.lose()");
    await waitFor(cdp,"orbitProbe.draws>8192",60000);
    assert.deepEqual(await probe("return p.adapter"),adapter);
    assert.equal(await probe("return p.exact(p.saved,await p.snapshot())"),400012);
    const checkInvariants = async state => {
      const result = await probe(`return p.invariants(p.checkpoint,p.${state})`);
      assert.equal(result.particles,100003);
      assert(result.energyDrift <= 0.05, `${state}: energy drift ${result.energyDrift}`);
      assert(result.angularMomentumDrift <= 0.001, `${state}: angular momentum drift ${result.angularMomentumDrift}`);
      return result;
    };
    const gpuInvariants = await checkInvariants("saved");
    const reversed = await probe(`
      const wrong = p.checkpoint.slice();
      wrong[2] = -wrong[2]; wrong[3] = -wrong[3];
      return p.invariants(p.checkpoint,wrong);
    `);
    assert.equal(reversed.energyDrift,0);
    assert.equal(reversed.angularMomentumDrift,2);
    console.log("PASS full Orbit replay",{adapter,...await probe("return p.metrics"),...gpuInvariants});
    await probe("p.offline=true; p.lose()");
    await waitFor(cdp,"orbitProbe.cpu && !document.getElementById('gpu').disabled",60000);
    console.log("CPU replay over 4096 steps",await probe("return {elapsedMs:p.metrics.cpuMs,delta:p.delta(p.saved,p.cpu)}"));
    assert.equal(await probe("return await p.verifyTrajectory(p.checkpoint,p.cpu,4096)"),400012);
    console.log("CPU invariants",await checkInvariants("cpu"));
    console.log("PASS all 400,012 CPU replay lanes against independent binary32 model");
    await probe("p.offline=false");
    await click("gpu");
    await wait(recovered);
    assert.deepEqual(await probe("return p.adapter"),adapter);
    assert.equal(await probe("return p.exact(p.cpu,await p.snapshot())"),400012);
    await probe("p.pauseAt=p.draws+1");
    const dispatches = await run("orbitTelemetry().dispatches");
    await click("pause");
    await wait(paused);
    assert.equal(await run("orbitTelemetry().dispatches"),dispatches+1);
    assert.equal(await probe("return await p.verifyTrajectory(p.cpu,await p.snapshot(),1,0.000002)"),400012);
    console.log("PASS exact CPU-to-GPU upload and one resumed GPU step");
    await click("pause");
    return;
  }
  // Use a changing force field and a trajectory far from the seed.
  await probe(`window.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowUp"})); p.pauseAt=p.draws+19`);
  await wait(paused);
  await probe('window.dispatchEvent(new KeyboardEvent("keyup",{key:"ArrowUp"}))');
  assert.equal(await probe("return p.reads"),0,"Unexpected steady particle readback");
  await probe("p.saved=await p.snapshot(); p.lose()");
  await wait(recovered);
  assert.equal(await probe("return p.devices"),2);
  assert.equal(await probe("return p.exact(p.saved,await p.snapshot())"),400012);
  assert(await run(paused));
  await saveShot(cdp,"orbit-recovered.png");
  // Lose the replacement device during a transfer, before mapAsync resolves.
  await probe("p.interrupt=true; p.before=p.draws");
  await click("compare");
  await wait(recovered);
  assert.equal(await probe("return p.devices"),3);
  assert.equal(await probe("return p.exact(p.saved,await p.snapshot())"),400012);
  // Commit the checkpoint, then test CPU replay with exactly one missing step.
  await click("compare");
  await visible("document.getElementById('status').textContent.startsWith('Match')");
  await probe("p.pauseAt=p.draws+1");
  await click("pause");
  await wait(paused);
  await probe("p.expected=await p.snapshot(); p.offline=true; p.lose()");
  await wait("p.cpu && !document.getElementById('gpu').disabled");
  assert(await run("document.getElementById('cpu').ariaPressed==='true'"));
  assert(await run("document.getElementById('compare').disabled"));
  const cpuError = await probe("return p.delta(p.expected,p.cpu)");
  assert(cpuError <= .000002);
  await saveShot(cdp,"orbit-recovered-cpu.png");
  await probe("p.offline=false");
  await click("gpu");
  await wait(recovered);
  assert.equal(await probe("return p.exact(p.cpu,await p.snapshot())"),400012);
  console.log("PASS device loss, interrupted readback, CPU replay max delta",cpuError,"and exact GPU rejoin");
  await click("pause");
  await probe("p.lose()");
  await wait("p.draws>p.before+3 && p.devices===5");
  assert(!(await run(paused)));
  // A second device loss before the first recovered frame must stop
  // automatic retries, retain the host checkpoint and keep controls live.
  await click("pause");
  await click("compare");
  await visible("document.getElementById('status').textContent.startsWith('Match')");
  await probe("p.cpu=null; p.saved=await p.snapshot(); p.dropReplacement=true; p.lose()");
  await wait("p.cpu && !document.getElementById('gpu').disabled");
  assert.equal(await probe("return p.devices"),6);
  assert.equal(await probe("return p.exact(p.saved,p.cpu)"),400012);
  await click("gpu");
  await wait(recovered);
  console.log("PASS running recovery and loss of replacement during display setup");
  // Lose the new device after submitting just the first 64 of 129 steps.
  // The CPU must start at the original checkpoint and consume the full log.
  await probe("p.checkpoint=await p.snapshot(); p.pauseAt=p.draws+129");
  await click("pause");
  await wait(paused);
  await probe("p.cpu=null; p.dropReplay=true; p.lose()");
  await wait("p.cpu && !document.getElementById('gpu').disabled");
  assert.equal(await probe("return p.dropReplay"),false);
  assert.equal(await probe("return await p.verifyTrajectory(p.checkpoint,p.cpu,129)"),400012);
  await click("gpu");
  await wait(recovered);
  assert.equal(await probe("return p.exact(p.cpu,await p.snapshot())"),400012);
  await click("pause");
  console.log("PASS replacement lost mid-replay, 129 CPU steps and exact GPU rejoin");
}
