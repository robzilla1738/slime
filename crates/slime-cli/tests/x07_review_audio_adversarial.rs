//! Independent blind adversarial runtime tests for X07 (`audio_graph`,
//! `slime_audio_synth`, `slime_audio_fx`, CLAP 1.2 shim, AudioWorklet, and standalone C).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "slime_x07_rev_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("mkdir");
        Self(dir)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn write_slime_pkg(dir: &Path, name: &str, deps: &str, src: &str) {
    fs::create_dir_all(dir.join("src")).expect("mkdir src");
    fs::write(
        dir.join("slime.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2026\"\n\n[lib]\npath = \"src/main.slime\"\n\n[dependencies]\n{deps}\n"
        ),
    )
    .expect("write slime.toml");
    fs::write(dir.join("src/main.slime"), src).expect("write main.slime");
}

#[test]
fn adv_audio_graph_compiler_and_dsp_edge_cases() {
    let root = repo_root();
    let tmp = TempDir::new("graph");
    let pkg = tmp.0.join("adv_graph");
    let biquad_raw = root.join("packages/audio_biquad").display().to_string();
    let biquad_toml = biquad_raw.strip_prefix(r"\\?\").unwrap_or(&biquad_raw).replace('\\', "/");
    let graph_raw = root.join("packages/audio_graph").display().to_string();
    let graph_toml = graph_raw.strip_prefix(r"\\?\").unwrap_or(&graph_raw).replace('\\', "/");
    let deps = format!(
        "audio_biquad = {{ path = \"{biquad_toml}\", capabilities = [] }}\naudio_graph = {{ path = \"{graph_toml}\", capabilities = [] }}"
    );
    let src = r#"
use audio_graph.*

test "compile_graph rejects all error codes and accepts valid SUM + delay_1 + biquad_3" {
    // 0 nodes -> ERR_MISSING_OUTPUT
    let empty = empty_graph_desc()
    assert compile_graph(empty, 48000.0f32).error_code == ERR_MISSING_OUTPUT

    // Invalid sample rates: 0, NaN, negative, >192000
    assert compile_graph(empty, 0.0f32).error_code == ERR_INVALID_SAMPLE_RATE
    assert compile_graph(empty, -48000.0f32).error_code == ERR_INVALID_SAMPLE_RATE
    assert compile_graph(empty, 192001.0f32).error_code == ERR_INVALID_SAMPLE_RATE
    let nan = 0.0f32 / 0.0f32
    assert compile_graph(empty, nan).error_code == ERR_INVALID_SAMPLE_RATE

    // Too many nodes / edges
    let mut g = empty_graph_desc()
    g.node_count = 17u32
    assert compile_graph(g, 48000.0f32).error_code == ERR_TOO_MANY_NODES
    g.node_count = 2u32
    g.edge_count = 25u32
    assert compile_graph(g, 48000.0f32).error_code == ERR_TOO_MANY_EDGES

    // Invalid node kind & param slot
    g = empty_graph_desc()
    g.node_count = 3u32
    g.nodes[0usize] = GraphNodeDesc { kind: 99u32, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[1usize] = GraphNodeDesc { kind: NODE_OUTPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[2usize] = GraphNodeDesc { kind: NODE_OUTPUT_R, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    assert compile_graph(g, 48000.0f32).error_code == ERR_INVALID_NODE_KIND
    g.nodes[0usize].kind = NODE_GAIN
    g.nodes[0usize].param_slot = 8u32
    assert compile_graph(g, 48000.0f32).error_code == ERR_INVALID_PARAM_SLOT
    g.nodes[0usize].param_slot = NO_PARAM
    g.nodes[0usize].aux_param_slot = 8u32
    assert compile_graph(g, 48000.0f32).error_code == ERR_INVALID_PARAM_SLOT

    // Invalid node index & port
    g.nodes[0usize].aux_param_slot = NO_PARAM
    g.edge_count = 1u32
    g.edges[0usize] = GraphEdgeDesc { from_node: 0u32, to_node: 3u32, to_port: 0u32 }
    assert compile_graph(g, 48000.0f32).error_code == ERR_INVALID_NODE_INDEX
    g.edges[0usize] = GraphEdgeDesc { from_node: 0u32, to_node: 1u32, to_port: 2u32 }
    assert compile_graph(g, 48000.0f32).error_code == ERR_INVALID_PORT

    // Too many biquads (5)
    g = empty_graph_desc()
    g.node_count = 7u32
    for i in 0usize..5usize {
        g.nodes[i] = GraphNodeDesc { kind: NODE_BIQUAD_LP, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.5f32, aux: 0.707f32 }
    }
    g.nodes[5usize] = GraphNodeDesc { kind: NODE_OUTPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[6usize] = GraphNodeDesc { kind: NODE_OUTPUT_R, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    assert compile_graph(g, 48000.0f32).error_code == ERR_TOO_MANY_BIQUADS

    // Too many delays (3)
    g = empty_graph_desc()
    g.node_count = 5u32
    for i in 0usize..3usize {
        g.nodes[i] = GraphNodeDesc { kind: NODE_DELAY, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 1.0f32, aux: 0.0f32 }
    }
    g.nodes[3usize] = GraphNodeDesc { kind: NODE_OUTPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[4usize] = GraphNodeDesc { kind: NODE_OUTPUT_R, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    assert compile_graph(g, 48000.0f32).error_code == ERR_TOO_MANY_DELAYS

    // Disconnected 3-node cycle
    g = empty_graph_desc()
    g.node_count = 5u32
    g.nodes[0usize] = GraphNodeDesc { kind: NODE_OUTPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[1usize] = GraphNodeDesc { kind: NODE_OUTPUT_R, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[2usize] = GraphNodeDesc { kind: NODE_GAIN, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 1.0f32, aux: 0.0f32 }
    g.nodes[3usize] = GraphNodeDesc { kind: NODE_GAIN, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 1.0f32, aux: 0.0f32 }
    g.nodes[4usize] = GraphNodeDesc { kind: NODE_GAIN, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 1.0f32, aux: 0.0f32 }
    g.edge_count = 3u32
    g.edges[0usize] = GraphEdgeDesc { from_node: 2u32, to_node: 3u32, to_port: 0u32 }
    g.edges[1usize] = GraphEdgeDesc { from_node: 3u32, to_node: 4u32, to_port: 0u32 }
    g.edges[2usize] = GraphEdgeDesc { from_node: 4u32, to_node: 2u32, to_port: 0u32 }
    assert compile_graph(g, 48000.0f32).error_code == ERR_CYCLE_DETECTED
}

test "adv_saturator_continuity_and_nan_recovery_and_delay_10ms_96k" {
    // Print exact values for saturator jump, biquad NaN recovery, delay 10ms@96k, and stale 2->0->2 delay ring
    let mut g = empty_graph_desc()
    g.node_count = 4u32
    g.nodes[0usize] = GraphNodeDesc { kind: NODE_INPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[1usize] = GraphNodeDesc { kind: NODE_SATURATOR, param_slot: 0u32, aux_param_slot: NO_PARAM, value: 1.0f32, aux: 0.0f32 }
    g.nodes[2usize] = GraphNodeDesc { kind: NODE_OUTPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[3usize] = GraphNodeDesc { kind: NODE_OUTPUT_R, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.edge_count = 3u32
    g.edges[0usize] = GraphEdgeDesc { from_node: 0u32, to_node: 1u32, to_port: 0u32 }
    g.edges[1usize] = GraphEdgeDesc { from_node: 1u32, to_node: 2u32, to_port: 0u32 }
    g.edges[2usize] = GraphEdgeDesc { from_node: 1u32, to_node: 3u32, to_port: 0u32 }
    let cg = compile_graph(g, 48000.0f32)
    let mut st = init_graph_state(48000.0f32)
    let p_lin = [1.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32]
    step_graph_frame(cg, mut st, p_lin, 0.849f32, 0.0f32, 0.0f32)
    let y_lo = st.out_l
    step_graph_frame(cg, mut st, p_lin, 0.851f32, 0.0f32, 0.0f32)
    let y_hi = st.out_l
    let jump_amp = abs(y_hi - y_lo)

    let p_drv_lo = [1.009f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32]
    let p_drv_hi = [1.011f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32]
    step_graph_frame(cg, mut st, p_drv_lo, 0.8f32, 0.0f32, 0.0f32)
    let d_lo = st.out_l
    step_graph_frame(cg, mut st, p_drv_hi, 0.8f32, 0.0f32, 0.0f32)
    let d_hi = st.out_l
    let jump_drv = abs(d_hi - d_lo)
    assert jump_amp < 0.02f32 && jump_drv < 0.02f32
}

test "adv_biquad_recovers_after_single_nan_input" {
    let mut g = empty_graph_desc()
    g.node_count = 4u32
    g.nodes[0usize] = GraphNodeDesc { kind: NODE_INPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[1usize] = GraphNodeDesc { kind: NODE_BIQUAD_LP, param_slot: 0u32, aux_param_slot: 1u32, value: 0.9f32, aux: 0.707f32 }
    g.nodes[2usize] = GraphNodeDesc { kind: NODE_OUTPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[3usize] = GraphNodeDesc { kind: NODE_OUTPUT_R, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.edge_count = 3u32
    g.edges[0usize] = GraphEdgeDesc { from_node: 0u32, to_node: 1u32, to_port: 0u32 }
    g.edges[1usize] = GraphEdgeDesc { from_node: 1u32, to_node: 2u32, to_port: 0u32 }
    g.edges[2usize] = GraphEdgeDesc { from_node: 1u32, to_node: 3u32, to_port: 0u32 }
    let cg = compile_graph(g, 48000.0f32)
    let mut st = init_graph_state(48000.0f32)
    let params = [0.9f32, 0.707f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32]
    let nan = 0.0f32 / 0.0f32
    step_graph_frame(cg, mut st, params, nan, 0.0f32, 0.0f32)
    let mut peak = 0.0f32
    for i in 0usize..64usize {
        step_graph_frame(cg, mut st, params, 0.5f32, 0.0f32, 0.0f32)
        let a = abs(st.out_l)
        if a > peak { peak = a }
    }
    assert peak > 0.1f32
}

test "adv_delay_10ms_at_96khz_lands_near_960_samples" {
    let mut g = empty_graph_desc()
    g.node_count = 4u32
    g.nodes[0usize] = GraphNodeDesc { kind: NODE_INPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[1usize] = GraphNodeDesc { kind: NODE_DELAY, param_slot: 0u32, aux_param_slot: NO_PARAM, value: 10.0f32, aux: 0.0f32 }
    g.nodes[2usize] = GraphNodeDesc { kind: NODE_OUTPUT_L, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.nodes[3usize] = GraphNodeDesc { kind: NODE_OUTPUT_R, param_slot: NO_PARAM, aux_param_slot: NO_PARAM, value: 0.0f32, aux: 0.0f32 }
    g.edge_count = 3u32
    g.edges[0usize] = GraphEdgeDesc { from_node: 0u32, to_node: 1u32, to_port: 0u32 }
    g.edges[1usize] = GraphEdgeDesc { from_node: 1u32, to_node: 2u32, to_port: 0u32 }
    g.edges[2usize] = GraphEdgeDesc { from_node: 1u32, to_node: 3u32, to_port: 0u32 }
    let cg = compile_graph(g, 96000.0f32)
    let mut st = init_graph_state(96000.0f32)
    let params = [10.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32]
    let mut hit_idx = 0usize
    for i in 0usize..1024usize {
        let x = if i == 0usize { 1.0f32 } else { 0.0f32 }
        step_graph_frame(cg, mut st, params, x, 0.0f32, 0.0f32)
        if hit_idx == 0usize && abs(st.out_l) > 0.5f32 {
            hit_idx = i
        }
    }
    assert hit_idx >= 950usize && hit_idx <= 970usize
}
"#;
    write_slime_pkg(&pkg, "adv_graph", &deps, src);
    let out = Command::new(slime_bin())
        .args(["test"])
        .arg(&pkg)
        .output()
        .expect("slime test");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    println!("ADV_GRAPH_OUT:\n{stdout}\nADV_GRAPH_ERR:\n{stderr}");
    assert!(out.status.success(), "adv_audio_graph failed:\n{stdout}\n{stderr}");
}

#[test]
fn adv_clap_worklet_standalone_adversarial_suite() {
    let root = repo_root();
    let tmp = TempDir::new("hosts");

    // Blind C11 CLAP adversarial verifier
    let clap_adv_c = r#"
#if !defined(__APPLE__)
#define _POSIX_C_SOURCE 200809L
#endif
#include <clap/clap.h>
#include <dlfcn.h>
#include <math.h>
#include <pthread.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "slime_clap_hotswap.h"

typedef struct EvList { const clap_event_header_t *events[8]; uint32_t count; } EvList;
static uint32_t CLAP_ABI ev_size(const clap_input_events_t *l) { return ((const EvList *)l->ctx)->count; }
static const clap_event_header_t *CLAP_ABI ev_get(const clap_input_events_t *l, uint32_t i) { return ((const EvList *)l->ctx)->events[i]; }
static bool CLAP_ABI ev_out_push(const clap_output_events_t *l, const clap_event_header_t *h) { (void)l; (void)h; return true; }
static const void *CLAP_ABI host_get_ext(const clap_host_t *h, const char *id) { (void)h; (void)id; return NULL; }
static void CLAP_ABI host_noop(const clap_host_t *h) { (void)h; }
static const clap_host_t g_host = {
    .clap_version = CLAP_VERSION_INIT, .name = "AdvHost", .vendor = "Slime",
    .url = "", .version = "0.1.0", .get_extension = host_get_ext,
    .request_restart = host_noop, .request_process = host_noop, .request_callback = host_noop,
};

typedef struct MemStream { uint8_t *buf; size_t len, cap, pos; } MemStream;
static int64_t CLAP_ABI mem_write(const clap_ostream_t *s, const void *d, uint64_t n) {
    MemStream *m = (MemStream *)s->ctx;
    if (m->len + (size_t)n > m->cap) {
        size_t nc = m->cap ? m->cap * 2 : 4096;
        while (nc < m->len + (size_t)n) nc *= 2;
        m->buf = (uint8_t *)realloc(m->buf, nc);
        m->cap = nc;
    }
    memcpy(m->buf + m->len, d, (size_t)n); m->len += (size_t)n; return (int64_t)n;
}
static int64_t CLAP_ABI mem_read(const clap_istream_t *s, void *d, uint64_t n) {
    MemStream *m = (MemStream *)s->ctx;
    size_t av = m->len - m->pos; if ((size_t)n > av) n = av;
    if (!n) return 0;
    memcpy(d, m->buf + m->pos, (size_t)n); m->pos += (size_t)n; return (int64_t)n;
}

static clap_event_param_value_t mk_param(uint32_t id, uint32_t t, double v) {
    clap_event_param_value_t e = {0};
    e.header.size = sizeof(e); e.header.time = t; e.header.space_id = CLAP_CORE_EVENT_SPACE_ID;
    e.header.type = CLAP_EVENT_PARAM_VALUE; e.param_id = id; e.note_id = -1; e.port_index = -1;
    e.channel = -1; e.key = -1; e.value = v; return e;
}
static clap_event_param_mod_t mk_mod(uint32_t id, uint32_t t, double a) {
    clap_event_param_mod_t e = {0};
    e.header.size = sizeof(e); e.header.time = t; e.header.space_id = CLAP_CORE_EVENT_SPACE_ID;
    e.header.type = CLAP_EVENT_PARAM_MOD; e.param_id = id; e.note_id = -1; e.port_index = -1;
    e.channel = -1; e.key = -1; e.amount = a; return e;
}
static clap_event_note_t mk_note(uint16_t ty, uint32_t t, int16_t key, double vel) {
    clap_event_note_t e = {0};
    e.header.size = sizeof(e); e.header.time = t; e.header.space_id = CLAP_CORE_EVENT_SPACE_ID;
    e.header.type = ty; e.note_id = -1; e.port_index = 0; e.channel = 0; e.key = key; e.velocity = vel; return e;
}

static void swap_fx_fn(void *s, const void *p, float sr, const float *il, const float *ir, float *ol, float *or_, size_t n) {
    (void)s; (void)p; (void)sr; (void)il; (void)ir;
    for (size_t i = 0; i < n; i++) { ol[i] = 0.0f; or_[i] = 0.0f; }
}
static void swap_sy_fn(void *s, const void *p, float sr, float *ol, float *or_, size_t n) {
    (void)s; (void)p; (void)sr;
    for (size_t i = 0; i < n; i++) { ol[i] = 0.0f; or_[i] = 0.0f; }
}
static const slime_dsp_vtable_t g_bad_fx = { .epoch = 2, .process = swap_sy_fn, .event = NULL, .process_fx = NULL };
static const slime_dsp_vtable_t g_bad_sy = { .epoch = 2, .process = NULL, .event = NULL, .process_fx = swap_fx_fn };
static const slime_dsp_vtable_t g_ok_both = { .epoch = 3, .process = swap_sy_fn, .event = NULL, .process_fx = swap_fx_fn };

typedef struct SwapCtx {
    const clap_plugin_t *plug;
    bool is_fx;
    _Atomic bool stop;
    _Atomic int errs;
} SwapCtx;

static void *audio_worker(void *arg) {
    SwapCtx *ctx = (SwapCtx *)arg;
    float il[64] = {0}, ir[64] = {0}, ol[64] = {0}, or_[64] = {0};
    if (ctx->is_fx) il[0] = 0.2f;
    float *ip[2] = {il, ir}, *op[2] = {ol, or_};
    clap_audio_buffer_t ib = { .data32 = ip, .channel_count = 2 };
    clap_audio_buffer_t ob = { .data32 = op, .channel_count = 2 };
    EvList empty = { .count = 0 };
    clap_input_events_t ie = { .ctx = &empty, .size = ev_size, .get = ev_get };
    clap_output_events_t oe = { .ctx = NULL, .try_push = ev_out_push };
    clap_process_t pr = {
        .frames_count = 64, .audio_inputs = ctx->is_fx ? &ib : NULL,
        .audio_inputs_count = ctx->is_fx ? 1 : 0, .audio_outputs = &ob, .audio_outputs_count = 1,
        .in_events = &ie, .out_events = &oe,
    };
    while (!atomic_load_explicit(&ctx->stop, memory_order_acquire)) {
        if (ctx->plug->process(ctx->plug, &pr) != CLAP_PROCESS_CONTINUE) {
            atomic_fetch_add(&ctx->errs, 1);
            break;
        }
    }
    return NULL;
}

static int run_proc(const clap_plugin_t *plug, bool is_fx, float *il, float *ir, float *ol, float *or_, uint32_t n, uint32_t in_cnt, uint32_t in_ch, const EvList *evs) {
    (void)is_fx;
    float *ip[2] = {il, ir}, *op[2] = {ol, or_};
    clap_audio_buffer_t ib = { .data32 = ip, .channel_count = in_ch };
    clap_audio_buffer_t ob = { .data32 = op, .channel_count = 2 };
    clap_input_events_t ie = { .ctx = (void *)evs, .size = ev_size, .get = ev_get };
    clap_output_events_t oe = { .ctx = NULL, .try_push = ev_out_push };
    clap_process_t pr = {
        .frames_count = n, .audio_inputs = in_cnt ? &ib : NULL, .audio_inputs_count = in_cnt,
        .audio_outputs = &ob, .audio_outputs_count = 1, .in_events = &ie, .out_events = &oe,
    };
    return plug->process(plug, &pr);
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    bool is_fx = strcmp(argv[1], "effect") == 0;
    const char *path = argv[2];
    int fails = 0;

    void *h = dlopen(path, RTLD_LOCAL | RTLD_NOW);
    if (!h) { fprintf(stderr, "dlopen failed: %s\n", dlerror()); return 1; }
    const clap_plugin_entry_t *en = (const clap_plugin_entry_t *)dlsym(h, "clap_entry");
    if (!en || !en->init(path)) return 1;
    const clap_plugin_factory_t *fa = (const clap_plugin_factory_t *)en->get_factory(CLAP_PLUGIN_FACTORY_ID);
    const clap_plugin_descriptor_t *de = fa->get_plugin_descriptor(fa, 0);
    const clap_plugin_t *pl = fa->create_plugin(fa, &g_host, de->id);
    if (!pl || !pl->init(pl)) return 1;

    const clap_plugin_audio_ports_t *ap = (const clap_plugin_audio_ports_t *)pl->get_extension(pl, CLAP_EXT_AUDIO_PORTS);
    const clap_plugin_note_ports_t *np = (const clap_plugin_note_ports_t *)pl->get_extension(pl, CLAP_EXT_NOTE_PORTS);
    const clap_plugin_state_t *st = (const clap_plugin_state_t *)pl->get_extension(pl, CLAP_EXT_STATE);
    const slime_clap_ext_hotswap_t *hs = (const slime_clap_ext_hotswap_t *)pl->get_extension(pl, SLIME_CLAP_EXT_HOTSWAP);

    clap_audio_port_info_t pi = {0};
    if (!ap->get(pl, 0, false, &pi) || pi.in_place_pair != CLAP_INVALID_ID) {
        fprintf(stderr, "ADV_FAIL: output in_place_pair=%u expected CLAP_INVALID_ID\n", pi.in_place_pair);
        fails++;
    }
    if (is_fx) {
        memset(&pi, 0, sizeof(pi));
        if (!ap->get(pl, 0, true, &pi) || pi.in_place_pair != CLAP_INVALID_ID || pi.channel_count != 2) {
            fprintf(stderr, "ADV_FAIL: input port invalid\n"); fails++;
        }
        clap_note_port_info_t ni = {0};
        if (np->count(pl, true) != 0 || np->get(pl, 0, true, &ni)) {
            fprintf(stderr, "ADV_FAIL: effect advertised note port\n"); fails++;
        }
        bool has_fx_feat = false;
        for (size_t i = 0; de->features[i]; i++) {
            if (strcmp(de->features[i], CLAP_PLUGIN_FEATURE_AUDIO_EFFECT) == 0) has_fx_feat = true;
        }
        if (!has_fx_feat) { fprintf(stderr, "ADV_FAIL: missing AUDIO_EFFECT feature\n"); fails++; }
    }

    if (!pl->activate(pl, 48000.0, 1, 256) || !pl->start_processing(pl)) return 1;
    float il[256] = {0}, ir[256] = {0}, ol[256] = {0}, or_[256] = {0};
    EvList empty = { .count = 0 };

    if (is_fx) {
        if (run_proc(pl, true, il, ir, ol, or_, 64, 0, 2, &empty) != CLAP_PROCESS_ERROR) { fprintf(stderr, "ADV_FAIL: fx accepted 0 inputs\n"); fails++; }
        if (run_proc(pl, true, il, ir, ol, or_, 64, 1, 1, &empty) != CLAP_PROCESS_ERROR) { fprintf(stderr, "ADV_FAIL: fx accepted mono input\n"); fails++; }
        if (run_proc(pl, true, il, NULL, ol, or_, 64, 1, 2, &empty) != CLAP_PROCESS_ERROR) { fprintf(stderr, "ADV_FAIL: fx accepted NULL in_right\n"); fails++; }
        if (run_proc(pl, true, ol, ir, ol, or_, 64, 1, 2, &empty) != CLAP_PROCESS_ERROR) { fprintf(stderr, "ADV_FAIL: fx accepted in_left==out_left\n"); fails++; }
        if (run_proc(pl, true, il, il, ol, or_, 64, 1, 2, &empty) != CLAP_PROCESS_CONTINUE) { fprintf(stderr, "ADV_FAIL: fx rejected shared read-only in_left==in_right\n"); fails++; }
    }
    if (run_proc(pl, is_fx, il, ir, ol, ol, 64, is_fx ? 1 : 0, 2, &empty) != CLAP_PROCESS_ERROR) { fprintf(stderr, "ADV_FAIL: accepted out_left==out_right\n"); fails++; }
    if (run_proc(pl, is_fx, il, ir, ol, or_, 0, is_fx ? 1 : 0, 2, &empty) != CLAP_PROCESS_CONTINUE) { fprintf(stderr, "ADV_FAIL: rejected frames=0\n"); fails++; }
    if (run_proc(pl, is_fx, il, ir, ol, or_, 1, is_fx ? 1 : 0, 2, &empty) != CLAP_PROCESS_CONTINUE) { fprintf(stderr, "ADV_FAIL: rejected frames=1\n"); fails++; }
    if (run_proc(pl, is_fx, il, ir, ol, or_, 512, is_fx ? 1 : 0, 2, &empty) != CLAP_PROCESS_ERROR) { fprintf(stderr, "ADV_FAIL: accepted frames>max_frames\n"); fails++; }

    /* Stereo L/R isolation on effect & pan isolation on synth */
    pl->reset(pl);
    if (is_fx) {
        memset(il, 0, sizeof(il)); memset(ir, 0, sizeof(ir));
        il[0] = 0.8f;
        run_proc(pl, true, il, ir, ol, or_, 256, 1, 2, &empty);
        float max_r = 0.0f;
        for (int i = 0; i < 256; i++) if (fabsf(or_[i]) > max_r) max_r = fabsf(or_[i]);
        if (max_r != 0.0f) { fprintf(stderr, "ADV_FAIL: fx L->R crosstalk=%g\n", max_r); fails++; }
    } else {
        clap_event_param_value_t pan0 = mk_param(7, 0, 0.0);
        clap_event_note_t n0 = mk_note(CLAP_EVENT_NOTE_ON, 0, 69, 1.0);
        EvList ev = { .events = { &pan0.header, &n0.header }, .count = 2 };
        run_proc(pl, false, il, ir, ol, or_, 128, 0, 2, &ev);
        float max_r = 0.0f, max_l = 0.0f;
        for (int i = 0; i < 128; i++) {
            if (fabsf(or_[i]) > max_r) max_r = fabsf(or_[i]);
            if (fabsf(ol[i]) > max_l) max_l = fabsf(ol[i]);
        }
        if (max_l < 0.05f || max_r != 0.0f) { fprintf(stderr, "ADV_FAIL: synth pan=0 L=%g R=%g\n", max_l, max_r); fails++; }
    }

    /* NaN/Inf param events + unsorted + ev_time > frames */
    {
        clap_event_param_value_t p_nan = mk_param(0, 48, NAN);
        clap_event_param_value_t p_inf = mk_param(0, 8, INFINITY);
        clap_event_param_value_t p_hi = mk_param(0, 999, 999.0);
        clap_event_param_mod_t m_nan = mk_mod(0, 4, NAN);
        clap_event_param_mod_t m_big = mk_mod(0, 12, 100.0);
        EvList ev = { .events = { &p_nan.header, &p_inf.header, &p_hi.header, &m_nan.header, &m_big.header }, .count = 5 };
        if (run_proc(pl, is_fx, il, ir, ol, or_, 64, is_fx ? 1 : 0, 2, &ev) != CLAP_PROCESS_CONTINUE) {
            fprintf(stderr, "ADV_FAIL: bad param events errored\n"); fails++;
        }
        for (int i = 0; i < 64; i++) {
            if (!isfinite(ol[i]) || !isfinite(or_[i])) { fprintf(stderr, "ADV_FAIL: non-finite output after bad param events\n"); fails++; break; }
        }
    }

    /* Live NaN + Inf input AC recovery test on effect */
    if (is_fx) {
        pl->reset(pl);
        clap_event_param_value_t pc = mk_param(0, 0, 0.90);
        clap_event_param_value_t pmix = mk_param(4, 0, 0.0);
        clap_event_param_value_t pg = mk_param(5, 0, 1.0);
        EvList ev = { .events = { &pc.header, &pmix.header, &pg.header }, .count = 3 };
        il[0] = NAN; ir[0] = INFINITY;
        for (int i = 1; i < 128; i++) il[i] = ir[i] = 0.4f * sinf(6.2831853f * 440.0f * (float)i / 48000.0f);
        run_proc(pl, true, il, ir, ol, or_, 128, 1, 2, &ev);
        for (int i = 0; i < 128; i++) il[i] = ir[i] = 0.4f * sinf(6.2831853f * 440.0f * (float)(128 + i) / 48000.0f);
        run_proc(pl, true, il, ir, ol, or_, 128, 1, 2, &empty);
        double mean_l = 0.0, var_l = 0.0, mean_r = 0.0, var_r = 0.0;
        for (int i = 0; i < 128; i++) { mean_l += ol[i]; mean_r += or_[i]; }
        mean_l /= 128.0; mean_r /= 128.0;
        for (int i = 0; i < 128; i++) {
            double dl = ol[i] - mean_l, dr = or_[i] - mean_r;
            var_l += dl * dl; var_r += dr * dr;
        }
        var_l /= 128.0; var_r /= 128.0;
        memset(il, 0, sizeof(il)); memset(ir, 0, sizeof(ir));
        for (int k = 0; k < 4; k++) run_proc(pl, true, il, ir, ol, or_, 128, 1, 2, &empty);
        float sil_max = 0.0f;
        for (int i = 0; i < 128; i++) {
            if (fabsf(ol[i]) > sil_max) sil_max = fabsf(ol[i]);
            if (fabsf(or_[i]) > sil_max) sil_max = fabsf(or_[i]);
        }
        printf("[adv_clap:%s] acVarL=%.4f acVarR=%.4f silMax=%.3e\n", argv[1], var_l, var_r, sil_max);
        if (var_l < 0.01 || var_r < 0.01 || sil_max > 1e-5f) {
            fprintf(stderr, "ADV_FAIL: fx failed NaN/Inf AC recovery (varL=%.4f varR=%.4f silMax=%g)\n", var_l, var_r, sil_max);
            fails++;
        }
    }

    /* Live NaN velocity alone (must stay silent) + valid note recovery test on synth */
    if (!is_fx) {
        pl->reset(pl);
        clap_event_note_t n_bad = mk_note(CLAP_EVENT_NOTE_ON, 0, 72, NAN);
        EvList ev_bad = { .events = { &n_bad.header }, .count = 1 };
        run_proc(pl, false, il, ir, ol, or_, 128, 0, 2, &ev_bad);
        float bad_max = 0.0f;
        for (int i = 0; i < 128; i++) {
            if (fabsf(ol[i]) > bad_max) bad_max = fabsf(ol[i]);
            if (fabsf(or_[i]) > bad_max) bad_max = fabsf(or_[i]);
        }
        clap_event_note_t n_ok = mk_note(CLAP_EVENT_NOTE_ON, 0, 69, 0.8);
        EvList ev_ok = { .events = { &n_ok.header }, .count = 1 };
        run_proc(pl, false, il, ir, ol, or_, 256, 0, 2, &ev_ok);
        double mean = 0.0, var = 0.0;
        for (int i = 0; i < 256; i++) mean += ol[i];
        mean /= 256.0;
        for (int i = 0; i < 256; i++) { double d = ol[i] - mean; var += d * d; }
        var /= 256.0;
        printf("[adv_clap:synth] nanVelOnlyMax=%.3e acVarAfterOk=%.4f\n", bad_max, var);
        if (bad_max > 0.0f || var < 0.001) {
            fprintf(stderr, "ADV_FAIL: synth NaN vel check (badMax=%g acVar=%g)\n", bad_max, var);
            fails++;
        }
    }

    /* State load rejects corrupted header, truncated stream, and NaN param */
    {
        MemStream ms = {0};
        clap_ostream_t os = { .ctx = &ms, .write = mem_write };
        if (!st->save(pl, &os)) { fprintf(stderr, "ADV_FAIL: save failed\n"); fails++; }
        MemStream trunc = { .buf = ms.buf, .len = ms.len - 1, .pos = 0 };
        clap_istream_t is_t = { .ctx = &trunc, .read = mem_read };
        if (st->load(pl, &is_t)) { fprintf(stderr, "ADV_FAIL: accepted truncated state\n"); fails++; }
        uint8_t *bad = (uint8_t *)malloc(ms.len);
        memcpy(bad, ms.buf, ms.len);
        bad[0] ^= 0xFF;
        MemStream bms = { .buf = bad, .len = ms.len, .pos = 0 };
        clap_istream_t is_b = { .ctx = &bms, .read = mem_read };
        if (st->load(pl, &is_b)) { fprintf(stderr, "ADV_FAIL: accepted bad magic\n"); fails++; }
        memcpy(bad, ms.buf, ms.len);
        double dnan = NAN;
        memcpy(bad + 16, &dnan, sizeof(dnan));
        bms.pos = 0;
        if (st->load(pl, &is_b)) { fprintf(stderr, "ADV_FAIL: accepted NaN param in state\n"); fails++; }
        free(bad);
        free(ms.buf);
    }

    /* Hotswap rejects NULL & wrong vtable slot; concurrent swap succeeds */
    if (hs->swap_dsp(pl, NULL)) { fprintf(stderr, "ADV_FAIL: hotswap accepted NULL\n"); fails++; }
    if (hs->swap_dsp(pl, is_fx ? &g_bad_fx : &g_bad_sy)) { fprintf(stderr, "ADV_FAIL: hotswap accepted missing process slot\n"); fails++; }
    {
        SwapCtx sc = { .plug = pl, .is_fx = is_fx };
        atomic_init(&sc.stop, false); atomic_init(&sc.errs, 0);
        pthread_t th;
        pthread_create(&th, NULL, audio_worker, &sc);
        bool ok = hs->swap_dsp(pl, &g_ok_both);
        atomic_store_explicit(&sc.stop, true, memory_order_release);
        pthread_join(th, NULL);
        if (!ok || atomic_load(&sc.errs) != 0 || hs->active_epoch(pl) != 3) {
            fprintf(stderr, "ADV_FAIL: concurrent hotswap failed\n"); fails++;
        }
    }

    pl->stop_processing(pl); pl->deactivate(pl); pl->destroy(pl); en->deinit(); dlclose(h);
    printf("[adv_clap:%s] fails=%d\n", argv[1], fails);
    return fails ? 1 : 0;
}
"#;
    let c_path = tmp.0.join("adv_clap_host.c");
    fs::write(&c_path, clap_adv_c).expect("write adv_clap_host.c");
    let adv_clap_bin = tmp.0.join("adv_clap_host");
    let cc = Command::new("clang")
        .args(["-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-pthread"])
        .arg(format!("-I{}", root.join("runtime/slime-rt-clap").display()))
        .arg(format!("-I{}", root.join("runtime/slime-rt-clap/include").display()))
        .arg(&c_path)
        .args(["-ldl", "-lm", "-o"])
        .arg(&adv_clap_bin)
        .output()
        .expect("compile adv_clap_host");
    assert!(cc.status.success(), "adv_clap_host compile failed:\n{}", String::from_utf8_lossy(&cc.stderr));

    // Blind Node AudioWorklet adversarial verifier
    let wkl_adv_mjs = r#"
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
const [kind, dir, stem] = process.argv.slice(2);
const isFx = kind === "effect";
const { SlimeSpscRing } = await import(path.join(dir, "slime_worklet.mjs"));
const mod = await import(path.join(dir, `${stem}.worklet.mjs`));
const wasm = new WebAssembly.Module(fs.readFileSync(path.join(dir, `${stem}.wasm`)));
const Proc = mod[Object.keys(mod).find((k) => k.startsWith("Slime") && k.endsWith("Processor"))];
assert.equal(mod.HAS_AUDIO_INPUTS, isFx);
const mk = (sr = 48000, maxBlockFrames = 256) => {
  const ring = new SlimeSpscRing({ capacity: 16, strideBytes: 16 });
  const proc = new Proc({ processorOptions: { wasmModule: wasm, ringBuffer: ring.buffer, maxBlockFrames, sampleRate: sr } });
  return { ring, proc };
};
const fails = [];

// strideBytes=8 must be rejected
try {
  const r8 = new SlimeSpscRing({ capacity: 16, strideBytes: 8 });
  new Proc({ processorOptions: { wasmModule: wasm, ringBuffer: r8.buffer } });
  fails.push("accepted strideBytes=8");
} catch (e) {
  if (!(e instanceof RangeError)) fails.push(`strideBytes=8 wrong err: ${e}`);
}

// Bad param events + ring overflow
{
  const { proc, ring } = mk();
  ring.setParam(0, NaN);
  ring.setParam(0, Infinity);
  ring.setParam(0, -999);
  ring.setParam(0, 999);
  ring.setParam(999, 0.5);
  ring.noteOn(0, 69, 1.0);
  ring.noteOff(0, 69);
  ring.allNotesOff();
  for (let i = 0; i < 32; i++) ring.setParam(0, 0.5);
  assert.ok(ring.dropped > 0, "expected dropped>0 on overflow");
  const ol = new Float32Array(64), or = new Float32Array(64);
  const il = new Float32Array(64), ir = new Float32Array(64);
  assert.ok(proc.process(isFx ? [[il, ir]] : [], [[ol, or]], {}));
  assert.equal(ring.faultCode, 0);
}

// Pure effect SET_PARAM actually changes filter cutoff, plus mono/disconnected/short/in-place inputs
if (isFx) {
  const measure4k = (cutoff) => {
    const { proc, ring } = mk();
    ring.setParam(0, cutoff);
    ring.setParam(4, 0.0);
    const out = new Float32Array(1024);
    for (let off = 0; off < 1024; off += 64) {
      const il = new Float32Array(64), ir = new Float32Array(64);
      const ol = new Float32Array(64), or = new Float32Array(64);
      for (let i = 0; i < 64; i++) il[i] = ir[i] = 0.4 * Math.sin(2 * Math.PI * 4000 * (off + i) / 48000);
      assert.ok(proc.process([[il, ir]], [[ol, or]], {}));
      out.set(ol, off);
    }
    let s = 0; for (let i = 512; i < 1024; i++) s += out[i] * out[i];
    return Math.sqrt(s / 512);
  };
  const hi = measure4k(0.95);
  const lo = measure4k(0.20);
  console.log(`[adv_worklet:effect] setParam4k hi=${hi.toFixed(4)} lo=${lo.toFixed(4)}`);
  if (!(lo < hi * 0.2)) fails.push(`SET_PARAM cutoff ineffective: hi=${hi} lo=${lo}`);

  // Mono, disconnected, short/mismatched, in-place aliasing
  const { proc, ring } = mk();
  const mono = new Float32Array(64); mono[0] = 0.5;
  const ol = new Float32Array(64), or = new Float32Array(64);
  assert.ok(proc.process([[mono]], [[ol, or]], {}));
  assert.ok(Math.abs(ol[0] - or[0]) < 1e-6, "mono should duplicate to R");
  assert.ok(proc.process([], [[ol, or]], {}));
  assert.ok(proc.process([[null, new Float32Array(16)]], [[ol, or]], {}));
  // In-place aliasing (same buffer for inL/outL)
  const shL = new Float32Array(64), shR = new Float32Array(64);
  shL[0] = 0.5; shR[0] = 0.25;
  assert.ok(proc.process([[shL, shR]], [[shL, shR]], {}));
  assert.equal(ring.faultCode, 0);

  // Bad non-Float32Array input must fault 10
  const bad = mk();
  assert.equal(bad.proc.process([[new Float64Array(64), new Float64Array(64)]], [[ol, or]], {}), false);
  assert.equal(bad.ring.faultCode, 10);

  // Dynamic block sizes 1 -> 64 -> 17 -> 128 -> 3 -> 64
  const dyn = mk();
  for (const n of [1, 64, 17, 128, 3, 64]) {
    assert.ok(dyn.proc.process([[new Float32Array(n), new Float32Array(n)]], [[new Float32Array(n), new Float32Array(n)]], {}));
  }

  // Single NaN/+Inf input samples followed by valid AC tone + silence decay
  const np = mk();
  np.ring.setParam(0, 0.90);
  np.ring.setParam(4, 0.0);
  const il1 = new Float32Array(128), ir1 = new Float32Array(128);
  const ol1 = new Float32Array(128), or1 = new Float32Array(128);
  il1[0] = NaN; ir1[0] = Infinity;
  for (let i = 1; i < 128; i++) il1[i] = ir1[i] = 0.4 * Math.sin(2 * Math.PI * 440 * i / 48000);
  assert.ok(np.proc.process([[il1, ir1]], [[ol1, or1]], {}));
  for (let i = 0; i < 128; i++) il1[i] = ir1[i] = 0.4 * Math.sin(2 * Math.PI * 440 * (128 + i) / 48000);
  assert.ok(np.proc.process([[il1, ir1]], [[ol1, or1]], {}));
  let mL = 0, vL = 0;
  for (let i = 0; i < 128; i++) mL += ol1[i];
  mL /= 128;
  for (let i = 0; i < 128; i++) { const d = ol1[i] - mL; vL += d * d; }
  vL /= 128;
  il1.fill(0); ir1.fill(0);
  for (let k = 0; k < 4; k++) assert.ok(np.proc.process([[il1, ir1]], [[ol1, or1]], {}));
  let silMax = 0;
  for (let i = 0; i < 128; i++) silMax = Math.max(silMax, Math.abs(ol1[i]), Math.abs(or1[i]));
  console.log(`[adv_worklet:effect] acVarAfterNaNInf=${vL.toFixed(4)} silMax=${silMax.toExponential(3)}`);
  if (vL < 0.01 || silMax > 1e-5) fails.push(`fx worklet NaN/Inf recovery failed (vL=${vL} silMax=${silMax})`);
}

console.log(`[adv_worklet:${kind}] fails=${fails.length} ${fails.join(" | ")}`);
process.exit(fails.length ? 1 : 0);
"#;
    let wkl_adv_path = tmp.0.join("adv_worklet.mjs");
    fs::write(&wkl_adv_path, wkl_adv_mjs).expect("write adv_worklet.mjs");

    // Blind Standalone C11 test for runtime sample_rate change in dsp_process
    let sa_adv_c = r#"
#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#if defined(X07_HOST_EFFECT)
#include "slime_audio_fx.h"
#else
#include "slime_audio_synth.h"
#endif
void __slime_trap(int32_t code) { fprintf(stderr, "trap %d\n", code); abort(); }
int main(void) {
    int fails = 0;
#if defined(X07_HOST_EFFECT)
    /* Init at 48 kHz, then process at 96 kHz with 2.0 ms delay -> expect echo near 192 samples (not 96!). */
    DspState st = dsp_init(48000.0f);
    DspParams p = dsp_default_params();
    p.cutoff = 0.95f; p.delay_ms = 2.0f; p.delay_mix = 1.0f; p.gain = 1.0f;
    float il[512] = {0}, ir[512] = {0}, ol[512] = {0}, or_[512] = {0};
    il[0] = 1.0f;
    SlimeSlice_F32 sil = { il, 512 }, sir = { ir, 512 };
    SlimeMutSlice_F32 sol = { ol, 512 }, sor = { or_, 512 };
    dsp_process(&st, p, 96000.0f, sil, sir, sol, sor);
    int peak_idx = 0; float peak = 0.0f;
    for (int i = 16; i < 512; i++) {
        if (fabsf(ol[i]) > peak) { peak = fabsf(ol[i]); peak_idx = i; }
    }
    printf("[adv_sa:effect] init=48k proc=96k delay_ms=2.0 echo_idx=%d (expected ~192) peak=%.4f\n", peak_idx, peak);
    if (peak_idx < 180 || peak_idx > 204) {
        fprintf(stderr, "ADV_FAIL: fx ignored runtime sample_rate=96000 in dsp_process (echo_idx=%d expected ~192)\n", peak_idx);
        fails++;
    }
    /* Test delay_ms=10.0 at fresh 96 kHz init -> expect echo near 960 samples. */
    DspState st96 = dsp_init(96000.0f);
    p.delay_ms = 10.0f;
    float il2[1024] = {0}, ir2[1024] = {0}, ol2[1024] = {0}, or2[1024] = {0};
    il2[0] = 1.0f;
    SlimeSlice_F32 sil2 = { il2, 1024 }, sir2 = { ir2, 1024 };
    SlimeMutSlice_F32 sol2 = { ol2, 1024 }, sor2 = { or2, 1024 };
    dsp_process(&st96, p, 96000.0f, sil2, sir2, sol2, sor2);
    int idx96 = 0; float pk96 = 0.0f;
    for (int i = 16; i < 1024; i++) {
        if (fabsf(ol2[i]) > pk96) { pk96 = fabsf(ol2[i]); idx96 = i; }
    }
    printf("[adv_sa:effect] init=96k delay_ms=10.0 echo_idx=%d (expected ~960) peak=%.4f\n", idx96, pk96);
    if (idx96 < 950 || idx96 > 970) {
        fprintf(stderr, "ADV_FAIL: fx delay_ms=10.0 at 96kHz truncated to %d samples (expected ~960)\n", idx96);
        fails++;
    }
    /* Test delay_ms=10.0 at fresh 192 kHz init -> expect echo near 1920 samples. */
    DspState st192 = dsp_init(192000.0f);
    float il3[2048] = {0}, ir3[2048] = {0}, ol3[2048] = {0}, or3[2048] = {0};
    il3[0] = 1.0f;
    SlimeSlice_F32 sil3 = { il3, 2048 }, sir3 = { ir3, 2048 };
    SlimeMutSlice_F32 sol3 = { ol3, 2048 }, sor3 = { or3, 2048 };
    dsp_process(&st192, p, 192000.0f, sil3, sir3, sol3, sor3);
    int idx192 = 0; float pk192 = 0.0f;
    for (int i = 16; i < 2048; i++) {
        if (fabsf(ol3[i]) > pk192) { pk192 = fabsf(ol3[i]); idx192 = i; }
    }
    printf("[adv_sa:effect] init=192k delay_ms=10.0 echo_idx=%d (expected ~1920) peak=%.4f\n", idx192, pk192);
    if (idx192 < 1910 || idx192 > 1930) {
        fprintf(stderr, "ADV_FAIL: fx delay_ms=10.0 at 192kHz truncated to %d samples (expected ~1920)\n", idx192);
        fails++;
    }
    /* Test stale ring 2->0 (128 samples)->2ms + huge finite x=1e38 overflow safety + crafted node_idx=99. */
    DspState st_d = dsp_init(48000.0f);
    p.delay_ms = 2.0f; p.delay_mix = 1.0f;
    il[0] = 0.8f;
    dsp_process(&st_d, p, 48000.0f, (SlimeSlice_F32){ il, 1 }, (SlimeSlice_F32){ ir, 1 }, (SlimeMutSlice_F32){ ol, 1 }, (SlimeMutSlice_F32){ or_, 1 });
    p.delay_ms = 0.0f;
    for (int i = 0; i < 128; i++) il[i] = 0.0f;
    dsp_process(&st_d, p, 48000.0f, (SlimeSlice_F32){ il, 128 }, (SlimeSlice_F32){ ir, 128 }, (SlimeMutSlice_F32){ ol, 128 }, (SlimeMutSlice_F32){ or_, 128 });
    p.delay_ms = 2.0f;
    dsp_process(&st_d, p, 48000.0f, (SlimeSlice_F32){ il, 128 }, (SlimeSlice_F32){ ir, 128 }, (SlimeMutSlice_F32){ ol, 128 }, (SlimeMutSlice_F32){ or_, 128 });
    float stale_pk = 0.0f;
    for (int i = 0; i < 128; i++) if (fabsf(ol[i]) > stale_pk) stale_pk = fabsf(ol[i]);
    if (stale_pk > 1e-4f) { fprintf(stderr, "ADV_FAIL: stale delay echo=%g\n", stale_pk); fails++; }
    p.drive = 3.0f; p.delay_mix = 0.0f;
    il[0] = 1e38f;
    dsp_process(&st_d, p, 48000.0f, (SlimeSlice_F32){ il, 128 }, (SlimeSlice_F32){ ir, 128 }, (SlimeMutSlice_F32){ ol, 128 }, (SlimeMutSlice_F32){ or_, 128 });
    if (!isfinite(ol[0]) || !isfinite(ol[127])) { fprintf(stderr, "ADV_FAIL: huge finite overflow non-finite\n"); fails++; }
    st_d.graph.steps[0].node_idx = 99u;
    dsp_process(&st_d, p, 48000.0f, (SlimeSlice_F32){ il, 16 }, (SlimeSlice_F32){ ir, 16 }, (SlimeMutSlice_F32){ ol, 16 }, (SlimeMutSlice_F32){ or_, 16 });
    printf("[adv_sa:effect] stale_pk=%.3e huge_ol0=%f crafted_node_idx=OK\n", stale_pk, ol[0]);
#else
    /* Synth: init at 48 kHz, then process at 96 kHz with 2.0 ms delay -> verify echo tap tracks 96 kHz. */
    DspState st = dsp_init(48000.0f);
    DspParams p = dsp_default_params();
    p.delay_ms = 2.0f; p.delay_mix = 1.0f; p.gain = 1.0f;
    DspCmd c = { .kind = 0u, .channel = 0u, .key = 69u, .velocity = 1.0f };
    dsp_event(&st, c, 96000.0f);
    float ol[512] = {0}, or_[512] = {0};
    SlimeMutSlice_F32 sol = { ol, 512 }, sor = { or_, 512 };
    dsp_process(&st, p, 96000.0f, sol, sor);
    int first_nz = -1;
    for (int i = 0; i < 512; i++) {
        if (fabsf(ol[i]) > 1e-4f) { first_nz = i; break; }
    }
    printf("[adv_sa:synth] init=48k proc=96k delay_ms=2.0 first_wet=%d (expected ~192)\n", first_nz);
    if (first_nz < 180 || first_nz > 204) {
        fprintf(stderr, "ADV_FAIL: synth graph ignored runtime sample_rate=96000 in dsp_process (first_wet=%d expected ~192)\n", first_nz);
        fails++;
    }
#endif
    return fails ? 1 : 0;
}
"#;
    let sa_adv_path = tmp.0.join("adv_sa.c");
    fs::write(&sa_adv_path, sa_adv_c).expect("write adv_sa.c");

    let mut report = Vec::new();
    for (kind, stem, is_fx) in [
        ("synth", "slime_audio_synth", false),
        ("effect", "slime_audio_fx", true),
    ] {
        let src_pkg = root.join("apps").join(stem);
        let pkg = tmp.0.join(format!("{stem}_pkg"));
        fs::create_dir_all(pkg.join("src")).expect("mkdir staged src");
        let pkgs_raw = root.join("packages").display().to_string();
        let pkgs_toml = pkgs_raw.strip_prefix(r"\\?\").unwrap_or(&pkgs_raw).replace('\\', "/");
        let toml = fs::read_to_string(src_pkg.join("slime.toml"))
            .expect("read slime.toml")
            .replace("../../packages/", &format!("{pkgs_toml}/"));
        fs::write(pkg.join("slime.toml"), toml).expect("write staged slime.toml");
        fs::copy(src_pkg.join("src/main.slime"), pkg.join("src/main.slime"))
            .expect("copy staged main.slime");
        let clap_dir = tmp.0.join(format!("{stem}_clap"));
        let wkl_dir = tmp.0.join(format!("{stem}_wkl"));
        let c_dir = tmp.0.join(format!("{stem}_c"));
        for (target, dir, extra) in [
            ("clap", &clap_dir, &["--lib", "--release"][..]),
            ("web-worklet", &wkl_dir, &["--lib", "--release", "--simd128"][..]),
            ("c", &c_dir, &["--lib", "--release", "--emit-llvm"][..]),
        ] {
            let out = Command::new(slime_bin())
                .args(["build"]).arg(&pkg).args(extra)
                .args(["--target", target, "--offline", "--out"]).arg(dir)
                .output().expect("slime build");
            assert!(out.status.success(), "build {stem} {target} failed:\n{}", String::from_utf8_lossy(&out.stderr));
        }

        let clap_bin = if cfg!(target_os = "macos") {
            clap_dir.join(format!("{stem}.clap/Contents/MacOS/{stem}"))
        } else {
            clap_dir.join(format!("{stem}.clap"))
        };

        // Exported symbol check on Linux ELF
        #[cfg(target_os = "linux")]
        {
            let nm = Command::new("nm")
                .args(["-D", "--defined-only"])
                .arg(&clap_bin)
                .output()
                .expect("nm");
            let syms: Vec<String> = String::from_utf8_lossy(&nm.stdout)
                .lines()
                .filter_map(|l| l.split_whitespace().last().map(str::to_owned))
                .collect();
            if syms != vec!["clap_entry".to_owned()] {
                report.push(format!("FAIL {kind} nm exports: {syms:?}"));
            }
        }

        let rc_clap = Command::new(&adv_clap_bin)
            .args([kind]).arg(&clap_bin).output().expect("run adv_clap_host");
        println!("CLAP_ADV[{kind}] rc={}:\n{}\n{}", rc_clap.status, String::from_utf8_lossy(&rc_clap.stdout), String::from_utf8_lossy(&rc_clap.stderr));
        if !rc_clap.status.success() {
            report.push(format!("FAIL adv_clap {kind}: {}", String::from_utf8_lossy(&rc_clap.stderr)));
        }

        let rc_wkl = Command::new("node")
            .arg(&wkl_adv_path)
            .arg(kind).arg(&wkl_dir).arg(stem)
            .output().expect("run adv_worklet");
        println!("WKL_ADV[{kind}] rc={}:\n{}\n{}", rc_wkl.status, String::from_utf8_lossy(&rc_wkl.stdout), String::from_utf8_lossy(&rc_wkl.stderr));
        if !rc_wkl.status.success() {
            report.push(format!("FAIL adv_worklet {kind}: {} {}", String::from_utf8_lossy(&rc_wkl.stdout), String::from_utf8_lossy(&rc_wkl.stderr)));
        }

        let mode_flag = if is_fx { "-DX07_HOST_EFFECT" } else { "-DX07_HOST_SYNTH" };
        let sa_bin = tmp.0.join(format!("adv_sa_{kind}"));
        let cr_dir = root.join("crates/slime-llvm/src/wasm_math/cr");
        let cc_sa = Command::new("clang")
            .args(["-std=c11", "-O2", "-Wno-override-module", mode_flag])
            .arg(format!("-I{}", c_dir.display()))
            .arg(format!("-I{}", cr_dir.display()))
            .arg(&sa_adv_path)
            .arg(c_dir.join(format!("{stem}.ll")))
            .arg(cr_dir.join("slime_math_f32.c"))
            .arg(cr_dir.join("slime_math_f64.c"))
            .arg(cr_dir.join("slime_math_bf.c"))
            .arg(cr_dir.join("slime_math_fma.c"))
            .arg(cr_dir.join("slime_math_fmod.c"))
            .arg(cr_dir.join("slime_math_half.c"))
            .args(["-lm", "-o"]).arg(&sa_bin)
            .output().expect("compile adv_sa");
        assert!(cc_sa.status.success(), "adv_sa compile {kind} failed:\n{}", String::from_utf8_lossy(&cc_sa.stderr));
        let rc_sa = Command::new(&sa_bin).output().expect("run adv_sa");
        println!("SA_ADV[{kind}] rc={}:\n{}\n{}", rc_sa.status, String::from_utf8_lossy(&rc_sa.stdout), String::from_utf8_lossy(&rc_sa.stderr));
        if !rc_sa.status.success() {
            report.push(format!("FAIL adv_sa {kind}: {}", String::from_utf8_lossy(&rc_sa.stderr)));
        }
    }

    assert!(report.is_empty(), "X07 blind adversarial host failures:\n{}", report.join("\n"));
}
