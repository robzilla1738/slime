#[test]
fn t() {
    let a = [1, 1, 1, 2, 2, 3, 3, 3];
    assert_eq!(rle_stats(a, 8), RleStats { runs: 3, max_run: 3 });
    assert_eq!(rle_stats(a, 0), RleStats { runs: 0, max_run: 0 });
    let b = [5, 5, 5, 5, 1, 2, 0, 0];
    assert_eq!(rle_stats(b, 6), RleStats { runs: 3, max_run: 4 });
}
