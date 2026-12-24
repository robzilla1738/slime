const $=s=>document.querySelector(s), canvas=$('canvas'), c=canvas.getContext('2d')
const lime='#c0fe69', lilac='#ad9aff', teal='#52e2cf', tau=Math.PI*2
const demos={
 physics:['Physics','Gravity lab','Drag a particle to bend its orbit. Adjust the attraction between all 36 bodies.'],
 asteroids:['Asteroids','Asteroids','Clear the field. Use left and right to turn, up to thrust and space to fire.'],
 synth:['Synth','Synth scope','Explore the synth’s soft clipper. The dotted wave is the input. The solid line shows the shaped output. This scope is silent.'],
 order_policy:['Order policy','Order importer','Compare an incoming order with a saved amount. Enter whole cents to test the import rules.']
}
let demo,e,frame,pressed=new Set(),drag=-1,paused=false,run,reset,controls=$('#controls'),out=$('output')
function drawLine(points,color,width=2){
 c.strokeStyle=color;c.lineWidth=width;c.beginPath()
 for(const [x,y] of points)c.lineTo(x,y)
 c.stroke()
}
function dot(x,y,r,color){
 c.fillStyle=color;c.beginPath();c.arc(x,y,r,0,tau);c.fill()
}
function button(label,action,primary=false){
 const b=document.createElement('button');b.textContent=label;b.onclick=action
 if(primary)b.className='primary'
 controls.append(b);return b
}
function field(name,min,max,value,type='range'){
 const l=document.createElement('label'),i=document.createElement('input')
 Object.assign(i,{type,min,max,value,required:true})
 const refresh=()=>l.firstChild.textContent=name+(type==='range'?' · '+i.value:'')
 l.append(name,i);refresh();i.oninput=refresh;controls.append(l);return i
}
function playback(){
 const toggle=button('Pause',()=>{paused=!paused;toggle.textContent=paused?'Resume':'Pause'},true)
 button('Reset',()=>{reset();paused=false;toggle.textContent='Pause'})
}
function physics(){
 const gravity=field('Gravity',0,250,90)
 // Slime Body2D is eight f32s. Reserve fresh memory for the mutable slice and bounds.
 const base=e.memory.grow(1)*65536, n=36, bodies=new Float32Array(e.memory.buffer,base,n*8)
 new Uint32Array(e.memory.buffer,base+2048,2).set([base,n])
 let paths
 reset=()=>{
  paths=Array.from({length:n},()=>[])
  for(let i=0;i<n;i++){
   const a=i*tau/n,r=160+73*Math.sin(a*3)+22*Math.sin(a*6)
   bodies.set([r*Math.cos(a),r*Math.sin(a),-64*Math.sin(a),64*Math.cos(a),0,0,.05,5+i%5],i*8)
  }
 }
 reset();playback()
 function move(ev){
  const rect=canvas.getBoundingClientRect(),s=640/Math.min(rect.width,rect.height)
  const x=(ev.clientX-rect.left-rect.width/2)*s,y=(ev.clientY-rect.top-rect.height/2)*s
  if(ev.type==='pointerdown'){
   canvas.setPointerCapture(ev.pointerId)
   let best=Infinity
   for(let k=0;k<n*8;k+=8){
    let d=Math.hypot(bodies[k]-x,bodies[k+1]-y)
    if(d<best){best=d;drag=k}
   }
  }
  if(drag>=0)bodies.set([x,y].map(v=>Math.max(-305,Math.min(305,v))).concat(0,0),drag)
 }
 canvas.onpointerdown=canvas.onpointermove=move
 canvas.onlostpointercapture=()=>drag=-1
 run=dt=>{
  if(!paused){
   for(let j=0;j<3;j++)e.widget_step(base+2100,base+2048,0,0,-315,-315,315,315,.98,+gravity.value,dt/3)
  }
  let speed=0
  paths.forEach((trail,i)=>{
   const [x,y,v,w,,, ,r]=bodies.subarray(i*8,i*8+8)
   speed+=Math.hypot(v,w)
   const color=[lime,lilac,teal][i%3]
   if(!paused){trail.push([x,y]);if(trail.length>75)trail.shift()}
   c.globalAlpha=.38;drawLine(trail,color,3);c.globalAlpha=1
   c.shadowColor=color;c.shadowBlur=18;dot(x,y,r,color);c.shadowBlur=0
   dot(x-r*.25,y-r*.25,1.8,'#fff')
  })
  out.textContent='36 bodies · '+(speed/n).toFixed(1)+' mean speed'
 }
}
function game(){
 let end=''
 reset=()=>{e.slime_app_init(42);end='';pressed.clear()}
 reset()
 for(const [i,label] of ['Left','Right','Thrust','Fire'].entries()){
  const b=button(label,null,i===3)
  b.onpointerdown=ev=>{b.setPointerCapture(ev.pointerId);pressed.add(1<<i)}
  b.onlostpointercapture=()=>pressed.delete(1<<i)
 }
 playback()
 run=dt=>{
  if(!paused&&!end)e.slime_app_step([...pressed].reduce((a,b)=>a|b,0),dt)
  const n=e.slime_app_render_count(),ptr=e.slime_app_render_ptr()
  const f=new Float32Array(e.memory.buffer,ptr,8*n),u=new Uint32Array(e.memory.buffer,ptr,8*n)
  for(let i=0;i<8*n;i+=8){
   const x=f[i],y=f[i+1],r=f[i+2],kind=u[i+3]
   if(kind===0){
    c.save();c.translate(x,y);c.rotate(e.slime_app_ship_angle())
    drawLine([[15,0],[-11,-10],[-6,0],[-11,10],[15,0]],lime,3);c.restore()
   }else if(kind===1){
    drawLine(Array.from({length:13},(_,k)=>{
     const a=k*tau/12,d=r*(k%2?.84:1.14)
     return [x+d*Math.cos(a),y+d*Math.sin(a)]
    }),lilac,3)
   }else dot(x,y,r,kind===2?lime:teal)
  }
  if(!e.slime_app_lives())end='Game over'
  else if(!e.slime_app_asteroid_count())end='Field cleared!'
  out.textContent='Score '+e.slime_app_score()+' · Lives '+e.slime_app_lives()+(end?'\n'+end+' · Reset to replay':'')
 }
}
function synth(){
 const frequency=field('Frequency (Hz)',125,1250,440),drive=field('Drive (%)',10,400,165)
 run=()=>{
  const hz=+frequency.value
  for(const input of [true,false]){
   c.setLineDash(input?[7,7]:[])
   drawLine(Array.from({length:801},(_,i)=>{
    const sample=.76*Math.sin(tau*i/800*hz*.008)
    return [(i-400)*.78,-190*(input?sample:e.synth_soft_clip(sample,drive.value/100))]
   }),input?lilac:lime,input?3:5)
  }
  out.textContent=hz.toFixed(2)+' Hz · 8 ms window'
 }
}
function policy(){
 const incoming=field('Incoming cents',-99999999,99999999,1275,'number')
 const saved=field('Saved cents',0,99999999,1250,'number')
 const toggle=button('Use new order',()=>{
  saved.disabled=!saved.disabled;toggle.textContent=saved.disabled?'Use saved order':'Use new order'
 })
 run=()=>{
  if(!incoming.validity.valid||!saved.validity.valid){out.textContent='Enter valid whole cents.';return}
  const args=[71n,BigInt(incoming.valueAsNumber),+!saved.disabled,BigInt(saved.disabled?0:saved.valueAsNumber)]
  const code=e.order_policy_decide_code(...args),delta=e.order_policy_diff_cents(...args)
  const color=[null,teal,lime,'#ff9773',lilac][code]
  c.textAlign='center';c.fillStyle=color;c.font='bold 43px system-ui'
  c.fillText(['','Insert','Unchanged','Reject negative','Review conflict'][code],0,0)
  c.font='24px monospace';c.fillText('Delta '+delta+' cents',0,60)
  out.textContent='Order #71 · Decision '+code
 }
}
for(const [k,[label]] of Object.entries(demos)){
 const b=document.createElement('button');b.textContent=label;b.onclick=()=>location.hash=k;$('nav').append(b)
}
function key(ev){
 const bit={ArrowLeft:1,ArrowRight:2,ArrowUp:4,Space:8}[ev.code]
 if(demo==='asteroids'&&bit&&!(ev.code==='Space'&&ev.target.matches('button:focus-visible'))){
  ev.preventDefault();pressed[ev.type==='keydown'?'add':'delete'](bit)
 }
}
window.onkeydown=window.onkeyup=key;window.onblur=()=>pressed.clear()
function paint(t){
 const scale=Math.min(canvas.width,canvas.height)/640
 c.setTransform(scale,0,0,scale,canvas.width/2,canvas.height/2)
 c.clearRect(-2000,-2000,4000,4000)
 for(let i=-900;i<=900;i+=30)for(let j=-330;j<=330;j+=30)dot(i,j,1.2,'#303b3a')
 if(demo==='asteroids')c.strokeStyle='#455',c.strokeRect(-319,-319,638,638)
 run(Math.min(.04,Math.max(.001,(t-frame)/1000)));frame=t
}
let raf
async function openDemo(){
 const k=location.hash.slice(1)
 demo=Object.hasOwn(demos,k)?k:'physics'
 const name=demo
 cancelAnimationFrame(raf);controls.replaceChildren();pressed.clear();drag=-1;paused=false
 canvas.onpointerdown=canvas.onpointermove=null
 document.querySelectorAll('nav button').forEach((b,i)=>b.setAttribute('aria-pressed',Object.keys(demos)[i]===demo))
 $('h2').textContent=demos[demo][1];$('p').textContent=demos[demo][2];out.textContent='Loading…'
 try{
  const bytes=await (await fetch(name+'.wasm')).arrayBuffer()
  const {instance}=await WebAssembly.instantiate(bytes)
  if(name!==demo)return
  e=instance.exports;$('#size').textContent=bytes.byteLength.toLocaleString()+' bytes · WASM'
  ;({physics,asteroids:game,synth,order_policy:policy})[demo]()
  frame=performance.now()
  function tick(t){paint(t);raf=requestAnimationFrame(tick)}
  tick(frame)
 }catch(err){out.textContent='Demo failed to load. Refresh to retry.';console.error(err)}
}
new ResizeObserver(()=>{
 canvas.width=Math.round(canvas.clientWidth*devicePixelRatio)
 canvas.height=Math.round(canvas.clientHeight*devicePixelRatio)
}).observe(canvas)
window.onhashchange=openDemo;openDemo()
