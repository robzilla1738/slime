// Package the notices from the exact Cargo dependency graph used by the CLI.
import {readFileSync, readdirSync, writeFileSync} from "node:fs";
import {dirname,join} from "node:path";

const {packages,resolve,workspace_members}=JSON.parse(readFileSync(0,"utf8"));
const nodes=new Map(resolve.nodes.map(n=>[n.id,n]));
const root=packages.find(p=>p.name==="slime-cli" && workspace_members.includes(p.id));
const ids=new Set([root.id]);
for(const id of ids){
  for(const dep of nodes.get(id).deps){
    if(dep.dep_kinds.some(({kind})=>kind!=="dev")) ids.add(dep.pkg);
  }
}
const external=packages.filter(p=>ids.has(p.id) && !workspace_members.includes(p.id));
external.sort((a,b)=>a.id.localeCompare(b.id,"en"));
const platformLabel=process.argv[3] || "CLI";
const text=[`Third-party crates in the ${platformLabel} dependency graph, including build tools.`];
for(const p of external){
  const dir=dirname(p.manifest_path);
  const names=new Set(readdirSync(dir,{withFileTypes:true})
    .filter(e=>e.isFile() && /^(license|licence|notice|copyright|copying|unlicense)([._-]|$)/i.test(e.name))
    .map(e=>e.name));
  if(p.license_file) names.add(p.license_file);
  if(!p.license && !names.size) throw new Error("Missing licensing information for "+p.name);
  text.push("", "==========================================================",
    [p.name,p.version,p.license,p.repository].filter(Boolean).join("  "));
  for(const file of [...names].sort()){
    text.push("",file,"",readFileSync(join(dir,file),"utf8"));
  }
}
writeFileSync(process.argv[2],text.join("\n")+"\n");
console.log("Recorded notices for",external.length,"third-party packages");
