import fs from 'fs';import {loadHb} from './out/hb.mjs';
const m=await loadHb(fs.readFileSync(new URL('./out/hb.wasm',import.meta.url)));
const b=m.fresh();m.fill(b,20000);
const v=new Uint32Array(60000).fill(1);console.log('sum of 60000 ones =',m.total(v));
m.fill(b,0);
for(let i=0;i<3;i++){const c=m.fresh();m.fill(c,20000);console.log('sum again =',m.total(v))}
