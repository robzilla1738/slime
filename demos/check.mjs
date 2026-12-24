// Exercise the same wasm32 calling conventions used by the playground.
import assert from 'node:assert/strict'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'

function load(name) {
  const module = new WebAssembly.Module(readFileSync(join(process.argv[2], name + '.wasm')))
  return new WebAssembly.Instance(module).exports
}

const physics = load('physics')
const base = physics.memory.grow(1) * 65536
const bodies = new Float32Array(physics.memory.buffer, base, 16)
bodies.set([20,20,1,2,0,0,.05,4,24,25,2,1,0,0,.05,4])
new Uint32Array(physics.memory.buffer, base+2048, 2).set([base,2])
physics.widget_step(base+2100,base+2048,0,0,-315,-315,315,315,.98,90,.01)
assert.equal(new Uint32Array(physics.memory.buffer,base+2100,1)[0],0)
assert.ok(bodies[0]>20 && bodies[2]>1 && bodies[10]<2)

const game = load('asteroids')
game.slime_app_init(42)
assert.equal(game.slime_app_lives(),3)
game.slime_app_step(12,1/60)
assert.ok(game.slime_app_bullet_count()>0)
assert.ok(new Float32Array(game.memory.buffer,game.slime_app_render_ptr(),1)[0]>0)

const synth = load('synth')
assert.ok(synth.synth_soft_clip(.5,2)>synth.synth_soft_clip(.5,1))
assert.ok(synth.synth_soft_clip(1,4)<=1)

const policy = load('order_policy')
assert.equal(policy.order_policy_decide_code(71n,1275n,1,1250n),4)
assert.equal(policy.order_policy_diff_cents(71n,1275n,1,1250n),-25n)
console.log('All four playground modules passed.')
