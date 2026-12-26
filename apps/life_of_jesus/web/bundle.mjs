import {readFileSync, writeFileSync} from 'node:fs'
import {gzipSync} from 'node:zlib'

const asset = (name, format = 'utf8') => readFileSync(new URL(name, import.meta.url), format)
const wasm = name => asset('../../../target/life-web/'+name+'.wasm', 'base64')
const payload = {GLOBE:wasm('globe'), STORY:wasm('story'), WORKER:asset('worker.js')}
const imports = Object.entries(payload).map(([k,v]) => 'const '+k+'='+JSON.stringify(v)+'\n').join('')
const page = asset('page.html').replace('/*APP*/', () => imports+asset('host.js'))
const out = new URL('../../../dist/life-of-jesus/index.html', import.meta.url)
writeFileSync(out, page)
console.log(out.pathname, Buffer.byteLength(page), 'bytes,', gzipSync(page).length, 'gzipped')
