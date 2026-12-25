#[test]
fn t() {
    assert_eq!(compare_spans(0, 10, 5, 15), SpanStats { overlap: 5, merged_len: 15 });
    assert_eq!(compare_spans(0, 5, 5, 10), SpanStats { overlap: 0, merged_len: 10 });
    assert_eq!(compare_spans(2, 8, 12, 16), SpanStats { overlap: 0, merged_len: 10 });
}
