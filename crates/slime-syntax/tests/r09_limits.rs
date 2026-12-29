//! Running permits are separate from the bound on admitted children.
use slime_diagnostics::FileId;
use slime_syntax::{format_module, parse};

#[test]
fn task_limit_labels_round_trip_in_evaluation_order() {
    for args in [
        "running: 1u32",
        "max: 3, running: 2",
        "running: next(), max: live()",
    ] {
        let text = format!("fn main() {{ tasks({args}) {{ spawn {{}} }} }}");
        let parsed = parse(FileId(0), &text);
        assert!(
            !parsed.diagnostics.has_errors(),
            "{args}: {:?}",
            parsed.diagnostics
        );
        let printed = format_module(&parsed.module);
        assert!(printed.contains(&format!("tasks({args})")), "{printed}");
        let again = parse(FileId(0), &printed);
        assert!(!again.diagnostics.has_errors());
        assert_eq!(format_module(&again.module), printed);
    }
}

#[test]
fn task_limits_require_unique_known_labels_and_values() {
    for args in [
        "",
        "1",
        "max: 1, max: 2",
        "running: 1, running: 2",
        "limit: 4",
        "max: mut n",
    ] {
        let text = format!("fn main() {{ tasks({args}) {{ spawn {{}} }} }}");
        assert!(
            parse(FileId(0), &text).diagnostics.has_errors(),
            "accepted {args}"
        );
    }
}
