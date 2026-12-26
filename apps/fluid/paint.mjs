import {width, height, count, stride} from "./model.mjs";

// Two pixels per site and axis. Interpolate scalar fields before mapping
// to color so narrow bands stay legible as the lattice stretches.
const scales = {
  ink: ["#06152b","#062a51","#09557a","#12939a","#91e5c5","#ffe5a4","#f47b42","#b32c38","#44102c"],
  spin: ["#f4fbff","#5aebee","#1195c1","#155282","#10162a","#6b233e","#d64940","#ffa662","#fff3c9"],
  speed: ["#071025","#182357","#3144aa","#326fb6","#08a7bb","#51d698","#cfe772","#ffbb4a","#fff7cd"],
};
const labels = {ink:["Clear","Dense"], spin:["Left turn","Right turn"], speed:["Still","0.16 cells/tick"]};

export function painter(canvas) {
  const context = canvas.getContext("2d", {alpha:false});
  const image = context.createImageData(width*2, height*2);
  const pixels = new Uint32Array(image.data.buffer);
  const rgb = new Uint32Array(2048);
  const scalar = new Float32Array(count), u = new Float32Array(count), v = new Float32Array(count);
  let mode;
  function setMode(name) {
    mode = name;
    const scale = scales[name];
    document.querySelector("#scale").style.background = "linear-gradient(90deg," + scale.join(",") + ")";
    document.querySelector("#low").textContent = labels[name][0];
    document.querySelector("#high").textContent = labels[name][1];
    const swatches = scale.map(color => [1,3,5].map(i => parseInt(color.slice(i,i+2),16)));
    for (let i = 0; i < rgb.length; i++) {
      const p = (scale.length-1) * i / rgb.length, j = Math.floor(p);
      const [r,g,b] = swatches[j].map((n,k) => Math.round(n+(swatches[j+1][k]-n)*(p-j)));
      // Soft contours separate ten-percentage-point intervals.
      const line = name === "ink" ? 0.16*Math.exp(-((i*10/rgb.length % 1 - 0.5)**2)/0.038) : 0;
      rgb[i] = Math.round(r*(1-line)) | Math.round(g*(1-line))<<8 | Math.round(b*(1-line))<<16 | 255<<24;
    }
  }
  function color(value) {
    return rgb[Math.max(0,Math.min(2047, value*2048|0))];
  }
  function draw(cells) {
    if (mode === "ink") {
      for (let i = 0; i < count; i++) scalar[i] = cells[i*stride+9];
    } else {
      for (let i = 0; i < count; i++) {
        const j = i * stride;
        const diagonal = cells[j+5] - cells[j+7];
        const opposite = cells[j+8] - cells[j+6];
        const rho = cells[j]+cells[j+1]+cells[j+2]+cells[j+3]+cells[j+4]+cells[j+5]+cells[j+6]+cells[j+7]+cells[j+8];
        u[i] = (cells[j+1]-cells[j+3]+diagonal+opposite)/rho;
        v[i] = (cells[j+2]-cells[j+4]+diagonal-opposite)/rho;
        if (mode === "speed") scalar[i] = Math.sqrt(u[i]*u[i]+v[i]*v[i]) / 0.16;
      }
    }
    if (mode === "spin") {
      for (let i = 0; i < count; i++) {
        const row = i - i%width;
        const curl = v[row+(i+1)%width] - v[row+(i+width-1)%width]
          - u[(i+width)%count] + u[(i+count-width)%count];
        scalar[i] = 0.5 + curl*21;
      }
    }
    for (let i = 0; i < count; i++) {
      const right = i%width === width-1 ? i-width+1 : i+1;
      const a = scalar[i], b = scalar[right];
      const c = scalar[(i+width)%count], d = scalar[(right+width)%count];
      const p = 4*i - 2*(i%width);
      pixels[p] = color(a);
      pixels[p+1] = color((a+b)*0.5);
      pixels[p+width*2] = color((a+c)*0.5);
      pixels[p+width*2+1] = color((a+b+c+d)*0.25);
    }
    context.putImageData(image,0,0);
  }
  setMode("ink");
  return { draw, setMode, rgb, get field() { return Object.keys(scales).indexOf(mode); } };
}
