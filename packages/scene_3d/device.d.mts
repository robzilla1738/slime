import {type Item,type Mesh,type XYZ} from "./scene.mjs";
export interface Group {
  mesh:Mesh;
  data:Float32Array;
}
export interface View {
  eye?:XYZ;
  target?:XYZ;
  span?:number;
  direction?:XYZ;
  intensity?:number;
  lamp?:[number,number,number,number];
  clear?:[number,number,number,number];
}
export interface Renderer {
  readonly uploads:number;
  readonly resident:number;
  draw(groups:Group[],view?:View):GPUTexture;
  release():void;
}
export function batch(items:Item[]):Group[];
export function renderer(device:GPUDevice,code:string,manifest:unknown,width:number,height:number):Renderer;
