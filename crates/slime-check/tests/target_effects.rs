//! Target-specific effect analysis through the full Edition 0.5 checker.

use slime_check::check_module_with_edition;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::targets::{lookup_target_profile, TargetContext};
use slime_syntax::{parse_with_edition, Edition};

const LINUX: &str = "linux-x86_64-gnu";
const MAC: &str = "macos-arm64";

fn errors(src: &str, module: Option<&str>, file: Option<&str>) -> Vec<&'static str> {
    let parsed = parse_with_edition(FileId(1), src, Edition::V05);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let mut hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    let context = |id: &str| {
        TargetContext::from_profile(
            lookup_target_profile(id).expect("profile"),
            Default::default(),
        )
    };
    hir.target_context = module.map(context);
    if let Some(id) = file {
        hir.file_target_contexts.insert(FileId(1), context(id));
    }
    check_module_with_edition(&hir, Edition::V05)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.expect("error code").as_str())
        .collect()
}

#[test]
fn callback_bounds_follow_file_target_in_else_arm() {
    let src = r#"
pub fn invoke(cb: fn() -> f32) -> f32 { cb() }
pub fn sample() -> f32 uses { Clock } {
    when target.os == "linux" {
        0.0f32
    } else {
        let cb = || Clock.delta_secs()
        invoke(cb)
    }
}
"#;
    assert!(errors(src, Some(LINUX), Some(MAC)).contains(&"E0315"));
    assert_eq!(errors(src, Some(MAC), Some(LINUX)), Vec::<&str>::new());
}

#[test]
fn unresolved_target_must_retain_possible_console_and_suspension_effects() {
    let src = r#"
fn sleep() { let _ = Clock.sleep_until_ns(3u64) }
@real_time fn tick() {
    when target.os == "linux" { sleep() }
}
pub fn log() {
    when target.os == "macos" { println("ok") }
}
"#;
    let unknown = errors(src, None, None);
    assert!(unknown.contains(&"E0315"), "{unknown:?}");
    assert!(unknown.contains(&"E_PARK_IN_REAL_TIME"), "{unknown:?}");
}

#[test]
fn nested_when_uses_only_reachable_effects() {
    let src = r#"
fn wait() { let _ = Clock.sleep_until_ns(2u64) }
@real_time fn refresh() {
    when target.os == "linux" {
        when target.arch == "x86_64" {} else { wait() }
    } else {
        wait()
    }
}
"#;
    assert!(errors(src, Some(MAC), None).contains(&"E_PARK_IN_REAL_TIME"));
    assert_eq!(errors(src, Some(LINUX), None), Vec::<&str>::new());
}

#[test]
fn implicit_drop_calls_in_inactive_branches_do_not_require_console() {
    let src = r#"
trait Drop { fn drop(mut self) }
struct Trace { code: i32 }
impl Drop for Trace {
    fn drop(mut self) uses { Console } {
        println("done")
        self.code = 0
    }
}
pub fn work() {
    when target.os == "macos" {
        let _guard = Trace { code: 3 }
    }
}
"#;
    assert!(errors(src, Some(MAC), None).contains(&"E0315"));
    assert_eq!(errors(src, Some(LINUX), None), Vec::<&str>::new());
}

#[test]
fn entry_point_reaches_only_available_call_edges() {
    let src = r#"
capability Store { fn read() -> i32 }
fn read_value() -> i32 { Store.read() }
pub fn main() {
    when target.os == "linux" {
        let _ = read_value()
    }
}
"#;
    assert!(errors(src, Some(LINUX), None).contains(&"E0315"));
    assert_eq!(errors(src, Some(MAC), None), Vec::<&str>::new());
}

#[test]
fn inactive_branches_still_require_valid_types_and_legal_destructors() {
    let src = r#"
trait Drop { fn drop(mut self) }
struct Guard { code: i32 }
impl Drop for Guard { fn drop(mut self) { self.code = 0 } }
pub fn work() {
    when target.os == "linux" {
        let mut guard = Guard { code: 1 }
        guard.drop()
        let _bad: i32 = false
    }
}
"#;
    let codes = errors(src, Some(MAC), None);
    assert!(codes.contains(&"E0301"), "{codes:?}");
    assert!(codes.contains(&"E0320"), "{codes:?}");
}
