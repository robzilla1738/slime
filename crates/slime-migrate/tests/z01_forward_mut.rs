//! Rust implicitly reborrows &mut when the destination parameter expects
//! another &mut. Slime requires an explicit mode at each such call site.
use slime_migrate::{translate_source, MigrateOptions};
#[test]
fn callbacks_and_shared_params_do_not_inherit_the_outer_mode() {
    let out = translate_source(
        r#"
fn bump(n: &mut i32, by: &i32) { *n += *by; }
fn consume(n: &i32) -> i32 { *n }
fn forward(n: &mut i32, by: &mut i32) -> i32 {
    bump(n, by);
    bump(&mut *n, by);
    consume(n)
}
fn shadow(bump: fn(&i32), n: &mut i32) { bump(n); }
"#,
        "lib.rs",
        &MigrateOptions::default(),
    )
    .expect("translate");
    assert!(out.slime_source.contains("consume(n)"));
    assert!(out.slime_source.contains("bump(n)"));
    assert_eq!(
        out.slime_source.matches("bump(mut n, by)").count(),
        2,
        "{}",
        out.slime_source
    );
}
