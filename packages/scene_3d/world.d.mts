import {type Asset,type Level,type Item,type Hit,type XYZ,Scene} from "./scene.mjs";
import {type JointTransform,type RigidBodyState} from "./transforms.mjs";
export type Snapshot = [string,[string,number,number,number,number][]][];
export class World {
  constructor(exports:WebAssembly.Exports);
  load(room:string,asset:Asset,level:Level):Scene;
  unload(room:string):boolean;
  forget(room:string):void;
  snapshot():Snapshot;
  items():Item[];
  ray(origin:XYZ,direction:XYZ):Hit | undefined;
  step(input?:(room:string,id:string)=>-1|0|1):void;
  stepBody(body:RigidBodyState,dt:number):RigidBodyState;
  skinPoint(point:XYZ,joints:JointTransform[],weights:number[],indices:number[]):XYZ;
}
