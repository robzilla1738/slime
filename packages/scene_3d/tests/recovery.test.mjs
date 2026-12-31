import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import test from "node:test";
import {Scene,audit} from "../scene.mjs";
import {World} from "../world.mjs";

const kit = JSON.parse(readFileSync("target/harbor/kit.json"));
const {instance:{exports:engine}} = await WebAssembly.instantiate(readFileSync("target/harbor/scene_3d.wasm"));
const materials = [[0,0,0,0],[1,1,1,1]];
const drive = {id:"vessel",mesh:"block",collider:"box",drive:true,scale:[2,1,1]};
const buoy = {id:"marker",mesh:"float",position:[0,2,0],parent:"vessel",period:3};
const level = {materials,nodes:[buoy,drive]};

test("unloading and loading in a different order keeps actor state and animated parent transforms", () => {
  const w = new World(engine);
  w.load("a",kit,level);
  for (let i=0;i<3;i++) w.step(() => 1);
  const [boat,marker] = w.items();
  assert.deepEqual(boat.position,[0.036,0,0]);
  assert.deepEqual(marker.position,[0.036,2,0]);
  assert.deepEqual(marker.scale,[2,1,1]);
  assert.equal(marker.mesh.frame,1);
  const initial = w.snapshot();
  w.unload("a");
  w.step(() => -1);
  assert.deepEqual(w.items(),[]);
  assert.deepEqual(w.snapshot(),initial);
  w.load("a",kit,{materials,nodes:[drive,buoy]});
  assert.deepEqual(w.items(),[boat,marker]);
  assert.deepEqual(w.snapshot(),initial);
  w.forget("a");
  assert.deepEqual(w.snapshot(),[]);
});

test("ray hit is exact under non-uniform scale and carries the original triangle", () => {
  const w = new World(engine);
  w.load("a",kit,level);
  const hit = w.ray([0.7,0.5,5],[0,0,-2]);
  assert.deepEqual(hit,{room:"a",id:"vessel",t:2.25,part:0,triangle:2});
  assert.equal(w.ray([1.1,0.5,5],[0,0,-1]),undefined);
  assert.throws(() => w.ray([0,0,0],[0,0,0]),/invalid ray/);
});

test("reject cycles, incomplete tracks, bad material slots and unsupported transforms", () => {
  assert.throws(() => new Scene(kit,{materials,nodes:[{...buoy,parent:"marker"}]}),/cycle/);
  assert.throws(() => new Scene({...kit,parts:kit.parts.slice(0,-1)},level),/incomplete animation/);
  assert.throws(() => new Scene(kit,{...level,materials:[]}),/missing material/);
  for (const change of [{matrix:[]},{scale:null},{scale:[1,1,-1]},{position:[1,NaN,0]}]) {
    assert.equal(audit(kit,{materials,nodes:[{...drive,...change}]})[0].kind,"transform");
  }
});

test("mid-clip contact is attributed to the moving frame and rejects a bad live correction", () => {
  const a = {id:"buoy",mesh:"float",collider:"box"};
  const b = {id:"cap",mesh:"block",position:[0,1.05,0],collider:"box"};
  const issues = audit(kit,{materials,nodes:[a,b]});
  assert.equal(issues.length,1);
  assert.equal(issues[0].kind,"collision");
  assert.equal(issues[0].sources[0].frame,1);
  const scene = new Scene(kit,{materials,nodes:[a,{...b,position:[0,1.2,0]}]});
  const old = scene.mesh("float",1);
  const bad = structuredClone(kit.parts[old.part]);
  for (const p of bad.positions) p[1] += 0.3;
  assert.throws(() => scene.replace(bad),/collision/);
  assert.equal(scene.mesh("float",1),old);
});
