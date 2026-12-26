// Separate storage experiment. The official W3 benchmark always uses table.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir, cpus } from "node:os";
import { join, resolve } from "node:path";
import assert from "node:assert/strict";
import { oracleW3Particles } from "../../v03/oracles/oracles.mjs";

const bin = resolve(process.argv[2]);
const cpu = process.argv[3] || (process.arch === "arm64" ? "apple-m1" : "x86-64-v3");
const root = mkdtempSync(join(tmpdir(),"slime-layout-"));
const original = readFileSync("bench/v03/slime/w3_particles.slime","utf8");
const dense = original.replaceAll("table<Particle>","columns<Particle>")
  .replaceAll("table.<Particle>","columns.<Particle>")
  .replaceAll(".try_insert(",".try_push(").replaceAll("for _, ","for ");
const run = (exe,args) => execFileSync(exe,args.map(String),{timeout:30000,maxBuffer:4<<20});
const emit = data => console.log(JSON.stringify(data));
const hash = file => createHash("sha256").update(readFileSync(file)).digest("hex");
const binaries = [original,dense].map((source,i)=>{
  const path = join(root,"w3_particles.slime"), dir = join(root,i?"columns":"table");
  writeFileSync(path,source);
  run(bin,["build",path,"--lib","--target","c","--target-cpu",cpu,"--release","--out",dir]);
  const exe = join(dir,"run");
  run("clang",["-std=c11","-O2","-Wall","-Werror","-ffp-contract=off",
    (process.arch === "arm64" ? "-mcpu=" : "-march=")+cpu,"-I",dir,
    "bench/v06/layout/measure.c",join(dir,"libw3_particles.a"),"-lm","-o",exe]);
  return exe;
});
emit({compiler:hash(bin),host:cpus()[0].model,cpu,order:["table","columns"],executables:binaries.map(hash)});
let words = 0;
for (const n of [0,1,63,64,65,1023,1024,16384,100000]) {
  for (const [phase,ticks,seed] of [["init",0,0],["update",40,1234567],["reset",5,9876543]]) {
    const [a,b] = binaries.map(exe=>run(exe,[phase,n,ticks,seed]));
    assert.equal(a.length,20*n);
    assert(a.equals(b),phase+" mismatch at "+n);
    words += 5*n;
  }
}
const n=100000,ticks=40,seed=1234567,expected=Number(oracleW3Particles(n,ticks,seed).checksum);
const rows=[];
for(let i=0;i<30;i++){
  const results=[];
  for(const k of [i%2,1-i%2]){
    const [sum,ns,bytes,imagePeakBytes] = run(binaries[k],["measure",n,ticks,seed]).toString().trim().split(" ").map(Number);
    assert.equal(sum,expected);
    assert(ns>0 && bytes>0);
    if (process.platform==="linux") assert(imagePeakBytes > 0);
    results[k]={ns,bytes,imagePeakBytes};
  }
  rows.push(results);
  emit({i,results});
}
const median = arr => (arr.sort((a,b)=>a-b)[14]+arr[15])/2;
emit({words,n,ticks,seed,checksum:expected,ratio:median(rows.map(([a,b])=>b.ns/a.ns)),
  rss:binaries.map((_,k)=>median(rows.map(r=>r[k].bytes))),
  imagePeakBytes:process.platform==="linux" ? binaries.map((_,k)=>median(rows.map(r=>r[k].imagePeakBytes))) : undefined});
