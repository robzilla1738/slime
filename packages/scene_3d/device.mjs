import {vertices} from "./geometry.mjs";
import {mat4ExtractScale, mat4ExtractTranslation, mat4IsValid} from "./transforms.mjs";

const dot = (a,b) => a.reduce((s,x,i) => s+x*b[i],0);
const unit = v => v.map(x => x/Math.hypot(...v));

// Column-major orthographic projection, right-handed world, [0,1] depth.
function view(direction, target, width, aspect) {
  const back = unit(direction), [x,y,z] = back;
  const right = unit([z,0,-x]), [u,,w] = right;
  const axes = [right, [y*w,z*u-x*w,-y*u], back];
  const gain = [2/width, 2*aspect/width, -1/(4*width)];
  const matrix = [];
  for (let k=0; k<3; k++) matrix.push(...axes.map((a,i) => a[k]*gain[i]), 0);
  matrix.push(...axes.map((a,i) => (i===2 ? 0.5 : 0) - dot(target,a)*gain[i]), 1);
  if (!matrix.every(Number.isFinite)) throw Error("invalid view");
  return matrix;
}

// Instance rows can be prepared once for static streamed cells. The same
// vertex buffer is used by the depth pass and the shaded pass.
export function batch(items) {
  const groups = new Map();
  for (const item of items) {
    if (!groups.has(item.mesh)) groups.set(item.mesh, []);
    groups.get(item.mesh).push(item);
  }
  return [...groups].map(([mesh, group]) => {
    const data = new Float32Array(group.length*10);
    for (const [i,item] of group.entries()) {
      const pos = item.position ?? (mat4IsValid(item.matrix) ? mat4ExtractTranslation(item.matrix) : null);
      const scl = item.scale ?? (mat4IsValid(item.matrix) ? mat4ExtractScale(item.matrix) : null);
      if (!pos || !scl) throw TypeError("invalid item transform");
      data.set(pos,10*i);
      data.set(scl,10*i+3);
      data.set(item.material,10*i+6);
    }
    return {mesh, data};
  });
}

const layouts = [
  {arrayStride:24, attributes:[
    {shaderLocation:0, offset:0, format:"float32x3"},
    {shaderLocation:1, offset:12, format:"float32x3"},
  ]},
  {arrayStride:40, stepMode:"instance", attributes:[
    {shaderLocation:2, offset:0, format:"float32x3"},
    {shaderLocation:3, offset:12, format:"float32x3"},
    {shaderLocation:4, offset:24, format:"float32x4"},
  ]},
];

export function renderer(device, code, manifest, width, height) {
  const camera = manifest.uniforms.find(x => x.name === "camera");
  if (camera?.byte_size !== 160 || camera.group !== 0 || camera.binding !== 0)
    throw Error("invalid camera layout");
  const entries = new Map(manifest.entry_points.map(e => [e.source_name,e.shader_name]));
  for (const [name,kind,group] of [["sun_depth","depth_texture2d",1],["sun_sampler","comparison_sampler",2],
    ["image","texture2d<float>",1],["edge","sampler",2]]) {
    const resource = manifest.resources.find(x => x.name===name);
    if (resource?.group!==group || resource.binding!==0 || resource.kind!==kind)
      throw Error("invalid shader binding " + name);
  }
  const module = device.createShaderModule({code});
  const {queue} = device;
  const textures = [];
  function texture(format, flags, size = [width,height], sampleCount = 1) {
    const t = device.createTexture({size, format, sampleCount, usage: GPUTextureUsage.RENDER_ATTACHMENT | flags});
    textures.push(t);
    return t;
  }
  const depth = "depth32float", hdr = "rgba16float", rgba = "rgba8unorm";
  const shadowMap = texture(depth,GPUTextureUsage.TEXTURE_BINDING,[1024,1024]);
  const sceneDepth = texture(depth,0,undefined,4);
  const samples = texture(hdr,0,undefined,4);
  const probeDepth = texture(depth,0);
  const light = texture(hdr,GPUTextureUsage.TEXTURE_BINDING);
  const output = texture(rgba,GPUTextureUsage.COPY_SRC | GPUTextureUsage.TEXTURE_BINDING);
  const uniform = device.createBuffer({size:160,usage: GPUBufferUsage.UNIFORM | GPUBufferUsage.COPY_DST});
  function pipeline(v,f,format) {
    if (!entries.has(v) || (f && !entries.has(f))) throw Error("missing shader entry");
    return device.createRenderPipeline({
      layout:"auto", multisample:{count:f==="lit" ? 4 : 1},
      vertex:{module,entryPoint:entries.get(v),buffers:v==="screen" ? [] : layouts},
      ...(f && {fragment:{module,entryPoint:entries.get(f),targets:[{format}]}}),
      ...(v!=="screen" && {depthStencil:{format:depth,depthWriteEnabled:true,depthCompare:"less"}}),
    });
  }
  function bind(pipe,index,resource) {
    return device.createBindGroup({layout:pipe.getBindGroupLayout(index),
      entries:[{binding:0,resource}]});
  }
  const shadow = pipeline("shadow");
  const lit = pipeline("geometry","lit",hdr);
  const grade = pipeline("screen","grade",rgba);
  const probe = pipeline("geometry","sample_coat",rgba);
  const cameras = new Map([shadow,lit,probe].map(p => [p,bind(p,0,{buffer:uniform})]));
  const compare = device.createSampler({compare:"less-equal",minFilter:"linear",magFilter:"linear"});
  const sun = [bind(lit,1,shadowMap.createView()),bind(lit,2,compare)];
  const post = [bind(grade,1,light.createView()),bind(grade,2,device.createSampler())];

  let closed = false, uploads = 0;
  const assets = new Map(), rows = [];
  function buffer(size) {
    return device.createBuffer({size,usage:GPUBufferUsage.VERTEX | GPUBufferUsage.COPY_DST});
  }
  function prepare(groups) {
    const active = new Set(groups.map(g => g.mesh));
    for (const {data} of groups) {
      if (!(data instanceof Float32Array) || data.length === 0 || data.length%10)
        throw TypeError("invalid instance row");
    }
    for (const [mesh,old] of assets) {
      if (!active.has(mesh)) { old.destroy(); assets.delete(mesh); }
    }
    while (rows.length > groups.length) rows.pop().buffer.destroy();
    for (const [i,{mesh,data}] of groups.entries()) {
      if (!assets.has(mesh)) {
        const v = vertices(mesh);
        assets.set(mesh,buffer(v.byteLength));
        queue.writeBuffer(assets.get(mesh),0,v);
        uploads++;
      }
      if (!rows[i] || rows[i].buffer.size < data.byteLength) {
        rows[i]?.buffer.destroy();
        rows[i] = {buffer:buffer(data.byteLength)};
      }
      queue.writeBuffer(rows[i].buffer,0,data);
    }
  }

  function draw(groups, settings = {}) {
    if (closed) throw Error("released device resources");
    const {eye = [5,5,10], target = [0,1,0], span = 14, direction = [-5,8,4],
      intensity = 1, lamp = [0,4,0,1], clear = [0.56,0.72,0.83,1], sample = false} = settings;
    const identity = [1,0,0,0,0,1,0,0,0,0,1,0,0,0,0,1];
    const vp = sample ? identity : view(eye,target,span,width/height);
    queue.writeBuffer(uniform,0,new Float32Array([
      ...vp, ...view(direction,target,span*1.35,1), ...unit(direction),intensity,...lamp,
    ]));
    prepare(groups);
    const encoder = device.createCommandEncoder();
    function begin(color,z) {
      return encoder.beginRenderPass({
        colorAttachments: color ? [{view:color.createView(),resolveTarget:color === samples ? light.createView() : undefined,loadOp:"clear",clearValue:clear,storeOp:"store"}] : [],
        ...(z && {depthStencilAttachment:{view:z.createView(),depthLoadOp:"clear",depthClearValue:1,depthStoreOp:"store"}}),
      });
    }
    function geometry(pipe,color,z) {
      const pass = begin(color,z);
      pass.setPipeline(pipe);
      pass.setBindGroup(0,cameras.get(pipe));
      if (pipe===lit) { pass.setBindGroup(1,sun[0]); pass.setBindGroup(2,sun[1]); }
      for (const [i,{mesh,data}] of groups.entries()) {
        pass.setVertexBuffer(0,assets.get(mesh));
        pass.setVertexBuffer(1,rows[i].buffer);
        pass.draw(mesh.count,data.length/10);
      }
      pass.end();
    }
    if (sample) geometry(probe,output,probeDepth);
    else {
      geometry(shadow,null,shadowMap);
      geometry(lit,samples,sceneDepth);
      const pass = begin(output);
      pass.setPipeline(grade);
      pass.setBindGroup(1,post[0]); pass.setBindGroup(2,post[1]);
      pass.draw(3);
      pass.end();
    }
    queue.submit([encoder.finish()]);
    return output;
  }

  function release() {
    closed = true;
    for (const t of textures) t.destroy();
    uniform.destroy();
    prepare([]);
  }
  return {draw,release,get uploads() {return uploads;},get resident() {return assets.size;}};
}
