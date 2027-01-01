#[test]
fn character_patterns_preserve_positions() {
    let text = String::from("x,a,b");
    assert!(text.starts_with('x'));
    assert!(text.ends_with('b'));
    assert!(text.contains(','));
    assert_eq!(text.find(','), Some(1));
    assert_eq!(text.replace(',', ";"), "x;a;b");
    assert_eq!(text.split_once(',').unwrap().0, "x");
}
