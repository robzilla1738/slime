// The whole story, once: opens the page, touches it, and lets all eight scenes play.
// Prints the order of the scenes and any graphics error. Fails when one is wrong.
import { open } from "./page.mjs";
const P = await open({ w:393, h:852, dpr:0.15 }); const pr=k=>P.x.probe(P.state,k);
while (!P.x || !P.queue.length) await new Promise(r=>setTimeout(r,5));
let f=0; while (pr(5)<3 && f++<3000) await P.frame(); await P.frame(30,.05);
P.touch('pointerdown',9,20,20); await P.frame(1,.02); P.touch('pointerup',9,20,20); await P.frame(1,.02);
let ch=pr(6), seen=[ch], bad=0, s=0; const t0=Date.now();
while (seen.length<9 && s<260 && Date.now()-t0<800000) { await P.frame(1,.1); s+=.1; if (pr(6)!==ch) { ch=pr(6); seen.push(ch+"@"+s.toFixed(0)); } for (const b of P.sounds.splice(0)) for (const v of b[0]) if (!(Math.abs(v)<=1)) bad++; }
console.log("order",seen.join(" "),"bad samples",bad,"ms",Date.now()-t0,[...new Set(P.errors)].slice(0,3)); process.exit(P.errors.length || bad || seen.length < 9 ? 1 : 0);
