// Keep the frozen table implementation and alternate which compiler runs first.
import assert from "node:assert/strict";
import {execFileSync} from "node:child_process";
import {createHash} from "node:crypto";
import {mkdtempSync, readFileSync} from "node:fs";
import {cpus, tmpdir} from "node:os";
import {join, resolve} from "node:path";
import {oracleW3Particles} from "../../v03/oracles/oracles.mjs";

const args = process.argv.slice(2);
assert.equal(args.length,2,"supply before and after Slime executables");
const root = mkdtempSync(join(tmpdir(),"slime-paired-"));
const cpu = process.arch==="arm64" ? "apple-m1" : "x86-64-v3";
const run = (exe,args)=>execFileSync(exe,args.map(String),{timeout:30000,maxBuffer:4<<20});
const hash = file=>createHash("sha256").update(readFileSync(file)).digest("hex");
const emit = data=>console.log(JSON.stringify(data));
const source = "bench/v03/slime/w3_particles.slime";
const binaries = args.map((compiler,index)=>{
  const dir = join(root,String(index));
  run(resolve(compiler),["build",source,"--lib","--target","c","--target-cpu",cpu,"--release","--out",dir]);
  const exe = join(dir,"measure");
  run("clang",["-std=c11","-O2","-Wall","-Werror","-ffp-contract=off",
    (process.arch==="arm64"?"-mcpu=":"-march=")+cpu,"-I",dir,"bench/v06/layout/measure.c",
    join(dir,"libw3_particles.a"),"-lm","-o",exe]);
  return exe;
});
const n=100000, ticks=40, seed=1234567;
const expected=Number(oracleW3Particles(n,ticks,seed).checksum);
emit({cpu,host:cpus()[0].model,n,ticks,seed,expected,compilers:args.map(hash),
  binaries:binaries.map(hash),source:hash(source),consumer:hash("bench/v06/layout/measure.c")});
for (const size of [0,1,7,8,9,63,64,65,1023,1024,n]) {
  for (const phase of ["init","update","reset"]) {
    const [a,b] = binaries.map(exe=>run(exe,[phase,size,phase==="init"?0:ticks,seed]));
    assert.equal(a.length,20*size);
    assert(a.equals(b),phase+" differs at "+size);
  }
}
for (const phase of ["checksum","measure"]) {
  const ratios=[];
  for (let i=0;i<60;i++) {
    const ns=[];
    for (const k of [i%2,1-i%2]) {
      const [sum,time] = run(binaries[k],[phase,n,ticks,seed]).toString().trim().split(" ").map(Number);
      assert.equal(sum,expected);
      assert(time>0);
      ns[k]=time;
    }
    emit({phase,i,ns});
    ratios.push(ns[1]/ns[0]);
  }
  ratios.sort((a,b)=>a-b);
  emit({phase,medianRatio:(ratios[29]+ratios[30])/2,wins:ratios.filter(x=>x<1).length});
}
