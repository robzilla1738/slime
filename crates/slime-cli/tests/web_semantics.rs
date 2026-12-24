//! Verify the Slime compiler and shipped JS bindings together, without a C stand-in.
use std::{fs, path::Path, process::Command};

fn check_web(source: &str, library: bool, test: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = std::env::temp_dir().join(format!(
        "slime-web-{}-{}",
        std::process::id(),
        source.replace('/', "-")
    ));
    fs::create_dir(&dir).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_slime"))
        .current_dir(&root)
        .args(["build", source])
        .args(library.then_some("--lib"))
        .args(["--target", "web", "--release", "--out"])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    fs::copy(
        root.join("runtime/slime-rt-web/slime_host.mjs"),
        dir.join("slime_host.mjs"),
    )
    .unwrap();
    let result = Command::new("node")
        .current_dir(&dir)
        .args(["--input-type=module", "-e", test])
        .output()
        .unwrap();
    fs::remove_dir_all(&dir).unwrap();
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
