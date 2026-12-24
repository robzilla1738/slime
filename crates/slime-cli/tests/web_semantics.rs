//! Verify the Slime compiler and shipped JS bindings together, without a C stand-in.
use std::{fs, path::Path, process::Command};

fn check_web(source: &str, library: bool, test: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::temp_dir().join(format!(
        "slime-web-{}-{}",
        std::process::id(),
        source.replace('/', "-")
    ));
    fs::create_dir(&dir).expect("create web test directory");
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&root)
        .args(["build", source])
        .args(library.then_some("--lib"))
        .args(["--target", "web", "--release", "--out"])
        .arg(&dir)
        .output()
        .expect("run Slime compiler");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result = Command::new("node")
        .current_dir(&dir)
        .args(["--input-type=module", "-e", test])
        .output()
        .expect("run Node.js");
    fs::remove_dir_all(&dir).expect("clean up web test directory");
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn free_pow_observes_both_operands() {
    check_web(
        "apps/slime_synth/main.slime",
        false,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        const {instance} = await WebAssembly.instantiate(fs.readFileSync('main.wasm'));
        for (let note=0; note<=127; note+=0.25) {
            const actual = instance.exports.synth_midi_to_hz(note);
            const expected = 440 * 2 ** ((note-69)/12);
            assert.ok(Math.abs(actual/expected - 1) < 5e-7, JSON.stringify({note,actual,expected}));
        }
    "#,
    );
}

#[test]
fn generated_physics_wrapper_round_trips() {
    check_web(
        "apps/slime_physics_widget/lib.slime",
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        import {loadLib, WidgetError} from './lib.mjs';
        const m = await loadLib(fs.readFileSync('lib.wasm'));
        const p={x:5,y:-2}, v={x:1,y:2};
        const a=m.create_body(p,v,2,3);
        assert.deepEqual(a,{ok:true,value:{pos:p,vel:v,inv_mass:0.5,radius:3,acc:{x:0,y:0}}});
        assert.deepEqual(m.create_body(p,v,2,0),{ok:false,error:WidgetError.InvalidRadius});
        const bodies=[a.value,m.create_body({x:15,y:-2},v,2,3).value];
        const bounds={min:{x:-100,y:-100},max:{x:100,y:100},restitution:1};
        const spring=m.create_spring(0,1,5,2,0,2);
        assert.equal(spring.ok,true);
        assert.equal(spring.value.stiffness,2);
        assert.deepEqual(m.step_widget(bodies,[],bounds,0,0),{ok:false,error:WidgetError.InvalidDt});
        assert.deepEqual(m.step_widget([],[],bounds,0,0.01),{ok:true,value:undefined});
        assert.equal(m.step_widget(bodies,[spring.value],bounds,0,0.01).ok,true);
        assert.ok(bodies[0].pos.x>5 && bodies[0].vel.x>1 && bodies[1].vel.x<1);
        assert.ok(m.compute_metrics(bodies).kinetic_energy>0);
        m.clear_forces(bodies);
        assert.deepEqual(bodies[0].acc,{x:0,y:0});
    "#,
    );
}

#[test]
fn wasm_pow_special_cases_and_widths() {
    check_web(
        "crates/slime-cli/tests/fixtures/power.slime",
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        const {instance,module} = await WebAssembly.instantiate(fs.readFileSync('power.wasm'));
        assert.equal(WebAssembly.Module.imports(module).length,0);
        assert.equal(WebAssembly.Module.customSections(module, 'slime.musl.license').length,1);
        const {power32,power64,method64} = instance.exports;
        for (const f of [power32,power64,method64]) {
            for (const [x,y,want] of [[-2,3,-8],[-2,2,4],[-2,0.5,NaN],[NaN,0,1],
                [-0,-3,-Infinity],[-0,3,-0],[0,0,1],[Infinity,-2,0],
                [2,-2000,0],[-2,-2001,-0],[2,2000,Infinity],[-2,2001,-Infinity],
                [25,0.5,5],[0.25,-0.5,2]]) {
                assert.equal(f(x,y),want, JSON.stringify({x,y}));
            }
        }
        for (let i=1;i<300;i++) {
            const x=i/256, y=(i-150)/16;
            const want=x**y;
            assert.ok(Math.abs(power32(x,y)/want-1)<2e-7);
            assert.ok(Math.abs(power64(x,y)/want-1)<5e-16);
            assert.equal(power64(x,y),method64(x,y));
        }
    "#,
    );
}

#[test]
fn generated_records_and_tagged_values_preserve_layout() {
    check_web(
        "crates/slime-cli/tests/fixtures/records.slime",
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        import {loadRecords} from './records.mjs';
        const m = await loadRecords(fs.readFileSync('records.wasm'));
        const item = {a:255,b:-1.25,c:65535};
        assert.deepEqual(m.echo_one({number:4294967295}),{number:4294967295});
        assert.deepEqual(m.echo_mixed(item),item);
        m.revise(item);
        assert.deepEqual(item,{a:255,b:-0.75,c:65535});
        const data = new Uint8Array([7,192,1,9]);
        m.swap(data.subarray(1,3));
        assert.deepEqual([...data],[7,1,192,9]);
        m.swap([]);
        const large = new Uint8Array(100000);
        large[0]=33;
        m.swap(large);
        assert.equal(large[1],33);
        for (const value of [53,null,0,4294967295,null]) {
            assert.equal(m.echo_opt(value),value);
        }
        for (const value of [{ok:true,value:32768},{ok:false,error:42}]) {
            assert.deepEqual(m.echo_result(value),value);
        }
    "#,
    );
}

#[test]
fn math_builtins_use_their_operands_in_freestanding_wasm() {
    check_web(
        "crates/slime-cli/tests/fixtures/functions.slime",
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        const {instance,module} = await WebAssembly.instantiate(fs.readFileSync('functions.wasm'));
        const e = instance.exports;
        assert.deepEqual(WebAssembly.Module.imports(module),[]);
        for (const bits of [32,64]) {
            for (const form of ['free','method']) {
                const unsigned = e[form+'_abs_u'+bits], signed = e[form+'_abs_i'+bits];
                const values = bits===32 ? [0,1,2147483647] : [0n,1n,9223372036854775807n];
                for (const x of values) {
                    assert.equal(unsigned(x),x);
                    assert.equal(signed(-x),x);
                }
                // Raw wasm i32/i64 returns expose the high bit as a sign bit in JS.
                const min = bits===32 ? -2147483648 : -9223372036854775808n;
                assert.equal(unsigned(min),min);
                assert.equal(unsigned(bits===32 ? -1 : -1n),bits===32 ? -1 : -1n);
                assert.throws(()=>signed(min),WebAssembly.RuntimeError);
            }
            const cast = bits===32 ? Math.fround : Number;
            const eps = bits===32 ? 2**-23 : Number.EPSILON;
            const probe = (op, ...args) => {
                const xs = args.map(cast);
                const want = op==='round' && xs[0]<0 ? -Math.round(-xs[0]) : cast(Math[op](...xs));
                const actual = e['run_'+op+bits](...xs);
                const label = op+bits+'('+xs+') wanted '+want+' got '+actual;
                if (['floor','ceil','round','abs','sqrt'].includes(op) || !Number.isFinite(want) || want===0) assert.equal(actual,want,label);
                else assert.ok(Math.abs(actual-want)<=Math.max(3*eps*Math.abs(want),bits===32?2**-149:Number.MIN_VALUE),label);
                if (xs.length===1) assert.equal(e['method_'+op+bits](...xs),actual,label);
            };
            const edges=[0,-0,1,-1,2,-2,Infinity,-Infinity,NaN,1e-40,Number.MIN_VALUE,1e30,1e300];
            for (const x of edges) for (const y of edges) probe('atan2',y,x);
            for (const x of [...edges,-1.5,0.5,-0.5,0.49999999999999994,-100,-745,710,Math.PI/2,Math.PI,1e6,-1e15,...Array.from({length:501},(_,i)=>(i-250)/17)]) {
                for (const op of ['exp','log','tan','sqrt','abs','ceil','floor','round','sin','cos']) probe(op,x);
            }
            for (const [x,y] of [[0.5,1],[-0.5,-1],[1.4,1],[-1.4,-1],[3.5,4],[-3.5,-4]]) {
                assert.equal(e['rounded'+bits](x),y);
            }
            for (const x of [Infinity,NaN,2**31]) {
                assert.throws(()=>e['rounded'+bits](x), WebAssembly.RuntimeError);
            }
            const step=e['run_step'+bits], smooth=e['run_smoothstep'+bits];
            assert.equal(step(2,1),0);
            assert.equal(step(2,2),1);
            assert.equal(step(2,3),1);
            for (const [x,y] of [[-5,0],[0,0],[1,0.15625],[2,0.5],[3,0.84375],[4,1],[6,1]]) {
                assert.equal(smooth(0,4,x),y);
                assert.equal(smooth(4,0,x),1-y);
                assert.equal(smooth(2,2,x),step(2,x));
            }
        }
    "#,
    );
}

#[test]
fn a_writable_slice_can_be_lent_to_a_reader_and_big_structs_start_at_zero() {
    let file = std::env::temp_dir().join(format!("slime-lend-{}.slime", std::process::id()));
    fs::write(
        &file,
        r#"
@copy struct Big { v: [f32; 200], n: u32 }
@no_alloc
fn new_big() -> Big { Big { v: [0.0; 200], n: 3u32 } }
@no_alloc
fn total(s: [f32]) -> f32 {
    let mut t = 0.0
    for i in 0usize..s.len() { t += s[i] }
    t
}
@no_alloc
fn fill(mut s: [f32], v: f32) -> f32 {
    for i in 0usize..s.len() { s[i] = v }
    total(s)
}
@no_alloc @export("lend")
pub fn lend(v: f32) -> f32 {
    let mut b = new_big()
    let before = total(b.v)
    before * 1000.0 + fill(mut b.v, v) + b.n.to_f32()
}
"#,
    )
    .expect("write test source");
    check_web(
        file.to_str().expect("a UTF-8 path"),
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        const wasm = fs.readdirSync('.').find(f => f.endsWith('.wasm'));
        const module = await WebAssembly.compile(fs.readFileSync(wasm));
        assert.deepEqual(WebAssembly.Module.imports(module), []);
        const {exports} = await WebAssembly.instantiate(module);
        assert.equal(exports.lend(0.5), 103);
    "#,
    );
    fs::remove_file(&file).expect("clean up test source");
}

#[test]
fn text_keeps_its_characters() {
    let file = std::env::temp_dir().join(format!("slime-text-{}.slime", std::process::id()));
    fs::write(
        &file,
        r#"
@no_alloc
fn put(mut out: [u32], at: u32, s: str) -> u32 {
    let n = s.len().to_u32()
    for i in 0u32..n { out[at + i] = s[i] }
    at + n
}
@no_alloc @export("say")
pub fn say(mut out: [u32], k: u32) -> u32 {
    let held = "kept"
    let n = match k { 0u32 => put(mut out, 0u32, "Traffic"), 1u32 => put(mut out, 0u32, "café — “3 am”"), _ => put(mut out, 0u32, "") }
    put(mut out, n, held)
}
"#,
    )
    .expect("write test source");
    check_web(
        file.to_str().expect("a UTF-8 path"),
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        const wasm = fs.readdirSync('.').find(f => f.endsWith('.wasm'));
        const {instance:{exports}} = await WebAssembly.instantiate(fs.readFileSync(wasm));
        exports.memory.grow(1);
        const at = exports.memory.buffer.byteLength - 4096, words = new Uint32Array(exports.memory.buffer, at, 1000);
        words[0] = at + 16; words[1] = 200;
        const say = k => { const n = exports.say(at, k); return String.fromCodePoint(...words.subarray(4, 4 + n)); };
        assert.equal(say(0), 'Traffickept');
        assert.equal(say(1), 'café — “3 am”kept');
        assert.equal(say(2), 'kept');
    "#,
    );
    fs::remove_file(&file).expect("clean up test source");
}
