//! L11 integration test: `slime-db` surfaces copying, aliasing, borrow views,
//! and shared atomic ownership costs in `Program::allocations`.

use slime_db::costs::Program;

#[test]
fn l11_db_allocations_reports_large_copy_alias_and_shared_costs() {
    let src = r#"
@copy
struct Big { data: [u64; 16] }

pub fn copy_big(b: Big) -> u64 {
    let c = b
    c.data[0usize]
}

fn take_big(b: Big) -> u64 {
    b.data[0usize]
}

pub fn pass_big_by_value(b: Big) -> u64 {
    take_big(b)
}

pub fn use_shared(x: i32) -> i32 {
    let s = Shared.new(take x)
    let s2 = s.clone()
    s2.get()
}

@copy
struct Item { v: i32 }

pub fn use_pair_alias(mut t: table<Item>, a: Id<Item>, b: Id<Item>) {
    t.pair_mut(a, b, |mut x, mut y| {
        let tmp = x.v
        x.v = y.v
        y.v = tmp
    })
}
"#;
    let prog = Program::load("l11_costs.slime", Some(src), "native").expect("load");
    let json = prog.allocations(None, None, true).expect("allocations");
    assert!(
        json.contains("\"ownership_costs\":["),
        "expected ownership_costs array in:\n{json}"
    );
    assert!(
        json.contains("\"op\":\"SharedNew\"") || json.contains("\"op\":\"SharedClone\""),
        "expected shared atomic ownership cost in:\n{json}"
    );
    assert!(
        json.contains("\"kind\":\"runtime_alias_check\""),
        "expected runtime alias check cost in:\n{json}"
    );
    let call_json = prog
        .allocations(Some("pass_big_by_value"), None, true)
        .expect("allocations pass_big_by_value");
    assert!(
        call_json.contains("\"kind\":\"large_copy\""),
        "expected large_copy cost for pass_big_by_value call arg in:\n{call_json}"
    );
}
