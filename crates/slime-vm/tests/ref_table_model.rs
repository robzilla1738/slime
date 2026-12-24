//! Independent row-oriented model. No slot map, dense index cache or SoA code.
use slime_mir::{TrapCode, Type};
use slime_vm::{HandleValue, TableInstance, Value};

#[derive(Default)]
struct RefTableModel {
    rows: Vec<(HandleValue, i32)>,
    retired: Vec<HandleValue>,
    next_slot: u32,
}

impl RefTableModel {
    fn insert(&mut self, value: i32) -> HandleValue {
        let h = if self.retired.is_empty() {
            self.next_slot += 1;
            HandleValue {
                table_id: 9,
                slot: self.next_slot - 1,
                gen: 1,
            }
        } else {
            let old = self.retired.remove(0);
            HandleValue {
                gen: old.gen + 1,
                ..old
            }
        };
        self.rows.push((h, value));
        h
    }
}

fn replay(words: &[u32]) {
    let mut model = RefTableModel::default();
    let mut table = TableInstance::new(9, None, vec![("value".into(), Type::I32)], 0);
    let mut stale = Vec::new();
    for &word in words {
        let len = model.rows.len();
        let idx = (word >> 8) as usize % len.max(1);
        let value = word as i32;
        match word % 8 {
            _ if len == 0 => {
                assert_eq!(table.get_at(0), Err(TrapCode::OutOfBounds));
                assert_eq!(
                    table.insert(Value::I32(value)).expect("insert").0,
                    model.insert(value)
                );
            }
            0..=2 if len < 64 => {
                assert_eq!(
                    table.insert(Value::I32(value)).expect("grow").0,
                    model.insert(value)
                );
            }
            3 => {
                let (h, old) = &mut model.rows[idx];
                *old = value;
                table.set(*h, Value::I32(value)).expect("set");
            }
            4 => {
                let h = HandleValue {
                    table_id: 10,
                    ..model.rows[idx].0
                };
                assert_eq!(table.get(h), Err(TrapCode::WrongTable));
                assert_eq!(table.remove_stable(h), Err(TrapCode::WrongTable));
            }
            _ => {
                let h = if word % 8 == 5 {
                    let h = model.rows.swap_remove(idx).0;
                    assert_eq!(table.swap_remove(h), Ok(true));
                    h
                } else {
                    let h = model.rows.remove(idx).0;
                    assert_eq!(table.remove_stable(h), Ok(true));
                    h
                };
                model.retired.push(h);
                stale.push(h);
                assert_eq!(table.remove_stable(h), Ok(false));
            }
        }
        if !stale.is_empty() {
            let dead = stale[value.unsigned_abs() as usize % stale.len()];
            assert_eq!(table.get(dead), Err(TrapCode::StaleHandle));
            assert!(!table.contains(dead));
        }
        assert_eq!(table.len() as usize, model.rows.len());
        for (i, &(h, x)) in model.rows.iter().enumerate() {
            assert_eq!(table.handle_at(i as u32), Ok(h));
            assert_eq!(table.get_at(i as u32), Ok(Value::I32(x)));
            assert_eq!(table.get(h), Ok(Value::I32(x)));
        }
    }
}

fn shrink(mut words: Vec<u32>, fails: impl Fn(&[u32]) -> bool) -> Vec<u32> {
    let mut width = words.len() / 2;
    while width > 0 {
        let mut start = 0;
        while start + width <= words.len() {
            let mut candidate = words.clone();
            candidate.drain(start..start + width);
            if fails(&candidate) {
                words = candidate;
            } else {
                start += 1;
            }
        }
        width /= 2;
    }
    words
}

#[test]
fn reduces_to_minimal_trigger() {
    let result = shrink((0..100).collect(), |v| v.contains(&15) && v.contains(&77));
    assert_eq!(result, [15, 77]);
}

#[test]
fn generated_table_histories() {
    let mut state = 0x1bad_b002_u32;
    for seed in 0..100 {
        let words = (0..100)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state
            })
            .collect::<Vec<_>>();
        let fails = |v: &[u32]| std::panic::catch_unwind(|| replay(v)).is_err();
        if fails(&words) {
            panic!("history {seed} reduced to {:?}", shrink(words, fails));
        }
    }
}
