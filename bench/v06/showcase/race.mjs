// Two complete deterministic, rendered races against the shipped page.
// Synthetic browser clock and input, actual WebGPU submissions and PCM.
import assert from "node:assert/strict";
import {verifyRace} from "./race-contract.mjs";
import {open,png} from "../../../apps/apex_vela/web/page.mjs";
import {createHash} from "node:crypto";
import {mkdtempSync,writeFileSync,readFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join,resolve} from "node:path";

const file = resolve(process.argv[2] ?? "target/showcase/Apex-Vela.html");
const folder = mkdtempSync(join(tmpdir(),"slime-grid-"));
const digest = b=>createHash("sha256").update(b).digest("hex");
console.error("Captures:",folder);
async function race(pass) {
  const p = await open({file,w:844,h:390,dpr:1,pad:[0,0,0,0]});
  const state = k=>p.x.probe(p.state,k);
  p.seed = 7;
  const captures = {}, times = [], events = [];
  const pcm = createHash("sha256"), trace=createHash("sha256");
  let peak = 0, samples = 0, previous = 0;
  async function capture(name) {
    const {px,w,h} = await p.pixels();
    const bytes = png(px,w,h);
    assert(bytes.length>8000);
    captures[name] = {w,h,sha256:digest(bytes)};
    writeFileSync(join(folder,pass+"-"+name+".png"),bytes);
  }
  const tap = async (x,y)=>{
    p.touch("pointerdown",1,x,y);
    await p.frame(3);
    p.touch("pointerup",1,x,y);
    await p.frame(3);
  };
  try {
    await p.settle(()=>p.state && state(0)>=100);
    await p.frame(3);
    assert.equal(state(1),1);
    await tap(150,166);
    assert.equal(state(1),2);
    await p.frame(20);
    await tap(240,245);
    assert.equal(state(1),4);
    await p.frame(60);
    await capture("grid");
    if (state(2)===0) await tap(420,200);
    for(let i=0;i<720 && state(2)!==2;i++) await p.frame();
    assert.equal(state(2),2);
    p.x.poke(p.state,0,1); // built-in demonstration driver
    const startRank = state(6)+1, start = performance.now();
    p.sounds.length=0;
    for (let tick=0;tick<15600 && state(1)!==6;tick++) {
      await p.frame();
      times.push(p.cpu);
      const row=Float32Array.from([1,2,3,4,5,6,7,8,9,18,20,21,22,25,26,27],state);
      trace.update(row);
      const hit=state(20);
      if(hit>previous) {
        events.push({tick,hit,speed:state(3)});
        if (events.length===1) await capture("contact");
      }
      previous = hit;
      for (const chunk of p.sounds) for (const channel of chunk) {
        samples+=channel.length;
        pcm.update(channel);
        for (const value of channel) peak=Math.max(peak,Math.abs(value));
      }
      p.sounds.length=0;
      if(tick===150) {assert(state(3)>25);await capture("moving");}
      if(tick%1500===0) console.error(pass,tick,state(5),state(8),events.length);
      assert.deepEqual(p.errors,[]);
      assert(p.els.note.hidden && p.els.wait.hidden);
    }
    const wallMs = performance.now()-start;
    assert.equal(state(1),6);
    assert.equal(state(22),3);
    assert(state(9)>50 && state(9)<90);
    assert(events.length>0,"driver never made contact");
    assert(samples>10000000 && peak>0.05 && peak<1.2);
    await capture("finish");
    assert.notEqual(captures.grid.sha256,captures.moving.sha256);
    times.sort((a,b)=>a-b);
    return {pass,wallMs,peak,raceFrames:times.length,wasmBytes:p.x.memory.buffer.byteLength,
      cpuP95Ms:times[Math.ceil(.95*times.length)-1],captures,
      outcome:{startRank,rank:state(6)+1,best:state(9),events,samples,pcm:pcm.digest("hex"),trace:trace.digest("hex")}};
  } finally {p.dev?.destroy();}
}
const header = {page:digest(readFileSync(file)),seed:7,hz:60};
console.log(JSON.stringify(header));
const first=await race("first");
console.log(JSON.stringify(first));
const replay=await race("replay");
console.log(JSON.stringify(replay));
verifyRace(header, first, replay);
