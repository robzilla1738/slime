const q=s=>document.querySelector(s),c=q("canvas"),g=c.getContext("2d"),N=2048,S=N*4;
const b=atob("__ORBIT_WASM_B64__"),u=new Uint8Array(b.length);
for(let i=0;i<b.length;i++)u[i]=b.charCodeAt(i);
const {instance:{exports:{memory,__slime_batch_0:step}}}=await WebAssembly.instantiate(u);
const need=16+S*8;
if(memory.buffer.byteLength<need)memory.grow(Math.ceil((need-memory.buffer.byteLength)/65536));
const mem=()=>new Float32Array(memory.buffer);
const A=16,B=16+S*4,ctrl=new Float32Array([0,0,0,1/120]);
let src=A,dst=B,steps=0,paused=matchMedia("(prefers-reduced-motion:reduce)").matches;
function seed(){
  const f=mem(),o=A>>2;let n=413;
  const r=()=>((n=(Math.imul(1664525,n)+1013904223)>>>0)/4294967296);
  for(let i=0;i<S;i+=4){
    const d=.04+r()*.85,t=r()*Math.PI*2,v=Math.sqrt(.32/(.018+d*d))*d;
    f[o+i]=d*Math.cos(t);f[o+i+1]=d*Math.sin(t);f[o+i+2]=-v*Math.sin(t);f[o+i+3]=v*Math.cos(t);
  }
  src=A;dst=B;steps=0;ctrl[2]=0;
}
function aim(e){
  const m=Math.min(innerWidth,innerHeight)*.45;
  ctrl.set([(e.clientX-innerWidth/2)/m,(e.clientY-innerHeight/2)/m,.45]);
}
c.onpointerdown=e=>{c.setPointerCapture(e.pointerId);aim(e)};
c.onpointermove=e=>{if(c.hasPointerCapture(e.pointerId))aim(e)};
c.onlostpointercapture=c.onpointerup=()=>{ctrl[2]=0};
q("#p").onclick=()=>{paused=!paused;q("#p").textContent=paused?"Play":"Pause"};
q("#r").onclick=seed;
const state=()=>({count:N,steps,paused,dt:1/120,x0:mem()[src>>2],y0:mem()[(src>>2)+1]});
globalThis.orbitMini={state,stepOnce(){const f=mem();f.set(ctrl,0);step(N,src,0,dst);[src,dst]=[dst,src];steps++;return state()}};
function draw(){
  const w=c.width=innerWidth,h=c.height=innerHeight,m=Math.min(w,h)*.45,f=mem(),o=src>>2;
  g.fillStyle="#050711";g.fillRect(0,0,w,h);g.fillStyle="#ccfd7a";
  for(let i=0;i<S;i+=4)g.fillRect(w/2+f[o+i]*m,h/2+f[o+i+1]*m,2,2);
  q("#s").textContent=`${N} stars · step ${steps}`;
}
function tick(){
  if(!paused){const f=mem();f.set(ctrl,0);step(N,src,0,dst);[src,dst]=[dst,src];steps++}
  draw();requestAnimationFrame(tick);
}
seed();q("#p").textContent=paused?"Play":"Pause";tick();
