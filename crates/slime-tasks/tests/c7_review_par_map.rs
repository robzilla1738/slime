//! Preserve every input position while checking automatic worker assignment.
use slime_tasks::par_map;
use std::collections::HashSet;
use std::thread;

#[test]
fn automatic_and_serial_workers_return_identical_uneven_partitions() {
    let values = (0..4097_u64).rev().collect::<Vec<_>>();
    let map = |index: usize, &value: &u64| (thread::current().id(), index, value);
    let serial = par_map(1, &values, 0, map);
    let automatic = par_map(0, &values, 0, map);
    let available = thread::available_parallelism().map_or(1, usize::from);
    for (results, required) in [(serial, 1), (automatic, available.min(2))] {
        let workers = results.iter().map(|row| row.0).collect::<HashSet<_>>();
        assert!(workers.len() >= required);
        if required == 1 {
            assert_eq!(workers.len(), 1);
        }
        assert_eq!(results.len(), values.len());
        for (i, (_, index, value)) in results.into_iter().enumerate() {
            assert_eq!((index, value), (i, values[i]));
        }
    }
}
