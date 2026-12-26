import {capacity,treeFloats,gridFloats} from "./world.mjs";

export function renderer(canvas,source,shaders) {
  const gl = canvas.getContext("webgl2",{alpha:false,antialias:true});
  if (!gl) throw Error("Atlas needs WebGL 2. Enable graphics acceleration to explore.");
  function program(vertex, fragment) {
    const id = gl.createProgram();
    for (const [kind,body] of [[gl.VERTEX_SHADER,vertex],[gl.FRAGMENT_SHADER,fragment]]) {
      const shader = gl.createShader(kind);
      gl.shaderSource(shader,"#version 300 es\n"+shaders.common+"\n"+body);
      gl.compileShader(shader);
      if (!gl.getShaderParameter(shader,gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(shader));
      gl.attachShader(id,shader);
    }
    gl.linkProgram(id);
    if (!gl.getProgramParameter(id,gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(id));
    gl.useProgram(id);
    const p = {id};
    for (const name of ["lens","eye","center","rightAxis","upAxis","forwardAxis","kind","mirror","time","shadowPass"]) {
      p[name] = gl.getUniformLocation(id,name);
    }
    for (const [unit,name] of ["material","occlusion","reflection"].entries()) {
      gl.uniform1i(gl.getUniformLocation(id,name),unit);
    }
    return p;
  }
  const ground = program(shaders.groundVertex,shaders.groundFragment);
  const shadow = program(shaders.groundVertex,"void main() {}");
  const sky = program(shaders.skyVertex,shaders.skyFragment);

  let bufferBytes = 0, textureBytes = 0;
  function buffer(data,target=gl.ARRAY_BUFFER) {
    const result = gl.createBuffer();
    gl.bindBuffer(target,result);
    gl.bufferData(target,data,typeof data === "number" ? gl.DYNAMIC_DRAW : gl.STATIC_DRAW);
    bufferBytes += data.byteLength ?? data;
    return result;
  }
  const indices = buffer(source.indices,gl.ELEMENT_ARRAY_BUFFER);
  const gridSize = gridFloats*4, treeSize = treeFloats*100*4;
  const grid = buffer(gridSize*capacity), trees = buffer(treeSize*capacity);
  const pine = buffer(source.pine), beacon = buffer(source.lighthouse);
  function attribute(index,components,stride,offset,divisor) {
    gl.enableVertexAttribArray(index);
    gl.vertexAttribPointer(index,components,gl.FLOAT,false,stride,offset);
    gl.vertexAttribDivisor(index,divisor);
  }
  function mesh(data,offset,treeOffset) {
    const vao = gl.createVertexArray();
    gl.bindVertexArray(vao);
    gl.bindBuffer(gl.ARRAY_BUFFER,data);
    attribute(0,3,24,offset,0);
    attribute(1,3,24,offset+12,0);
    if (data === grid) gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER,indices);
    if (data === pine) {
      gl.bindBuffer(gl.ARRAY_BUFFER,trees);
      attribute(2,4,32,treeOffset,1);
      attribute(3,4,32,treeOffset+16,1);
    }
    return vao;
  }
  const terrain = Array.from({length:capacity},(_,i)=>mesh(grid,i*gridSize));
  const forest = Array.from({length:capacity},(_,i)=>mesh(pine,0,i*treeSize));
  const tower = mesh(beacon,0);
  gl.bindVertexArray(null);

  function texture(unit,w,h,format,levels) {
    const tex = gl.createTexture();
    gl.activeTexture(gl.TEXTURE0+unit);
    gl.bindTexture(gl.TEXTURE_2D,tex);
    gl.texStorage2D(gl.TEXTURE_2D,levels,format,w,h);
    const wrap = levels > 1 ? gl.REPEAT : gl.CLAMP_TO_EDGE;
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_S,wrap);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_T,wrap);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,levels>1 ? gl.LINEAR_MIPMAP_LINEAR : gl.LINEAR);
    gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.LINEAR);
    for (let level=0;level<levels;level++) textureBytes += (w>>level)*(h>>level)*(format===gl.DEPTH_COMPONENT16 ? 2 : 4);
    return tex;
  }
  const material = texture(0,256,256,gl.RGBA8,9);
  const lightMap = gl.createFramebuffer();
  gl.bindFramebuffer(gl.FRAMEBUFFER,lightMap);
  const depth = texture(1,1536,1536,gl.DEPTH_COMPONENT16,1);
  gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_COMPARE_MODE,gl.COMPARE_REF_TO_TEXTURE);
  gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.DEPTH_ATTACHMENT,gl.TEXTURE_2D,depth,0);
  gl.drawBuffers([gl.NONE]);
  gl.readBuffer(gl.NONE);
  function check() {
    if (gl.checkFramebufferStatus(gl.FRAMEBUFFER)!==gl.FRAMEBUFFER_COMPLETE) throw Error("Incomplete terrain framebuffer");
  }
  check();
  const water = gl.createFramebuffer();
  gl.bindFramebuffer(gl.FRAMEBUFFER,water);
  const reflection = texture(2,848,512,gl.RGBA8,1);
  gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,reflection,0);
  const waterDepth = gl.createRenderbuffer();
  gl.bindRenderbuffer(gl.RENDERBUFFER,waterDepth);
  gl.renderbufferStorage(gl.RENDERBUFFER,gl.DEPTH_COMPONENT16,848,512);
  gl.framebufferRenderbuffer(gl.FRAMEBUFFER,gl.DEPTH_ATTACHMENT,gl.RENDERBUFFER,waterDepth);
  textureBytes += 848*512*2;
  check();
  gl.bindFramebuffer(gl.FRAMEBUFFER,null);
  function upload(tile) {
    gl.bindBuffer(gl.ARRAY_BUFFER,grid);
    gl.bufferSubData(gl.ARRAY_BUFFER,gridSize*tile.id,source.grid);
    if (tile.trees) {
      gl.bindBuffer(gl.ARRAY_BUFFER,trees);
      gl.bufferSubData(gl.ARRAY_BUFFER,treeSize*tile.id,source.trees,0,tile.trees*treeFloats);
    }
  }
  function reload() {
    gl.activeTexture(gl.TEXTURE0);
    gl.bindTexture(gl.TEXTURE_2D,material);
    gl.texSubImage2D(gl.TEXTURE_2D,0,0,0,256,256,gl.RGBA,gl.UNSIGNED_BYTE,source.pixels);
    gl.generateMipmap(gl.TEXTURE_2D);
  }

  let cx=0,cz=0;
  function draw(camera,tiles,changed,time) {
    const {x,y,z,yaw,pitch} = camera;
    const scale = Math.min(devicePixelRatio,2,1920/innerWidth,1440/innerHeight);
    const w = Math.round(innerWidth*scale), h = Math.round(innerHeight*scale);
    if (canvas.width!==w || canvas.height!==h) { canvas.width=w; canvas.height=h; }
    const lensY = Math.max(.52,Math.min(1.18,.55*h/w)), lensX=lensY*w/h;
    const sx=Math.sin(yaw), sz=-Math.cos(yaw), sy=Math.sin(pitch), c=Math.cos(pitch);
    function cameraUniforms(p,mirror) {
      gl.useProgram(p.id);
      gl.uniform2f(p.lens,lensX,lensY);
      gl.uniform3f(p.eye,x,y,z);
      gl.uniform3f(p.center,cx,25,cz);
      gl.uniform3f(p.rightAxis,-sz,0,sx);
      gl.uniform3f(p.forwardAxis,sx*c,sy,sz*c);
      gl.uniform3f(p.upAxis,-sx*sy,c,-sz*sy);
      gl.uniform1f(p.mirror,mirror);
      gl.uniform1f(p.time,time);
    }
    function visible(tile) {
      const dx=tile.x-x,dz=tile.z-z;
      const along=dx*sx+dz*sz, across=dz*sx-dx*sz;
      return dx*dx+dz*dz < 375*375 && along > -66-Math.max(0,Math.abs(sy)*lensY-c)*265 &&
        Math.abs(across) < 67+lensX*(Math.max(0,along)+68+Math.abs(sy)*240);
    }
    function geometry(p,all) {
      gl.enable(gl.DEPTH_TEST);
      gl.uniform1i(p.shadowPass,all ? 1 : 0);
      gl.uniform1i(p.kind,0);
      for (const tile of tiles) if (all || visible(tile)) {
        gl.bindVertexArray(terrain[tile.id]);
        gl.drawElements(gl.TRIANGLES,source.indices.length,gl.UNSIGNED_INT,0);
      }
      gl.uniform1i(p.kind,1);
      for (const tile of tiles) if (tile.trees && (all || visible(tile))) {
        gl.bindVertexArray(forest[tile.id]);
        gl.drawArraysInstanced(gl.TRIANGLES,0,source.pine.length/6,tile.trees);
      }
      gl.uniform1i(p.kind,2);
      gl.bindVertexArray(tower);
      for (const tile of tiles) if (tile.light) {
        gl.vertexAttrib4f(2,tile.x-40,11,tile.z-40,1);
        gl.drawArrays(gl.TRIANGLES,0,source.lighthouse.length/6);
      }
      gl.bindVertexArray(null);
    }
    if (changed) {
      cx = Math.floor(x/80)*80+40; cz = Math.floor(z/80)*80+40;
      gl.bindFramebuffer(gl.FRAMEBUFFER,lightMap);
      gl.viewport(0,0,1536,1536);
      gl.clear(gl.DEPTH_BUFFER_BIT);
      cameraUniforms(shadow,1);
      geometry(shadow,true);
    }
    function scene(mirror) {
      const reflected = mirror<0;
      gl.bindFramebuffer(gl.FRAMEBUFFER,reflected?water:null);
      gl.viewport(0,0,reflected?848:w,reflected?512:h);
      gl.activeTexture(gl.TEXTURE2);
      gl.bindTexture(gl.TEXTURE_2D,reflected?null:reflection);
      gl.clear(gl.DEPTH_BUFFER_BIT);
      gl.disable(gl.DEPTH_TEST);
      cameraUniforms(sky,mirror);
      gl.drawArrays(gl.TRIANGLES,0,3);
      cameraUniforms(ground,mirror);
      geometry(ground,false);
    }
    scene(-1);
    scene(1);
  }
  return {draw,upload,reload,bufferBytes,textureBytes,check() {
    const code = gl.getError();
    if (code !== gl.NO_ERROR) throw Error("WebGL error "+code);
  }};
}
