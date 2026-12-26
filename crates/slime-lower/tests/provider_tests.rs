//! A clock fixture belongs to the selected test, not a function's numeric ID.
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_syntax::{format_source_with_edition, Edition};

#[test]
fn fixtures_survive_formatting_and_follow_live_test_symbols() {
    let src = r#"fn replay() -> bool { true }
test "plain" { assert replay() }
test "time" uses { Clock } replay "first" { assert Clock.delta_secs() >= 0.0 }
test "time" uses { Clock } replay "two:\"\\\n" { assert replay() }
"#;
    for edition in [Edition::V04, Edition::V05] {
        let pretty = format_source_with_edition(src, edition).expect("format");
        assert_eq!(
            pretty,
            format_source_with_edition(&pretty, edition).expect("reformat")
        );
        let (hir, check) = compile_source_with_edition(&pretty, edition).expect("compile");
        let mut mir = lower_to_mir("fixture", &hir, &check).expect("lower");
        verify_mir(&mut mir).expect("verify");
        assert_eq!(mir.provider_tests.len(), 2);
        assert_eq!(mir.provider_tests["__test_1_time"], "first");
        assert_eq!(mir.provider_tests["__test_2_time"], "two:\"\\\n");
        let root = mir.func_by_name("__test_2_time").expect("test").id;
        let (live, _) = slime_mir::tree_shake(&mir, &[root]);
        assert_eq!(live.provider_tests.len(), 1);
        assert_eq!(live.provider_tests["__test_2_time"], "two:\"\\\n");
        assert_ne!(
            root,
            live.func_by_name("__test_2_time").expect("kept test").id
        );
    }
}

#[test]
fn fixture_requires_a_literal_and_a_plain_builtin_clock_test() {
    for source in [
        r#"test "x" replay "x" {}"#,
        r#"test "x" uses { Clock } replay 32 {}"#,
        r#"test "x" uses { Clock.extra } replay "x" {}"#,
        r#"test "x" uses { Clock, Clock } replay "x" {}"#,
        r#"test "x" uses { Clock, Random } replay "x" {}"#,
        r#"test "x" (forall i: u32) uses { Clock } replay "x" {}"#,
        r#"test "x" (forall) uses { Clock } replay "x" {}"#,
        "capability Clock { fn now() -> u64 }\ntest \"x\" uses { Clock } replay \"x\" {}",
    ] {
        let Err(errors) = compile_source_with_edition(source, Edition::V05) else {
            panic!("invalid fixture accepted: {source}");
        };
        assert!(
            errors.iter().any(|d| d.message.contains("replay")),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn releases_follow_test_symbols_with_or_without_clock() {
    let source = r##"fn releases() -> bool { true }
test "owners" releases r#"v1:3:t2,t3,t1"# { assert releases() }
test "owners" uses { Clock } replay "clock-v1" releases "v1:1:c1" { assert true }
"##;
    for edition in [Edition::V04, Edition::V05] {
        let pretty = format_source_with_edition(source, edition).expect("format");
        assert_eq!(
            pretty,
            format_source_with_edition(&pretty, edition).expect("reformat")
        );
        let (hir, check) = compile_source_with_edition(&pretty, edition).expect("compile");
        let mut mir = lower_to_mir("guard", &hir, &check).expect("lower");
        verify_mir(&mut mir).expect("verify");
        assert_eq!(mir.release_tests.len(), 2);
        assert_eq!(mir.release_tests["__test_0_owners"], "v1:3:t2,t3,t1");
        assert_eq!(mir.release_tests["__test_1_owners"], "v1:1:c1");
        let root = mir.func_by_name("__test_1_owners").expect("clock test").id;
        let (live, _) = slime_mir::tree_shake(&mir, &[root]);
        assert_eq!(live.release_tests.len(), 1);
        assert_eq!(live.release_tests["__test_1_owners"], "v1:1:c1");
        assert_eq!(live.provider_tests["__test_1_owners"], "clock-v1");
    }
}

#[test]
fn releases_require_one_literal_and_a_plain_test() {
    for source in [
        r#"test "x" releases 42 {}"#,
        r#"test "x" releases {}"#,
        r#"test "x" releases "a" releases "b" {}"#,
        r#"test "x" (forall) releases "a" {}"#,
        r#"test "x" (forall k: u32) releases "a" {}"#,
        r#"test "x" uses { Clock } replay "a" releases 42 {}"#,
    ] {
        assert!(
            compile_source_with_edition(source, Edition::V05).is_err(),
            "{source}"
        );
    }
}
