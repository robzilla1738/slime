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
        .args(["--target", "web", "--release", "--emit-llvm", "--out"])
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
        assert.equal(WebAssembly.Module.customSections(module, 'slime.musl.license').length,0);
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
        const words = {offset:-2147483648,length:4294967295};
        assert.deepEqual(m.echo_words(words),words);
        assert.equal(m.increment_word(4294967294),4294967295);
        assert.throws(()=>m.increment_word(4294967295),WebAssembly.RuntimeError);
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
fn web_host_and_table_storage_share_a_checked_allocator() {
    check_web(
        "crates/slime-cli/tests/fixtures/heap.slime",
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        import {loadHeap, SlimeTrapError, SLIME_TRAP} from './heap.mjs';
        const bytes = fs.readFileSync('heap.wasm');
        const m = await loadHeap(bytes);
        const mem = m.memory, alloc = m.exports.__slime_bump_alloc;
        const marker = mem.alloc(64, 64);
        assert.equal(marker % 64, 0);
        mem.u8.fill(0xa5, marker, marker+64);
        const boxes = [];
        const ones = new Uint32Array(60000).fill(1);
        for (let i=0; i<4; i++) {
            const box = m.fresh();
            m.fill(box,20000);
            boxes.push(box);
            assert.equal(m.total(ones),60000);
        }
        assert.ok(mem.u8.subarray(marker,marker+64).every(x => x===0xa5));
        assert.equal(new Set(boxes.map(b=>b.id)).size,4);
        for (const box of boxes) assert.equal(m.count(box),20000);
        const other = await loadHeap(bytes);
        assert.throws(()=>other.count(boxes[0]), TypeError);
        assert.throws(()=>m.fill({id:boxes[0].id},1), TypeError);
        const id = boxes[0].id;
        boxes[0].dispose();
        boxes[0].dispose();
        const again = m.fresh();
        assert.equal(again.id,id);
        assert.equal(m.count(again),0);
        assert.throws(()=>m.fill(boxes[0],1),TypeError);
        assert.throws(()=>mem.reset(),SlimeTrapError);
        assert.throws(()=>mem.slabFree(marker,64,64),SlimeTrapError);
        const end = alloc(1,1) >>> 0;
        for (const [n,a,code] of [[4,0,SLIME_TRAP.ALIGNMENT],[4,3,SLIME_TRAP.ALIGNMENT],[-1,1,SLIME_TRAP.OOM]]) {
            assert.throws(()=>alloc(n,a),WebAssembly.RuntimeError);
            assert.equal(mem.view.getUint32(m.exports.__slime_trap_code.value,true),code);
        }
        assert.throws(()=>mem.alloc(2**32),SlimeTrapError);
        assert.throws(()=>mem.alloc(1,2**32),SlimeTrapError);
        assert.equal(alloc(1,1) >>> 0,end+1);
    "#,
    );
}

#[test]
fn web_inline_arrays_and_mvp_memory_operations() {
    check_web(
        "crates/slime-cli/tests/fixtures/inline.slime",
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        import {execFileSync} from 'node:child_process';
        import {loadInline,SlimeTrapError,SLIME_TRAP} from './inline.mjs';
        const m = await loadInline(fs.readFileSync('inline.wasm'));
        const p = {a:[1,2,3,4],n:9};
        assert.equal(m.read(p),11);
        assert.deepEqual(m.echo(p),p);
        assert.throws(()=>m.read({a:[1,2],n:9}),RangeError);
        assert.throws(()=>m.zeroed(400),err=>err instanceof SlimeTrapError &&
            err.code === SLIME_TRAP.BOUNDS && err.loc==='zeroed' &&
            err.message.includes('BOUNDS') && err.message.includes('zeroed'));
        assert.equal(m.zeroed(7),4);
        // Force a target where LLVM must lower memset without memory.fill.
        execFileSync('clang',['--target=wasm32-unknown-unknown','-mcpu=mvp','-Oz','-nostdlib',
            '-Wl,--no-entry','-Wl,--export=zeroed','-x','ir','inline.ll','-o','mvp.wasm']);
        const {instance,module} = await WebAssembly.instantiate(fs.readFileSync('mvp.wasm'));
        assert.deepEqual(WebAssembly.Module.imports(module),[]);
        for (const i of [399,7,0]) assert.equal(instance.exports.zeroed(i),i===7?4:2);
    "#,
    );
}

#[test]
fn web_strings_preserve_utf8_bytes_and_empty_results() {
    check_web(
        "crates/slime-cli/tests/fixtures/views.slime",
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        import {loadViews} from './views.mjs';
        const m = await loadViews(fs.readFileSync('views.wasm'));
        assert.equal(m.greeting(),'héllo');
        assert.equal(m.empty(),'');
        assert.equal(m.classify(m.greeting()),1);
        assert.equal(m.classify(''),2);
        assert.equal(m.classify('hallo!'),3);
        assert.equal(m.is_greeting('héllo'),true);
        const s = "hél🍵lo";
        const bytes = new TextEncoder().encode(s);
        for (let i=0; i<bytes.length; i++) assert.equal(m.byte_at(s,i),bytes[i]);
        assert.equal(m.byte_at("a".repeat(70000)+"b",70000),98);
        assert.equal(m.greeting(),'héllo');
    "#,
    );
}

#[test]
fn lock_with_releases_between_calls_and_rejects_reentry() {
    check_web(
        "crates/slime-cli/tests/fixtures/lock_reentry.slime",
        true,
        r#"
        import fs from 'node:fs';
        import assert from 'node:assert/strict';
        const {instance} = await WebAssembly.instantiate(fs.readFileSync('lock_reentry.wasm'));
        const api = instance.exports;
        assert.equal(api.sequential(), 42n);
        assert.throws(() => api.main(), WebAssembly.RuntimeError);
        assert.equal(new DataView(api.memory.buffer).getUint32(api.__slime_trap_code.value, true), 5);
    "#,
    );
}
