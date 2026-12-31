import {type Asset,type Level, Scene} from "../scene.mjs";
import {World} from "../world.mjs";
import {type Renderer,batch} from "../device.mjs";
declare const kit: Asset, level: Level, world: World, gpu: Renderer;
const town: Scene = world.load("town",kit,level);
town.replace(kit.parts[0]);
const output: GPUTexture = gpu.draw(batch(world.items()));
// @ts-expect-error Asset geometry must pass through the importer.
gpu.draw(kit.parts);
// @ts-expect-error A device texture cannot identify a simulation body.
world.unload(output);
// @ts-expect-error An arbitrary collision proxy is not a box.
level.nodes[0].collider = "mesh";
