import assert from "node:assert/strict";
import {createHash} from "node:crypto";
import {readFileSync,writeFileSync} from "node:fs";
import {png} from "../../../apps/apex_vela/web/page.mjs";
import {renderer,batch} from "../../../packages/scene_3d/device.mjs";
import {World} from "../../../packages/scene_3d/world.mjs";
import {port,ridge,views,materials} from "./port.mjs";

const root = "target/harbor/";
const read = f => readFileSync(root+f);
const kit = JSON.parse(read("kit.json"));
const code = read("scene_3d.wgsl").toString();
const manifest = JSON.parse(read("scene_3d.manifest.json"));
const gpu = (await import(process.env.WEBGPU || "webgpu")).create([]);
const width = 768, height = 432;

export async function open() {
  const adapter = await gpu.requestAdapter();
  if (!adapter || adapter.info.isFallbackAdapter) throw Error("native WebGPU required");
  const d = await adapter.requestDevice();
  const errors = [];
  d.addEventListener("uncapturederror", e => errors.push(e.error.message));
  const app = renderer(d,code,manifest,width,height);
  const copy = d.createBuffer({size:width*height*4,usage:GPUBufferUsage.MAP_READ|GPUBufferUsage.COPY_DST});
  async function pixels(groups, settings) {
    const texture = app.draw(groups,settings);
    const enc = d.createCommandEncoder();
    enc.copyTextureToBuffer({texture},{buffer:copy,bytesPerRow:width*4},[width,height]);
    d.queue.submit([enc.finish()]);
    await copy.mapAsync(GPUMapMode.READ);
    const result = new Uint8Array(copy.getMappedRange()).slice();
    copy.unmap();
    if (errors.length) throw Error(errors.join("\n"));
    return result;
  }
  async function lose() {
    app.release();
    copy.destroy();
    d.destroy();
    const info = await d.lost;
    if (info.reason !== "destroyed" || errors.length) throw Error(info.message+errors.join("\n"));
  }
  const {vendor,architecture,device,description} = adapter.info;
  return {d, app, pixels, lose, deviceInfo:{vendor,architecture,device,description}};
}

const x = (await WebAssembly.instantiate(read("scene_3d.wasm"),{})).instance.exports;
function fixture(scene) {
  const world = new World(x);
  world.load("town",kit,port(scene));
  world.load("mountains",kit,ridge());
  return world;
}

async function pictures(r) {
  console.log(r.deviceInfo);
  const golden = {};
  for (const [name,v] of Object.entries(views)) {
    const world = fixture(name);
    const groups = batch(world.items());
    const px = await r.pixels(groups,v);
    writeFileSync(root+name+".png",png(px,width,height));
    golden[name] = createHash("sha256").update(px).digest("hex");
    const times = [];
    for (let i=0; i<61; i++) {
      const start = performance.now();
      r.app.draw(groups,v);
      await r.d.queue.onSubmittedWorkDone();
      if (i) times.push(performance.now()-start);
    }
    times.sort((a,b) => a-b);
    console.log(name,world.items().length,"instances, median and p95 ms",times[29].toFixed(3),times[56].toFixed(3));
  }
  writeFileSync(root+"observed.json",JSON.stringify(golden,null,2)+"\n");
  if (r.deviceInfo.device==="apple-m5-max") {
    const path = new URL("golden/apple-m5-max.json",import.meta.url);
    assert.deepEqual(golden,JSON.parse(readFileSync(path)));
    console.log("5 exact RGBA references matched");
  } else {
    console.warn("No reviewed golden on this device. Per-chip check remains open.");
    process.exitCode = 2;
  }
}

async function compareMaterials(r) {
  const world = new World(x);
  const scene = world.load("probe",kit,port());
  const mesh = scene.mesh("block");
  // Front face of each box has fixed z = illumination in our probe pass.
  const rows = materials.map((material,i) => ({
    mesh,material,position:[2*(i+0.5)/materials.length-1,-1,0.5+0.01],
    scale:[1.95/materials.length,2,0.02],
  }));
  for (const light of [0,0.25,0.5,0.9]) {
    for (const row of rows) row.position[2] = light+0.01;
    const px = await r.pixels(batch(rows),{sample:true});
    for (const [i,m] of materials.entries()) {
      const index = width * height/2 + Math.floor((i+0.5)*width/materials.length);
      for (let c=0;c<3;c++) {
        const expect = Math.round(Math.min(1,x.channel(...m,light,c))*255);
        assert.ok(Math.abs(expect-px[4*index+c])<=1,
          "coat "+i+" light "+light+" expected "+expect+" saw "+px[4*index+c]);
      }
    }
  }
}

async function replay() {
  let r = await open();
  const cold = fixture();
  const live = new World(x);
  const scene = live.load("town",kit,port());
  live.load("mountains",kit,ridge());
  const before = scene.mesh("block");
  const roof = kit.parts.find(m => m.id==="roof");
  const taller = structuredClone(roof);
  taller.positions[0][1] = 1.5;
  try {
    for (let tick=0;tick<260;tick++) {
      const input = () => tick<95 ? 1 : tick<110 ? 0 : -1;
      cold.step(input);
      live.step(input);
      assert.deepEqual(live.snapshot(),cold.snapshot());
      if (tick===90) {
        const [,offset,velocity,clock,hits] = live.snapshot()[0][1][0];
        assert.deepEqual([offset,velocity,clock],[2975,0,91]);
        assert.ok(hits>0);
        const original = await r.pixels(batch(live.items()),views.quay);
        const mark = r.app.uploads;
        scene.replace(taller);
        assert.equal(before,scene.mesh("block"));
        const changed = await r.pixels(batch(live.items()),views.quay);
        assert.equal(r.app.uploads,mark+1);
        assert.ok(changed.some((v,i) => v!==original[i]));
        scene.replace(roof);
        assert.deepEqual(await r.pixels(batch(live.items()),views.quay), original);
        assert.equal(r.app.uploads,mark+2);
      }
      if (tick===125) {
        const resident = r.app.resident;
        live.unload("mountains");
        await r.pixels(batch(live.items()),views.quay);
        assert.ok(r.app.resident<resident);
        live.load("mountains",kit,ridge());
      }
      if (tick===160) {
        const image = await r.pixels(batch(live.items()),views.quay);
        await r.lose();
        r = await open();
        assert.equal(r.app.resident,0);
        assert.deepEqual(await r.pixels(batch(live.items()),views.quay),image);
      }
    }
    const expected = await r.pixels(batch(cold.items()),views.quay);
    assert.deepEqual(await r.pixels(batch(live.items()),views.quay),expected);
    console.log("replay 260 ticks",JSON.stringify(live.snapshot()[0][1][0]));
  } finally { await r.lose(); }
}

const r = await open();
try {
  await pictures(r);
  await compareMaterials(r);
} finally {
  await r.lose();
}
await replay();
