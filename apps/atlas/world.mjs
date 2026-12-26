// Host-owned views use the Wasm allocator. Patches reuse the same two
// scratch buffers after each synchronous upload into a fixed GPU slot.
export const tileSize = 80, radius = 4, side = 2*radius+1, capacity = side*side;
export const treeFloats = 8, gridFloats = 41*41*6;

export async function generator(bytes) {
  const {instance} = await WebAssembly.instantiate(bytes);
  const api = instance.exports;
  const reserve = (length, Type = Float32Array, lanes = 1) => {
    const ptr = api.__slime_bump_alloc(length*4,16);
    const ref = api.__slime_bump_alloc(8,4);
    new Uint32Array(api.memory.buffer,ref,2).set([ptr,length]);
    return {ref, view:() => new Type(api.memory.buffer,ptr,length*lanes)};
  };
  const coords = reserve(gridFloats);
  const plants = reserve(100*treeFloats);
  const faces = reserve(40*40*6,Uint32Array);
  const texture = reserve(256*256,Uint8Array,4);
  const map = reserve(128*128,Uint8ClampedArray,4);
  const tree = reserve(2048), tower = reserve(16384);
  api.topology(faces.ref);
  const pineCount = api.pine(tree.ref);
  const towerCount = api.lighthouse(tower.ref);
  const grid = coords.view(), trees = plants.view();
  const pixels = texture.view(), chart = map.view();
  return {
    get pages() { return api.memory.buffer.byteLength/65536; },
    indices:faces.view(), pine:tree.view().subarray(0,pineCount*6),
    lighthouse:tower.view().subarray(0,towerCount*6),
    grid, trees, pixels, chart, elevation:api.elevation,
    generate(seed,x,z) { return api.patch(seed,x,z,coords.ref,plants.ref); },
    material(seed) { api.material(seed,texture.ref); },
    survey(seed,x,z) { api.chart(seed,x,z,map.ref); },
  };
}

export function residency(source,upload) {
  const tiles = Array.from({length:capacity},(_,id) => ({id,trees:0}));
  const mod = n => (n%side+side)%side;
  let centerX, centerZ, seed, generated = 0, uploadBytes = 0;
  function update(worldSeed,x,z) {
    const cx = Math.floor(x/tileSize), cz = Math.floor(z/tileSize);
    if (centerX === cx && centerZ === cz && seed === worldSeed) return false;
    for (let tz = cz-radius; tz <= cz+radius; tz++) {
      for (let tx = cx-radius; tx <= cx+radius; tx++) {
        const tile = tiles[mod(tx) + side*mod(tz)];
        if (tile.tx === tx && tile.tz === tz && seed === worldSeed) continue;
        tile.tx = tx;
        tile.tz = tz;
        tile.x = (tx+0.5)*tileSize;
        tile.z = (tz+0.5)*tileSize;
        tile.trees = source.generate(worldSeed,tx,tz);
        tile.light = tx%6 === 0 && tz%6 === 0;
        upload(tile);
        uploadBytes += source.grid.byteLength + tile.trees*treeFloats*4;
        generated++;
      }
    }
    centerX = cx;
    centerZ = cz;
    seed = worldSeed;
    source.survey(seed,cx*tileSize+40,cz*tileSize+40);
    return true;
  }
  return {tiles,update,report() {
    const trees = tiles.reduce((n,t) => n+t.trees,0);
    const lights = tiles.filter(t=>t.light).length;
    const triangles = capacity*source.indices.length/3 + (trees*source.pine.length+lights*source.lighthouse.length)/18;
    return {seed,centerX,centerZ,generated,resident:tiles.length,uploadBytes,trees,lights,triangles,wasmPages:source.pages};
  }};
}
