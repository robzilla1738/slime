use std::collections::HashMap;

pub fn value_at(xs: &[u8], i: usize) -> u8 {
    xs.get(i).copied().unwrap_or(99)
}

pub fn ends(xs: &[i32]) -> i32 {
    xs.first().copied().unwrap_or(17) + xs.last().copied().unwrap_or(42)
}

pub fn by_id(items: &HashMap<i32, i32>, id: i32) -> i32 {
    items.get(&id).copied().unwrap_or(0)
}

#[test]
fn lookups() {
    let xs = [10u8, 20u8, 30u8];
    assert_eq!(value_at(&xs, 1), 20);
    assert_eq!(value_at(&xs, 3), 99);
    let mut items = HashMap::new();
    items.insert(8, 26);
    assert_eq!(by_id(&items, 8), 26);
    assert_eq!(by_id(&items, 9), 0);
    let mut data: Vec<i32> = Vec::new();
    assert_eq!(data.last().copied().unwrap_or(-1), -1);
    assert_eq!(ends(data.as_slice()), 59);
    data.push(13);
    data.push(14);
    assert_eq!(data.last().copied().unwrap_or(-1), 14);
    assert_eq!(ends(data.as_slice()), 27);
}
