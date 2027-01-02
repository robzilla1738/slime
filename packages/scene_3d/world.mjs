import {Scene, trace} from "./scene.mjs";
import {skinLinearBlend, stepRigidBody} from "./transforms.mjs";

// Rooms can unload every mesh and draw resource. The only data kept for
// dormant actors is four 32-bit words per stable (room, node) identity.
export class World {
  #x;
  #scratch;
  #rooms = new Map();
  #states = new Map();

  constructor(exports) {
    this.#x = exports;
    this.#scratch = exports.__slime_bump_alloc(16,4) >>> 0;
  }

  load(room, asset, level) {
    if (typeof room !== "string" || !room || this.#rooms.has(room)) throw Error("invalid or loaded room");
    const scene = new Scene(asset,level);
    if (!this.#states.has(room)) this.#states.set(room, new Map());
    const states = this.#states.get(room);
    for (const {id} of scene.actors) {
      if (!states.has(id)) states.set(id, new Int32Array(4));
    }
    this.#rooms.set(room,scene);
    return scene;
  }
  unload(room) { return this.#rooms.delete(room); }
  forget(room) {
    this.unload(room);
    this.#states.delete(room);
  }
  snapshot() {
    return [...this.#states].map(([room,states]) =>
      [room,[...states].map(([id,words]) => [id,...words])]);
  }

  #words() { return new Int32Array(this.#x.memory.buffer,this.#scratch,4); }

  #items(room,scene,physical = false) {
    return scene.items((id,period,count) => {
      const state = this.#states.get(room).get(id);
      if (!state) return {};
      this.#words().set(state);
      return {frame: this.#x.frame(this.#scratch,period,count),offset: state[0]};
    }, physical);
  }

  items() {
    const result = [];
    for (const [room,scene] of this.#rooms) {
      for (const item of this.#items(room,scene)) result.push({...item,room});
    }
    return result;
  }
  ray(origin,direction) { return trace(this.items(), origin, direction); }
  stepBody(body, dt) { return stepRigidBody(body, dt); }
  skinPoint(point, joints, weights, indices) { return skinLinearBlend(point, joints, weights, indices); }

  // A room is a collision domain. Resolve simultaneous requests in authored
  // actor order. Each swept interval sees the previous actor's final pose.
  step(input = () => 0) {
    for (const [room,scene] of this.#rooms) {
      for (const {id,drive} of scene.actors) {
        const state = this.#states.get(room).get(id);
        let left = -1e9, right = 1e9, axis = 0;
        if (drive) {
          axis = input(room,id);
          if (![0,1,-1].includes(axis)) throw RangeError("expected signed unit input");
          const items = this.#items(room,scene,true);
          const actor = items.find(i => i.id === id);
          for (const b of items) {
            if (!b.collider || b === actor || [1,2].some(k => b.min[k] >= actor.max[k] || b.max[k] <= actor.min[k]))
              continue;
            if (b.min[0] >= actor.max[0]) {
              const gap = Math.floor((b.min[0]-actor.max[0])*1000 + 1e-8);
              right = Math.min(right, state[0]+gap);
            } else if (b.max[0] <= actor.min[0]) {
              const gap = Math.floor((actor.min[0]-b.max[0])*1000 + 1e-8);
              left = Math.max(left, state[0]-gap);
            } else throw Error("overlapping live collider at " + id);
          }
        }
        this.#words().set(state);
        this.#x.advance(this.#scratch,axis,left,right);
        state.set(this.#words());
      }
    }
  }
}
