// Canvas transport for the Slime cartridge. Long-running renders stay off the UI thread.
let engine, triangles, pixels, depth, field, rgba, sky, scene, chapter, count

onmessage = async ({data}) => {
  if (data.wasm) {
    const {instance} = await WebAssembly.instantiate(data.wasm)
    engine = instance.exports
    const reserve = (length, bytes) => {
      const ptr = engine.__slime_bump_alloc(length * bytes, 16)
      const ref = engine.__slime_bump_alloc(8, 4)
      new Uint32Array(engine.memory.buffer, ref, 2).set([ptr, length])
      return {ptr, ref}
    }
    triangles = reserve(engine.capacity(), 84)
    pixels = reserve(1340 * 1340, 28)
    depth = reserve(1024 * 1024, 4)
    field = reserve(65536, 4)
    rgba = reserve(1340 * 1474, 4)
    sky = reserve(1450 * 1120, 4)
    scene = engine.__slime_bump_alloc(8, 4)
    postMessage({ready:true})
    return
  }
  const {width, height, id, angle, pitch, ascent, close, pass} = data
  const target = id === 0 ? sky : rgba
  let next
  if (id === 0) {
    engine.backdrop(target.ref, width, height)
  } else {
    if (chapter !== id) {
      count = engine.prepare(id, triangles.ref, pixels.ref, depth.ref, scene)
      chapter = id
    }
    next = engine.render(id, angle, pitch, field.ref, triangles.ptr, count, pixels.ref, depth.ref,
                         target.ref, width, scene, ascent, close, pass)
  }
  const image = engine.memory.buffer.slice(target.ptr, target.ptr + width * height * 4)
  postMessage({image, width, height, id, next}, [image])
}
