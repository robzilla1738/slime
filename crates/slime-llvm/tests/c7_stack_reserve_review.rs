//! A guard marker in program data is unrelated to that program's stack usage.

use slime_llvm::driver::windows_stack_reserve;

#[test]
fn literal_guard_names_and_comments_do_not_change_the_pe_stack() {
    let value = "%__slime_saved_depth =";
    let ir = format!(
        r#"@message = private constant [{} x i8] c"{value}"
define i32 @example(i32 %arg) {{
  %sum = add i32 %arg, 7
  ret i32 %sum
}}
"#,
        value.len()
    );
    assert_eq!(windows_stack_reserve(&ir), None);
    let comment = format!("; {value} load i32, ptr @__slime_depth, align 4\n");
    assert_eq!(windows_stack_reserve(&comment), None);
    let commented_frame = "  %sum = add i32 %arg, 7 ; @llvm.uadd.with.overflow.i64(i64 %__slime_saved_stack, i64 65536)";
    assert_eq!(windows_stack_reserve(commented_frame), None);
}

#[test]
fn actual_depth_guard_changes_the_reserve_once_for_the_entire_program() {
    let guard = "  %__slime_saved_depth = load i32, ptr @__slime_depth, align 4, !dbg !8\r\n";
    let reserve = windows_stack_reserve(guard).expect("guarded program");
    assert!(reserve >= slime_mir::DEFAULT_TASK_STACK_MAX_BYTES as u64);
    assert_eq!(windows_stack_reserve(&guard.repeat(4)), Some(reserve));
}
