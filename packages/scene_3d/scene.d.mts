export type XYZ = [number,number,number];
export type Material = readonly [number,number,number,number];
export interface Part {
  id: string;
  param_name: string;
  frame: number;
  indexed: boolean;
  closed: boolean;
  material_slot: number;
  positions: XYZ[];
  indices: number[];
}
export interface Asset {
  schema: "slime.asset_scene.v1";
  name: string;
  units: string;
  frame_count: number;
  parts: Part[];
}
export interface Node {
  id: string;
  mesh: string;
  parent?: string;
  position?: XYZ;
  scale?: XYZ;
  collider?: "box";
  material?: number;
  drive?: boolean;
  period?: number;
}
export interface Level {
  nodes: Node[];
  materials: Material[];
  seams?: [string,string,number][];
}
export interface Source {
  part: number;
  id: string;
  parameter: string;
  frame: number;
}
type InstanceSource = Source & {node:string};
export type Issue =
  | (Source & {kind:"winding",triangle:number,indices:number[]})
  | (InstanceSource & {kind:"transform"})
  | {kind:"gap"|"collision",sources:[InstanceSource,InstanceSource],distance:number};
export interface Mesh extends Readonly<Source> {
  readonly min: Readonly<XYZ>;
  readonly max: Readonly<XYZ>;
  readonly slot: number;
  readonly count: number;
}
export interface Item {
  id:string;
  room?:string;
  mesh:Mesh;
  position:XYZ;
  scale:XYZ;
  min:XYZ;
  max:XYZ;
  material:Material;
  collider?: "box";
}
export interface Hit {
  id:string;
  room?:string;
  part:number;
  triangle:number;
  t:number;
}
export function audit(asset:Asset, level:Level): Issue[];
export function trace(items:Item[], origin:XYZ, direction:XYZ): Hit | undefined;
export class Scene {
  constructor(asset:Asset, level:Level);
  readonly actors: {id:string,drive:boolean}[];
  mesh(id:string,frame?:number): Mesh | undefined;
  replace(part:Part): void;
  items(state?:(id:string,period:number,count:number)=>{frame?:number,offset?:number}): Item[];
}
