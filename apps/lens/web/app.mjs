const $ = id => document.getElementById(id);
const decode = s => Uint8Array.from(atob(s), c => c.charCodeAt(0));
const url = URL.createObjectURL(new Blob([assets.worker], {type:"text/javascript"}));
const viewport = $("viewport");
const levels = ["DEBUG","INFO","WARN","ERROR"];
const colors = ["#a0aab6","#75c7fc","#ffcb77","#ff8f90"];
const pending = new Map();
let worker, sequence = 0, version = 0, renderId = 0;
let spike = -1, active = 0, matches = 0, total = 0, selected, source;
const height = 36;
function request(op,...args) {
  return new Promise((resolve,reject) => {
    const id = ++sequence;
    pending.set(id,{resolve,reject});
    worker.postMessage({id,op,args:op==="open" ? args[0] : args});
  });
}
function fail(error) {
  if (error.name !== "AbortError") $("notice").textContent = error.message;
}
function cancel(error) {
  for (const p of pending.values()) p.reject(error);
  pending.clear();
}
function time(ts, date = false) {
  if (ts > 8640000000000000n) return ts + " ms";
  const iso = new Date(Number(ts)).toISOString();
  return date ? iso.replace("T"," ").replace("Z"," UTC") : iso.split("T")[1].slice(0,-1);
}
function text(tag, content) {
  const el = document.createElement(tag);
  el.textContent = content;
  return el;
}
async function open(file) {
  if (!file) return;
  worker?.terminate();
  cancel(new DOMException("Switched files","AbortError"));
  version++;
  source = file;
  $("fileName").textContent = file.name;
  $("save").disabled = true;
  $("work").hidden = true;
  $("drop").hidden = true;
  $("notice").textContent = "Reading " + file.name;
  worker = new Worker(url);
  worker.onerror = e => cancel(new Error(e.message || "Unable to start the local parser"));
  worker.onmessage = ({data}) => {
    if ("progress" in data) {
      $("notice").textContent = "Reading " + Math.floor(data.progress / file.size * 100) + "%";
      return;
    }
    const callback = pending.get(data.id);
    pending.delete(data.id);
    if (data.error) callback.reject(new Error(data.error));
    else callback.resolve(data.result);
  };
  const result = await request("open",{file,wasm:decode(assets.wasm)});
  total = result.count;
  $("component").replaceChildren(new Option("All components","0"));
  for (const [id,name] of result.names.sort((a,b)=>a[1].localeCompare(b[1]))) $("component").add(new Option(name,id));
  $("notice").textContent = "";
  $("total").textContent = result.lines.toLocaleString()+" lines · "+file.size.toLocaleString()+" bytes";
  $("issue").hidden = !result.rejected;
  $("issue").textContent = result.rejected+" invalid lines";
  $("issues").replaceChildren(...result.issues.map(i=>text("div","Line "+i.line+" · byte "+i.byte+" · "+i.reason)));
  if (result.rejected > result.issues.length) $("issues").append("Showing the first 100 invalid lines.");
  $("issues").hidden = true;
  $("work").hidden = false;
  reset();
}
function reset() {
  $("level").value = "15";
  $("component").value = "0";
  spike = -1;
  query().catch(fail);
}
async function query() {
  const current = ++version;
  selected=null;
  matches=0;
  $("rows").replaceChildren();
  $("save").disabled = true;
  const result = await request("query",{mask:+$("level").value,component:+$("component").value,spike});
  if (version !== current) return;
  const {bins, starts, ends} = result;
  matches = result.matches;
  selected = null;
  active = 0;
  const peak = Math.max(1,...bins);
  const hint = !total ? "No valid timestamps" : spike < 0 ? "Select a bar to filter" : time(starts[spike])+" – "+time(ends[spike])+" · Click again to clear";
  $("hint").textContent = hint;
  $("bars").replaceChildren(...bins.map((n,i)=>{
    const bar = document.createElement("button");
    bar.style.setProperty("--bar",100*n/peak+"%");
    bar.setAttribute("aria-pressed",String(spike===i));
    bar.disabled = !total;
    bar.title = total ? time(starts[i],true)+" · "+n+" events" : "0 events";
    bar.setAttribute("aria-label",bar.title);
    bar.onmouseenter = bar.onfocus = () => $("hint").textContent = bar.title;
    bar.onmouseleave = bar.onblur = () => $("hint").textContent = hint;
    bar.onclick = () => { spike = spike===i ? -1 : i; query().catch(fail); };
    return bar;
  }));
  $("range").replaceChildren(text("span",total ? time(starts[0],true) : "0 events"),
    text("span",total ? time(ends.at(-1),true) : ""));
  $("matches").textContent = matches.toLocaleString()+" of "+total.toLocaleString()+" events";
  $("save").disabled = false;
  $("empty").hidden = !!matches;
  viewport.scrollTop = 0;
  $("spacer").style.height = Math.min(16000000,height*matches)+"px";
  await render();
}
function scale() {
  return Math.max(1,(matches*height-viewport.clientHeight)/Math.max(1,viewport.scrollHeight-viewport.clientHeight));
}
async function render() {
  const token = ++renderId, current = version;
  const top = viewport.scrollTop;
  const start = Math.max(0, Math.floor(top*scale()/height)-3);
  const rows = await request("page", start, Math.ceil(viewport.clientHeight/height)+7);
  if (token !== renderId || current !== version) return;
  $("rows").style.transform = "translateY("+(top+start*height-top*scale())+"px)";
  $("rows").replaceChildren(...rows.map((r,i) => {
    const el = document.createElement("button");
    el.className = "grid"+(start+i===active ? " active" : "");
    el.tabIndex = -1;
    const severity = text("span",levels[r.level]);
    severity.style.color = colors[r.level];
    el.append(text("span",r.line),text("span",time(r.ts)),severity,text("span",r.component),text("span",r.msg));
    if (start+i===active) selected = r;
    el.onclick = () => { active=start+i; selected=r; inspect().catch(fail); };
    return el;
  }));
}
async function currentRow() {
  const index = active, revision = version;
  if (selected) return selected;
  const [row] = await request("page",index,1);
  if (revision !== version || index !== active) return null;
  return row;
}
async function inspect() {
  const row = await currentRow();
  if (!row || $("details").open) return;
  $("line").textContent = "Line "+row.line+" · byte "+row.offset;
  $("raw").textContent = row.raw;
  $("details").showModal();
}
async function copy() {
  const row = await currentRow();
  if (!row) return;
  await navigator.clipboard.writeText(row.raw);
  $("notice").textContent = "Copied line "+row.line;
}
viewport.onkeydown = e => {
  if (!matches) return;
  if (e.key==="Enter") return inspect().catch(fail);
  if (e.key.toLowerCase()==="c") return copy().catch(fail);
  const page = Math.floor(viewport.clientHeight/height);
  const next = {ArrowUp:active-1,ArrowDown:active+1,PageUp:active-page,PageDown:active+page,Home:0,End:matches-1}[e.key];
  if (next===undefined) return;
  e.preventDefault();
  active = Math.max(0,Math.min(matches-1,next));
  selected = null;
  const y = active*height, top = viewport.scrollTop*scale();
  if (y < top) viewport.scrollTop = y/scale();
  if (y+height > top+viewport.clientHeight) viewport.scrollTop = (y+height-viewport.clientHeight)/scale();
  render().catch(fail);
};
let frame;
viewport.onscroll = window.onresize = () => {
  if (!worker || $("work").hidden) return;
  cancelAnimationFrame(frame);
  frame = requestAnimationFrame(()=>render().catch(fail));
};
$("close").onclick = ()=>$("details").close();
$("details").onclose = () => { viewport.focus(); render().catch(fail); };
$("copy").onclick = ()=>copy().catch(fail);
$("issue").onclick = ()=>$("issues").hidden = !$("issues").hidden;
$("reset").onclick = reset;
$("level").onchange = $("component").onchange = ()=>query().catch(fail);
$("choose").onclick = $("open").onclick = ()=>$("file").click();
$("file").onchange = e => { open(e.target.files[0]).catch(fail); e.target.value=""; };
$("sample").onclick = ()=>open(new File([decode(assets.sample)],"sample.jsonl")).catch(fail);
window.ondragover = e => {e.preventDefault(); document.body.classList.add("drag");};
window.ondragleave = () => document.body.classList.remove("drag");
window.ondrop = e => { e.preventDefault(); window.ondragleave(); open(e.dataTransfer.files[0]).catch(fail); };
$("save").onclick = async () => {
  const current = version;
  $("save").disabled = true;
  try {
    const data = await request("export");
    if (current !== version) return;
    const link = document.createElement("a");
    link.href = URL.createObjectURL(data);
    link.download = source.name.replace(/\.[^.]+$/,"")+"-selection.jsonl";
    link.click();
    setTimeout(()=>URL.revokeObjectURL(link.href),30000);
  } catch(e) { fail(e); }
  finally {if (current===version) $("save").disabled = false;}
};

mountHistogram($("bars"),assets.wgsl).catch(error=>console.warn("Histogram uses CSS",error.message));
