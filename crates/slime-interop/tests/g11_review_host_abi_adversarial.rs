//! Independent blind adversarial host ABI tests for G11 (CLAP 1.2 C shim + Web Worklet + SPSC ring).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_interop::{
    emit_clap_descriptor_header, emit_worklet_cartridge, extract_audio_contract, AbiField, AbiFunc,
    AbiParam, AbiStruct, AbiType, ClapEmitOptions, ExportModule, Passing, StructId as AbiStructId,
    TargetAbi,
};
use slime_mir::ir::{ConstValue, MirIntrinsic, Module, Operand, Terminator};
use slime_mir::types::{BlockId, FuncId, LocalId, StructId, Type};
use slime_mir::{Function, Span};

fn sp() -> Span {
    Span::new(0, 1, 2)
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slime_g11_rev_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("epoch")
            .as_nanos()
    ));
    fs::create_dir_all(&dir).expect("mkdir");
    dir
}

fn synth_fixture(rt_flag: bool, no_alloc_flag: bool) -> (ExportModule, Module) {
    let mut em = ExportModule::new("g11_rev_dsp");
    em.structs.push(AbiStruct {
        name: "State".to_owned(),
        fields: vec![AbiField { name: "phase".to_owned(), ty: AbiType::F32, doc: None }],
        doc: None,
    });
    em.structs.push(AbiStruct {
        name: "Params".to_owned(),
        fields: vec![
            AbiField { name: "gain".to_owned(), ty: AbiType::F32, doc: None },
            AbiField { name: "mode".to_owned(), ty: AbiType::U32, doc: None },
        ],
        doc: None,
    });
    em.structs.push(AbiStruct {
        name: "Cmd".to_owned(),
        fields: vec![
            AbiField { name: "kind".to_owned(), ty: AbiType::U32, doc: None },
            AbiField { name: "channel".to_owned(), ty: AbiType::U32, doc: None },
            AbiField { name: "key".to_owned(), ty: AbiType::U32, doc: None },
            AbiField { name: "velocity".to_owned(), ty: AbiType::F32, doc: None },
        ],
        doc: None,
    });
    em.functions.push(AbiFunc {
        name: "dsp_process".to_owned(),
        export_symbol: "dsp_process".to_owned(),
        params: vec![
            AbiParam { name: "state".to_owned(), ty: AbiType::Struct(AbiStructId(0)) },
            AbiParam { name: "params".to_owned(), ty: AbiType::Struct(AbiStructId(1)) },
            AbiParam { name: "sample_rate".to_owned(), ty: AbiType::F32 },
            AbiParam { name: "left".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: true } },
            AbiParam { name: "right".to_owned(), ty: AbiType::Slice { elem: Box::new(AbiType::F32), mutable: true } },
        ],
        ret: AbiType::Void,
        no_alloc: no_alloc_flag,
        doc: None,
    });
    em.functions.push(AbiFunc {
        name: "dsp_init".to_owned(),
        export_symbol: "dsp_init".to_owned(),
        params: vec![AbiParam { name: "sample_rate".to_owned(), ty: AbiType::F32 }],
        ret: AbiType::Struct(AbiStructId(0)),
        no_alloc: no_alloc_flag,
        doc: None,
    });
    em.functions.push(AbiFunc {
        name: "dsp_event".to_owned(),
        export_symbol: "dsp_event".to_owned(),
        params: vec![
            AbiParam { name: "state".to_owned(), ty: AbiType::Struct(AbiStructId(0)) },
            AbiParam { name: "cmd".to_owned(), ty: AbiType::Struct(AbiStructId(2)) },
            AbiParam { name: "sample_rate".to_owned(), ty: AbiType::F32 },
        ],
        ret: AbiType::Void,
        no_alloc: no_alloc_flag,
        doc: None,
    });

    let mut mir = Module::new("g11_rev_dsp");
    let mut f_proc = Function::new("dsp_process", Type::Unit, sp());
    f_proc.is_no_alloc = no_alloc_flag;
    f_proc.is_real_time = rt_flag;
    f_proc.param_count = 5;
    f_proc.add_local("state", Type::Ref { mutable: true, inner: Box::new(Type::Struct(StructId(0))) }, true, sp());
    f_proc.add_local("params", Type::Struct(StructId(1)), false, sp());
    f_proc.add_local("sample_rate", Type::F32, false, sp());
    f_proc.add_local("left", Type::Slice { elem: Box::new(Type::F32), mutable: true }, true, sp());
    f_proc.add_local("right", Type::Slice { elem: Box::new(Type::F32), mutable: true }, true, sp());
    let bb = f_proc.add_block();
    f_proc.block_mut(bb).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    mir.add_function(f_proc);

    let mut f_init = Function::new("dsp_init", Type::Struct(StructId(0)), sp());
    f_init.is_no_alloc = no_alloc_flag;
    f_init.is_real_time = rt_flag;
    f_init.param_count = 1;
    f_init.add_local("sample_rate", Type::F32, false, sp());
    let bb2 = f_init.add_block();
    f_init.block_mut(bb2).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    mir.add_function(f_init);

    let mut f_ev = Function::new("dsp_event", Type::Unit, sp());
    f_ev.is_no_alloc = no_alloc_flag;
    f_ev.is_real_time = rt_flag;
    f_ev.param_count = 3;
    f_ev.add_local("state", Type::Ref { mutable: true, inner: Box::new(Type::Struct(StructId(0))) }, true, sp());
    f_ev.add_local("cmd", Type::Struct(StructId(2)), false, sp());
    f_ev.add_local("sample_rate", Type::F32, false, sp());
    let bb3 = f_ev.add_block();
    f_ev.block_mut(bb3).set_term(Terminator::Return { value: Operand::Const(ConstValue::Unit), span: sp() });
    mir.add_function(f_ev);

    let _ = (BlockId(0), LocalId(0));
    (em, mir)
}

#[test]
fn blind_audio_abi_rejects_try_chan_mutex_and_accepts_pure_dsp() {
    let (em, mir_ok) = synth_fixture(false, true);
    let contract = extract_audio_contract(&em, &mir_ok, TargetAbi::NATIVE64)
        .expect("pure @no_alloc DSP passes extract_audio_contract");
    assert_eq!(contract.params.len(), 2);

    // Calling ChanTryRecv inside dsp_process must fail audio contract verification because
    // runtime/slime-rt-tasks slime_chan_recv_state locks chan->mu + pool->mu and calls free().
    let (em_bad, mut mir_bad) = synth_fixture(true, true);
    let mut try_recv = Function::new("try_recv_leaf", Type::I32, sp());
    try_recv.intrinsic = Some(MirIntrinsic::ChanTryRecv { elem_ty: Type::U64 });
    let leaf_id: FuncId = mir_bad.add_function(try_recv);
    let next = mir_bad.functions[0].add_block();
    mir_bad.functions[0].block_mut(BlockId(0)).set_term(Terminator::Call {
        callee: Operand::FuncRef(leaf_id),
        args: vec![],
        dst: None,
        next,
        span: sp(),
    });
    mir_bad.functions[0].block_mut(next).set_term(Terminator::Return {
        value: Operand::Const(ConstValue::Unit),
        span: sp(),
    });
    assert!(
        extract_audio_contract(&em_bad, &mir_bad, TargetAbi::NATIVE64).is_err(),
        "audio contract must reject mutex-locking ChanTryRecv in dsp_process"
    );
}

#[test]
fn blind_clap_c_shim_adversarial_buffers_params_state_and_hotswap() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let rt_clap = repo_root.join("runtime/slime-rt-clap");
    let dir = temp_dir("clap");

    let (em, mir) = synth_fixture(true, true);
    let contract = extract_audio_contract(&em, &mir, TargetAbi::NATIVE64).expect("contract");
    let desc_hdr = emit_clap_descriptor_header(
        &contract,
        &ClapEmitOptions {
            plugin_id: "com.slime.g11review".to_owned(),
            plugin_name: "G11Review".to_owned(),
            vendor: "Slime".to_owned(),
            version: "0.1.0".to_owned(),
            c_header_name: "g11_rev_dsp.h".to_owned(),
        },
    );
    fs::write(dir.join("slime_clap_desc.h"), desc_hdr).expect("write desc");
    fs::write(
        dir.join("g11_rev_dsp.h"),
        r#"#ifndef G11_REV_DSP_H
#define G11_REV_DSP_H
#include <stddef.h>
#include <stdint.h>
typedef struct State { float phase; } State;
typedef struct Params { float gain; uint32_t mode; } Params;
typedef struct Cmd { uint32_t kind; uint32_t channel; uint32_t key; float velocity; } Cmd;
typedef struct SlimeMutSlice_F32 { float *ptr; size_t len; } SlimeMutSlice_F32;
State dsp_init(float sample_rate);
void dsp_event(State *state, Cmd cmd, float sample_rate);
void dsp_process(State *state, Params params, float sample_rate, SlimeMutSlice_F32 left, SlimeMutSlice_F32 right);
#endif
"#,
    )
    .expect("write hdr");

    fs::write(
        dir.join("dsp_stub.c"),
        r#"#include <math.h>
#include <stdatomic.h>
#include "g11_rev_dsp.h"

_Atomic uint32_t g_event_count = 0;
_Atomic uint32_t g_emit_poison = 0;

State dsp_init(float sample_rate) {
    (void)sample_rate;
    State s = { 0.0f };
    return s;
}
void dsp_event(State *state, Cmd cmd, float sample_rate) {
    (void)sample_rate;
    atomic_fetch_add_explicit(&g_event_count, 1u, memory_order_relaxed);
    if (cmd.kind == 0u) state->phase = cmd.velocity;
}
void dsp_process(State *state, Params params, float sample_rate, SlimeMutSlice_F32 left, SlimeMutSlice_F32 right) {
    (void)sample_rate;
    uint32_t poison = atomic_load_explicit(&g_emit_poison, memory_order_relaxed);
    for (size_t i = 0; i < left.len && i < right.len; i++) {
        if (poison == 1u) {
            left.ptr[i] = (i == 0) ? NAN : ((i == 1) ? INFINITY : ((i == 2) ? -INFINITY : ((i == 3) ? 1.0e-35f : 5.0f)));
            right.ptr[i] = -7.0f;
        } else {
            left.ptr[i] = params.gain * 0.25f + state->phase * 0.1f;
            right.ptr[i] = (float)params.mode * 0.01f;
        }
    }
}
"#,
    )
    .expect("write stub");

    fs::write(
        dir.join("harness.c"),
        r#"#include <assert.h>
#include <math.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <string.h>
#include <clap/clap.h>
#include "slime_clap_hotswap.h"

extern const clap_plugin_entry_t clap_entry;
extern _Atomic uint32_t g_event_count;
extern _Atomic uint32_t g_emit_poison;

static const void *CLAP_ABI host_ext(const clap_host_t *h, const char *id) { (void)h; (void)id; return NULL; }
static void CLAP_ABI host_noop(const clap_host_t *h) { (void)h; }
static const clap_host_t g_host = {
    .clap_version = CLAP_VERSION_INIT, .name = "RevHost", .vendor = "Slime", .url = "", .version = "0.1",
    .get_extension = host_ext, .request_restart = host_noop, .request_process = host_noop, .request_callback = host_noop,
};

typedef struct EvList { const clap_event_header_t *evs[8]; uint32_t n; } EvList;
static uint32_t CLAP_ABI ev_sz(const clap_input_events_t *l) { return ((const EvList *)l->ctx)->n; }
static const clap_event_header_t *CLAP_ABI ev_get(const clap_input_events_t *l, uint32_t i) { return ((const EvList *)l->ctx)->evs[i]; }
static bool CLAP_ABI ev_push(const clap_output_events_t *l, const clap_event_header_t *h) { (void)l; (void)h; return true; }

typedef struct Mem { uint8_t buf[256]; size_t len; size_t pos; } Mem;
static int64_t CLAP_ABI m_write(const clap_ostream_t *s, const void *d, uint64_t sz) {
    Mem *m = (Mem *)s->ctx;
    if (m->len + sz > sizeof(m->buf)) return -1;
    memcpy(m->buf + m->len, d, (size_t)sz); m->len += (size_t)sz; return (int64_t)sz;
}
static int64_t CLAP_ABI m_read(const clap_istream_t *s, void *d, uint64_t sz) {
    Mem *m = (Mem *)s->ctx;
    size_t av = m->len - m->pos; if (sz > av) sz = av;
    if (!sz) return 0; memcpy(d, m->buf + m->pos, (size_t)sz); m->pos += (size_t)sz; return (int64_t)sz;
}

int main(void) {
    assert(clap_entry.init("mem"));
    const clap_plugin_factory_t *fac = (const clap_plugin_factory_t *)clap_entry.get_factory(CLAP_PLUGIN_FACTORY_ID);
    const clap_plugin_t *p = fac->create_plugin(fac, &g_host, "com.slime.g11review");
    assert(p && p->init(p));

    /* Invalid activate args. */
    assert(!p->activate(p, 0.0, 64, 128));
    assert(!p->activate(p, -48000.0, 64, 128));
    assert(!p->activate(p, NAN, 64, 128));
    assert(!p->activate(p, INFINITY, 64, 128));
    assert(!p->activate(p, 48000.0, 64, 0));
    assert(!p->activate(p, 48000.0, 256, 128));

    /* process before activate/start must fail. */
    float l[128] = {0}, r[128] = {0};
    float *ptrs[2] = { l, r };
    clap_audio_buffer_t out = { .data32 = ptrs, .channel_count = 2 };
    EvList empty = { .n = 0 };
    clap_input_events_t in_empty = { .ctx = &empty, .size = ev_sz, .get = ev_get };
    clap_output_events_t out_ev = { .try_push = ev_push };
    clap_process_t pr = { .frames_count = 64, .audio_outputs = &out, .audio_outputs_count = 1, .in_events = &in_empty, .out_events = &out_ev };
    assert(p->process(p, &pr) == CLAP_PROCESS_ERROR);

    assert(p->activate(p, 48000.0, 64, 128));
    assert(p->process(p, &pr) == CLAP_PROCESS_ERROR);
    assert(p->start_processing(p));

    /* frames < min_frames and > max_frames rejected. */
    pr.frames_count = 32; assert(p->process(p, &pr) == CLAP_PROCESS_ERROR);
    pr.frames_count = 256; assert(p->process(p, &pr) == CLAP_PROCESS_ERROR);

    /* Output sanitization: NaN, +Inf, -Inf, subnormal, out-of-range clamped to finite [-1, 1]. */
    atomic_store(&g_emit_poison, 1u);
    pr.frames_count = 64;
    assert(p->process(p, &pr) == CLAP_PROCESS_CONTINUE);
    for (int i = 0; i < 64; i++) {
        assert(isfinite(l[i]) && fabsf(l[i]) <= 1.0f && (l[i] == 0.0f || fabsf(l[i]) >= 1.0e-20f));
        assert(isfinite(r[i]) && fabsf(r[i]) <= 1.0f);
    }
    assert(l[0] == 0.0f && l[1] == 0.0f && l[2] == 0.0f && l[3] == 0.0f && l[4] == 1.0f && r[0] == -1.0f);
    atomic_store(&g_emit_poison, 0u);

    int bad_calls = 0;
    /* audio_inputs_count > 0 with NULL audio_inputs must return CLAP_PROCESS_ERROR. */
    clap_process_t bad_in = pr;
    bad_in.audio_inputs_count = 1;
    bad_in.audio_inputs = NULL;
    if (p->process(p, &bad_in) != CLAP_PROCESS_ERROR) {
        fprintf(stderr, "DEFECT: audio_inputs_count=1 with NULL audio_inputs was accepted\n");
        bad_calls++;
    }

    /* Zero-frame event-only call must deliver CLAP_EVENT_NOTE_ON instead of dropping it. */
    uint32_t before = atomic_load(&g_event_count);
    clap_event_note_t ne; memset(&ne, 0, sizeof(ne));
    ne.header.size = sizeof(ne); ne.header.space_id = CLAP_CORE_EVENT_SPACE_ID; ne.header.type = CLAP_EVENT_NOTE_ON;
    ne.key = 60; ne.channel = 0; ne.velocity = 0.75;
    EvList one = { .evs = { &ne.header }, .n = 1 };
    clap_input_events_t in_one = { .ctx = &one, .size = ev_sz, .get = ev_get };
    clap_process_t zf = { .frames_count = 0, .audio_outputs = NULL, .audio_outputs_count = 0, .in_events = &in_one, .out_events = &out_ev };
    assert(p->process(p, &zf) == CLAP_PROCESS_CONTINUE);
    if (atomic_load(&g_event_count) != before + 1u) {
        fprintf(stderr, "DEFECT: frames_count=0 dropped CLAP_EVENT_NOTE_ON (events %u -> %u)\n", before, atomic_load(&g_event_count));
        bad_calls++;
    }

    /* Corrupt state.load must return false and preserve parameter value. */
    const clap_plugin_params_t *pe = (const clap_plugin_params_t *)p->get_extension(p, CLAP_EXT_PARAMS);
    const clap_plugin_state_t *se = (const clap_plugin_state_t *)p->get_extension(p, CLAP_EXT_STATE);
    Mem m = {0};
    clap_ostream_t os = { .ctx = &m, .write = m_write };
    assert(se->save(p, &os));
    m.buf[0] ^= 0xFF;
    clap_istream_t is = { .ctx = &m, .read = m_read };
    assert(!se->load(p, &is));
    double v = -1.0;
    assert(pe->get_value(p, 0u, &v) && v >= 0.0 && v <= 1.0);

    p->stop_processing(p);
    p->deactivate(p);
    p->destroy(p);
    clap_entry.deinit();
    if (bad_calls > 0) return 1;
    printf("CLAP_ADVERSARIAL_OK\n");
    return 0;
}
"#,
    )
    .expect("write harness");

    let bin = dir.join(if cfg!(windows) { "harness.exe" } else { "harness" });
    let mut cc = Command::new("clang");
    cc.args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-pthread"])
        .arg(format!("-I{}", dir.display()))
        .arg(format!("-I{}", rt_clap.display()))
        .arg(format!("-I{}", rt_clap.join("include").display()))
        .arg(rt_clap.join("slime_clap_shim.c"))
        .arg(dir.join("dsp_stub.c"))
        .arg(dir.join("harness.c"));
    if !cfg!(windows) {
        cc.arg("-lm");
    }
    let compile = cc.arg("-o").arg(&bin).output().expect("clang invocation");
    assert!(
        compile.status.success(),
        "clang failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );
    let run = Command::new(&bin).output().expect("run harness");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "CLAP adversarial harness failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}

#[test]
fn blind_worklet_and_spsc_ring_adversarial() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let ring_src = repo_root.join("runtime/slime-rt-web/slime_worklet.mjs");
    let dir = temp_dir("worklet");

    let (em, mir) = synth_fixture(true, true);
    let contract = extract_audio_contract(&em, &mir, TargetAbi::WASM32).expect("wasm contract");
    let files = emit_worklet_cartridge(&em, &contract, |_, _| Passing::Value).expect("worklet emit");
    fs::write(dir.join("proc.mjs"), &files.processor_mjs).expect("write proc.mjs");
    fs::copy(&ring_src, dir.join("slime_worklet.mjs")).expect("copy slime_worklet.mjs");

    fs::write(
        dir.join("test_ring.mjs"),
        r#"import assert from "node:assert/strict";
import { SlimeSpscRing } from "./slime_worklet.mjs";
import { SlimeG11RevDspProcessor } from "./proc.mjs";

// 1. Minimal valid WASM module exporting memory + no-op dsp_process/dsp_init/dsp_event.
// (module
//   (memory (export "memory") 1)
//   (global (export "__slime_heap_base") i32 (i32.const 1024))
//   (func (export "dsp_init") (param f32) (result f32) (f32.const 0))
//   (func (export "dsp_event") (param i32 i32 i32 i32 f32 f32))
//   (func (export "dsp_process") (param i32 f32 i32 f32 i32 i32 i32 i32)))
const wasmBytes = new Uint8Array([
  0x00,0x61,0x73,0x6d,0x01,0x00,0x00,0x00,0x01,0x1a,0x03,0x60,0x01,0x7d,0x01,0x7d,0x60,0x06,0x7f,0x7f,0x7f,0x7f,0x7d,0x7d,0x00,0x60,0x08,0x7f,0x7d,0x7f,0x7d,0x7f,0x7f,0x7f,0x7f,0x00,0x03,0x04,0x03,0x00,0x01,0x02,0x05,0x03,0x01,0x00,0x01,0x06,0x07,0x01,0x7f,0x00,0x41,0x80,0x08,0x0b,0x07,0x43,0x05,0x06,0x6d,0x65,0x6d,0x6f,0x72,0x79,0x02,0x00,0x11,0x5f,0x5f,0x73,0x6c,0x69,0x6d,0x65,0x5f,0x68,0x65,0x61,0x70,0x5f,0x62,0x61,0x73,0x65,0x03,0x00,0x08,0x64,0x73,0x70,0x5f,0x69,0x6e,0x69,0x74,0x00,0x00,0x09,0x64,0x73,0x70,0x5f,0x65,0x76,0x65,0x6e,0x74,0x00,0x01,0x0b,0x64,0x73,0x70,0x5f,0x70,0x72,0x6f,0x63,0x65,0x73,0x73,0x00,0x02,0x0a,0x0f,0x03,0x07,0x00,0x43,0x00,0x00,0x00,0x00,0x0b,0x02,0x00,0x0b,0x02,0x00,0x0b
]);

// Verify our test wasm module itself is valid before running assertions.
const testMod = new WebAssembly.Module(wasmBytes);
assert(testMod instanceof WebAssembly.Module);

const failures = [];
function check(name, fn) {
  try { fn(); } catch (e) { failures.push(`${name}: ${e.message}`); }
}

// 2. Explicit negative sampleRate / maxBlockFrames must throw RangeError, not silently default.
check("negative sampleRate", () => {
  assert.throws(
    () => new SlimeG11RevDspProcessor({ processorOptions: { wasmModule: testMod, sampleRate: -48000 } }),
    RangeError,
    "negative sampleRate must throw RangeError instead of silently defaulting to 48000"
  );
});
check("zero sampleRate", () => {
  assert.throws(
    () => new SlimeG11RevDspProcessor({ processorOptions: { wasmModule: testMod, sampleRate: 0 } }),
    RangeError,
    "zero sampleRate must throw RangeError instead of silently defaulting to 48000"
  );
});
check("NaN sampleRate", () => {
  assert.throws(
    () => new SlimeG11RevDspProcessor({ processorOptions: { wasmModule: testMod, sampleRate: NaN } }),
    RangeError,
    "NaN sampleRate must throw RangeError instead of silently defaulting to 48000"
  );
});
check("negative maxBlockFrames", () => {
  assert.throws(
    () => new SlimeG11RevDspProcessor({ processorOptions: { wasmModule: testMod, maxBlockFrames: -16 } }),
    RangeError,
    "negative maxBlockFrames must throw RangeError instead of silently defaulting to 256"
  );
});
check("NaN maxBlockFrames", () => {
  assert.throws(
    () => new SlimeG11RevDspProcessor({ processorOptions: { wasmModule: testMod, maxBlockFrames: NaN } }),
    RangeError,
    "NaN maxBlockFrames must throw RangeError instead of silently defaulting to 256"
  );
});

// 3. Re-attaching SlimeSpscRing({ buffer }) must honor header capacity/stride, not default 256/16.
check("SlimeSpscRing attach reads header", () => {
  const prod = new SlimeSpscRing({ capacity: 64, strideBytes: 32 });
  const cons = new SlimeSpscRing({ buffer: prod.buffer });
  assert.equal(cons.capacity, 64, "consumer must read capacity from SAB header");
  assert.equal(cons.strideBytes, 32, "consumer must read strideBytes from SAB header");
});

// 4. Overflow saturation counts dropped commands accurately.
const small = new SlimeSpscRing({ capacity: 8, strideBytes: 16 });
check("overflow saturation", () => {
  let ok = 0;
  for (let i = 0; i < 15; i++) if (small.noteOn(0, 60 + (i % 12), 0.5)) ok++;
  assert.equal(ok, 8);
  assert.equal(small.dropped, 7);
});

// 5. Worklet rejects aliased/mismatched/oversized output buffers and latches fault.
check("aliased buffers fault", () => {
  const proc = new SlimeG11RevDspProcessor({ processorOptions: { wasmModule: testMod, ringBuffer: small.buffer, maxBlockFrames: 128, sampleRate: 48000 } });
  const buf = new Float32Array(128);
  assert.equal(proc.process([], [[buf, buf]], {}), false);
  assert.equal(proc._faultCode, 10);
});

if (failures.length > 0) {
  console.error("DEFECTS:\n" + failures.join("\n"));
  process.exit(1);
}
console.log("WORKLET_ADVERSARIAL_OK");
"#,
    )
    .expect("write test_ring.mjs");

    let run = Command::new("node")
        .arg(dir.join("test_ring.mjs"))
        .output()
        .expect("node invocation");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        run.status.success(),
        "worklet adversarial test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr)
    );
}
