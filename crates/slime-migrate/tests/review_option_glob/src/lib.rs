mod inner {
    pub const BASE: u32 = 20;
    pub fn add(x: u32) -> u32 { x + BASE }
}
use inner::*;
pub fn result(value: Option<u32>) -> u32 {
    let Some(n) = value else { return 0 };
    add(n)
}
#[test]
fn glob_and_let_else() {
    assert_eq!(result(Some(22)), 42);
    assert_eq!(result(None), 0);
    assert_eq!(Some(4u32).map(|n| n + 3).unwrap(), 7);
}
