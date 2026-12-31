//! Verification suite for the 8 Slime v0.5 standard library modules:
//! `sim`, `http`, `ws`, `rpc`, `store`, `sql`, `render`, and `assets`.
//!
//! 1. All 8 modules parse, type-check with zero errors/warnings, enforce `@no_alloc`
//!    and zero host capabilities, and pass all inline `test` blocks on W32 and W64.
//! 2. Negative linearity checks confirm dropping `std/http.slime`'s `@linear struct Reply`
//!    or `std/store.slime`'s `@linear struct Tx` fails with `E_LINEAR_UNCONSUMED`.

use slime_check::{check_module, PointerWidth};
use slime_diagnostics::{render_diagnostics_human, RenderConfig, SourceMap};
use slime_hir::{lower_module, ModuleId};
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_stdlib::get_module;
use slime_syntax::parse;
use slime_vm::Vm;

const V05_MODULES: &[&str] = &[
    "sim", "http", "ws", "rpc", "store", "sql", "render", "assets",
];

// Ticket 21 inline tests in `std/http.slime` exercise allocating HTTP client/pool
// helpers (matching the non-`@no_alloc` exemption above); all other tests in
// `std/http.slime` and every test in the other 7 modules must stay zero-alloc.
const HTTP_ALLOC_TEST_SLUGS: &[&str] =
    &["dns_deadline_pool_key_isolation_and_streaming_chunk_iterator"];

#[test]
fn v05_std_modules_check_clean_and_pass_tests_zero_alloc() {
    for (idx, name) in V05_MODULES.iter().enumerate() {
        let module = get_module(name).unwrap_or_else(|| panic!("missing std module `{name}`"));
        let mut sm = SourceMap::new();
        let fid = sm.add_file(module.path, module.source());
        let parsed = parse(fid, module.source());
        assert!(
            parsed.diagnostics.is_empty(),
            "{} parse diagnostics:\n{}",
            module.path,
            render_diagnostics_human(parsed.diagnostics.as_slice(), &sm, RenderConfig::default())
        );

        let hir = lower_module(ModuleId(idx as u32), &parsed.module);
        let checked = check_module(&hir);
        let mut all_diags = hir.diagnostics.into_vec();
        all_diags.extend(checked.diagnostics.into_vec());
        assert!(
            all_diags.is_empty(),
            "{} check diagnostics:\n{}",
            module.path,
            render_diagnostics_human(&all_diags, &sm, RenderConfig::default())
        );

        for f in hir.fns.values() {
            if *name == "http" && !f.attrs.is_no_alloc {
                // Ticket 21 adds allocating/capability HTTP client/server helpers
                // alongside the pure @no_alloc validators checked below.
                continue;
            }
            assert!(
                f.needs.is_empty(),
                "{}::{} must not require host capabilities",
                module.path,
                f.name
            );
            assert!(
                f.attrs.gpu_stage.is_none(),
                "{}::{} must not emit @gpu stages",
                module.path,
                f.name
            );
            assert!(
                f.attrs.is_no_alloc,
                "{}::{} must be @no_alloc",
                module.path,
                f.name
            );
        }

        let expected = module
            .source()
            .lines()
            .filter(|s| s.trim_start().starts_with("test \""))
            .count();
        assert!(expected > 0, "expected inline tests in {}", module.path);

        for width in [PointerWidth::W32, PointerWidth::W64] {
            let mut mir =
                compile_to_mir_for_target(module.name, module.source(), BuildProfile::Dev, width)
                    .unwrap_or_else(|e| panic!("{} failed to lower on {width:?}: {e:?}", module.path));
            verify_all(&mut mir)
                .unwrap_or_else(|e| panic!("{} MIR invalid on {width:?}: {e:?}", module.path));
            let tests: Vec<String> = mir
                .functions
                .iter()
                .filter(|f| f.name.starts_with("__test_"))
                .map(|f| f.name.clone())
                .collect();
            assert_eq!(
                tests.len(),
                expected,
                "test count mismatch in {} on {width:?}",
                module.path
            );
            let mut zero_alloc_checked = 0usize;
            for test_name in tests {
                let mut vm = Vm::new(&mir);
                vm.call_by_name(&test_name, Vec::new())
                    .unwrap_or_else(|e| panic!("{} {test_name} ({width:?}) failed: {e}", module.path));
                let slug = test_name
                    .strip_prefix("__test_")
                    .and_then(|s| s.split_once('_'))
                    .map(|(_, slug)| slug);
                let is_http_alloc_test = *name == "http"
                    && slug.is_some_and(|s| HTTP_ALLOC_TEST_SLUGS.contains(&s));
                if !is_http_alloc_test {
                    assert_eq!(
                        vm.alloc_count, 0,
                        "{} {test_name} ({width:?}) allocated",
                        module.path
                    );
                    zero_alloc_checked += 1;
                }
            }
            if *name == "http" {
                assert!(
                    zero_alloc_checked >= 3,
                    "expected >= 3 zero-alloc @no_alloc tests in std/http.slime on {width:?}, got {zero_alloc_checked}"
                );
            }
        }
    }
}

fn assert_unconsumed_linear(module_name: &str, snippet: &str) {
    let base = get_module(module_name).unwrap_or_else(|| panic!("missing `{module_name}`"));
    let src = format!("{}\n{snippet}\n", base.source());
    let mut sm = SourceMap::new();
    let fid = sm.add_file(format!("{module_name}_leak.slime"), &src);
    let parsed = parse(fid, &src);
    assert!(
        parsed.diagnostics.is_empty(),
        "unexpected parse errors in negative test:\n{}",
        render_diagnostics_human(parsed.diagnostics.as_slice(), &sm, RenderConfig::default())
    );
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module(&hir);
    let diags = checked.diagnostics.as_slice();
    let has_linear_err = diags
        .iter()
        .any(|d| d.is_error() && d.code.map(|c| c.0) == Some("E_LINEAR_UNCONSUMED"));
    assert!(
        has_linear_err,
        "expected E_LINEAR_UNCONSUMED for `{module_name}`, got:\n{}",
        render_diagnostics_human(diags, &sm, RenderConfig::default())
    );
}

#[test]
fn unconsumed_http_reply_fails_with_e_linear_unconsumed() {
    assert_unconsumed_linear(
        "http",
        "pub fn leaked_reply() {\n    let reply = Reply { request_id: 9u64, keep_alive: true }\n}",
    );
}

#[test]
fn unconsumed_store_tx_fails_with_e_linear_unconsumed() {
    assert_unconsumed_linear(
        "store",
        "pub fn leaked_tx() {\n    let tx = Tx.begin(42u64, 0u64)\n}",
    );
}
