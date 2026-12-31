// Linear RGB + emission. IDs are authoring names, not draw indices.
export const materials = [
  [0.9,0.79,0.52,0], [0.014,0.058,0.082,0], [0.72,0.076,0.032,0],
  [0.01,0.24,0.27,0], [0.02,0.13,0.105,0], [0.087,0.31,0.19,0],
  [0.96,0.46,0.065,0], [1,0.66,0.22,0.94], [0.18,0.4,0.47,0],
  [0.35,0.19,0.105,0], [0.044,0.18,0.21,0], [0.044,0.39,0.49,0],
  [0.61,0.79,0.84,0], [0.11,0.12,0.15,0],
];
const [cream,ink,red,teal,forest,leaf,ochre,glow,foam,timber,sea,wave,snow,slate] =
  materials.keys();

function builder() {
  const nodes = [];
  function add(position,scale,material,options = {}) {
    nodes.push({id:"part-" + nodes.length,mesh:"block",position,scale,material,...options});
  }
  return {level:{nodes,materials}, add};
}

function inn(add,x,z,tint) {
  add([x,0.62,z],[1.6,1.52,1.48],tint);
  add([x,2.14,z],[1.34,0.84,1.3],ink,{mesh:"roof"});
  add([x+0.45,2.49,z-0.23],[0.2,0.56,0.25],slate);
  add([x,0.64,z+0.76],[0.4,0.85,0.05],ink);
  for (const side of [-1,1]) {
    const dx = x+0.52*side;
    add([dx,1.24,z+0.76],[0.36,0.52,0.055],cream);
    add([dx,1.28,z+0.8],[0.27,0.44,0.045],glow);
    add([dx,1.47,z+0.83],[0.28,0.04,0.02],timber);
    add([x+side*0.78,0.62,z+0.74],[0.08,1.52,0.1],cream);
    add([x+0.82,1.24,z+0.35*side],[0.06,0.52,0.35],glow);
  }
}

function beacon(add,x,z) {
  for (let k=0; k<5; k++) {
    const w = 1.3-0.09*k;
    add([x,0.6+0.63*k,z],[w,0.63,w],k%2 ? red : cream);
  }
  add([x,3.75,z],[1.56,0.15,1.56],ink);
  add([x,3.9,z],[0.82,0.81,0.82],glow);
  for (const i of [-1,1]) for (const j of [-1,1])
    add([x+0.44*i,3.9,z+0.44*j],[0.09,0.82,0.09],ink);
  add([x,4.71,z],[1.03,0.69,1.03],red,{mesh:"roof"});
  add([x,5.24,z],[0.07,0.63,0.07],ink);
  add([x+0.34,5.61,z],[0.66,0.23,0.06],ochre);
}

function pier(add) {
  for (let i=0;i<25;i++) add([-4.8+0.4*i,0.471,1.57],[0.378,0.16,1.48],i%4 ? timber : slate);
  for (let i=-4;i<=4;i++) {
    add([i,0,2.28],[0.17,0.88,0.17],ink);
    add([i,0.88,2.28],[0.19,0.08,0.19],cream);
  }
  // Solid, shadow-casting 3D type on the quay.
  const glyphs = ["74744","11152","75557","65655","65556"];
  add([0,2.4,0.62],[3.55,1.03,0.14],ink);
  for (const [i,glyph] of glyphs.entries()) {
    for (let y=0;y<5;y++) for (let x=0;x<3;x++) {
      if (Number(glyph[y]) & (4 >> x))
        add([(4*i+x-9)*0.16,3.16-y*0.16,0.7],[0.16,0.16,0.12],glow);
    }
  }
}

export function port(scene = "quay") {
  const {level,add} = builder();
  add([0,-0.5,11],[128,0.5,50],sea);
  let seed = 782;
  const random = () => (seed = seed*16807%2147483647)/2147483647;
  for (let i=0;i<570;i++) {
    add([random()*26-13,0.001,random()*19-8],[0.09+random()*0.76,0.008,0.02+random()*0.05],
      i%7 ? wave : foam);
  }
  add([0,0,-1.7],[10.5,0.57,5.42],slate);
  add([0,0.57,-1.72],[10.56,0.05,5.41],snow);
  pier(add);
  inn(add,-1.95,-0.15,ochre);
  inn(add,0,-0.15,red);
  inn(add,1.95,-0.15,teal);
  beacon(add,4.12,-0.32);
  for (let j=0;j<4;j++) {
    add([-4.2+j*0.43,0.631,1.13],[0.4,0.42,0.4],j%2 ? teal : ochre);
  }
  for (const [x,z] of [[-4.7,0],[-3.8,-0.41],[-3.25,-1.9],[3.4,-1.82],[4.58,-2.59]]) {
    add([x,0.62,z],[0.2,0.55,0.2],timber);
    for (let i=0;i<3;i++) {
      const r = 0.84-i*0.14;
      add([x,0.94+i*0.57,z],[r,1.57,r],i%2 ? leaf : forest,{mesh:"pine"});
    }
  }
  for (let i=0;i<9;i++) {
    const x = i-4, y = 1.23+random();
    add([x,0.62,-3.62],[0.62,y,0.62],i%2 ? forest : leaf,{mesh:"pine"});
    add([x,0.62+y*0.6,-3.62],[0.255,y*0.41,0.255],snow,{mesh:"pine"});
  }
  if (scene==="beacon") {
    for (let i=0;i<12;i++) {
      const a=i*Math.PI/6;
      add([4.12+0.68*Math.sin(a),3.9,-0.32+0.68*Math.cos(a)],[0.04,0.27,0.04],ink);
    }
  } else if (scene==="channel") {
    // Buoy lanes in a deep-water approach, with staggered tide clocks.
    for (const side of [-1,1]) for (let i=0;i<220;i++) {
      const x = side * (5.55 + (i%20)*0.44);
      add([x,0,Math.floor(i/20)*0.77-4],[0.09,0.21,0.09],i%2 ? ochre : cream,
        {mesh:"float", period:i%7+3});
    }
  } else if (scene==="sunset") {
    for (let i=0;i<13;i++) add([i*0.59-3.54,1.89,0.88],[0.08,0.11,0.08],glow);
  } else if (scene==="ferry") {
    for (let i=0;i<72;i++) {
      const gap=0.17+random()*0.4;
      add([-1-random()*1.7,0.012,3.46+Math.sin(i)*gap],[0.18,0.011,0.033],foam);
    }
  }
  // Root boat movement and animation clocks come from Slime.
  add([0,0,3.44],[1.8,0.43,0.76],red,{id:"tug",collider:"box",drive:true});
  for (const x of [-4,4]) add([x,0,3.44],[0.25,0.78,0.25],ink,{collider:"box"});
  add([0,1,0],[1.05,0.25,1.06],cream,{parent:"tug"});
  add([0.12,1.25,0],[0.41,1.28,0.9],ochre,{parent:"tug"});
  add([0.12,1.8,0.46],[0.33,0.5,0.04],ink,{parent:"tug"});
  add([0.12,2.53,0],[0.51,0.19,1.03],ink,{parent:"tug"});
  add([-0.22,1.25,0],[0.11,2.4,0.29],slate,{parent:"tug"});
  add([-0.22,3.65,0],[0.13,0.24,0.34],red,{parent:"tug"});
  for (const x of [-5.4,-3.5,4.1,6.5]) {
    add([x,0,4.78],[0.21,0.62,0.21],ochre,{mesh:"float", period: 5+Math.floor(Math.abs(x))});
  }
  return level;
}

export function ridge(count = 14) {
  const {level,add} = builder();
  for (let k=-count;k<=count;k++) {
    const height = 2.4+Math.sin(k*1.72)+Math.sin(k*0.79);
    add([k*1.8,0,-9-Math.sin(k)*2],[4,height,4],k%2 ? slate : foam,{mesh:"pine"});
    add([k*1.8,height*0.58,-9-Math.sin(k)*2],[1.71,height*0.43,1.71],snow,{mesh:"pine"});
  }
  return level;
}

export const views = {
  quay: {eye:[3.1,4.3,10],span:16,target:[0,1.6,0]},
  beacon: {eye:[-2,2,10],span:12,target:[3,3.14,0]},
  sunset: {eye:[-5,3,9],span:17,target:[0,2.5,0],direction:[-7,4,2],intensity:0.34,
    lamp:[4.12,4.3,0.65,9],clear:[0.92,0.37,0.16,1]},
  ferry: {eye:[4,5,9],span:6.8,target:[0,0.77,3.65]},
  channel: {eye:[3,9,8],span:20,target:[0,1.5,0],direction:[-4,7,3]},
};
